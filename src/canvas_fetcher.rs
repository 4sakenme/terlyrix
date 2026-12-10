use crate::cache::Cache;
use crate::media::TrackInfo;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use regex::Regex;
use reqwest::{Client, Url};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const FALLBACK_APPLE_TOKEN: &str = "eyJ0eXAiOiJKV1QiLCJhbGciOiJFUzI1NiIsImtpZCI6IldlYlBsYXlLaWQifQ.eyJpc3MiOiJBTVBXZWJQbGF5IiwiaWF0IjoxNzkxOTAzMTk0LCJleHAiOjE3OTc5NTExOTQsInJvb3RfaHR0cHNfb3JpZ2luIjpbImFwcGxlLmNvbSJdfQ.3x-70iwl8xfaZvlRoH-4_Z_kBmfaFrEYW6Pqa9u0vJKZHwq1iYdw_LJs1LA8mxQpyxeHcmuHPXdq6pjBO41_kA";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VisualSource {
    Video(PathBuf, &'static str),
    Image(PathBuf),
    None,
}

#[derive(Serialize, Deserialize)]
struct CachedAppleToken {
    token: String,
    exp: u64,
}

#[derive(Deserialize)]
struct ItunesResponse {
    results: Option<Vec<ItunesItem>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesItem {
    track_name: Option<String>,
    collection_view_url: Option<String>,
    artwork_url100: Option<String>,
}

#[derive(Deserialize)]
struct SpotifyTokenResponse {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublicCanvasResponse {
    canvases_list: Option<Vec<PublicCanvasItem>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublicCanvasItem {
    canvas_url: Option<String>,
}

pub fn build_http_client() -> Client {
    Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36")
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| Client::new())
}

pub async fn fetch_fast_art(
    client: &Client,
    cache: &Cache,
    track: &TrackInfo,
) -> Option<VisualSource> {
    let key = Cache::track_key(&track.artist, &track.title);
    if let Some(cached_video) = cache.get_canvas(&key) {
        return Some(VisualSource::Video(cached_video, "cache"));
    }
    if let Some(cached_art) = cache.get_art(&key) {
        return Some(VisualSource::Image(cached_art));
    }
    if let Some(ref art_url) = track.art_url {
        if let Some(art_path) = fetch_local_art(client, cache, &key, art_url).await {
            return Some(VisualSource::Image(art_path));
        }
    }
    if let Some(art_path) = fetch_itunes_hd_cover(client, cache, &key, track).await {
        return Some(VisualSource::Image(art_path));
    }
    None
}

async fn fetch_itunes_hd_cover(
    client: &Client,
    cache: &Cache,
    key: &str,
    track: &TrackInfo,
) -> Option<PathBuf> {
    let clean_t = clean_song_title(&track.title);
    let query = format!("{} {}", track.artist.trim(), clean_t).trim().to_string();
    if query.is_empty() {
        return None;
    }
    let resp = client
        .get("https://itunes.apple.com/search")
        .query(&[("term", query.as_str()), ("entity", "song"), ("limit", "1")])
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .ok()?;
    let parsed: ItunesResponse = resp.json().await.ok()?;
    let art100 = parsed.results?.into_iter().next()?.artwork_url100?;
    let hd_url = art100.replace("100x100bb", "600x600bb");
    fetch_local_art(client, cache, key, &hd_url).await
}

pub async fn fetch_animated_canvas(
    client: &Client,
    cache: &Cache,
    track: &TrackInfo,
) -> Option<VisualSource> {
    let key = Cache::track_key(&track.artist, &track.title);
    if let Some(cached_video) = cache.get_canvas(&key) {
        return Some(VisualSource::Video(cached_video, "cache"));
    }

    let target_video = cache.canvas_path(&key);

    if fetch_apple_music_motion(
        client,
        cache,
        &track.artist,
        &track.title,
        &track.album,
        &target_video,
    )
    .await
    {
        cache.prune_canvas_cache();
        return Some(VisualSource::Video(target_video, "applemusic"));
    }

    if let Some(ref track_id) = track.spotify_track_id {
        if fetch_spotify_canvas(client, track_id, &target_video).await {
            cache.prune_canvas_cache();
            return Some(VisualSource::Video(target_video, "spotify"));
        }
    }

    None
}

pub async fn fetch_visual(client: &Client, cache: &Cache, track: &TrackInfo) -> VisualSource {
    if let Some(video) = fetch_animated_canvas(client, cache, track).await {
        return video;
    }
    let key = Cache::track_key(&track.artist, &track.title);
    if let Some(cached_art) = cache.get_art(&key) {
        return VisualSource::Image(cached_art);
    }
    if let Some(ref art_url) = track.art_url {
        if let Some(art_path) = fetch_local_art(client, cache, &key, art_url).await {
            return VisualSource::Image(art_path);
        }
    }
    VisualSource::None
}

// ═══════════════════════ APPLE MUSIC MOTION ARTWORK ═══════════════════════

pub fn clean_song_title(t: &str) -> String {
    static BRACKET_RE: OnceLock<Regex> = OnceLock::new();
    static SUFFIX_RE: OnceLock<Regex> = OnceLock::new();

    if t.trim().is_empty() {
        return String::new();
    }
    let bracket_re = BRACKET_RE.get_or_init(|| Regex::new(r"[\(\[\{].*?[\)\]\}]").unwrap());
    let suffix_re = SUFFIX_RE.get_or_init(|| {
        Regex::new(r"(?i)\s*-\s*(remaster|live|acoustic|edit|version|radio|deluxe|bonus).*")
            .unwrap()
    });

    let step1 = bracket_re.replace_all(t, "");
    let step2 = suffix_re.replace_all(step1.trim(), "");
    let cleaned = step2.trim();
    if cleaned.is_empty() {
        t.trim().to_string()
    } else {
        cleaned.to_string()
    }
}

pub fn get_jwt_exp(token: &str) -> u64 {
    let Some(payload_b64) = token.split('.').nth(1) else {
        return 0;
    };
    let unpadded = payload_b64.trim_end_matches('=');
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(unpadded) else {
        return 0;
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return 0;
    };
    val.get("exp").and_then(|v| v.as_u64()).unwrap_or(0)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn get_apple_bearer_token(client: &Client, cache: &Cache) -> String {
    let now = now_unix();
    let token_path = cache.apple_token_path();

    if let Ok(raw) = tokio::fs::read_to_string(&token_path).await {
        if let Ok(cached) = serde_json::from_str::<CachedAppleToken>(&raw) {
            if !cached.token.is_empty() && cached.exp > now + 3600 {
                return cached.token;
            }
        }
    }

    let fb_exp = get_jwt_exp(FALLBACK_APPLE_TOKEN);
    if fb_exp > now + 3600 {
        let payload = CachedAppleToken {
            token: FALLBACK_APPLE_TOKEN.to_string(),
            exp: fb_exp,
        };
        if let Ok(json) = serde_json::to_string(&payload) {
            let _ = tokio::fs::write(&token_path, json).await;
        }
        return FALLBACK_APPLE_TOKEN.to_string();
    }

    if let Ok(resp) = client
        .get("https://music.apple.com")
        .timeout(Duration::from_secs(5))
        .send()
        .await
    {
        if let Ok(html) = resp.text().await {
            let asset_re = Regex::new(r#"(/assets/[^"']+\.js)"#).unwrap();
            let jwt_re =
                Regex::new(r#"["'](eyJ[A-Za-z0-9\-_=]+\.[A-Za-z0-9\-_=]+\.[A-Za-z0-9\-_=]+)["']"#)
                    .unwrap();

            let mut assets: Vec<String> = asset_re
                .captures_iter(&html)
                .map(|c| c[1].to_string())
                .collect();
            assets.sort_by_key(|p| if p.contains("index") { 0 } else { 1 });

            for asset in assets.into_iter().take(3) {
                let js_url = format!("https://music.apple.com{asset}");
                if let Ok(js_resp) = client
                    .get(&js_url)
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                {
                    if let Ok(js_text) = js_resp.text().await {
                        if let Some(caps) = jwt_re.captures(&js_text) {
                            let new_tok = caps[1].to_string();
                            let new_exp = get_jwt_exp(&new_tok);
                            if new_exp > now {
                                let payload = CachedAppleToken {
                                    token: new_tok.clone(),
                                    exp: new_exp,
                                };
                                if let Ok(json) = serde_json::to_string(&payload) {
                                    let _ = tokio::fs::write(&token_path, json).await;
                                }
                                return new_tok;
                            }
                        }
                    }
                }
            }
        }
    }

    FALLBACK_APPLE_TOKEN.to_string()
}

pub fn select_best_hls_stream(master_content: &str, default_url: &str) -> String {
    let stream_re = Regex::new(r"#EXT-X-STREAM-INF:([^\r\n]+)\r?\n([^\r\n]+)").unwrap();
    let res_re = Regex::new(r"RESOLUTION=(\d+)x(\d+)").unwrap();
    let avg_bw_re = Regex::new(r"AVERAGE-BANDWIDTH=(\d+)").unwrap();
    let bw_re = Regex::new(r"BANDWIDTH=(\d+)").unwrap();

    let mut candidates: Vec<(i64, String)> = Vec::new();
    for caps in stream_re.captures_iter(master_content) {
        let info = &caps[1];
        let stream_url = caps[2].trim();
        if !info.contains("avc1") {
            continue;
        }
        let h: i64 = res_re
            .captures(info)
            .and_then(|c| c[2].parse().ok())
            .unwrap_or(0);
        let bw: i64 = avg_bw_re
            .captures(info)
            .or_else(|| bw_re.captures(info))
            .and_then(|c| c[1].parse().ok())
            .unwrap_or(0);

        let height_diff = (h - 1080).abs();
        let bw_penalty = (bw - 4_500_000).max(0) / 10_000;
        let res_penalty = if h < 600 { 1000 } else { 0 };
        candidates.push((height_diff + bw_penalty + res_penalty, stream_url.to_string()));
    }

    if let Some((_, best)) = candidates.into_iter().min_by_key(|(score, _)| *score) {
        return resolve_url(default_url, &best);
    }

    let fallback_re = Regex::new(r"https://[^\s]+\.m3u8").unwrap();
    if let Some(m) = fallback_re.find(master_content) {
        return m.as_str().to_string();
    }
    default_url.to_string()
}

fn resolve_url(base: &str, rel: &str) -> String {
    if let Ok(base_url) = Url::parse(base) {
        if let Ok(joined) = base_url.join(rel) {
            return joined.to_string();
        }
    }
    rel.to_string()
}

async fn fetch_apple_music_motion(
    client: &Client,
    cache: &Cache,
    artist: &str,
    title: &str,
    album: &str,
    target_path: &Path,
) -> bool {
    let clean_t = clean_song_title(title);
    let clean_a = clean_song_title(album);

    let mut queries = Vec::new();
    if !artist.trim().is_empty() && !clean_t.is_empty() {
        queries.push(format!("{} {}", artist.trim(), clean_t));
    }
    if !clean_t.is_empty() {
        queries.push(clean_t.clone());
    }
    if !artist.trim().is_empty() && !clean_a.is_empty() && clean_a != clean_t {
        queries.push(format!("{} {}", artist.trim(), clean_a));
    }

    let mut candidate_url: Option<String> = None;
    for q in queries {
        let Ok(resp) = client
            .get("https://itunes.apple.com/search")
            .query(&[("term", q.as_str()), ("entity", "song"), ("limit", "5")])
            .timeout(Duration::from_secs(4))
            .send()
            .await
        else {
            continue;
        };
        let Ok(parsed) = resp.json::<ItunesResponse>().await else {
            continue;
        };
        for item in parsed.results.unwrap_or_default() {
            let Some(cu) = item.collection_view_url else {
                continue;
            };
            let t_name = item
                .track_name
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if t_name == title.trim().to_lowercase() || t_name == clean_t.to_lowercase() {
                candidate_url = Some(cu);
                break;
            }
            if candidate_url.is_none() {
                candidate_url = Some(cu);
            }
        }
        if candidate_url.is_some() {
            break;
        }
    }

    let Some(candidate_url) = candidate_url else {
        return false;
    };

    let album_re = Regex::new(r"music\.apple\.com/(?:([a-z]{2})/)?album/(?:[^/]+/)?(\d+)").unwrap();
    let Some(caps) = album_re.captures(&candidate_url) else {
        return false;
    };
    let sf = caps.get(1).map(|m| m.as_str()).unwrap_or("us");
    let aid = &caps[2];

    let token = get_apple_bearer_token(client, cache).await;
    let api_url = format!(
        "https://amp-api.music.apple.com/v1/catalog/{sf}/albums/{aid}?extend=editorialVideo&platform=web"
    );

    let Ok(api_resp) = client
        .get(&api_url)
        .bearer_auth(&token)
        .header("Origin", "https://music.apple.com")
        .timeout(Duration::from_secs(4))
        .send()
        .await
    else {
        return false;
    };
    let Ok(api_json) = api_resp.json::<serde_json::Value>().await else {
        return false;
    };

    let ev = &api_json["data"][0]["attributes"]["editorialVideo"];
    let master_m3u8 = ev["motionDetailTall"]["video"]
        .as_str()
        .or_else(|| ev["motionTallVideo3x4"]["video"].as_str())
        .or_else(|| ev["motionDetailSquare"]["video"].as_str())
        .or_else(|| ev["motionSquareVideo1x1"]["video"].as_str());

    let Some(master_m3u8) = master_m3u8 else {
        return false;
    };

    let Ok(master_resp) = client
        .get(master_m3u8)
        .timeout(Duration::from_secs(4))
        .send()
        .await
    else {
        return false;
    };
    let Ok(master_content) = master_resp.text().await else {
        return false;
    };

    let chosen_stream = select_best_hls_stream(&master_content, master_m3u8);
    if let Ok(var_resp) = client
        .get(&chosen_stream)
        .timeout(Duration::from_secs(4))
        .send()
        .await
    {
        if let Ok(var_content) = var_resp.text().await {
            let map_re = Regex::new(r#"#EXT-X-MAP:URI="([^"]+)""#).unwrap();
            if let Some(caps) = map_re.captures(&var_content) {
                let mp4_url = resolve_url(&chosen_stream, &caps[1]);
                if download_and_remux(client, &mp4_url, target_path).await {
                    return true;
                }
            }
        }
    }

    let temp_hls = target_path.with_extension("hls.mp4");
    let status = tokio::time::timeout(
        Duration::from_secs(12),
        Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-i",
                &chosen_stream,
                "-c",
                "copy",
                "-movflags",
                "+faststart",
                "-t",
                "30",
            ])
            .arg(&temp_hls)
            .status(),
    )
    .await;

    if let Ok(Ok(st)) = status {
        if st.success() && is_non_empty_video(&temp_hls) {
            let _ = tokio::fs::rename(&temp_hls, target_path).await;
            return is_non_empty_video(target_path);
        }
    }
    let _ = tokio::fs::remove_file(&temp_hls).await;
    false
}

// ═══════════════════════ SPOTIFY CANVAS ═══════════════════════

fn get_sp_dc() -> Option<String> {
    if let Ok(v) = std::env::var("SP_DC") {
        let trimmed = v.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }

    if let Some(cfg) = dirs::config_dir() {
        let p = cfg.join("terlyrix").join("sp_dc");
        if let Ok(raw) = std::fs::read_to_string(p) {
            let trimmed = raw.trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }

    get_firefox_sp_dc()
}

fn get_firefox_sp_dc() -> Option<String> {
    let home = dirs::home_dir()?;
    let roots = [
        home.join(".config/mozilla/firefox"),
        home.join(".mozilla/firefox"),
    ];

    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !name_str.ends_with(".default-release") && !name_str.ends_with(".default") {
                continue;
            }
            let db_path = entry.path().join("cookies.sqlite");
            if !db_path.is_file() {
                continue;
            }
            let uri = format!("file:{}?immutable=1", db_path.display());
            if let Ok(conn) = Connection::open_with_flags(
                uri,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
            ) {
                if let Ok(val) = conn.query_row(
                    "SELECT value FROM moz_cookies WHERE host LIKE '%spotify%' AND name = 'sp_dc' LIMIT 1",
                    [],
                    |row| row.get::<_, String>(0),
                ) {
                    if !val.trim().is_empty() {
                        return Some(val.trim().to_string());
                    }
                }
            }
        }
    }
    None
}

pub fn gen_totp(ts_secs: u64, key: &[u8]) -> String {
    let counter = ts_secs / 30;
    let msg = counter.to_be_bytes();
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(&msg);
    let h = mac.finalize().into_bytes();
    let offset = (h[h.len() - 1] & 0x0f) as usize;
    let bin_code = ((u32::from(h[offset]) & 0x7f) << 24)
        | (u32::from(h[offset + 1]) << 16)
        | (u32::from(h[offset + 2]) << 8)
        | u32::from(h[offset + 3]);
    let code = bin_code % 1_000_000;
    format!("{code:06}")
}

pub fn build_canvaz_request_proto(track_id: &str) -> Vec<u8> {
    let uri = format!("spotify:track:{track_id}");
    let uri_bytes = uri.as_bytes();
    let mut entity = Vec::with_capacity(2 + uri_bytes.len());
    entity.push(0x0a);
    push_varint(uri_bytes.len(), &mut entity);
    entity.extend_from_slice(uri_bytes);

    let mut req = Vec::with_capacity(2 + entity.len());
    req.push(0x0a);
    push_varint(entity.len(), &mut req);
    req.extend_from_slice(&entity);
    req
}

fn push_varint(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            break;
        } else {
            out.push(b | 0x80);
        }
    }
}

async fn get_spotify_token(client: &Client, sp_dc: &str) -> Option<String> {
    let secrets_url =
        "https://raw.githubusercontent.com/xyloflake/spot-secrets-go/refs/heads/main/secrets/secretDict.json";
    let secrets: HashMap<String, Vec<u8>> = client
        .get(secrets_url)
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    let (newest_ver, secret_data) = secrets
        .into_iter()
        .filter_map(|(k, v)| k.parse::<u64>().ok().map(|num| (num, k, v)))
        .max_by_key(|(num, _, _)| *num)
        .map(|(_, k, v)| (k, v))?;

    let key_str: String = secret_data
        .iter()
        .enumerate()
        .map(|(i, &v)| ((v as usize) ^ ((i % 33) + 9)).to_string())
        .collect();
    let totp = gen_totp(now_unix(), key_str.as_bytes());

    let res: SpotifyTokenResponse = client
        .get("https://open.spotify.com/api/token")
        .query(&[
            ("reason", "init"),
            ("productType", "mobile-web-player"),
            ("totp", totp.as_str()),
            ("totpVer", newest_ver.as_str()),
            ("totpServer", totp.as_str()),
        ])
        .header("Origin", "https://open.spotify.com/")
        .header("Referer", "https://open.spotify.com/")
        .header("Cookie", format!("sp_dc={sp_dc}"))
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    res.access_token
}

async fn fetch_spotify_canvas_url(
    client: &Client,
    track_id: &str,
    access_token: &str,
) -> Option<String> {
    let payload = build_canvaz_request_proto(track_id);
    let bytes = client
        .post("https://spclient.wg.spotify.com/canvaz-cache/v0/canvases")
        .header("Accept", "application/protobuf")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("User-Agent", "Spotify/9.0.34.593 iOS/18.4 (iPhone15,3)")
        .bearer_auth(access_token)
        .body(payload)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?
        .bytes()
        .await
        .ok()?;

    let text = String::from_utf8_lossy(&bytes);
    let url_re = Regex::new(r"https://[^\x00-\x1f\x7f-\xff\s]+\.mp4").unwrap();
    url_re.find(&text).map(|m| m.as_str().to_string())
}

async fn fetch_public_canvas_url(client: &Client, track_id: &str) -> Option<String> {
    let resp: PublicCanvasResponse = client
        .get("https://spotify-canva.vercel.app/api/canvas")
        .query(&[("trackId", track_id)])
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    resp.canvases_list?
        .into_iter()
        .find_map(|c| c.canvas_url)
}

async fn fetch_spotify_canvas(client: &Client, track_id: &str, target_path: &Path) -> bool {
    let mut canvas_url = None;
    if let Some(sp_dc) = get_sp_dc() {
        if let Some(token) = get_spotify_token(client, &sp_dc).await {
            canvas_url = fetch_spotify_canvas_url(client, track_id, &token).await;
        }
    }
    if canvas_url.is_none() {
        canvas_url = fetch_public_canvas_url(client, track_id).await;
    }

    let Some(url) = canvas_url else {
        return false;
    };
    download_and_remux(client, &url, target_path).await
}

// ═══════════════════════ DOWNLOAD, REMUX & ART FALLBACK ═══════════════════════

async fn download_and_remux(client: &Client, url: &str, target_path: &Path) -> bool {
    let Ok(resp) = client
        .get(url)
        .timeout(Duration::from_secs(12))
        .send()
        .await
    else {
        return false;
    };
    let Ok(bytes) = resp.bytes().await else {
        return false;
    };
    if bytes.len() <= 10_000 {
        return false;
    }

    let temp_raw = target_path.with_extension("dl.mp4");
    if tokio::fs::write(&temp_raw, &bytes).await.is_err() {
        return false;
    }

    let temp_remux = target_path.with_extension("remux.mp4");
    let status = tokio::time::timeout(
        Duration::from_secs(8),
        Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-i",
            ])
            .arg(&temp_raw)
            .args(["-c", "copy", "-movflags", "+faststart"])
            .arg(&temp_remux)
            .status(),
    )
    .await;

    if let Ok(Ok(st)) = status {
        if st.success() && is_non_empty_video(&temp_remux) {
            let _ = tokio::fs::remove_file(&temp_raw).await;
            if tokio::fs::rename(&temp_remux, target_path).await.is_ok() {
                return true;
            }
        }
    }

    let _ = tokio::fs::remove_file(&temp_remux).await;
    tokio::fs::rename(&temp_raw, target_path).await.is_ok() && is_non_empty_video(target_path)
}

fn is_non_empty_video(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 10_000)
        .unwrap_or(false)
}

async fn fetch_local_art(
    client: &Client,
    cache: &Cache,
    key: &str,
    art_url: &str,
) -> Option<PathBuf> {
    if let Some(stripped) = art_url.strip_prefix("file://") {
        let p = PathBuf::from(stripped);
        if p.is_file() {
            return Some(p);
        }
        return None;
    }

    let dest = cache.art_path(key);
    let resp = client
        .get(art_url)
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?;
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() < 512 {
        return None;
    }
    tokio::fs::write(&dest, &bytes).await.ok()?;
    Some(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_song_title_strips_tags_and_remasters() {
        assert_eq!(
            clean_song_title("Blinding Lights (feat. Someone) - Remastered 2021"),
            "Blinding Lights"
        );
        assert_eq!(clean_song_title("Starboy [Deluxe Edition]"), "Starboy");
    }

    #[test]
    fn select_best_hls_stream_prefers_1080p_avc1_under_bandwidth_cap() {
        let master = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=8000000,RESOLUTION=2160x2880,CODECS=\"avc1.640032\"
https://example.com/4k.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3200000,RESOLUTION=810x1080,CODECS=\"avc1.640028\"
https://example.com/1080p.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=360x480,CODECS=\"hvc1.1.6.L93\"
https://example.com/hevc.m3u8
";
        assert_eq!(
            select_best_hls_stream(master, "https://example.com/master.m3u8"),
            "https://example.com/1080p.m3u8"
        );
    }

    #[test]
    fn gen_totp_matches_rfc6238_vector() {
        let key = b"12345678901234567890";
        assert_eq!(gen_totp(59, key), "287082");
        assert_eq!(gen_totp(1_111_111_109, key), "081804");
    }

    #[test]
    fn build_canvaz_request_proto_encodes_nested_length_delimited() {
        let bytes = build_canvaz_request_proto("0VjIjW4GlUZAMYd2vXMi3b");
        assert_eq!(bytes[0], 0x0a);
        assert_eq!(bytes[2], 0x0a);
        assert!(bytes.ends_with(b"spotify:track:0VjIjW4GlUZAMYd2vXMi3b"));
    }

    #[test]
    fn get_jwt_exp_parses_fallback_apple_token() {
        assert_eq!(get_jwt_exp(FALLBACK_APPLE_TOKEN), 1_797_951_194);
    }
}

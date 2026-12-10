use crate::cache::Cache;
use crate::media::{MediaCommand, NextTrackInfo, PlaybackState, TrackInfo};
use regex::Regex;
use serde::Deserialize;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandaloneOptions {
    pub query: String,
    pub keep: bool,
    pub playlist: bool,
}

pub fn parse_cli_args(args: &[String]) -> Option<StandaloneOptions> {
    let mut keep = false;
    let mut playlist = false;
    let mut terms = Vec::new();

    for arg in args {
        match arg.as_str() {
            "--keep" | "-k" => keep = true,
            "--playlist" | "-p" => playlist = true,
            _ => terms.push(arg.as_str()),
        }
    }

    let query = terms.join(" ").trim().to_string();
    if query.is_empty() {
        None
    } else {
        Some(StandaloneOptions {
            query,
            keep,
            playlist,
        })
    }
}

#[derive(Deserialize)]
struct YtDlpMeta {
    id: Option<String>,
    webpage_url: Option<String>,
    url: Option<String>,
    title: Option<String>,
    track: Option<String>,
    artist: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    album: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
}

#[derive(Clone, Debug)]
struct QueueEntry {
    title: String,
    artist: String,
    album: String,
    duration_secs: f64,
    art_url: Option<String>,
    play_url: String,
}

impl QueueEntry {
    fn to_next_track_info(&self) -> NextTrackInfo {
        NextTrackInfo {
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            duration_secs: self.duration_secs,
            art_url: self.art_url.clone(),
            spotify_track_id: None,
        }
    }
}

struct SocketCleanup(PathBuf);

impl Drop for SocketCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn parse_yt_title_and_artist(
    raw_title: &str,
    raw_artist: Option<&str>,
    uploader: Option<&str>,
) -> (String, String) {
    static NOISE_RE: OnceLock<Regex> = OnceLock::new();
    static PIPE_RE: OnceLock<Regex> = OnceLock::new();
    static TOPIC_RE: OnceLock<Regex> = OnceLock::new();

    let noise_re = NOISE_RE.get_or_init(|| {
        Regex::new(r"(?i)[\(\[](?:official\s*(?:music\s*)?(?:video|audio|lyric(?:s)?)|mv|m/v|lyric(?:s)?(?:\s*video)?|visualizer|audio|hd|4k|hq|explicit|live(?:\s+at[^\)\]]*)?)[\)\]]").unwrap()
    });
    let pipe_re = PIPE_RE.get_or_init(|| Regex::new(r"\s*\|.*$").unwrap());
    let topic_re = TOPIC_RE.get_or_init(|| Regex::new(r"(?i)\s*-\s*topic$|\s*vevo$").unwrap());

    let clean_str = |s: &str| -> String {
        let s1 = pipe_re.replace_all(s.trim(), "");
        let s2 = noise_re.replace_all(s1.trim(), "");
        s2.split_whitespace().collect::<Vec<_>>().join(" ")
    };

    let cleaned_title_full = clean_str(raw_title);
    let cleaned_uploader = uploader
        .map(|u| topic_re.replace(u.trim(), "").trim().to_string())
        .filter(|u| !u.is_empty())
        .unwrap_or_default();

    if let Some(a) = raw_artist.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return (a.to_string(), cleaned_title_full);
    }

    if let Some((left, right)) = cleaned_title_full.split_once(" - ") {
        let l = left.trim();
        let r = right.trim();
        if !l.is_empty() && !r.is_empty() {
            return (l.to_string(), r.to_string());
        }
    }

    (cleaned_uploader, cleaned_title_full)
}

fn meta_to_entry(meta: YtDlpMeta, fallback_query: &str) -> Option<QueueEntry> {
    let play_url = meta
        .webpage_url
        .filter(|u| !u.is_empty())
        .or_else(|| meta.url.filter(|u| u.starts_with("http")))
        .or_else(|| {
            meta.id
                .filter(|id| !id.is_empty())
                .map(|id| format!("https://www.youtube.com/watch?v={id}"))
        })?;

    let raw_title = meta
        .track
        .as_deref()
        .or(meta.title.as_deref())
        .unwrap_or(fallback_query);
    let uploader = meta.uploader.as_deref().or(meta.channel.as_deref());
    let (artist, title) = parse_yt_title_and_artist(raw_title, meta.artist.as_deref(), uploader);

    Some(QueueEntry {
        title,
        artist,
        album: meta.album.unwrap_or_default(),
        duration_secs: meta.duration.unwrap_or(0.0),
        art_url: meta.thumbnail,
        play_url,
    })
}

async fn resolve_queue(opts: &StandaloneOptions) -> Result<Vec<QueueEntry>, String> {
    let is_url = opts.query.starts_with("http://") || opts.query.starts_with("https://");

    if opts.playlist {
        let target = if is_url {
            opts.query.clone()
        } else {
            format!("ytsearch12:{}", opts.query)
        };
        let out = Command::new("yt-dlp")
            .args([
                "--flat-playlist",
                "--dump-json",
                "--playlist-end",
                "15",
                &target,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|_| "Failed to run yt-dlp (is it installed?)".to_string())?;

        if !out.status.success() {
            return Err(format!("No playlist found for \"{}\"", opts.query));
        }

        let stdout_text = String::from_utf8_lossy(&out.stdout);
        let mut queue = Vec::new();
        for line in stdout_text.lines().take(15) {
            if let Ok(meta) = serde_json::from_str::<YtDlpMeta>(line.trim()) {
                if let Some(entry) = meta_to_entry(meta, &opts.query) {
                    queue.push(entry);
                }
            }
        }
        if queue.is_empty() {
            return Err(format!("Playlist was empty for \"{}\"", opts.query));
        }
        Ok(queue)
    } else {
        let target = if is_url {
            opts.query.clone()
        } else {
            format!("ytsearch1:{}", opts.query)
        };
        let out = Command::new("yt-dlp")
            .args(["-f", "bestaudio", "--dump-json", "--no-playlist", &target])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|_| "Failed to run yt-dlp (is it installed?)".to_string())?;

        if !out.status.success() {
            return Err(format!("No stream found for \"{}\"", opts.query));
        }
        let json_line = String::from_utf8_lossy(&out.stdout);
        let meta = serde_json::from_str::<YtDlpMeta>(json_line.trim())
            .map_err(|_| "Failed to parse stream metadata".to_string())?;
        let entry = meta_to_entry(meta, &opts.query)
            .ok_or_else(|| "No playable stream URL returned".to_string())?;
        Ok(vec![entry])
    }
}

fn find_offline_audio(artist: &str, title: &str) -> Option<PathBuf> {
    let lib_dir = Cache::library_dir();
    let stem = Cache::library_stem(artist, title);
    for ext in ["opus", "m4a", "mp3", "flac", "ogg"] {
        let p = lib_dir.join(format!("{stem}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn spawn_keep_audio_download(artist: String, title: String, play_url: String) {
    if find_offline_audio(&artist, &title).is_some() {
        return;
    }
    let lib_dir = Cache::library_dir();
    let _ = std::fs::create_dir_all(&lib_dir);
    let stem = Cache::library_stem(&artist, &title);
    let out_tmpl = lib_dir.join(format!("{stem}.%(ext)s"));

    tokio::spawn(async move {
        let _ = Command::new("yt-dlp")
            .args([
                "-f",
                "bestaudio",
                "-x",
                "--audio-format",
                "opus",
                "--no-playlist",
                "-q",
                "-o",
            ])
            .arg(&out_tmpl)
            .arg(&play_url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .status()
            .await;
    });
}

pub fn spawn_standalone_player(
    opts: StandaloneOptions,
) -> (
    watch::Receiver<Option<TrackInfo>>,
    watch::Receiver<Option<String>>,
    mpsc::UnboundedSender<MediaCommand>,
    JoinHandle<()>,
) {
    let (track_tx, track_rx) = watch::channel(None);
    let label = if opts.playlist {
        format!("Loading playlist \"{}\"...", opts.query)
    } else {
        format!("Searching & fetching stream for \"{}\"...", opts.query)
    };
    let (loading_tx, loading_rx) = watch::channel(Some(label));
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<MediaCommand>();

    let handle = tokio::spawn(async move {
        let queue = match resolve_queue(&opts).await {
            Ok(q) => q,
            Err(err_msg) => {
                let _ = loading_tx.send(Some(err_msg));
                return;
            }
        };

        let _ = loading_tx.send(None);
        let mut idx: usize = 0;

        loop {
            let entry = &queue[idx];
            let next_track = queue.get(idx + 1).map(QueueEntry::to_next_track_info);

            let offline_path = if opts.keep {
                find_offline_audio(&entry.artist, &entry.title)
            } else {
                None
            };
            if opts.keep && offline_path.is_none() {
                spawn_keep_audio_download(
                    entry.artist.clone(),
                    entry.title.clone(),
                    entry.play_url.clone(),
                );
            }

            let media_target = offline_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| entry.play_url.clone());

            let sock_path =
                PathBuf::from(format!("/tmp/terlyrix_mpv_{}.sock", std::process::id()));
            let _ = std::fs::remove_file(&sock_path);
            let _sock_guard = SocketCleanup(sock_path.clone());

            let ipc_arg = format!("--input-ipc-server={}", sock_path.display());
            let mut mpv = match Command::new("mpv")
                .args([
                    "--no-video",
                    "--really-quiet",
                    "--ytdl-format=bestaudio/best",
                    "--ao=pipewire,pulse,alsa",
                    "--volume=100",
                    "--mute=no",
                    &ipc_arg,
                    &media_target,
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .spawn()
            {
                Ok(c) => c,
                Err(_) => {
                    let _ = loading_tx.send(Some("Failed to start mpv (is it installed?)".into()));
                    return;
                }
            };

            let mut duration_secs = entry.duration_secs;
            let mut track_info = TrackInfo {
                title: entry.title.clone(),
                artist: entry.artist.clone(),
                album: entry.album.clone(),
                duration_secs,
                anchor_position: Duration::ZERO,
                anchor_instant: Instant::now(),
                state: PlaybackState::Playing,
                art_url: entry.art_url.clone(),
                spotify_track_id: None,
                player_name: "mpv".into(),
                next_track,
            };
            let _ = track_tx.send(Some(track_info.clone()));

            let mut stream_opt = None;
            for _ in 0..40 {
                if let Ok(s) = UnixStream::connect(&sock_path).await {
                    stream_opt = Some(s);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let Some(stream) = stream_opt else {
                let _ = mpv.kill().await;
                return;
            };

            let (reader_half, mut writer_half) = stream.into_split();
            let mut lines = BufReader::new(reader_half).lines();
            let mut poll_tick = tokio::time::interval(Duration::from_millis(200));

            let mut next_action: Option<isize> = None;

            loop {
                tokio::select! {
                    _ = mpv.wait() => {
                        if idx + 1 < queue.len() {
                            next_action = Some(1);
                        } else {
                            track_info.state = PlaybackState::Stopped;
                            let _ = track_tx.send(Some(track_info.clone()));
                        }
                        break;
                    }
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            MediaCommand::Next => {
                                if idx + 1 < queue.len() {
                                    next_action = Some(1);
                                    break;
                                }
                            }
                            MediaCommand::Previous => {
                                if idx > 0 {
                                    next_action = Some(-1);
                                    break;
                                }
                            }
                            MediaCommand::PlayPause => {
                                let _ = writer_half
                                    .write_all(b"{\"command\":[\"cycle\",\"pause\"]}\n")
                                    .await;
                            }
                            MediaCommand::SeekDelta(d) => {
                                let msg = format!("{{\"command\":[\"seek\",{d},\"relative\"]}}\n");
                                let _ = writer_half.write_all(msg.as_bytes()).await;
                            }
                            MediaCommand::VolumeDelta(v) => {
                                let msg = format!("{{\"command\":[\"add\",\"volume\",{v}]}}\n");
                                let _ = writer_half.write_all(msg.as_bytes()).await;
                            }
                        }
                    }
                    _ = poll_tick.tick() => {
                        let _ = writer_half.write_all(
                            b"{\"command\":[\"get_property\",\"time-pos\"],\"request_id\":1}\n\
                              {\"command\":[\"get_property\",\"pause\"],\"request_id\":2}\n\
                              {\"command\":[\"get_property\",\"duration\"],\"request_id\":3}\n"
                        ).await;
                    }
                    res = lines.next_line() => {
                        match res {
                            Ok(Some(line)) => {
                                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                                    match val.get("request_id").and_then(|v| v.as_u64()) {
                                        Some(1) => {
                                            if let Some(pos) = val.get("data").and_then(|v| v.as_f64()) {
                                                let pos_dur = Duration::from_secs_f64(pos.max(0.0));
                                                let est = Duration::from_secs_f64(track_info.current_position());
                                                if pos_dur.abs_diff(est) > Duration::from_millis(250)
                                                    || track_info.state != PlaybackState::Playing
                                                {
                                                    track_info.anchor_position = pos_dur;
                                                    track_info.anchor_instant = Instant::now();
                                                    let _ = track_tx.send(Some(track_info.clone()));
                                                }
                                            }
                                        }
                                        Some(2) => {
                                            if let Some(paused) = val.get("data").and_then(|v| v.as_bool()) {
                                                let next_state = if paused {
                                                    PlaybackState::Paused
                                                } else {
                                                    PlaybackState::Playing
                                                };
                                                if next_state != track_info.state {
                                                    let cur = Duration::from_secs_f64(track_info.current_position());
                                                    track_info.anchor_position = cur;
                                                    track_info.anchor_instant = Instant::now();
                                                    track_info.state = next_state;
                                                    let _ = track_tx.send(Some(track_info.clone()));
                                                }
                                            }
                                        }
                                        Some(3) => {
                                            if let Some(dur) = val.get("data").and_then(|v| v.as_f64()) {
                                                if (dur - duration_secs).abs() > 0.5 && dur > 0.0 {
                                                    duration_secs = dur;
                                                    track_info.duration_secs = dur;
                                                    let _ = track_tx.send(Some(track_info.clone()));
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Ok(None) | Err(_) => break,
                        }
                    }
                }
            }

            let _ = mpv.kill().await;
            match next_action {
                Some(1) if idx + 1 < queue.len() => idx += 1,
                Some(-1) if idx > 0 => idx -= 1,
                _ => break,
            }
        }
    });

    (track_rx, loading_rx, cmd_tx, handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_args_extracts_flags_and_joins_query() {
        assert!(parse_cli_args(&[]).is_none());

        let args = vec![
            "--keep".into(),
            "--playlist".into(),
            "lofi".into(),
            "chill".into(),
            "mix".into(),
        ];
        let opts = parse_cli_args(&args).unwrap();
        assert!(opts.keep);
        assert!(opts.playlist);
        assert_eq!(opts.query, "lofi chill mix");
    }

    #[test]
    fn parse_yt_title_and_artist_cleans_tags_and_splits_dash() {
        let (artist, title) = parse_yt_title_and_artist(
            "Chillies - Cứ Chill Thôi (Official Music Video) [MV]",
            None,
            Some("Chillies Official"),
        );
        assert_eq!(artist, "Chillies");
        assert_eq!(title, "Cứ Chill Thôi");

        let (a2, t2) = parse_yt_title_and_artist(
            "Blinding Lights (Official Audio) | Live",
            None,
            Some("The Weeknd - Topic"),
        );
        assert_eq!(a2, "The Weeknd");
        assert_eq!(t2, "Blinding Lights");
    }
}

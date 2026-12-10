use crate::cache::Cache;
use crate::canvas_fetcher::clean_song_title;
use crate::media::TrackInfo;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricAnimationMode {
    AppleSpring,
    SpicyGlow,
    CyberDecode,
    SineWave,
    CenterBloom,
    MinimalFocus,
}

impl LyricAnimationMode {
    pub fn next(self) -> Self {
        match self {
            Self::AppleSpring => Self::SpicyGlow,
            Self::SpicyGlow => Self::CyberDecode,
            Self::CyberDecode => Self::SineWave,
            Self::SineWave => Self::CenterBloom,
            Self::CenterBloom => Self::MinimalFocus,
            Self::MinimalFocus => Self::AppleSpring,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::AppleSpring => Self::MinimalFocus,
            Self::SpicyGlow => Self::AppleSpring,
            Self::CyberDecode => Self::SpicyGlow,
            Self::SineWave => Self::CyberDecode,
            Self::CenterBloom => Self::SineWave,
            Self::MinimalFocus => Self::CenterBloom,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AppleSpring => "Apple Spring",
            Self::SpicyGlow => "Spicy Glow",
            Self::CyberDecode => "Cyber Decode",
            Self::SineWave => "Sine Wave",
            Self::CenterBloom => "Center Bloom",
            Self::MinimalFocus => "Minimal Focus",
        }
    }
}

#[derive(Clone, Debug)]
struct SpringLineState {
    pos: f32,
    vel: f32,
    target: f32,
    delay_remaining: f32,
}

#[derive(Clone, Debug, Default)]
pub struct SpringCascade {
    lines: Vec<SpringLineState>,
    last_active: Option<usize>,
    focus_pos: f32,
    focus_vel: f32,
    focus_target: f32,
}

impl SpringCascade {
    const STIFFNESS: f32 = 260.0;
    const DAMPING: f32 = 18.0;

    pub fn reset(&mut self, line_count: usize, initial_pos: f32) {
        self.lines = (0..line_count)
            .map(|_| SpringLineState {
                pos: initial_pos,
                vel: 0.0,
                target: initial_pos,
                delay_remaining: 0.0,
            })
            .collect();
        self.last_active = None;
        self.focus_pos = initial_pos;
        self.focus_vel = 0.0;
        self.focus_target = initial_pos;
    }

    pub fn set_target(&mut self, active_idx: usize) {
        if self.last_active == Some(active_idx) {
            return;
        }
        self.last_active = Some(active_idx);
        let t = active_idx as f32;
        self.focus_target = t;
        for (i, line) in self.lines.iter_mut().enumerate() {
            line.target = t;
            line.delay_remaining = (i.abs_diff(active_idx) as f32) * 0.028;
        }
    }

    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.001, 0.05);

        let f_acc = -Self::STIFFNESS * (self.focus_pos - self.focus_target)
            - Self::DAMPING * self.focus_vel;
        self.focus_vel += f_acc * dt;
        self.focus_pos += self.focus_vel * dt;

        for line in &mut self.lines {
            if line.delay_remaining > 0.0 {
                line.delay_remaining = (line.delay_remaining - dt).max(0.0);
                continue;
            }
            let acc = -Self::STIFFNESS * (line.pos - line.target) - Self::DAMPING * line.vel;
            line.vel += acc * dt;
            line.pos += line.vel * dt;
        }
    }

    pub fn line_scroll(&self, idx: usize) -> f32 {
        self.lines.get(idx).map(|l| l.pos).unwrap_or(self.focus_pos)
    }

    pub fn focus_scroll(&self) -> f32 {
        self.focus_pos
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LyricWord {
    pub start_secs: f64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub words: Vec<LyricWord>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LyricsData {
    Synced(Vec<LyricLine>),
    Plain(Vec<String>),
    Instrumental,
    NotFound,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibEntry {
    track_name: Option<String>,
    artist_name: Option<String>,
    duration: Option<f64>,
    instrumental: Option<bool>,
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

fn parse_timestamp_secs(mins: &str, secs: &str, frac: Option<&str>) -> f64 {
    let m: f64 = mins.parse().unwrap_or(0.0);
    let s: f64 = secs.parse().unwrap_or(0.0);
    let f = frac
        .map(|raw| {
            let v: f64 = raw.parse().unwrap_or(0.0);
            match raw.len() {
                1 => v / 10.0,
                2 => v / 100.0,
                _ => v / 1000.0,
            }
        })
        .unwrap_or(0.0);
    m * 60.0 + s + f
}

fn parse_inline_words(raw_body: &str, line_start_secs: f64, shift_secs: f64) -> Vec<LyricWord> {
    static WORD_TS_RE: OnceLock<Regex> = OnceLock::new();
    let word_re = WORD_TS_RE
        .get_or_init(|| Regex::new(r"<(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?>").unwrap());

    if !word_re.is_match(raw_body) {
        return Vec::new();
    }

    let mut words = Vec::new();
    let mut last_end = 0usize;
    let mut current_ts = line_start_secs;

    for caps in word_re.captures_iter(raw_body) {
        let m = caps.get(0).unwrap();
        let segment = &raw_body[last_end..m.start()];
        if !segment.is_empty() {
            words.push(LyricWord {
                start_secs: current_ts,
                text: segment.to_string(),
            });
        }
        let raw_ts = parse_timestamp_secs(&caps[1], &caps[2], caps.get(3).map(|x| x.as_str()));
        current_ts = (raw_ts + shift_secs).max(0.0);
        last_end = m.end();
    }

    let tail = &raw_body[last_end..];
    if !tail.trim().is_empty() {
        words.push(LyricWord {
            start_secs: current_ts,
            text: tail.to_string(),
        });
    }

    words
}

pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    static TIME_RE: OnceLock<Regex> = OnceLock::new();
    static OFFSET_RE: OnceLock<Regex> = OnceLock::new();
    static WORD_TAG_RE: OnceLock<Regex> = OnceLock::new();

    let time_re =
        TIME_RE.get_or_init(|| Regex::new(r"\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]").unwrap());
    let offset_re = OFFSET_RE.get_or_init(|| Regex::new(r"(?i)\[offset:\s*([+-]?\d+)\s*\]").unwrap());
    let word_tag_re = WORD_TAG_RE.get_or_init(|| Regex::new(r"<[^>]*>").unwrap());

    let mut shift_secs = 0.0f64;
    for line in raw.lines() {
        if let Some(caps) = offset_re.captures(line) {
            if let Ok(ms) = caps[1].parse::<i64>() {
                // LRC [offset:+ms] shifts lyrics earlier by ms; [offset:-ms] delays them.
                shift_secs = -(ms as f64) / 1000.0;
            }
        }
    }

    let mut lines = Vec::new();

    for raw_line in raw.lines() {
        let mut timestamps = Vec::new();
        for caps in time_re.captures_iter(raw_line) {
            let ts = parse_timestamp_secs(&caps[1], &caps[2], caps.get(3).map(|m| m.as_str()));
            timestamps.push((ts + shift_secs).max(0.0));
        }

        if timestamps.is_empty() {
            continue;
        }

        let stripped = time_re.replace_all(raw_line, "");
        let trimmed_body = stripped.trim();
        let text = word_tag_re.replace_all(trimmed_body, "").trim().to_string();

        for ts in timestamps {
            let words = parse_inline_words(trimmed_body, ts, shift_secs);
            lines.push(LyricLine {
                time_secs: ts,
                text: text.clone(),
                words,
            });
        }
    }

    lines.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    lines
}

pub fn active_line_index(lines: &[LyricLine], effective_pos: f64) -> Option<usize> {
    if lines.is_empty() || effective_pos < lines[0].time_secs {
        return None;
    }
    let idx = lines.partition_point(|l| l.time_secs <= effective_pos);
    if idx == 0 {
        None
    } else {
        Some(idx - 1)
    }
}

pub fn line_progress(
    lines: &[LyricLine],
    active_idx: usize,
    effective_pos: f64,
    track_duration_secs: f64,
) -> f32 {
    let Some(line) = lines.get(active_idx) else {
        return 0.0;
    };
    if effective_pos < line.time_secs {
        return 0.0;
    }

    let next_start = lines
        .get(active_idx + 1)
        .map(|l| l.time_secs)
        .unwrap_or_else(|| track_duration_secs.max(line.time_secs + 4.0));

    if !line.words.is_empty() {
        let total_chars: usize = line.words.iter().map(|w| w.text.chars().count()).sum();
        if total_chars > 0 {
            let mut covered_chars = 0.0f64;
            for (i, w) in line.words.iter().enumerate() {
                let w_chars = w.text.chars().count() as f64;
                let w_end = line
                    .words
                    .get(i + 1)
                    .map(|nw| nw.start_secs)
                    .unwrap_or(next_start);
                if effective_pos >= w_end {
                    covered_chars += w_chars;
                } else if effective_pos > w.start_secs {
                    let dur = (w_end - w.start_secs).max(0.08);
                    let frac = ((effective_pos - w.start_secs) / dur).clamp(0.0, 1.0);
                    covered_chars += w_chars * frac;
                    break;
                } else {
                    break;
                }
            }
            return (covered_chars / (total_chars as f64)).clamp(0.0, 1.0) as f32;
        }
    }

    let next_gap = (next_start - line.time_secs).max(0.4);
    let vocal_duration = (next_gap * 0.92)
        .min(((line.text.chars().count() as f64) * 0.095).clamp(2.2, 7.5))
        .max(0.4);

    ((effective_pos - line.time_secs) / vocal_duration).clamp(0.0, 1.0) as f32
}

pub async fn fetch_lyrics(client: &Client, cache: &Cache, track: &TrackInfo) -> LyricsData {
    let key = Cache::track_key(&track.artist, &track.title);
    let lrc_path = cache.lrc_path(&key);
    let plain_path = cache.plain_lyrics_path(&key);

    if let Ok(raw) = tokio::fs::read_to_string(&lrc_path).await {
        let parsed = parse_lrc(&raw);
        if !parsed.is_empty() {
            return LyricsData::Synced(parsed);
        }
    }
    if let Ok(raw) = tokio::fs::read_to_string(&plain_path).await {
        let plain: Vec<String> = raw.lines().map(|l| l.trim().to_string()).collect();
        if !plain.is_empty() {
            return LyricsData::Plain(plain);
        }
    }

    let cl_title = clean_song_title(&track.title);
    let cl_artist = clean_artist(&track.artist);

    let mut entry = None;

    if !track.title.is_empty() && !track.artist.is_empty() {
        let dur_str = if track.duration_secs > 1.0 {
            Some(format!("{}", track.duration_secs.round() as u64))
        } else {
            None
        };
        let mut params = vec![
            ("track_name", track.title.as_str()),
            ("artist_name", track.artist.as_str()),
        ];
        if !track.album.is_empty() {
            params.push(("album_name", track.album.as_str()));
        }
        if let Some(ref d) = dur_str {
            params.push(("duration", d.as_str()));
        }
        entry = lrclib_get(client, &params).await;
    }

    if entry.is_none() {
        let q = format!("{cl_artist} {cl_title}").trim().to_string();
        if !q.is_empty() {
            entry = lrclib_search(client, &q, &cl_title, &cl_artist, track.duration_secs).await;
        }
    }

    if entry.is_none() && !cl_title.is_empty() && !cl_artist.is_empty() {
        entry = lrclib_get(
            client,
            &[
                ("track_name", cl_title.as_str()),
                ("artist_name", cl_artist.as_str()),
            ],
        )
        .await;
    }

    if entry.is_none() && !cl_title.is_empty() {
        entry = lrclib_search(client, &cl_title, &cl_title, &cl_artist, track.duration_secs).await;
    }

    if let Some(ref entry) = entry {
        if entry.instrumental.unwrap_or(false) {
            return LyricsData::Instrumental;
        }
        if let Some(ref synced) = entry.synced_lyrics {
            if !synced.trim().is_empty() {
                let parsed = parse_lrc(synced);
                if !parsed.is_empty() {
                    let _ = tokio::fs::write(&lrc_path, synced).await;
                    return LyricsData::Synced(parsed);
                }
            }
        }
    }

    // Priority 2: NetEase Cloud Music fallback for synced lyrics
    if let Some(netease_lrc) =
        fetch_netease_lyrics(client, &cl_title, &cl_artist, track.duration_secs).await
    {
        let parsed = parse_lrc(&netease_lrc);
        if !parsed.is_empty() {
            let _ = tokio::fs::write(&lrc_path, &netease_lrc).await;
            return LyricsData::Synced(parsed);
        }
    }

    if let Some(entry) = entry {
        if let Some(ref plain) = entry.plain_lyrics {
            let lines: Vec<String> = plain.lines().map(|l| l.trim().to_string()).collect();
            if !lines.is_empty() {
                let _ = tokio::fs::write(&plain_path, plain).await;
                return LyricsData::Plain(lines);
            }
        }
    }

    LyricsData::NotFound
}

async fn lrclib_get(client: &Client, params: &[(&str, &str)]) -> Option<LrclibEntry> {
    let resp = client
        .get("https://lrclib.net/api/get")
        .query(params)
        .header("User-Agent", "terlyrix/0.1.0 (https://github.com/terlyrix)")
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<LrclibEntry>().await.ok()
}

async fn lrclib_search(
    client: &Client,
    query: &str,
    expected_title: &str,
    expected_artist: &str,
    track_duration_secs: f64,
) -> Option<LrclibEntry> {
    let resp = client
        .get("https://lrclib.net/api/search")
        .query(&[("q", query)])
        .header("User-Agent", "terlyrix/0.1.0 (https://github.com/terlyrix)")
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let list = resp.json::<Vec<LrclibEntry>>().await.ok()?;
    let exp_t = expected_title.trim().to_lowercase();
    let exp_a = expected_artist.trim().to_lowercase();

    let mut best: Option<(i32, usize)> = None;
    for (idx, item) in list.iter().enumerate() {
        let has_synced = item
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let dur_diff = item
            .duration
            .map(|d| (d - track_duration_secs).abs())
            .unwrap_or(999.0);
        let t_name = item.track_name.as_deref().unwrap_or("").trim().to_lowercase();
        let a_name = item.artist_name.as_deref().unwrap_or("").trim().to_lowercase();

        let title_match = !exp_t.is_empty() && (t_name == exp_t || t_name.contains(&exp_t) || exp_t.contains(&t_name));
        let artist_match = !exp_a.is_empty() && (a_name.contains(&exp_a) || exp_a.contains(&a_name));

        if track_duration_secs > 1.0 && dur_diff > 15.0 && !(title_match && artist_match) {
            continue;
        }

        let mut score = 0i32;
        if has_synced {
            score += 100;
        }
        if track_duration_secs > 1.0 {
            if dur_diff <= 2.0 {
                score += 60;
            } else if dur_diff <= 5.0 {
                score += 35;
            } else if dur_diff > 15.0 {
                score -= 40;
            }
        }
        if title_match {
            score += 30;
        }
        if artist_match {
            score += 25;
        }

        if best.is_none_or(|(b_score, _)| score > b_score) {
            best = Some((score, idx));
        }
    }

    best.and_then(|(_, idx)| list.into_iter().nth(idx))
}

async fn fetch_netease_lyrics(
    client: &Client,
    title: &str,
    artist: &str,
    track_duration_secs: f64,
) -> Option<String> {
    let q = format!("{artist} {title}").trim().to_string();
    if q.is_empty() {
        return None;
    }

    let search_resp: serde_json::Value = client
        .get("https://music.163.com/api/search/get/web")
        .query(&[("s", q.as_str()), ("type", "1"), ("limit", "5")])
        .header("Referer", "https://music.163.com/")
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    let songs = search_resp["result"]["songs"].as_array()?;
    let exp_a = artist.trim().to_lowercase();

    let mut chosen_id: Option<u64> = None;
    for song in songs {
        let id = song["id"].as_u64()?;
        let dur_secs = song["duration"].as_f64().unwrap_or(0.0) / 1000.0;
        if track_duration_secs > 1.0 && dur_secs > 1.0 && (dur_secs - track_duration_secs).abs() > 8.0 {
            continue;
        }
        let artist_ok = exp_a.is_empty()
            || song["artists"]
                .as_array()
                .is_some_and(|arr| {
                    arr.iter().any(|a| {
                        let name = a["name"].as_str().unwrap_or("").to_lowercase();
                        name.contains(&exp_a) || exp_a.contains(&name)
                    })
                });
        if artist_ok {
            chosen_id = Some(id);
            break;
        }
        if chosen_id.is_none() {
            chosen_id = Some(id);
        }
    }

    let song_id = chosen_id?;
    let lrc_resp: serde_json::Value = client
        .get("https://music.163.com/api/song/lyric")
        .query(&[("id", song_id.to_string().as_str()), ("lv", "1")])
        .header("Referer", "https://music.163.com/")
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    let lrc = lrc_resp["lrc"]["lyric"].as_str()?.trim().to_string();
    if lrc.is_empty() {
        None
    } else {
        Some(lrc)
    }
}

fn clean_artist(artist: &str) -> String {
    static SPLIT_RE: OnceLock<Regex> = OnceLock::new();
    let re = SPLIT_RE.get_or_init(|| {
        Regex::new(r"(?i)[,;/]|\s+(?:feat\.?|ft\.?|with|x|&)\s+").unwrap()
    });
    re.split(artist.trim())
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lrc_handles_offset_and_word_tags() {
        let sample = "\
[offset:-500]
[00:12.00]Hello <00:13.00>world
[00:05.0]Intro line
";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 2);
        assert!((lines[0].time_secs - 5.5).abs() < 1e-6);
        assert!((lines[1].time_secs - 12.5).abs() < 1e-6);
        assert!((lines[1].words[1].start_secs - 13.5).abs() < 1e-6);
    }

    #[test]
    fn active_line_index_has_no_lookahead() {
        let lines = vec![
            LyricLine {
                time_secs: 10.0,
                text: "First".into(),
                words: vec![],
            },
            LyricLine {
                time_secs: 20.0,
                text: "Second".into(),
                words: vec![],
            },
        ];
        assert_eq!(active_line_index(&lines, 9.95), None);
        assert_eq!(active_line_index(&lines, 10.0), Some(0));
        assert_eq!(active_line_index(&lines, 19.99), Some(0));
        assert_eq!(active_line_index(&lines, 20.0), Some(1));
    }

    #[test]
    fn line_progress_uses_vocal_duration_and_words() {
        let lines = vec![
            LyricLine {
                time_secs: 10.0,
                text: "Hello world".into(),
                words: vec![
                    LyricWord {
                        start_secs: 10.0,
                        text: "Hello ".into(),
                    },
                    LyricWord {
                        start_secs: 12.0,
                        text: "world".into(),
                    },
                ],
            },
            LyricLine {
                time_secs: 14.0,
                text: "Short".into(), // 5 chars * 0.095 = 0.475 -> clamped to 2.2s
                words: vec![],
            },
        ];

        assert_eq!(line_progress(&lines, 0, 9.5, 180.0), 0.0);
        let p_words = line_progress(&lines, 0, 12.0, 180.0);
        assert!((p_words - (6.0 / 11.0)).abs() < 0.02);

        // 14.0 + 1.1s over 2.2s vocal_duration = 0.5 (even if track ends at 30.0s)
        let p_vocal = line_progress(&lines, 1, 15.1, 30.0);
        assert!((p_vocal - 0.5).abs() < 0.02);
    }

    #[test]
    fn spring_cascade_staggers_distant_lines_and_converges() {
        let mut cascade = SpringCascade::default();
        cascade.reset(10, 0.0);
        cascade.set_target(5);

        // Step once by 20ms: line 5 (delay 0) moves immediately, line 9 (delay 0.14s) waits
        cascade.step(0.02);
        assert!(cascade.line_scroll(5) > 0.0);
        assert_eq!(cascade.line_scroll(9), 0.0);

        for _ in 0..120 {
            cascade.step(0.016);
        }
        assert!((cascade.focus_scroll() - 5.0).abs() < 0.05);
        assert!((cascade.line_scroll(9) - 5.0).abs() < 0.05);
    }
}

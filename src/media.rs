use mpris::{PlaybackStatus, Player, PlayerFinder};
use regex::Regex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NextTrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub art_url: Option<String>,
    pub spotify_track_id: Option<String>,
}

impl NextTrackInfo {
    pub fn as_track_info(&self) -> TrackInfo {
        TrackInfo {
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            duration_secs: self.duration_secs,
            anchor_position: Duration::ZERO,
            anchor_instant: Instant::now(),
            state: PlaybackState::Paused,
            art_url: self.art_url.clone(),
            spotify_track_id: self.spotify_track_id.clone(),
            player_name: String::new(),
            next_track: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub anchor_position: Duration,
    pub anchor_instant: Instant,
    pub state: PlaybackState,
    pub art_url: Option<String>,
    pub spotify_track_id: Option<String>,
    pub player_name: String,
    pub next_track: Option<NextTrackInfo>,
}

impl TrackInfo {
    pub fn current_position(&self) -> f64 {
        let pos = match self.state {
            PlaybackState::Playing => {
                (self.anchor_position + self.anchor_instant.elapsed()).as_secs_f64()
            }
            PlaybackState::Paused | PlaybackState::Stopped => self.anchor_position.as_secs_f64(),
        };
        if self.duration_secs > 0.0 {
            pos.clamp(0.0, self.duration_secs)
        } else {
            pos.max(0.0)
        }
    }

    pub fn same_track(&self, other: &Self) -> bool {
        self.title == other.title
            && self.artist == other.artist
            && self.album == other.album
    }
}

#[derive(Clone, Debug)]
pub struct RawMprisSample {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub mpris_position: Duration,
    pub state: PlaybackState,
    pub art_url: Option<String>,
    pub spotify_track_id: Option<String>,
    pub player_name: String,
    pub next_track: Option<NextTrackInfo>,
}

#[derive(Clone, Copy, Debug)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    SeekDelta(f64),
    VolumeDelta(i32),
}

pub fn reconcile_track_state(
    prev: Option<&TrackInfo>,
    last_raw_mpris_pos: Option<Duration>,
    raw: RawMprisSample,
    now: Instant,
) -> (TrackInfo, Option<Duration>) {
    let same_track = prev.is_some_and(|p| {
        p.title == raw.title
            && p.artist == raw.artist
            && p.album == raw.album
            && p.spotify_track_id == raw.spotify_track_id
    });

    let (anchor_position, anchor_instant, next_last_raw) = match (prev, same_track) {
        (None, _) => (raw.mpris_position, now, Some(raw.mpris_position)),
        (Some(_), false) => (Duration::ZERO, now, Some(raw.mpris_position)),
        (Some(p), true) => {
            let estimated = Duration::from_secs_f64(p.current_position());
            match (p.state, raw.state) {
                (PlaybackState::Paused | PlaybackState::Stopped, PlaybackState::Playing) => {
                    let pos = if !raw.mpris_position.is_zero()
                        && Some(raw.mpris_position) != last_raw_mpris_pos
                        && raw.mpris_position.abs_diff(p.anchor_position)
                            > Duration::from_millis(800)
                    {
                        raw.mpris_position
                    } else {
                        p.anchor_position
                    };
                    (pos, now, Some(raw.mpris_position))
                }
                (PlaybackState::Playing, PlaybackState::Paused | PlaybackState::Stopped) => {
                    (estimated, now, Some(raw.mpris_position))
                }
                (PlaybackState::Playing, PlaybackState::Playing) => {
                    let bogus_zero =
                        raw.mpris_position.is_zero() && estimated > Duration::from_secs(1);
                    let raw_changed = Some(raw.mpris_position) != last_raw_mpris_pos;
                    if !bogus_zero
                        && raw_changed
                        && raw.mpris_position.abs_diff(estimated) > Duration::from_millis(800)
                    {
                        (raw.mpris_position, now, Some(raw.mpris_position))
                    } else {
                        (p.anchor_position, p.anchor_instant, Some(raw.mpris_position))
                    }
                }
                _ => {
                    let raw_changed = Some(raw.mpris_position) != last_raw_mpris_pos;
                    if raw_changed
                        && raw.mpris_position.abs_diff(p.anchor_position)
                            > Duration::from_millis(800)
                    {
                        (raw.mpris_position, now, Some(raw.mpris_position))
                    } else {
                        (p.anchor_position, p.anchor_instant, Some(raw.mpris_position))
                    }
                }
            }
        }
    };

    let track = TrackInfo {
        title: raw.title,
        artist: raw.artist,
        album: raw.album,
        duration_secs: raw.duration_secs,
        anchor_position,
        anchor_instant,
        state: raw.state,
        art_url: raw.art_url,
        spotify_track_id: raw.spotify_track_id,
        player_name: raw.player_name,
        next_track: raw.next_track,
    };

    (track, next_last_raw)
}

pub fn spawn_media_listener() -> (
    watch::Receiver<Option<TrackInfo>>,
    mpsc::UnboundedSender<MediaCommand>,
) {
    let (tx, rx) = watch::channel(None);
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    std::thread::Builder::new()
        .name("mpris-listener".into())
        .spawn(move || {
            let mut finder = PlayerFinder::new().ok();
            let mut last_published: Option<TrackInfo> = None;
            let mut last_raw_pos: Option<Duration> = None;

            loop {
                if finder.is_none() {
                    finder = PlayerFinder::new().ok();
                }

                let active_player = finder.as_ref().and_then(pick_active_player);

                while let Ok(cmd) = cmd_rx.try_recv() {
                    if let Some(ref player) = active_player {
                        match cmd {
                            MediaCommand::PlayPause => {
                                let _ = player.play_pause();
                            }
                            MediaCommand::Next => {
                                let _ = player.next();
                            }
                            MediaCommand::Previous => {
                                let _ = player.previous();
                            }
                            MediaCommand::SeekDelta(_) | MediaCommand::VolumeDelta(_) => {}
                        }
                    }
                }

                let next_track = if let Some(mut sample) = active_player.as_ref().and_then(read_raw_sample) {
                    let same_as_last = last_published.as_ref().is_some_and(|p| {
                        p.title == sample.title
                            && p.artist == sample.artist
                            && p.album == sample.album
                    });
                    if same_as_last {
                        sample.next_track = last_published.as_ref().and_then(|p| p.next_track.clone());
                    } else if let Some(ref player) = active_player {
                        sample.next_track = read_next_track(player);
                    }
                    let (reconciled, new_raw) = reconcile_track_state(
                        last_published.as_ref(),
                        last_raw_pos,
                        sample,
                        Instant::now(),
                    );
                    last_raw_pos = new_raw;
                    Some(reconciled)
                } else {
                    last_raw_pos = None;
                    None
                };

                if should_publish(&last_published, &next_track) {
                    last_published = next_track.clone();
                    let _ = tx.send(next_track);
                }

                std::thread::sleep(Duration::from_millis(200));
            }
        })
        .expect("failed to spawn mpris-listener thread");

    (rx, cmd_tx)
}

fn should_publish(prev: &Option<TrackInfo>, next: &Option<TrackInfo>) -> bool {
    match (prev, next) {
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(a), Some(b)) => {
            !a.same_track(b)
                || a.state != b.state
                || a.art_url != b.art_url
                || (a.duration_secs - b.duration_secs).abs() > 0.5
                || a.anchor_position != b.anchor_position
                || a.anchor_instant != b.anchor_instant
        }
    }
}

fn pick_active_player(finder: &PlayerFinder) -> Option<Player> {
    let players = finder.find_all().ok()?;
    let mut paused_candidate: Option<Player> = None;
    let mut stopped_candidate: Option<Player> = None;

    for player in players {
        match player.get_playback_status() {
            Ok(PlaybackStatus::Playing) => return Some(player),
            Ok(PlaybackStatus::Paused) => {
                if paused_candidate.is_none() {
                    paused_candidate = Some(player);
                }
            }
            Ok(PlaybackStatus::Stopped) => {
                if stopped_candidate.is_none() {
                    stopped_candidate = Some(player);
                }
            }
            Err(_) => {}
        }
    }

    paused_candidate.or(stopped_candidate)
}

fn read_raw_sample(player: &Player) -> Option<RawMprisSample> {
    let status = player.get_playback_status().ok()?;
    let state = match status {
        PlaybackStatus::Playing => PlaybackState::Playing,
        PlaybackStatus::Paused => PlaybackState::Paused,
        PlaybackStatus::Stopped => PlaybackState::Stopped,
    };

    let meta = player.get_metadata().ok()?;
    let title = meta.title()?.trim().to_string();
    if title.is_empty() {
        return None;
    }

    let artist = meta
        .artists()
        .and_then(|a| {
            let joined: Vec<&str> = a.into_iter().filter(|s| !s.trim().is_empty()).collect();
            if joined.is_empty() {
                None
            } else {
                Some(joined.join(", "))
            }
        })
        .unwrap_or_default();

    let album = meta.album_name().unwrap_or_default().trim().to_string();
    let duration_secs = meta.length().map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let mpris_position = player.get_position().unwrap_or(Duration::ZERO);
    let art_url = meta
        .art_url()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let track_id_raw = meta.track_id().map(|t| t.to_string()).unwrap_or_default();
    let xesam_url = meta
        .get("xesam:url")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let spotify_track_id =
        extract_spotify_id(&track_id_raw).or_else(|| extract_spotify_id(xesam_url));

    Some(RawMprisSample {
        title,
        artist,
        album,
        duration_secs,
        mpris_position,
        state,
        art_url,
        spotify_track_id,
        player_name: player.identity().to_string(),
        next_track: None,
    })
}

fn read_next_track(player: &Player) -> Option<NextTrackInfo> {
    if !player.supports_track_lists() {
        return None;
    }
    let meta = player.get_metadata().ok()?;
    let cur_id = meta.track_id()?;
    let track_list = player.checked_get_track_list().ok()??;
    let ids = track_list.ids();
    let idx = ids.iter().position(|id| id == &cur_id)?;
    let next_id = ids.get(idx + 1)?;
    let next_meta = player.get_track_metadata(next_id).ok()?;

    let title = next_meta.title()?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let artist = next_meta
        .artists()
        .and_then(|a| {
            let joined: Vec<&str> = a.into_iter().filter(|s| !s.trim().is_empty()).collect();
            if joined.is_empty() {
                None
            } else {
                Some(joined.join(", "))
            }
        })
        .unwrap_or_default();
    let album = next_meta.album_name().unwrap_or_default().trim().to_string();
    let duration_secs = next_meta.length().map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let art_url = next_meta
        .art_url()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let track_id_raw = next_meta
        .track_id()
        .map(|t| t.to_string())
        .unwrap_or_default();
    let xesam_url = next_meta
        .get("xesam:url")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let spotify_track_id =
        extract_spotify_id(&track_id_raw).or_else(|| extract_spotify_id(xesam_url));

    Some(NextTrackInfo {
        title,
        artist,
        album,
        duration_secs,
        art_url,
        spotify_track_id,
    })
}

pub fn extract_spotify_id(raw: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?:spotify:track:|track/)([a-zA-Z0-9]{22})").unwrap()
    });
    if let Some(caps) = re.captures(raw.trim()) {
        return Some(caps[1].to_string());
    }
    let trimmed = raw.trim();
    if trimmed.len() == 22 && trimmed.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Some(trimmed.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(title: &str, pos_ms: u64, state: PlaybackState) -> RawMprisSample {
        RawMprisSample {
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_secs: 180.0,
            mpris_position: Duration::from_millis(pos_ms),
            state,
            art_url: None,
            spotify_track_id: None,
            player_name: "Browser".into(),
            next_track: None,
        }
    }

    #[test]
    fn ignores_bogus_zero_position_while_playing() {
        let t0 = Instant::now() - Duration::from_secs(5);
        let prev = TrackInfo {
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_secs: 180.0,
            anchor_position: Duration::from_secs(10),
            anchor_instant: t0,
            state: PlaybackState::Playing,
            art_url: None,
            spotify_track_id: None,
            player_name: "Browser".into(),
            next_track: None,
        };

        let (next, _) = reconcile_track_state(
            Some(&prev),
            Some(Duration::ZERO),
            sample("Song", 0, PlaybackState::Playing),
            Instant::now(),
        );
        assert_eq!(next.anchor_position, Duration::from_secs(10));
        assert_eq!(next.anchor_instant, t0);
    }

    #[test]
    fn reanchors_on_genuine_seek_and_resets_on_track_change() {
        let now = Instant::now();
        let prev = TrackInfo {
            title: "Song A".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_secs: 180.0,
            anchor_position: Duration::from_secs(10),
            anchor_instant: now,
            state: PlaybackState::Playing,
            art_url: None,
            spotify_track_id: None,
            player_name: "Spotify".into(),
            next_track: None,
        };

        let (seeked, _) = reconcile_track_state(
            Some(&prev),
            Some(Duration::from_secs(10)),
            sample("Song A", 45_000, PlaybackState::Playing),
            now,
        );
        assert_eq!(seeked.anchor_position, Duration::from_secs(45));

        let (changed, _) = reconcile_track_state(
            Some(&seeked),
            Some(Duration::from_secs(45)),
            sample("Song B", 3_000, PlaybackState::Playing),
            now,
        );
        assert_eq!(changed.anchor_position, Duration::ZERO);
    }
}

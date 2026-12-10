mod cache;
mod canvas_fetcher;
mod config;
mod lyrics;
mod media;
mod player;
mod renderer;
mod ui;

use crate::cache::{Cache, SessionCleanupGuard};
use crate::canvas_fetcher::{
    build_http_client, fetch_animated_canvas, fetch_fast_art, fetch_visual, VisualSource,
};
use crate::config::{AppConfig, TransitionEffect};
use crate::lyrics::{
    active_line_index, fetch_lyrics, line_progress, LyricsData, SpringCascade,
};
use crate::media::{spawn_media_listener, MediaCommand, TrackInfo};
use crate::renderer::{spawn_decoder, RenderMode, RenderedFrame};
use crate::ui::{canvas_inner_area, render_ui, ActiveModal, AppViewState, TransitionState};
use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use image::{DynamicImage, RgbImage};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use std::io::{self, Stdout};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

struct PrefetchedState {
    key: String,
    visual: Option<VisualSource>,
    lyrics: Option<LyricsData>,
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn new() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, Hide)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen, Show);
        let _ = self.terminal.show_cursor();
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen, Show);
        prev(info);
    }));
}

#[tokio::main]
async fn main() -> io::Result<()> {
    install_panic_hook();

    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::from_fontsize((8, 16)));
    let (has_native_gfx, auto_badge) = match picker.protocol_type() {
        ProtocolType::Kitty => (true, "Auto · HD (Kitty)"),
        ProtocolType::Sixel => (true, "Auto · HD (Sixel)"),
        ProtocolType::Iterm2 => (true, "Auto · HD (iTerm2)"),
        ProtocolType::Halfblocks => (false, "Auto · Quadrant"),
    };
    let font_size = picker.font_size();
    let cell_aspect = if font_size.1 > 0 {
        (f32::from(font_size.0) / f32::from(font_size.1)).clamp(0.3, 1.0)
    } else {
        0.5
    };

    let mut guard = TerminalGuard::new()?;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let standalone_opts = player::parse_cli_args(&args);
    let is_standalone = standalone_opts.is_some();
    let keep_mode = standalone_opts.as_ref().is_some_and(|o| o.keep);

    let (cache, _ephemeral_guard) = if is_standalone && !keep_mode {
        let ep = Cache::ephemeral(std::process::id());
        let guard = SessionCleanupGuard::new(Some(ep.root().to_path_buf()));
        (ep, guard)
    } else {
        (Cache::new(), SessionCleanupGuard::new(None))
    };

    let http_client = build_http_client();
    let (mut media_rx, mut loading_rx, media_cmd_tx, mut standalone_task) =
        if let Some(opts) = standalone_opts {
            let (trx, lrx, cmd, handle) = player::spawn_standalone_player(opts);
            (trx, Some(lrx), cmd, Some(handle))
        } else {
            let (trx, cmd) = spawn_media_listener();
            (trx, None, cmd, None)
        };
    let mut loading_status: Option<String> = loading_rx
        .as_ref()
        .and_then(|rx| rx.borrow().clone());
    let mut config = AppConfig::load();

    let term_area = guard.terminal.get_frame().area();
    let mut term_cols = term_area.width;
    let mut term_rows = term_area.height;
    let initial_area = canvas_inner_area(term_area, (1000, 1000), cell_aspect, config.aspect_fit);
    let mut canvas_cols = initial_area.width;
    let mut canvas_rows = initial_area.height;

    let (frame_tx, mut frame_rx) = watch::channel(RenderedFrame::empty(canvas_cols, canvas_rows));
    let (visual_tx, mut visual_rx) = mpsc::unbounded_channel::<(u64, String, VisualSource, bool)>();
    let (lyrics_tx, mut lyrics_rx) = mpsc::unbounded_channel::<(u64, String, LyricsData)>();
    let (prefetch_tx, mut prefetch_rx) = mpsc::unbounded_channel::<PrefetchedState>();

    let mut current_gen_id: u64 = 0;
    let mut current_track: Option<TrackInfo> = None;
    let mut current_key = String::new();
    let mut current_visual = VisualSource::None;
    let mut current_lyrics = LyricsData::NotFound;
    let mut current_frame = RenderedFrame::empty(canvas_cols, canvas_rows);
    let mut hd_protocol: Option<StatefulProtocol> = None;

    let mut cascade = SpringCascade::default();
    let mut standalone_volume: i32 = 100;
    let mut toast: Option<(String, Instant)> = None;
    let mut pending_resize: Option<(u16, u16, Instant)> = None;
    let mut transition: Option<TransitionState> = None;
    let mut modal = ActiveModal::None;

    let mut prefetched: Option<PrefetchedState> = None;
    let mut prefetch_started_for: Option<String> = None;

    let mut fast_art_task: Option<JoinHandle<()>> = None;
    let mut canvas_task: Option<JoinHandle<()>> = None;
    let mut lyrics_task: Option<JoinHandle<()>> = None;
    let mut decoder_task: Option<JoinHandle<()>> = None;
    let mut prefetch_task: Option<JoinHandle<()>> = None;

    let mut ticker = tokio::time::interval(Duration::from_millis(16));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let app_start = Instant::now();
    let mut last_tick = Instant::now();
    let mut tick_count: u64 = 0;

    loop {
        ticker.tick().await;
        let dt = last_tick.elapsed().as_secs_f32().clamp(0.001, 0.1);
        last_tick = Instant::now();
        tick_count = tick_count.wrapping_add(1);

        let mut should_quit = false;
        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        should_quit = true;
                        break;
                    }

                    match modal {
                        ActiveModal::Help => match key.code {
                            KeyCode::Esc | KeyCode::Char('h') | KeyCode::Char('q') => {
                                modal = ActiveModal::None;
                            }
                            _ => {}
                        },
                        ActiveModal::Settings { mut selected } => match key.code {
                            KeyCode::Esc | KeyCode::Char('s') => {
                                config.save();
                                modal = ActiveModal::None;
                                toast = Some(("Settings saved".into(), Instant::now()));
                            }
                            KeyCode::Up | KeyCode::Char('k') => {
                                selected = selected.saturating_sub(1);
                                modal = ActiveModal::Settings { selected };
                            }
                            KeyCode::Down | KeyCode::Char('j') => {
                                selected = (selected + 1).min(9);
                                modal = ActiveModal::Settings { selected };
                            }
                            KeyCode::Left | KeyCode::Right | KeyCode::Enter => {
                                let forward = key.code != KeyCode::Left;
                                let needs_restart =
                                    apply_setting_step(&mut config, selected, forward);
                                config.save();
                                if needs_restart {
                                    let effective = config.render_mode.resolve_effective(has_native_gfx);
                                    if effective != RenderMode::HdNative {
                                        hd_protocol = None;
                                    } else {
                                        let _ = guard.terminal.clear();
                                    }
                                    let new_inner = canvas_inner_area(
                                        guard.terminal.get_frame().area(),
                                        current_frame.media_dims,
                                        cell_aspect,
                                        config.aspect_fit,
                                    );
                                    canvas_cols = new_inner.width;
                                    canvas_rows = new_inner.height;
                                    restart_decoder(
                                        current_gen_id,
                                        &current_visual,
                                        canvas_cols,
                                        canvas_rows,
                                        term_cols,
                                        term_rows,
                                        &config,
                                        has_native_gfx,
                                        cell_aspect,
                                        font_size,
                                        &frame_tx,
                                        &mut decoder_task,
                                    );
                                }
                            }
                            _ => {}
                        },
                        ActiveModal::None => match key.code {
                            KeyCode::Char('q') => {
                                should_quit = true;
                                break;
                            }
                            KeyCode::Char('h') => {
                                modal = ActiveModal::Help;
                            }
                            KeyCode::Char('s') => {
                                modal = ActiveModal::Settings { selected: 0 };
                            }
                            KeyCode::Char(' ') => {
                                let _ = media_cmd_tx.send(MediaCommand::PlayPause);
                            }
                            KeyCode::Char('n') => {
                                let _ = media_cmd_tx.send(MediaCommand::Next);
                            }
                            KeyCode::Char('p') => {
                                let _ = media_cmd_tx.send(MediaCommand::Previous);
                            }
                            KeyCode::Left => {
                                if is_standalone {
                                    let _ = media_cmd_tx.send(MediaCommand::SeekDelta(-5.0));
                                    toast = Some(("Seek -5s".into(), Instant::now()));
                                }
                            }
                            KeyCode::Right => {
                                if is_standalone {
                                    let _ = media_cmd_tx.send(MediaCommand::SeekDelta(5.0));
                                    toast = Some(("Seek +5s".into(), Instant::now()));
                                }
                            }
                            KeyCode::Up => {
                                if is_standalone {
                                    standalone_volume = (standalone_volume + 5).min(150);
                                    let _ = media_cmd_tx.send(MediaCommand::VolumeDelta(5));
                                    toast = Some((
                                        format!("Volume: {standalone_volume}%"),
                                        Instant::now(),
                                    ));
                                }
                            }
                            KeyCode::Down => {
                                if is_standalone {
                                    standalone_volume = (standalone_volume - 5).max(0);
                                    let _ = media_cmd_tx.send(MediaCommand::VolumeDelta(-5));
                                    toast = Some((
                                        format!("Volume: {standalone_volume}%"),
                                        Instant::now(),
                                    ));
                                }
                            }
                            KeyCode::Char('a') => {
                                config.show_artwork_card = !config.show_artwork_card;
                                config.save();
                                let label = if config.show_artwork_card {
                                    "On"
                                } else {
                                    "Off"
                                };
                                toast = Some((format!("Artwork Card: {label}"), Instant::now()));
                                let _ = guard.terminal.clear();
                            }
                            KeyCode::Char('m') => {
                                config.render_mode = config.render_mode.next();
                                config.save();
                                let effective = config.render_mode.resolve_effective(has_native_gfx);
                                if effective != RenderMode::HdNative {
                                    hd_protocol = None;
                                }
                                let badge = if config.render_mode == RenderMode::Auto {
                                    auto_badge
                                } else {
                                    config.render_mode.label()
                                };
                                toast = Some((format!("Mode: {badge}"), Instant::now()));
                                restart_decoder(
                                    current_gen_id,
                                    &current_visual,
                                    canvas_cols,
                                    canvas_rows,
                                    term_cols,
                                    term_rows,
                                    &config,
                                    has_native_gfx,
                                    cell_aspect,
                                    font_size,
                                    &frame_tx,
                                    &mut decoder_task,
                                );
                            }
                            KeyCode::Char('l') => {
                                config.lyric_animation = config.lyric_animation.next();
                                config.save();
                                toast = Some((
                                    format!("Lyric: {}", config.lyric_animation.label()),
                                    Instant::now(),
                                ));
                            }
                            KeyCode::Char('t') => {
                                config.transition_effect = config.transition_effect.next();
                                config.save();
                                toast = Some((
                                    format!("Transition: {}", config.transition_effect.label()),
                                    Instant::now(),
                                ));
                                let concrete = config.transition_effect.resolve_concrete(tick_count);
                                if concrete != TransitionEffect::None {
                                    transition = Some(TransitionState::new(
                                        current_frame.clone(),
                                        current_frame.mesh_palette,
                                        current_frame.aura_palette,
                                        concrete,
                                    ));
                                }
                            }
                            KeyCode::Char('b') => {
                                config.bg_mode = config.bg_mode.next();
                                config.save();
                                toast = Some((
                                    format!("Background: {}", config.bg_mode.label()),
                                    Instant::now(),
                                ));
                            }
                            KeyCode::Char('[') => {
                                config.sync_offset_ms -= 100;
                                config.save();
                                toast = Some((
                                    format!("Sync: {:+}ms", config.sync_offset_ms),
                                    Instant::now(),
                                ));
                            }
                            KeyCode::Char(']') => {
                                config.sync_offset_ms += 100;
                                config.save();
                                toast = Some((
                                    format!("Sync: {:+}ms", config.sync_offset_ms),
                                    Instant::now(),
                                ));
                            }
                            KeyCode::Char('c') => {
                                if let Some(ref track) = current_track {
                                    current_gen_id = current_gen_id.wrapping_add(1);
                                    cache.invalidate(&track.artist, &track.title);
                                    toast =
                                        Some(("Cache cleared, refetching...".into(), Instant::now()));
                                    restart_two_stage_fetches(
                                        current_gen_id,
                                        &http_client,
                                        &cache,
                                        track,
                                        &current_key,
                                        &visual_tx,
                                        &lyrics_tx,
                                        &mut fast_art_task,
                                        &mut canvas_task,
                                        &mut lyrics_task,
                                    );
                                }
                            }
                            _ => {}
                        },
                    }
                }
                Event::Resize(w, h) => {
                    term_cols = w;
                    term_rows = h;
                    let inner = canvas_inner_area(
                        ratatui::layout::Rect::new(0, 0, w, h),
                        current_frame.media_dims,
                        cell_aspect,
                        config.aspect_fit,
                    );
                    if inner.width != canvas_cols || inner.height != canvas_rows {
                        pending_resize = Some((inner.width, inner.height, Instant::now()));
                    } else {
                        pending_resize = Some((canvas_cols, canvas_rows, Instant::now()));
                    }
                }
                _ => {}
            }
        }
        if should_quit {
            break;
        }

        if let Some((new_w, new_h, when)) = pending_resize {
            if when.elapsed() >= Duration::from_millis(50) {
                pending_resize = None;
                canvas_cols = new_w;
                canvas_rows = new_h;
                if config.render_mode.resolve_effective(has_native_gfx) == RenderMode::HdNative {
                    let _ = guard.terminal.clear();
                }
                restart_decoder(
                    current_gen_id,
                    &current_visual,
                    canvas_cols,
                    canvas_rows,
                    term_cols,
                    term_rows,
                    &config,
                    has_native_gfx,
                    cell_aspect,
                    font_size,
                    &frame_tx,
                    &mut decoder_task,
                );
            }
        }

        if let Some(ref mut lrx) = loading_rx {
            if lrx.has_changed().unwrap_or(false) {
                loading_status = lrx.borrow_and_update().clone();
            }
        }

        if media_rx.has_changed().unwrap_or(false) {
            let next_track = media_rx.borrow_and_update().clone();
            let track_changed = match (&current_track, &next_track) {
                (None, None) => false,
                (Some(a), Some(b)) => !a.same_track(b),
                _ => true,
            };
            current_track = next_track;

            if track_changed {
                current_gen_id = current_gen_id.wrapping_add(1);
                if config.render_mode.resolve_effective(has_native_gfx) == RenderMode::HdNative {
                    let _ = guard.terminal.clear();
                }
                let prev_frame = current_frame.clone();
                let prev_palette = current_frame.mesh_palette;
                let prev_aura = current_frame.aura_palette;
                let concrete = config.transition_effect.resolve_concrete(tick_count);
                if concrete != TransitionEffect::None
                    && (!prev_frame.cells.is_empty() || prev_frame.raw_rgb.is_some())
                {
                    transition = Some(TransitionState::new(
                        prev_frame,
                        prev_palette,
                        prev_aura,
                        concrete,
                    ));
                }

                if let Some(h) = decoder_task.take() {
                    h.abort();
                }
                if let Some(h) = fast_art_task.take() {
                    h.abort();
                }
                if let Some(h) = canvas_task.take() {
                    h.abort();
                }
                if let Some(h) = lyrics_task.take() {
                    h.abort();
                }
                // Keep last valid frame/hd_protocol until new track's first frame arrives (zero white flash)
                if current_track.is_none() {
                    hd_protocol = None;
                    current_frame = RenderedFrame::empty(canvas_cols, canvas_rows);
                }
                current_visual = VisualSource::None;
                current_lyrics = LyricsData::NotFound;
                cascade.reset(0, 0.0);
                prefetch_started_for = None;

                if let Some(ref track) = current_track {
                    current_key = Cache::track_key(&track.artist, &track.title);
                    if let Some(pre) = prefetched.take().filter(|p| p.key == current_key) {
                        if let Some(vis) = pre.visual {
                            current_visual = vis;
                            restart_decoder(
                                current_gen_id,
                                &current_visual,
                                canvas_cols,
                                canvas_rows,
                                term_cols,
                                term_rows,
                                &config,
                                has_native_gfx,
                                cell_aspect,
                                font_size,
                                &frame_tx,
                                &mut decoder_task,
                            );
                        }
                        if let Some(lyr) = pre.lyrics {
                            if let LyricsData::Synced(ref lines) = lyr {
                                cascade.reset(lines.len(), 0.0);
                            }
                            current_lyrics = lyr;
                        }
                    } else {
                        restart_two_stage_fetches(
                            current_gen_id,
                            &http_client,
                            &cache,
                            track,
                            &current_key,
                            &visual_tx,
                            &lyrics_tx,
                            &mut fast_art_task,
                            &mut canvas_task,
                            &mut lyrics_task,
                        );
                    }
                } else {
                    current_key.clear();
                }
            }
        }

        if let Some(ref track) = current_track {
            if track.current_position() >= 10.0 {
                if let Some(ref next_meta) = track.next_track {
                    let next_key = Cache::track_key(&next_meta.artist, &next_meta.title);
                    if prefetch_started_for.as_deref() != Some(&next_key) {
                        prefetch_started_for = Some(next_key.clone());
                        if let Some(h) = prefetch_task.take() {
                            h.abort();
                        }
                        let c = http_client.clone();
                        let ch = cache.clone();
                        let nt = next_meta.as_track_info();
                        let ptx = prefetch_tx.clone();
                        prefetch_task = Some(tokio::spawn(async move {
                            let (vis, lyr) =
                                tokio::join!(fetch_visual(&c, &ch, &nt), fetch_lyrics(&c, &ch, &nt));
                            let _ = ptx.send(PrefetchedState {
                                key: next_key,
                                visual: Some(vis),
                                lyrics: Some(lyr),
                            });
                        }));
                    }
                }
            }
        }

        while let Ok(pre) = prefetch_rx.try_recv() {
            prefetched = Some(pre);
        }

        while let Ok((gen_id, key, vis, is_video_upgrade)) = visual_rx.try_recv() {
            if gen_id == current_gen_id && key == current_key {
                // Don't downgrade an already-playing video back to static art
                if !is_video_upgrade && matches!(current_visual, VisualSource::Video(_, _)) {
                    continue;
                }
                current_visual = vis;
                if keep_mode {
                    if let Some(ref tr) = current_track {
                        cache.save_track_assets_to_library(&tr.artist, &tr.title);
                    }
                }
                restart_decoder(
                    current_gen_id,
                    &current_visual,
                    canvas_cols,
                    canvas_rows,
                    term_cols,
                    term_rows,
                    &config,
                    has_native_gfx,
                    cell_aspect,
                    font_size,
                    &frame_tx,
                    &mut decoder_task,
                );
            }
        }

        while let Ok((gen_id, key, lyr)) = lyrics_rx.try_recv() {
            if gen_id == current_gen_id && key == current_key {
                if let LyricsData::Synced(ref lines) = lyr {
                    cascade.reset(lines.len(), 0.0);
                } else {
                    cascade.reset(0, 0.0);
                }
                current_lyrics = lyr;
                if keep_mode {
                    if let Some(ref tr) = current_track {
                        cache.save_track_assets_to_library(&tr.artist, &tr.title);
                    }
                }
            }
        }

        if frame_rx.has_changed().unwrap_or(false) {
            let next_frame = frame_rx.borrow_and_update().clone();
            if (next_frame.gen_id == current_gen_id || next_frame.gen_id == 0)
                && (!next_frame.cells.is_empty() || next_frame.raw_rgb.is_some())
            {
                let dims_changed = next_frame.media_dims != current_frame.media_dims;
                current_frame = next_frame;
                if let Some((w, h, ref bytes)) = current_frame.raw_rgb {
                    if let Some(img_buf) = RgbImage::from_raw(w, h, bytes.clone()) {
                        let dyn_img = DynamicImage::ImageRgb8(img_buf);
                        hd_protocol = Some(picker.new_resize_protocol(dyn_img));
                    }
                }
                if dims_changed {
                    let new_inner = canvas_inner_area(
                        guard.terminal.get_frame().area(),
                        current_frame.media_dims,
                        cell_aspect,
                        config.aspect_fit,
                    );
                    if new_inner.width != canvas_cols || new_inner.height != canvas_rows {
                        canvas_cols = new_inner.width;
                        canvas_rows = new_inner.height;
                        restart_decoder(
                            current_gen_id,
                            &current_visual,
                            canvas_cols,
                            canvas_rows,
                            term_cols,
                            term_rows,
                            &config,
                            has_native_gfx,
                            cell_aspect,
                            font_size,
                            &frame_tx,
                            &mut decoder_task,
                        );
                    }
                }
            }
        }

        if transition.as_ref().is_some_and(|tr| !tr.is_active()) {
            transition = None;
        }

        let (active_lyric_idx, active_progress, interlude_countdown) =
            match (&current_track, &current_lyrics) {
                (Some(track), LyricsData::Synced(lines)) => {
                    let effective_offset_ms = if is_standalone && config.sync_offset_ms == -150 {
                        0
                    } else {
                        config.sync_offset_ms
                    };
                    let effective_pos =
                        track.current_position() + (effective_offset_ms as f64 / 1000.0);
                    let idx = active_line_index(lines, effective_pos);
                    let prog = idx
                        .map(|i| line_progress(lines, i, effective_pos, track.duration_secs))
                        .unwrap_or(0.0);
                    let interlude = match idx {
                        None if !lines.is_empty() && lines[0].time_secs - effective_pos > 1.5 => {
                            Some((lines[0].time_secs - effective_pos) as f32)
                        }
                        Some(i) if prog >= 0.99 => {
                            let next_t = lines.get(i + 1).map(|l| l.time_secs);
                            match next_t {
                                Some(nt)
                                    if (nt - lines[i].time_secs) >= 8.0
                                        && (effective_pos - lines[i].time_secs) >= 5.5
                                        && (nt - effective_pos) >= 1.5 =>
                                {
                                    Some((nt - effective_pos) as f32)
                                }
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    (idx, prog, interlude)
                }
                _ => (None, 0.0, None),
            };

        if let Some(target_idx) = active_lyric_idx {
            cascade.set_target(target_idx);
        }
        cascade.step(dt);

        if let Some((_, when)) = toast {
            if when.elapsed() > Duration::from_millis(1500) {
                toast = None;
            }
        }

        let toast_ref = toast.as_ref().map(|(s, _)| s.as_str());
        let effective_mode = config.render_mode.resolve_effective(has_native_gfx);

        guard.terminal.draw(|f| {
            let state = AppViewState {
                track: current_track.as_ref(),
                lyrics: &current_lyrics,
                cascade: &cascade,
                frame: &current_frame,
                config: &config,
                effective_mode,
                cell_aspect,
                elapsed_secs: app_start.elapsed().as_secs_f32(),
                tick_count,
                transition: transition.as_ref(),
                active_lyric_idx,
                active_progress,
                interlude_countdown,
                loading_status: loading_status.as_deref(),
                toast: toast_ref,
                modal,
            };
            render_ui(f, &state, hd_protocol.as_mut());
        })?;
    }

    if let Some(h) = decoder_task.take() {
        h.abort();
    }
    if let Some(h) = fast_art_task.take() {
        h.abort();
    }
    if let Some(h) = canvas_task.take() {
        h.abort();
    }
    if let Some(h) = lyrics_task.take() {
        h.abort();
    }
    if let Some(h) = prefetch_task.take() {
        h.abort();
    }
    if let Some(h) = standalone_task.take() {
        h.abort();
    }

    Ok(())
}

fn apply_setting_step(cfg: &mut AppConfig, selected: usize, forward: bool) -> bool {
    match selected {
        0 => {
            cfg.show_artwork_card = !cfg.show_artwork_card;
            true
        }
        1 => {
            cfg.render_mode = if forward {
                cfg.render_mode.next()
            } else {
                cfg.render_mode.prev()
            };
            true
        }
        2 => {
            cfg.aspect_fit = cfg.aspect_fit.toggle();
            true
        }
        3 => {
            cfg.bg_mode = if forward {
                cfg.bg_mode.next()
            } else {
                cfg.bg_mode.prev()
            };
            false
        }
        4 => {
            if forward {
                cfg.bg_brightness = (cfg.bg_brightness + 3).min(60);
            } else {
                cfg.bg_brightness = cfg.bg_brightness.saturating_sub(3).max(15);
            }
            false
        }
        5 => {
            cfg.bg_speed = if forward {
                cfg.bg_speed.next()
            } else {
                cfg.bg_speed.prev()
            };
            false
        }
        6 => {
            cfg.transition_effect = if forward {
                cfg.transition_effect.next()
            } else {
                cfg.transition_effect.prev()
            };
            false
        }
        7 => {
            cfg.lyric_animation = if forward {
                cfg.lyric_animation.next()
            } else {
                cfg.lyric_animation.prev()
            };
            false
        }
        8 => {
            cfg.sync_offset_ms += if forward { 50 } else { -50 };
            false
        }
        9 => {
            cfg.accent_override = if forward {
                cfg.accent_override.next()
            } else {
                cfg.accent_override.prev()
            };
            false
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn restart_decoder(
    gen_id: u64,
    visual: &VisualSource,
    cols: u16,
    rows: u16,
    term_cols: u16,
    term_rows: u16,
    config: &AppConfig,
    has_native_gfx: bool,
    cell_aspect: f32,
    font_size: (u16, u16),
    frame_tx: &watch::Sender<RenderedFrame>,
    decoder_task: &mut Option<JoinHandle<()>>,
) {
    if let Some(h) = decoder_task.take() {
        h.abort();
    }
    let effective = config.render_mode.resolve_effective(has_native_gfx);
    *decoder_task = spawn_decoder(
        gen_id,
        visual.clone(),
        cols,
        rows,
        term_cols,
        term_rows,
        effective,
        config.aspect_fit,
        cell_aspect,
        font_size,
        frame_tx.clone(),
    );
}

#[allow(clippy::too_many_arguments)]
fn restart_two_stage_fetches(
    gen_id: u64,
    http_client: &reqwest::Client,
    cache: &Cache,
    track: &TrackInfo,
    key: &str,
    visual_tx: &mpsc::UnboundedSender<(u64, String, VisualSource, bool)>,
    lyrics_tx: &mpsc::UnboundedSender<(u64, String, LyricsData)>,
    fast_art_task: &mut Option<JoinHandle<()>>,
    canvas_task: &mut Option<JoinHandle<()>>,
    lyrics_task: &mut Option<JoinHandle<()>>,
) {
    if let Some(h) = fast_art_task.take() {
        h.abort();
    }
    if let Some(h) = canvas_task.take() {
        h.abort();
    }
    if let Some(h) = lyrics_task.take() {
        h.abort();
    }

    // Stage 1: instant local/HD cover art (<100ms) for immediate MeshPalette & visual
    let c1 = http_client.clone();
    let cache1 = cache.clone();
    let t1 = track.clone();
    let k1 = key.to_string();
    let vtx1 = visual_tx.clone();
    *fast_art_task = Some(tokio::spawn(async move {
        if let Some(vis) = fetch_fast_art(&c1, &cache1, &t1).await {
            let is_vid = matches!(vis, VisualSource::Video(_, _));
            let _ = vtx1.send((gen_id, k1, vis, is_vid));
        }
    }));

    // Stage 2: background Apple Music Motion / Spotify Canvas hot-swap
    let c2 = http_client.clone();
    let cache2 = cache.clone();
    let t2 = track.clone();
    let k2 = key.to_string();
    let vtx2 = visual_tx.clone();
    *canvas_task = Some(tokio::spawn(async move {
        if let Some(vis) = fetch_animated_canvas(&c2, &cache2, &t2).await {
            let _ = vtx2.send((gen_id, k2, vis, true));
        }
    }));

    // Lyrics fetch in parallel
    let c3 = http_client.clone();
    let cache3 = cache.clone();
    let t3 = track.clone();
    let k3 = key.to_string();
    let ltx = lyrics_tx.clone();
    *lyrics_task = Some(tokio::spawn(async move {
        let res = fetch_lyrics(&c3, &cache3, &t3).await;
        let _ = ltx.send((gen_id, k3, res));
    }));
}

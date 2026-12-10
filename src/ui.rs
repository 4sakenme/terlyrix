use crate::config::{AppConfig, AspectFit, BackgroundMode, TransitionEffect};
use crate::lyrics::{LyricAnimationMode, LyricsData, SpringCascade};
use crate::media::{PlaybackState, TrackInfo};
use crate::renderer::{compute_fit_rect, AuraPalette, MeshPalette, RenderMode, RenderedFrame};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Widget};
use ratatui::Frame;
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};
use std::f32::consts::PI;
use std::time::{Duration, Instant};

const SCRAMBLE_GLYPHS: [char; 9] = ['⣿', '⣾', '⣷', '▒', '▓', '░', '#', '%', '*'];
const CYBER_GLYPHS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const EMBER_GLYPHS: [char; 6] = ['⠁', '⠂', '⠄', '⡈', '⡐', '⡠'];
const WAVE_BAND: f32 = 0.12;

const BAYER_4X4: [[f32; 4]; 4] = [
    [0.0 / 16.0, 8.0 / 16.0, 2.0 / 16.0, 10.0 / 16.0],
    [12.0 / 16.0, 4.0 / 16.0, 14.0 / 16.0, 6.0 / 16.0],
    [3.0 / 16.0, 11.0 / 16.0, 1.0 / 16.0, 9.0 / 16.0],
    [15.0 / 16.0, 7.0 / 16.0, 13.0 / 16.0, 5.0 / 16.0],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    Help,
    Settings { selected: usize },
}

#[derive(Clone, Debug)]
pub struct TransitionState {
    pub prev_frame: RenderedFrame,
    pub prev_palette: MeshPalette,
    pub prev_aura: AuraPalette,
    pub effect: TransitionEffect,
    pub started_at: Instant,
    pub duration: Duration,
}

impl TransitionState {
    pub fn new(
        prev_frame: RenderedFrame,
        prev_palette: MeshPalette,
        prev_aura: AuraPalette,
        effect: TransitionEffect,
    ) -> Self {
        Self {
            prev_frame,
            prev_palette,
            prev_aura,
            effect,
            started_at: Instant::now(),
            duration: Duration::from_millis(650),
        }
    }

    pub fn is_active(&self) -> bool {
        self.effect != TransitionEffect::None && self.started_at.elapsed() < self.duration
    }

    pub fn raw_progress(&self) -> f32 {
        (self.started_at.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }

    pub fn eased_progress(&self) -> f32 {
        let t = self.raw_progress();
        // Ease-Out Cubic for snappy swww-style reveal
        1.0 - (1.0 - t).powi(3)
    }
}

pub struct AppViewState<'a> {
    pub track: Option<&'a TrackInfo>,
    pub lyrics: &'a LyricsData,
    pub cascade: &'a SpringCascade,
    pub frame: &'a RenderedFrame,
    pub config: &'a AppConfig,
    pub effective_mode: RenderMode,
    pub cell_aspect: f32,
    pub elapsed_secs: f32,
    pub tick_count: u64,
    pub transition: Option<&'a TransitionState>,
    pub active_lyric_idx: Option<usize>,
    pub active_progress: f32,
    pub interlude_countdown: Option<f32>,
    pub loading_status: Option<&'a str>,
    pub toast: Option<&'a str>,
    pub modal: ActiveModal,
}

#[inline]
fn cell_shows_new(
    effect: TransitionEffect,
    eased: f32,
    gx: u16,
    gy: u16,
    term_area: Rect,
    canvas_center: (f32, f32),
    cell_aspect: f32,
) -> bool {
    let cols_f = term_area.width.max(1) as f32;
    let rows_f = term_area.height.max(1) as f32;
    let u = (gx as f32) / cols_f;
    let v = (gy as f32) / rows_f;

    match effect {
        TransitionEffect::SwwwGrow => {
            let max_r = ((cols_f * cell_aspect).hypot(rows_f)) * 0.9;
            let dx = ((gx as f32) - canvas_center.0) * cell_aspect;
            let dy = (gy as f32) - canvas_center.1;
            dx.hypot(dy) <= eased * max_r
        }
        TransitionEffect::SwwwWipe => {
            let wp = u * 0.866 + v * 0.5;
            wp <= eased * 1.366
        }
        TransitionEffect::Burning => {
            let n = cell_noise(gx, gy) * 0.09;
            let wp = u * 0.72 + v * 0.28 + n;
            wp <= eased * 1.18 - 0.04
        }
        TransitionEffect::Flip3D => eased >= 0.5,
        TransitionEffect::BayerDither => {
            let threshold = BAYER_4X4[(gy as usize) & 3][(gx as usize) & 3];
            eased > threshold
        }
        TransitionEffect::AsciiWave => {
            let sweep = -WAVE_BAND + eased * (1.0 + 2.0 * WAVE_BAND);
            let wp = u * 0.75 + v * 0.25;
            wp <= sweep
        }
        TransitionEffect::Random | TransitionEffect::None => true,
    }
}

#[inline]
fn cell_noise(x: u16, y: u16) -> f32 {
    let h = (x as u32)
        .wrapping_mul(374761393)
        .wrapping_add((y as u32).wrapping_mul(668265263));
    let h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    ((h ^ (h >> 16)) & 0xff) as f32 / 255.0
}

struct CanvasWidget<'a> {
    frame: &'a RenderedFrame,
    transition: Option<&'a TransitionState>,
    term_area: Rect,
    canvas_center: (f32, f32),
    cell_aspect: f32,
    dim_factor: f32,
}

impl Widget for CanvasWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }

        let active_tr = self.transition.filter(|tr| tr.is_active());
        if let Some(tr) = active_tr {
            if tr.effect == TransitionEffect::Flip3D {
                self.render_flip_3d(area, buf, tr);
                return;
            }
        }

        for y in 0..area.height {
            for x in 0..area.width {
                let gx = area.x + x;
                let gy = area.y + y;

                let show_new = match active_tr {
                    Some(tr) => cell_shows_new(
                        tr.effect,
                        tr.eased_progress(),
                        gx,
                        gy,
                        self.term_area,
                        self.canvas_center,
                        self.cell_aspect,
                    ),
                    None => true,
                };

                let src_frame = if show_new {
                    self.frame
                } else {
                    &active_tr.unwrap().prev_frame
                };

                if x >= src_frame.cols || y >= src_frame.rows {
                    continue;
                }
                let idx = (y as usize) * (src_frame.cols as usize) + (x as usize);
                let Some(cell_data) = src_frame.cells.get(idx) else {
                    continue;
                };
                let cell = &mut buf[(gx, gy)];
                cell.set_char(cell_data.ch);
                if self.dim_factor < 0.99 {
                    let fg_rgb = scale_rgb(color_to_rgb(cell_data.fg), self.dim_factor);
                    cell.set_fg(Color::Rgb(fg_rgb.0, fg_rgb.1, fg_rgb.2));
                    if let Some(bg) = cell_data.bg {
                        let bg_rgb = scale_rgb(color_to_rgb(bg), self.dim_factor);
                        cell.set_bg(Color::Rgb(bg_rgb.0, bg_rgb.1, bg_rgb.2));
                    }
                } else {
                    cell.set_fg(cell_data.fg);
                    if let Some(bg) = cell_data.bg {
                        cell.set_bg(bg);
                    }
                }
            }
        }
    }
}

impl CanvasWidget<'_> {
    fn render_flip_3d(&self, area: Rect, buf: &mut Buffer, tr: &TransitionState) {
        let angle = tr.raw_progress() * PI;
        let cos_a = angle.cos().abs().clamp(0.06, 1.0);
        let shade = 0.35 + 0.65 * cos_a;
        let src_frame = if angle < PI * 0.5 {
            &tr.prev_frame
        } else {
            self.frame
        };
        if src_frame.cells.is_empty() || src_frame.cols == 0 || src_frame.rows == 0 {
            return;
        }

        let scaled_w = ((area.width as f32) * cos_a).round().max(1.0) as u16;
        let start_x = (area.width.saturating_sub(scaled_w)) / 2;

        for y in 0..area.height.min(src_frame.rows) {
            for lx in 0..scaled_w {
                let gx = area.x + start_x + lx;
                let gy = area.y + y;
                let src_x = (((lx as f32) / (scaled_w.max(1) as f32)) * (src_frame.cols as f32))
                    .floor() as u16;
                let idx = (y as usize) * (src_frame.cols as usize)
                    + (src_x.min(src_frame.cols - 1) as usize);
                let Some(cell_data) = src_frame.cells.get(idx) else {
                    continue;
                };
                let cell = &mut buf[(gx, gy)];
                cell.set_char(cell_data.ch);
                let fg_rgb = scale_rgb(color_to_rgb(cell_data.fg), shade * self.dim_factor);
                cell.set_fg(Color::Rgb(fg_rgb.0, fg_rgb.1, fg_rgb.2));
                if let Some(bg) = cell_data.bg {
                    let bg_rgb = scale_rgb(color_to_rgb(bg), shade * self.dim_factor);
                    cell.set_bg(Color::Rgb(bg_rgb.0, bg_rgb.1, bg_rgb.2));
                }
            }
        }
    }
}

pub fn compute_responsive_layout(
    term_area: Rect,
    media_dims: (u32, u32),
    cell_aspect: f32,
    aspect_fit: AspectFit,
) -> (Rect, Rect, Rect) {
    if term_area.width < 90 {
        let top_h = ((term_area.height * 42) / 100)
            .max(6)
            .min(term_area.height.saturating_sub(6).max(1));
        let max_inner_w = term_area.width.saturating_sub(4).max(1);
        let max_inner_h = top_h.saturating_sub(2).max(1);
        let fit = compute_fit_rect(
            Rect::new(0, 0, max_inner_w, max_inner_h),
            media_dims.0,
            media_dims.1,
            cell_aspect,
            aspect_fit,
        );
        let outer_w = (fit.width + 2).min(term_area.width);
        let outer_h = (fit.height + 2).min(top_h);
        let outer_x = term_area.x + (term_area.width.saturating_sub(outer_w)) / 2;
        let outer_y = term_area.y + (top_h.saturating_sub(outer_h)) / 2;
        let outer = Rect::new(outer_x, outer_y, outer_w, outer_h);
        let inner = Rect::new(
            outer_x + 1,
            outer_y + 1,
            outer_w.saturating_sub(2),
            outer_h.saturating_sub(2),
        );
        let right = Rect::new(
            term_area.x,
            term_area.y + top_h,
            term_area.width,
            term_area.height.saturating_sub(top_h),
        );
        (outer, inner, right)
    } else {
        let max_outer_w = (term_area.width / 2)
            .max(16)
            .min(term_area.width.saturating_sub(20).max(12));
        let max_inner_w = max_outer_w.saturating_sub(2).max(1);
        let max_inner_h = term_area.height.saturating_sub(2).max(1);
        let fit = compute_fit_rect(
            Rect::new(0, 0, max_inner_w, max_inner_h),
            media_dims.0,
            media_dims.1,
            cell_aspect,
            aspect_fit,
        );
        let outer_w = (fit.width + 2).min(term_area.width);
        let outer_h = (fit.height + 2).min(term_area.height);
        let outer_x = term_area.x + 1;
        let outer_y = term_area.y + (term_area.height.saturating_sub(outer_h)) / 2;
        let outer = Rect::new(outer_x, outer_y, outer_w, outer_h);
        let inner = Rect::new(
            outer_x + 1,
            outer_y + 1,
            outer_w.saturating_sub(2),
            outer_h.saturating_sub(2),
        );
        let right_x = (outer_x + outer_w + 1).min(term_area.x + term_area.width);
        let right_w = (term_area.x + term_area.width).saturating_sub(right_x);
        let right = Rect::new(right_x, term_area.y, right_w, term_area.height);
        (outer, inner, right)
    }
}

pub fn canvas_inner_area(
    term_area: Rect,
    media_dims: (u32, u32),
    cell_aspect: f32,
    aspect_fit: AspectFit,
) -> Rect {
    compute_responsive_layout(term_area, media_dims, cell_aspect, aspect_fit).1
}

pub fn render_ui(
    f: &mut Frame,
    state: &AppViewState<'_>,
    hd_protocol: Option<&mut StatefulProtocol>,
) {
    let area = f.area();
    let accent = state.config.accent_override.resolve(state.frame.dominant_color);
    let anim_t = state.elapsed_secs * state.config.bg_speed.multiplier();
    let scaled_palette = scale_palette(&state.frame.mesh_palette, state.config.bg_brightness);

    let (media_outer, media_inner, right_area) = compute_responsive_layout(
        area,
        state.frame.media_dims,
        state.cell_aspect,
        state.config.aspect_fit,
    );
    let canvas_center = if state.config.show_artwork_card {
        (
            (media_inner.x as f32) + (media_inner.width as f32) * 0.5,
            (media_inner.y as f32) + (media_inner.height as f32) * 0.5,
        )
    } else {
        (
            (area.x as f32) + (area.width as f32) * 0.5,
            (area.y as f32) + (area.height as f32) * 0.5,
        )
    };

    // Layer 0: 100% full-screen background (Spotify Aura / Canvas Wallpaper / Animated Mesh / Static Ambient)
    match state.config.bg_mode {
        BackgroundMode::SpotifyAura => {
            paint_spotify_aura(
                f.buffer_mut(),
                area,
                &state.frame.aura_palette,
                state.transition,
                anim_t,
                state.config.bg_brightness,
                canvas_center,
                state.cell_aspect,
            );
        }
        BackgroundMode::CanvasWallpaper => {
            if !state.frame.wallpaper_rgb.is_empty()
                && state.frame.wallpaper_cols > 0
                && state.frame.wallpaper_rows > 0
            {
                let dim = (f32::from(state.config.bg_brightness.clamp(15, 60)) / 100.0)
                    .clamp(0.15, 0.65);
                paint_canvas_wallpaper(f.buffer_mut(), area, state.frame, dim);
            } else {
                let prev_scaled = state
                    .transition
                    .map(|tr| scale_palette(&tr.prev_palette, state.config.bg_brightness));
                paint_mesh_background(
                    f.buffer_mut(),
                    area,
                    &scaled_palette,
                    state.transition,
                    prev_scaled.as_ref(),
                    false,
                    anim_t,
                    canvas_center,
                    state.cell_aspect,
                );
            }
        }
        BackgroundMode::AnimatedMesh | BackgroundMode::StaticAmbient => {
            let prev_scaled = state
                .transition
                .map(|tr| scale_palette(&tr.prev_palette, state.config.bg_brightness));
            paint_mesh_background(
                f.buffer_mut(),
                area,
                &scaled_palette,
                state.transition,
                prev_scaled.as_ref(),
                state.config.bg_mode == BackgroundMode::AnimatedMesh,
                anim_t,
                canvas_center,
                state.cell_aspect,
            );
        }
        BackgroundMode::Transparent => {}
    }

    // Layer 1: Foreground Artwork Card (if enabled) + Lyrics/UI Panel
    if state.track.is_none() {
        if let Some(loading_msg) = state.loading_status {
            render_loading_screen(f, area, loading_msg, state.tick_count, accent);
        } else {
            let centered_panel = Rect::new(
                area.x + 2,
                area.y,
                area.width.saturating_sub(4),
                area.height,
            );
            render_right_panel(f, centered_panel, area, state, &scaled_palette, anim_t, accent);
        }
    } else if state.config.show_artwork_card {
        render_left_canvas(
            f,
            media_outer,
            media_inner,
            area,
            canvas_center,
            state,
            &scaled_palette,
            hd_protocol,
        );
        render_right_panel(f, right_area, area, state, &scaled_palette, anim_t, accent);
    } else {
        let centered_panel = Rect::new(
            area.x + 2,
            area.y,
            area.width.saturating_sub(4),
            area.height,
        );
        render_right_panel(f, centered_panel, area, state, &scaled_palette, anim_t, accent);
    }

    if let Some(tr) = state.transition {
        if tr.is_active() {
            let prev_scaled = scale_palette(&tr.prev_palette, state.config.bg_brightness);
            paint_transition_overlay(
                f.buffer_mut(),
                area,
                tr,
                &prev_scaled,
                &scaled_palette,
                state.tick_count,
                canvas_center,
                state.cell_aspect,
            );
        }
    }

    if let Some(msg) = state.toast {
        render_toast(f, area, msg, accent);
    }

    match state.modal {
        ActiveModal::None => {}
        ActiveModal::Help => render_help_modal(f, area, accent),
        ActiveModal::Settings { selected } => {
            render_settings_modal(f, area, state.config, selected, accent)
        }
    }
}

fn paint_canvas_wallpaper(buf: &mut Buffer, area: Rect, frame: &RenderedFrame, dim: f32) {
    let wc = frame.wallpaper_cols as usize;
    let wr = frame.wallpaper_rows as usize;
    if wc == 0 || wr == 0 || frame.wallpaper_rgb.is_empty() {
        return;
    }
    for y in 0..area.height {
        let gy = area.y + y;
        let sy = ((y as usize) * wr / (area.height.max(1) as usize)).min(wr - 1);
        for x in 0..area.width {
            let gx = area.x + x;
            let sx = ((x as usize) * wc / (area.width.max(1) as usize)).min(wc - 1);
            let rgb = frame.wallpaper_rgb[sy * wc + sx];
            let dimmed = scale_rgb(rgb, dim);
            buf[(gx, gy)].set_bg(Color::Rgb(dimmed.0, dimmed.1, dimmed.2));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_spotify_aura(
    buf: &mut Buffer,
    area: Rect,
    aura: &AuraPalette,
    transition: Option<&TransitionState>,
    anim_t: f32,
    brightness_pct: u8,
    canvas_center: (f32, f32),
    cell_aspect: f32,
) {
    let cols_f = area.width.max(1) as f32;
    let rows_f = area.height.max(1) as f32;
    let active_tr = transition.filter(|tr| tr.is_active());

    for y in 0..area.height {
        let gy = area.y + y;
        let v = (y as f32) / rows_f;
        for x in 0..area.width {
            let gx = area.x + x;
            let u = (x as f32) / cols_f;

            let rgb = match active_tr {
                Some(tr) => {
                    if tr.effect == TransitionEffect::Flip3D {
                        let old_c = sample_spotify_aura_rgb(&tr.prev_aura, u, v, anim_t, brightness_pct);
                        let new_c = sample_spotify_aura_rgb(aura, u, v, anim_t, brightness_pct);
                        lerp_rgb(old_c, new_c, tr.eased_progress())
                    } else {
                        let show_new = cell_shows_new(
                            tr.effect,
                            tr.eased_progress(),
                            gx,
                            gy,
                            area,
                            canvas_center,
                            cell_aspect,
                        );
                        let pal = if show_new { aura } else { &tr.prev_aura };
                        sample_spotify_aura_rgb(pal, u, v, anim_t, brightness_pct)
                    }
                }
                None => sample_spotify_aura_rgb(aura, u, v, anim_t, brightness_pct),
            };
            buf[(gx, gy)].set_bg(Color::Rgb(rgb.0, rgb.1, rgb.2));
        }
    }
}

#[inline]
fn sample_spotify_aura_rgb(
    aura: &AuraPalette,
    u: f32,
    v: f32,
    t: f32,
    brightness_pct: u8,
) -> (u8, u8, u8) {
    let base_r = 10.0f32;
    let base_g = 12.0f32;
    let base_b = 16.0f32;

    let intensity = (f32::from(brightness_pct.clamp(15, 60)) / 100.0) * 0.95;

    // 3 off-center elliptical orbiting Radial Gaussian Glows
    let centers = [
        (0.24 + 0.12 * (t * 0.45).sin(), 0.28 + 0.10 * (t * 0.35).cos(), 0.38f32),
        (0.78 + 0.11 * (t * 0.38 + 2.1).cos(), 0.44 + 0.13 * (t * 0.42 + 1.1).sin(), 0.36f32),
        (0.50 + 0.14 * (t * 0.31 + 4.2).sin(), 0.80 + 0.09 * (t * 0.47 + 3.0).cos(), 0.34f32),
    ];

    let mut r = base_r;
    let mut g = base_g;
    let mut b = base_b;

    for (idx, &(cx, cy, rad)) in centers.iter().enumerate() {
        let dx = (u - cx) * 1.15;
        let dy = v - cy;
        let d2 = dx * dx + dy * dy;
        let w = (-d2 / (2.0 * rad * rad)).exp() * intensity;
        let col = aura[idx];
        r += f32::from(col.0) * w;
        g += f32::from(col.1) * w;
        b += f32::from(col.2) * w;
    }

    (
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_mesh_background(
    buf: &mut Buffer,
    area: Rect,
    palette: &MeshPalette,
    transition: Option<&TransitionState>,
    prev_palette: Option<&MeshPalette>,
    animated: bool,
    anim_t: f32,
    canvas_center: (f32, f32),
    cell_aspect: f32,
) {
    let cols_f = area.width.max(1) as f32;
    let rows_f = area.height.max(1) as f32;
    let active_tr = transition.filter(|tr| tr.is_active());

    for y in 0..area.height {
        let gy = area.y + y;
        let v_base = (y as f32) / rows_f;
        for x in 0..area.width {
            let gx = area.x + x;
            let u_base = (x as f32) / cols_f;

            let rgb = match (active_tr, prev_palette) {
                (Some(tr), Some(prev)) => {
                    if tr.effect == TransitionEffect::Flip3D {
                        let old_c = sample_mesh_rgb(prev, u_base, v_base, animated, anim_t);
                        let new_c = sample_mesh_rgb(palette, u_base, v_base, animated, anim_t);
                        lerp_rgb(old_c, new_c, tr.eased_progress())
                    } else {
                        let show_new = cell_shows_new(
                            tr.effect,
                            tr.eased_progress(),
                            gx,
                            gy,
                            area,
                            canvas_center,
                            cell_aspect,
                        );
                        let pal = if show_new { palette } else { prev };
                        sample_mesh_rgb(pal, u_base, v_base, animated, anim_t)
                    }
                }
                _ => sample_mesh_rgb(palette, u_base, v_base, animated, anim_t),
            };
            buf[(gx, gy)].set_bg(Color::Rgb(rgb.0, rgb.1, rgb.2));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_transition_overlay(
    buf: &mut Buffer,
    area: Rect,
    tr: &TransitionState,
    old_pal: &MeshPalette,
    new_pal: &MeshPalette,
    tick: u64,
    canvas_center: (f32, f32),
    cell_aspect: f32,
) {
    let cols_f = area.width.max(1) as f32;
    let rows_f = area.height.max(1) as f32;
    let eased = tr.eased_progress();

    match tr.effect {
        TransitionEffect::SwwwGrow => {
            let max_r = ((cols_f * cell_aspect).hypot(rows_f)) * 0.9;
            let target_r = eased * max_r;
            let edge = 2.2f32;
            for y in 0..area.height {
                let gy = area.y + y;
                for x in 0..area.width {
                    let gx = area.x + x;
                    let dx = ((gx as f32) - canvas_center.0) * cell_aspect;
                    let dy = (gy as f32) - canvas_center.1;
                    let d = (dx.hypot(dy) - target_r).abs();
                    if d <= edge {
                        let glow = scale_rgb((255, 255, 255), 1.0 - (d / edge) * 0.65);
                        let cell = &mut buf[(gx, gy)];
                        cell.set_char('░');
                        cell.set_fg(Color::Rgb(glow.0, glow.1, glow.2));
                    }
                }
            }
        }
        TransitionEffect::SwwwWipe => {
            let target = eased * 1.366;
            let band = 0.03f32;
            for y in 0..area.height {
                let gy = area.y + y;
                let v = (y as f32) / rows_f;
                for x in 0..area.width {
                    let gx = area.x + x;
                    let u = (x as f32) / cols_f;
                    let wp = u * 0.866 + v * 0.5;
                    if (wp - target).abs() <= band {
                        let cell = &mut buf[(gx, gy)];
                        cell.set_char('▓');
                        cell.set_fg(Color::Rgb(245, 248, 255));
                    }
                }
            }
        }
        TransitionEffect::Burning => {
            let target = eased * 1.18 - 0.04;
            let fire_band = 0.09f32;
            let drift = (tick / 2) as u16;
            for y in 0..area.height {
                let gy = area.y + y;
                let v = (y as f32) / rows_f;
                for x in 0..area.width {
                    let gx = area.x + x;
                    let u = (x as f32) / cols_f;
                    let n = cell_noise(gx, gy) * 0.09;
                    let wp = u * 0.72 + v * 0.28 + n;
                    let diff = wp - target;
                    if diff.abs() <= fire_band {
                        let norm = (diff + fire_band) / (2.0 * fire_band);
                        let fire_rgb = if norm < 0.33 {
                            (139, 30, 0)
                        } else if norm < 0.66 {
                            (255, 85, 0)
                        } else {
                            (255, 213, 79)
                        };
                        let h = ((gx as usize).wrapping_mul(31)
                            ^ (gy.wrapping_add(drift) as usize).wrapping_mul(17)
                            ^ (tick as usize))
                            % EMBER_GLYPHS.len();
                        let cell = &mut buf[(gx, gy)];
                        cell.set_char(EMBER_GLYPHS[h]);
                        cell.set_fg(Color::Rgb(fire_rgb.0, fire_rgb.1, fire_rgb.2));
                    }
                }
            }
        }
        TransitionEffect::AsciiWave => {
            let sweep = -WAVE_BAND + eased * (1.0 + 2.0 * WAVE_BAND);
            for y in 0..area.height {
                let gy = area.y + y;
                let v = (y as f32) / rows_f;
                for x in 0..area.width {
                    let gx = area.x + x;
                    let u = (x as f32) / cols_f;
                    let wp = u * 0.75 + v * 0.25;
                    if (wp - sweep).abs() <= WAVE_BAND {
                        let blend =
                            (1.0 - (wp - (sweep - WAVE_BAND)) / (2.0 * WAVE_BAND)).clamp(0.0, 1.0);
                        let old_c = sample_mesh_rgb(old_pal, u, v, false, 0.0);
                        let new_c = sample_mesh_rgb(new_pal, u, v, false, 0.0);
                        let base = lerp_rgb(old_c, new_c, blend);
                        let glow = (
                            (f32::from(base.0) * 1.3 + 48.0).min(255.0) as u8,
                            (f32::from(base.1) * 1.3 + 48.0).min(255.0) as u8,
                            (f32::from(base.2) * 1.3 + 48.0).min(255.0) as u8,
                        );
                        let h = (gx as usize)
                            .wrapping_mul(73856093)
                            ^ (gy as usize).wrapping_mul(19349663)
                            ^ (tick as usize).wrapping_mul(83492791);
                        let cell = &mut buf[(gx, gy)];
                        cell.set_char(SCRAMBLE_GLYPHS[h % SCRAMBLE_GLYPHS.len()]);
                        cell.set_fg(Color::Rgb(glow.0, glow.1, glow.2));
                    }
                }
            }
        }
        TransitionEffect::Flip3D
        | TransitionEffect::BayerDither
        | TransitionEffect::Random
        | TransitionEffect::None => {}
    }
}

#[inline]
fn scale_palette(pal: &MeshPalette, brightness_pct: u8) -> MeshPalette {
    let factor = (f32::from(brightness_pct.clamp(10, 50)) / 24.0).clamp(0.35, 2.2);
    let mut out = *pal;
    for c in &mut out {
        c.0 = (f32::from(c.0) * factor).round().min(140.0) as u8;
        c.1 = (f32::from(c.1) * factor).round().min(140.0) as u8;
        c.2 = (f32::from(c.2) * factor).round().min(140.0) as u8;
    }
    out
}

#[inline]
fn sample_mesh_rgb(
    pal: &MeshPalette,
    u_base: f32,
    v_base: f32,
    animated: bool,
    t: f32,
) -> (u8, u8, u8) {
    let (u, v) = if animated {
        let du = 0.14 * (t * 0.7 + v_base * 3.1).sin();
        let dv = 0.14 * (t * 0.55 + u_base * 2.7).cos();
        ((u_base + du).clamp(0.0, 1.0), (v_base + dv).clamp(0.0, 1.0))
    } else {
        (u_base, v_base)
    };
    let top = lerp_rgb(pal[0], pal[1], u);
    let bot = lerp_rgb(pal[2], pal[3], u);
    lerp_rgb(top, bot, v)
}

#[allow(clippy::too_many_arguments)]
fn render_loading_screen(
    f: &mut Frame,
    area: Rect,
    msg: &str,
    tick_count: u64,
    accent: Color,
) {
    let spinner = CYBER_GLYPHS[((tick_count as usize) / 3) % CYBER_GLYPHS.len()];
    let mid_y = area.y + area.height / 2;
    let box_rect = Rect::new(area.x, mid_y.saturating_sub(2), area.width, 4.min(area.height));
    let lines = vec![
        Line::from(Span::styled(
            "terlyrix",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!("{spinner} "),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(msg, Style::default().fg(Color::White)),
        ]),
    ];
    f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), box_rect);
}

fn render_left_canvas(
    f: &mut Frame,
    outer_area: Rect,
    inner_area: Rect,
    term_area: Rect,
    canvas_center: (f32, f32),
    state: &AppViewState<'_>,
    scaled_palette: &MeshPalette,
    hd_protocol: Option<&mut StatefulProtocol>,
) {
    let border_rgb = if state.config.bg_mode == BackgroundMode::Transparent {
        Color::DarkGray
    } else if state.config.bg_mode == BackgroundMode::SpotifyAura {
        let b = lerp_rgb(state.frame.aura_palette[0], (80, 84, 96), 0.70);
        Color::Rgb(b.0, b.1, b.2)
    } else {
        let b = lerp_rgb(scaled_palette[0], (160, 160, 175), 0.38);
        Color::Rgb(b.0, b.1, b.2)
    };
    let make_block = || {
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_rgb))
    };

    if state.effective_mode == RenderMode::HdNative {
        if let Some(proto) = hd_protocol {
            f.render_widget(make_block(), outer_area);
            f.render_stateful_widget(
                StatefulImage::default().resize(Resize::Fit(None)),
                inner_area,
                proto,
            );
            return;
        }
    }

    f.render_widget(make_block(), outer_area);

    let has_prev = state
        .transition
        .is_some_and(|tr| tr.is_active() && !tr.prev_frame.cells.is_empty());

    if state.frame.cells.is_empty() && !has_prev {
        let placeholder = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "♪  No Canvas",
                Style::default().fg(Color::DarkGray),
            )),
        ])
        .alignment(Alignment::Center);
        f.render_widget(placeholder, inner_area);
    } else {
        f.render_widget(
            CanvasWidget {
                frame: state.frame,
                transition: state.transition.filter(|tr| tr.is_active()),
                term_area,
                canvas_center,
                cell_aspect: state.cell_aspect,
                dim_factor: 1.0,
            },
            inner_area,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_right_panel(
    f: &mut Frame,
    area: Rect,
    term_area: Rect,
    state: &AppViewState<'_>,
    scaled_palette: &MeshPalette,
    anim_t: f32,
    accent: Color,
) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(4),
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(f, rows[1], term_area, state, scaled_palette, anim_t, accent);
    render_lyrics(f, rows[3], term_area, state, scaled_palette, anim_t, accent);
    render_footer(f, rows[5], state, accent);
}

fn render_header(
    f: &mut Frame,
    area: Rect,
    term_area: Rect,
    state: &AppViewState<'_>,
    scaled_palette: &MeshPalette,
    anim_t: f32,
    accent: Color,
) {
    let border_rgb = if state.config.bg_mode == BackgroundMode::Transparent {
        Color::DarkGray
    } else if state.config.bg_mode == BackgroundMode::SpotifyAura {
        let b = lerp_rgb(state.frame.aura_palette[1], (70, 74, 88), 0.72);
        Color::Rgb(b.0, b.1, b.2)
    } else {
        let b = lerp_rgb(scaled_palette[1], (150, 150, 165), 0.35);
        Color::Rgb(b.0, b.1, b.2)
    };
    let block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(Style::default().fg(border_rgb));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(track) = state.track else {
        let idle = Paragraph::new(vec![
            Line::from(Span::styled(
                "terlyrix",
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "Start playing music on Spotify, Apple Music, browser, or mpv...",
                Style::default().fg(Color::DarkGray),
            )),
        ])
        .alignment(Alignment::Center);
        f.render_widget(idle, inner);
        return;
    };

    let status_icon = match track.state {
        PlaybackState::Playing => "▶",
        PlaybackState::Paused => "⏸",
        PlaybackState::Stopped => "■",
    };

    let subtitle = if track.album.is_empty() {
        track.artist.clone()
    } else {
        format!("{} · {}", track.artist, track.album)
    };

    let cols_f = term_area.width.max(1) as f32;
    let rows_f = term_area.height.max(1) as f32;
    let u_mid = ((area.x + area.width / 2) as f32) / cols_f;
    let v_sub = ((area.y + 2) as f32) / rows_f;
    let bg_local = local_bg_rgb(state, scaled_palette, u_mid, v_sub, anim_t, area, 2, term_area);
    let muted_sub = if state.config.bg_mode == BackgroundMode::Transparent {
        (165, 168, 178)
    } else {
        lerp_rgb(bg_local, (220, 224, 234), 0.55)
    };

    let mut header_lines = Vec::with_capacity(3);
    if let Some((top, bot)) = render_big_title_2row(&track.title, inner.width as usize) {
        header_lines.push(Line::from(Span::styled(
            top,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )));
        header_lines.push(Line::from(Span::styled(
            bot,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )));
        header_lines.push(Line::from(Span::styled(
            format!("{status_icon} {subtitle}"),
            Style::default().fg(Color::Rgb(muted_sub.0, muted_sub.1, muted_sub.2)),
        )));
    } else {
        header_lines.push(Line::from(vec![
            Span::styled(
                format!("{status_icon} "),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                track.title.to_uppercase(),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
        header_lines.push(Line::from(Span::styled(
            subtitle,
            Style::default().fg(Color::Rgb(muted_sub.0, muted_sub.1, muted_sub.2)),
        )));
    }

    f.render_widget(Paragraph::new(header_lines).alignment(Alignment::Center), inner);
}

fn render_big_title_2row(title: &str, max_width: usize) -> Option<(String, String)> {
    let clean = title.trim();
    if clean.is_empty() || !clean.is_ascii() {
        return None;
    }
    let char_count = clean.chars().count();
    if char_count * 4 > max_width || max_width < 12 {
        return None;
    }

    let mut top = String::with_capacity(char_count * 4);
    let mut bot = String::with_capacity(char_count * 4);
    for (i, ch) in clean.chars().enumerate() {
        if i > 0 {
            top.push(' ');
            bot.push(' ');
        }
        let (t, b) = big_glyph_2row(ch);
        top.push_str(t);
        bot.push_str(b);
    }
    Some((top, bot))
}

#[inline]
fn big_glyph_2row(ch: char) -> (&'static str, &'static str) {
    match ch.to_ascii_uppercase() {
        'A' => ("▄▀▄", "█▀█"),
        'B' => ("█▀▄", "█▄▀"),
        'C' => ("█▀▀", "█▄▄"),
        'D' => ("█▀▄", "█▄▀"),
        'E' => ("█▀▀", "██▄"),
        'F' => ("█▀▀", "█▀ "),
        'G' => ("█▀▀", "█▄█"),
        'H' => ("█ █", "█▀█"),
        'I' => ("▀█▀", "▄█▄"),
        'J' => ("  █", "▀▄█"),
        'K' => ("█▄▀", "█ █"),
        'L' => ("█  ", "█▄▄"),
        'M' => ("█▄█", "█ █"),
        'N' => ("█▄ █", "█ ▀█"),
        'O' => ("█▀█", "█▄█"),
        'P' => ("█▀█", "█▀▀"),
        'Q' => ("█▀█", "▀▀█"),
        'R' => ("█▀█", "█▀▄"),
        'S' => ("█▀▀", "▄▄█"),
        'T' => ("▀█▀", " █ "),
        'U' => ("█ █", "▀▄▀"),
        'V' => ("█ █", "▀▄▀"),
        'W' => ("█ █", "█▀█"),
        'X' => ("▀▄▀", "█ █"),
        'Y' => ("█ █", " █ "),
        'Z' => ("▀▀█", "█▄▄"),
        '0' => ("█▀█", "█▄█"),
        '1' => ("▄█ ", "▄█▄"),
        '2' => ("▀▀█", "█▄▄"),
        '3' => ("▀▀█", "▄▄█"),
        '4' => ("█ █", "▀▀█"),
        '5' => ("█▀▀", "▄▄█"),
        '6' => ("█▀▀", "█▄█"),
        '7' => ("▀▀█", "  █"),
        '8' => ("█▀█", "█▄█"),
        '9' => ("█▀█", "▄▄█"),
        '-' => ("   ", "▀▀▀"),
        '.' => (" ", "▄"),
        ',' => (" ", "▄"),
        '\'' => ("▀", " "),
        '(' => ("▄▀", "▀▄"),
        ')' => ("▀▄", "▄▀"),
        '&' => ("▄▀▄", "█▄▀"),
        ' ' => ("  ", "  "),
        _ => ("▄", "▀"),
    }
}

#[inline]
fn local_bg_rgb(
    state: &AppViewState<'_>,
    scaled_palette: &MeshPalette,
    u: f32,
    v: f32,
    anim_t: f32,
    area: Rect,
    row: usize,
    term_area: Rect,
) -> (u8, u8, u8) {
    match state.config.bg_mode {
        BackgroundMode::Transparent => (16, 18, 24),
        BackgroundMode::SpotifyAura => {
            sample_spotify_aura_rgb(&state.frame.aura_palette, u, v, anim_t, state.config.bg_brightness)
        }
        BackgroundMode::CanvasWallpaper
            if !state.frame.wallpaper_rgb.is_empty()
                && state.frame.wallpaper_cols > 0
                && state.frame.wallpaper_rows > 0 =>
        {
            let wc = state.frame.wallpaper_cols as usize;
            let wr = state.frame.wallpaper_rows as usize;
            let sy = ((area.y as usize + row) * wr / (term_area.height.max(1) as usize)).min(wr - 1);
            let sx = ((area.x as usize + (area.width as usize / 2)) * wc
                / (term_area.width.max(1) as usize))
                .min(wc - 1);
            let dim = (f32::from(state.config.bg_brightness.clamp(15, 60)) / 100.0).clamp(0.15, 0.65);
            scale_rgb(state.frame.wallpaper_rgb[sy * wc + sx], dim)
        }
        _ => sample_mesh_rgb(
            scaled_palette,
            u,
            v,
            state.config.bg_mode == BackgroundMode::AnimatedMesh,
            anim_t,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_lyrics(
    f: &mut Frame,
    area: Rect,
    term_area: Rect,
    state: &AppViewState<'_>,
    scaled_palette: &MeshPalette,
    anim_t: f32,
    accent: Color,
) {
    let height = area.height as usize;
    if height == 0 {
        return;
    }

    let wrap_width = area.width.saturating_sub(4).max(12) as usize;
    let accent_rgb = color_to_rgb(accent);
    let cols_f = term_area.width.max(1) as f32;
    let rows_f = term_area.height.max(1) as f32;
    let u_mid = ((area.x + area.width / 2) as f32) / cols_f;

    match state.lyrics {
        LyricsData::Synced(lines) => {
            if lines.is_empty() {
                return;
            }
            let center_row = height / 2;
            let focus_scroll = state.cascade.focus_scroll();
            let base_scroll = focus_scroll.round() as isize;
            let mut rendered = Vec::with_capacity(height);

            for row in 0..height {
                let rel_row = (row as isize) - (center_row as isize);

                let line_idx = if rel_row == -1 || rel_row == 1 {
                    rendered.push(Line::from(""));
                    continue;
                } else if rel_row < -1 {
                    base_scroll + rel_row + 1
                } else if rel_row > 1 {
                    base_scroll + rel_row - 1
                } else {
                    base_scroll
                };

                let v_row = ((area.y as usize + row) as f32) / rows_f;
                let bg_local =
                    local_bg_rgb(state, scaled_palette, u_mid, v_row, anim_t, area, row, term_area);

                if line_idx == base_scroll && state.interlude_countdown.is_some() {
                    rendered.push(render_interlude_dots(
                        state.elapsed_secs,
                        accent_rgb,
                        bg_local,
                    ));
                    continue;
                }

                if line_idx < 0 || (line_idx as usize) >= lines.len() {
                    rendered.push(Line::from(""));
                    continue;
                }

                let idx = line_idx as usize;
                let text = lines[idx].text.as_str();
                if text.is_empty() {
                    if state.active_lyric_idx == Some(idx) {
                        rendered.push(render_interlude_dots(
                            state.elapsed_secs,
                            accent_rgb,
                            bg_local,
                        ));
                    } else {
                        rendered.push(Line::from(""));
                    }
                    continue;
                }

                let is_active = state.active_lyric_idx == Some(idx);
                if is_active {
                    rendered.push(render_active_line(
                        text,
                        state.active_progress,
                        state.config.lyric_animation,
                        accent_rgb,
                        bg_local,
                        state.elapsed_secs,
                        state.tick_count,
                    ));
                    continue;
                }

                let line_scroll = if state.config.lyric_animation == LyricAnimationMode::AppleSpring {
                    state.cascade.line_scroll(idx)
                } else {
                    focus_scroll
                };
                let distance = (idx as f32) - line_scroll;
                let edge_dist = (row as f32).min(((height - 1).saturating_sub(row)) as f32);
                let edge_fade = (edge_dist / 2.5).clamp(0.0, 1.0);

                let deep_dim = state.config.lyric_animation == LyricAnimationMode::SpicyGlow;
                let depth_brightness = if distance < 0.0 {
                    let d = (-distance).clamp(0.0, 6.0);
                    if deep_dim {
                        0.30 - (d / 6.0) * 0.12
                    } else {
                        0.40 - (d / 6.0) * 0.12
                    }
                } else if distance <= 1.5 {
                    if deep_dim { 0.52 } else { 0.65 }
                } else {
                    let d = ((distance - 1.5) / 5.0).clamp(0.0, 1.0);
                    0.35 - d * 0.20
                };

                let alpha = (depth_brightness * (0.35 + 0.65 * edge_fade)).clamp(0.14, 0.72);
                let fg_target = lerp_rgb((225, 225, 232), accent_rgb, 0.12);

                let rgb = if state.config.bg_mode == BackgroundMode::Transparent {
                    scale_rgb(fg_target, alpha)
                } else {
                    lerp_rgb(bg_local, fg_target, alpha)
                };

                rendered.push(Line::from(Span::styled(
                    truncate_or_wrap_first(text, wrap_width),
                    Style::default().fg(Color::Rgb(rgb.0, rgb.1, rgb.2)),
                )));
            }

            let para = Paragraph::new(rendered).alignment(Alignment::Center);
            f.render_widget(para, area);
        }
        LyricsData::Plain(lines) => {
            let rendered: Vec<Line> = lines
                .iter()
                .take(height)
                .map(|l| Line::from(Span::styled(l.as_str(), Style::default().fg(Color::Gray))))
                .collect();
            f.render_widget(Paragraph::new(rendered).alignment(Alignment::Center), area);
        }
        LyricsData::Instrumental => {
            let msg = Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "♪  Instrumental  ♪",
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                )),
            ])
            .alignment(Alignment::Center);
            f.render_widget(msg, area);
        }
        LyricsData::NotFound => {
            let msg = Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "No synced lyrics found",
                    Style::default().fg(Color::DarkGray),
                )),
            ])
            .alignment(Alignment::Center);
            f.render_widget(msg, area);
        }
    }
}

fn render_interlude_dots(elapsed_secs: f32, accent_rgb: (u8, u8, u8), bg_local: (u8, u8, u8)) -> Line<'static> {
    let glow = boost_vibrant_rgb(accent_rgb);
    let mut spans = Vec::with_capacity(5);
    for i in 0..3 {
        let phase = (elapsed_secs * 3.8 - (i as f32) * 0.9).sin() * 0.5 + 0.5;
        let c = lerp_rgb(lerp_rgb(bg_local, glow, 0.28), glow, phase);
        spans.push(Span::styled(
            "●",
            Style::default()
                .fg(Color::Rgb(c.0, c.1, c.2))
                .add_modifier(Modifier::BOLD),
        ));
        if i < 2 {
            spans.push(Span::raw("   "));
        }
    }
    Line::from(spans)
}

#[allow(clippy::too_many_arguments)]
fn render_active_line<'a>(
    text: &'a str,
    progress: f32,
    mode: LyricAnimationMode,
    accent_rgb: (u8, u8, u8),
    bg_local: (u8, u8, u8),
    elapsed_secs: f32,
    tick_count: u64,
) -> Line<'a> {
    let sung_rgb = lerp_rgb((255, 255, 255), accent_rgb, 0.12);
    let glow_rgb = boost_vibrant_rgb(accent_rgb);
    let unsung_rgb = lerp_rgb((136, 136, 136), accent_rgb, 0.42);

    match mode {
        LyricAnimationMode::MinimalFocus => {
            let focus_rgb = lerp_rgb(sung_rgb, glow_rgb, 0.25);
            Line::from(Span::styled(
                text,
                Style::default()
                    .fg(Color::Rgb(focus_rgb.0, focus_rgb.1, focus_rgb.2))
                    .add_modifier(Modifier::BOLD),
            ))
        }
        LyricAnimationMode::AppleSpring | LyricAnimationMode::SpicyGlow => {
            let char_count = text.chars().count();
            if char_count == 0 {
                return Line::from("");
            }
            let p = progress.clamp(0.0, 1.0);
            let cursor = p * (char_count as f32);
            let sung_end_chars = ((cursor - 2.0).floor().max(0.0) as usize).min(char_count);
            let glow_end_chars = ((cursor + 2.0).ceil().max(0.0) as usize).min(char_count);

            let pill_bg = if mode == LyricAnimationMode::SpicyGlow {
                let p_bg = lerp_rgb(bg_local, glow_rgb, 0.22);
                Some(Color::Rgb(p_bg.0, p_bg.1, p_bg.2))
            } else {
                None
            };

            let sung_byte = byte_offset_for_char(text, sung_end_chars);
            let mut spans = Vec::with_capacity(6);
            if sung_byte > 0 {
                let mut st = Style::default()
                    .fg(Color::Rgb(sung_rgb.0, sung_rgb.1, sung_rgb.2))
                    .add_modifier(Modifier::BOLD);
                if let Some(bg) = pill_bg {
                    st = st.bg(bg);
                }
                spans.push(Span::styled(&text[..sung_byte], st));
            }

            // Smooth 4.0-char gradient sweep window + active word pop (zero String allocations)
            let cursor_char = (cursor.floor() as usize).min(char_count.saturating_sub(1));
            let (word_start_b, word_end_b) = word_bounds_at_char(text, cursor_char);
            let mut prev_b = sung_byte;
            for ci in sung_end_chars..glow_end_chars {
                let next_b = byte_offset_for_char(text, ci + 1);
                if next_b > prev_b {
                    let dist = (ci as f32) - cursor; // -2.0 .. +2.0
                    let in_active_word = prev_b >= word_start_b && next_b <= word_end_b && p > 0.0;
                    let c = if in_active_word && dist <= 0.5 {
                        (255, 255, 255)
                    } else if dist <= 0.0 {
                        let t = ((dist + 2.0) / 2.0).clamp(0.0, 1.0);
                        lerp_rgb(sung_rgb, glow_rgb, t)
                    } else {
                        let t = (dist / 2.0).clamp(0.0, 1.0);
                        lerp_rgb(glow_rgb, unsung_rgb, t)
                    };
                    let mut st = Style::default()
                        .fg(Color::Rgb(c.0, c.1, c.2))
                        .add_modifier(Modifier::BOLD);
                    if let Some(bg) = pill_bg {
                        st = st.bg(bg);
                    }
                    spans.push(Span::styled(&text[prev_b..next_b], st));
                }
                prev_b = next_b;
            }

            if prev_b < text.len() {
                let mut st = Style::default()
                    .fg(Color::Rgb(unsung_rgb.0, unsung_rgb.1, unsung_rgb.2));
                if let Some(bg) = pill_bg {
                    st = st.bg(bg);
                }
                spans.push(Span::styled(&text[prev_b..], st));
            }

            Line::from(spans)
        }
        LyricAnimationMode::CyberDecode => {
            let char_count = text.chars().count();
            if char_count == 0 {
                return Line::from("");
            }
            let decoded_chars = ((progress.clamp(0.0, 1.0) * (char_count as f32)).floor() as usize)
                .min(char_count);
            let decoded_byte = byte_offset_for_char(text, decoded_chars);

            let mut spans = Vec::with_capacity(char_count - decoded_chars + 1);
            if decoded_byte > 0 {
                spans.push(Span::styled(
                    &text[..decoded_byte],
                    Style::default()
                        .fg(Color::Rgb(sung_rgb.0, sung_rgb.1, sung_rgb.2))
                        .add_modifier(Modifier::BOLD),
                ));
            }
            let dim_cyber = lerp_rgb(bg_local, glow_rgb, 0.35);
            for (offset, ch) in text[decoded_byte..].chars().enumerate() {
                if ch == ' ' {
                    spans.push(Span::raw(" "));
                } else {
                    let g_idx = ((tick_count as usize) / 2 + offset * 3) % CYBER_GLYPHS.len();
                    spans.push(Span::styled(
                        CYBER_GLYPHS[g_idx],
                        Style::default().fg(Color::Rgb(dim_cyber.0, dim_cyber.1, dim_cyber.2)),
                    ));
                }
            }
            Line::from(spans)
        }
        LyricAnimationMode::SineWave => {
            let mut spans = Vec::with_capacity(text.chars().count());
            let mut prev_b = 0usize;
            for (ci, (b, ch)) in text.char_indices().enumerate() {
                let next_b = b + ch.len_utf8();
                let wave = 0.5 + 0.5 * (elapsed_secs * 4.0 + (ci as f32) * 0.45).sin();
                let c = lerp_rgb(glow_rgb, sung_rgb, wave);
                spans.push(Span::styled(
                    &text[prev_b..next_b],
                    Style::default()
                        .fg(Color::Rgb(c.0, c.1, c.2))
                        .add_modifier(Modifier::BOLD),
                ));
                prev_b = next_b;
            }
            Line::from(spans)
        }
        LyricAnimationMode::CenterBloom => {
            let char_count = text.chars().count();
            if char_count == 0 {
                return Line::from("");
            }
            let half = (char_count as f32) * 0.5;
            let p = progress.clamp(0.0, 1.0);
            let mut spans = Vec::with_capacity(char_count);
            let mut prev_b = 0usize;
            for (ci, (b, ch)) in text.char_indices().enumerate() {
                let next_b = b + ch.len_utf8();
                let dist = ((ci as f32) - half).abs() / half.max(1.0);
                let c = if dist <= p {
                    let edge = ((p - dist) / 0.25).clamp(0.0, 1.0);
                    lerp_rgb(glow_rgb, sung_rgb, edge)
                } else {
                    unsung_rgb
                };
                let mut st = Style::default().fg(Color::Rgb(c.0, c.1, c.2));
                if dist <= p {
                    st = st.add_modifier(Modifier::BOLD);
                }
                spans.push(Span::styled(&text[prev_b..next_b], st));
                prev_b = next_b;
            }
            Line::from(spans)
        }
    }
}

fn render_footer(f: &mut Frame, area: Rect, state: &AppViewState<'_>, accent: Color) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    let (pos, dur) = match state.track {
        Some(t) => (t.current_position(), t.duration_secs.max(0.0)),
        None => (0.0, 0.0),
    };
    let ratio = if dur > 0.0 {
        (pos / dur).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let bar_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(11),
            Constraint::Percentage(78),
            Constraint::Percentage(11),
        ])
        .split(rows[0]);
    let bar_rect = bar_chunks[1];

    let label_left = format!("{}  ", format_mmss(pos));
    let label_right = format!("  {}", format_mmss(dur));
    let bar_width = bar_rect
        .width
        .saturating_sub((label_left.len() + label_right.len()) as u16)
        .max(4) as usize;
    let filled = ((ratio * (bar_width as f64)).round() as usize).min(bar_width);
    let unfilled = bar_width.saturating_sub(filled);

    let bar_line = Line::from(vec![
        Span::styled(label_left, Style::default().fg(Color::Gray)),
        Span::styled("━".repeat(filled), Style::default().fg(accent)),
        Span::styled("─".repeat(unfilled), Style::default().fg(Color::DarkGray)),
        Span::styled(label_right, Style::default().fg(Color::Gray)),
    ]);
    f.render_widget(Paragraph::new(bar_line), bar_rect);

    let guide_w = rows[2].width;
    let controls_spans = if guide_w >= 64 {
        vec![
            Span::styled("Space", Style::default().fg(accent)),
            Span::styled(" Play/Pause  •  ", Style::default().fg(Color::Gray)),
            Span::styled("n/p", Style::default().fg(accent)),
            Span::styled(" Track  •  ", Style::default().fg(Color::Gray)),
            Span::styled("h", Style::default().fg(accent)),
            Span::styled(" Help  •  ", Style::default().fg(Color::Gray)),
            Span::styled("s", Style::default().fg(accent)),
            Span::styled(" Settings  •  ", Style::default().fg(Color::Gray)),
            Span::styled("q", Style::default().fg(accent)),
            Span::styled(" Quit", Style::default().fg(Color::Gray)),
        ]
    } else if guide_w >= 46 {
        vec![
            Span::styled("Space", Style::default().fg(accent)),
            Span::styled(" Play • ", Style::default().fg(Color::Gray)),
            Span::styled("n/p", Style::default().fg(accent)),
            Span::styled(" Track • ", Style::default().fg(Color::Gray)),
            Span::styled("h", Style::default().fg(accent)),
            Span::styled(" Help • ", Style::default().fg(Color::Gray)),
            Span::styled("s", Style::default().fg(accent)),
            Span::styled(" Set • ", Style::default().fg(Color::Gray)),
            Span::styled("q", Style::default().fg(accent)),
            Span::styled(" Quit", Style::default().fg(Color::Gray)),
        ]
    } else if guide_w >= 30 {
        vec![
            Span::styled("␣", Style::default().fg(accent)),
            Span::styled(" Play • ", Style::default().fg(Color::Gray)),
            Span::styled("n/p", Style::default().fg(accent)),
            Span::styled(" • ", Style::default().fg(Color::Gray)),
            Span::styled("h", Style::default().fg(accent)),
            Span::styled(" Help • ", Style::default().fg(Color::Gray)),
            Span::styled("s", Style::default().fg(accent)),
            Span::styled(" Set • ", Style::default().fg(accent)),
            Span::styled("q", Style::default().fg(accent)),
        ]
    } else {
        vec![
            Span::styled("h", Style::default().fg(accent)),
            Span::styled(" Help • ", Style::default().fg(Color::Gray)),
            Span::styled("s", Style::default().fg(accent)),
            Span::styled(" Set • ", Style::default().fg(Color::Gray)),
            Span::styled("q", Style::default().fg(accent)),
        ]
    };

    let controls = Paragraph::new(Line::from(controls_spans)).alignment(Alignment::Center);
    f.render_widget(controls, rows[2]);
}

fn render_toast(f: &mut Frame, area: Rect, msg: &str, accent: Color) {
    let w = (msg.chars().count() as u16 + 4).min(area.width.saturating_sub(2));
    if w < 6 || area.height < 4 {
        return;
    }
    let rect = Rect::new(
        area.x + area.width.saturating_sub(w + 2),
        area.y,
        w,
        3,
    );
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(Color::Rgb(20, 22, 28)));
    let p = Paragraph::new(Line::from(Span::styled(
        msg,
        Style::default().fg(Color::White),
    )))
    .alignment(Alignment::Center)
    .block(block);
    f.render_widget(p, rect);
}

fn render_help_modal(f: &mut Frame, area: Rect, accent: Color) {
    let modal = centered_rect(66, 21, area);
    f.render_widget(Clear, modal);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(Color::Rgb(16, 18, 24)))
        .title(Span::styled(
            " Help · Keyboard Shortcuts ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));

    let row = |k: &'static str, desc: &'static str| {
        Line::from(vec![
            Span::styled(
                format!("  {k:<12}"),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(desc, Style::default().fg(Color::White)),
        ])
    };
    let cat = |name: &'static str| {
        Line::from(Span::styled(
            format!(" {name}"),
            Style::default().fg(Color::Gray).add_modifier(Modifier::BOLD),
        ))
    };

    let lines = vec![
        cat("Playback"),
        row("Space", "Play / Pause"),
        row("n / p", "Next / Previous track (MPRIS / Playlist)"),
        row("← / →", "Seek -5s / +5s (Standalone mpv)"),
        row("↑ / ↓", "Volume +5% / -5% (Standalone mpv)"),
        Line::from(""),
        cat("Visuals"),
        row("a", "Toggle Artwork Card (On / Off)"),
        row("m", "Cycle Canvas mode (Auto / HD / Quadrant / Braille / Half / ASCII)"),
        row("b", "Cycle Background (Aura / Mesh / Wallpaper / Ambient / Clear)"),
        row("l", "Cycle Lyric animation (6 Kinetic Typography presets)"),
        row("t", "Cycle & preview Transition Effect (swww / 3D / Burning)"),
        Line::from(""),
        cat("Sync & System"),
        row("[ / ]", "Adjust Lyric Sync Offset (±100ms)"),
        row("c", "Clear cache for current track & refetch"),
        row("s", "Open Settings modal"),
        row("h / Esc", "Close this Help modal"),
        row("q", "Quit terlyrix"),
    ];

    f.render_widget(Paragraph::new(lines).block(block), modal);
}

fn render_settings_modal(
    f: &mut Frame,
    area: Rect,
    cfg: &AppConfig,
    selected: usize,
    accent: Color,
) {
    let modal = centered_rect(64, 16, area);
    f.render_widget(Clear, modal);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(Color::Rgb(16, 18, 24)))
        .title(Span::styled(
            " Settings (Auto-saved) ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));

    let items: [(&str, String); 10] = [
        (
            "Show Artwork Card",
            if cfg.show_artwork_card { "On" } else { "Off" }.to_string(),
        ),
        ("Canvas Render Mode", cfg.render_mode.label().to_string()),
        ("Canvas Aspect Fit", cfg.aspect_fit.label().to_string()),
        ("Background Style", cfg.bg_mode.label().to_string()),
        ("Background Brightness", format!("{}%", cfg.bg_brightness)),
        ("Background Speed", cfg.bg_speed.label().to_string()),
        ("Transition Effect", cfg.transition_effect.label().to_string()),
        ("Lyric Animation", cfg.lyric_animation.label().to_string()),
        ("Lyric Sync Offset", format!("{:+}ms", cfg.sync_offset_ms)),
        ("Accent Color Override", cfg.accent_override.label().to_string()),
    ];

    let mut lines = Vec::with_capacity(13);
    lines.push(Line::from(""));
    for (idx, (label, val)) in items.iter().enumerate() {
        let is_sel = idx == selected;
        let prefix = if is_sel { " ▸ " } else { "   " };
        let label_style = if is_sel {
            Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let val_style = if is_sel {
            Style::default().fg(accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(accent)),
            Span::styled(format!("{label:<24}"), label_style),
            Span::styled(format!("◀ {val} ▶"), val_style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(
        Line::from(Span::styled(
            "↑/↓ Select  •  ←/→ Change  •  Esc/s Save & Close",
            Style::default().fg(Color::DarkGray),
        ))
        .alignment(Alignment::Center),
    );

    f.render_widget(Paragraph::new(lines).block(block), modal);
}

fn centered_rect(max_w: u16, max_h: u16, area: Rect) -> Rect {
    let w = max_w.min(area.width.saturating_sub(2)).max(10);
    let h = max_h.min(area.height.saturating_sub(2)).max(6);
    Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    )
}

#[inline]
fn word_bounds_at_char(s: &str, char_idx: usize) -> (usize, usize) {
    let target_b = byte_offset_for_char(s, char_idx);
    let start = s[..target_b]
        .rfind(char::is_whitespace)
        .map(|i| i + s[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1))
        .unwrap_or(0);
    let end = s[target_b..]
        .find(char::is_whitespace)
        .map(|i| target_b + i)
        .unwrap_or(s.len());
    (start, end)
}

#[inline]
fn byte_offset_for_char(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

#[inline]
fn color_to_rgb(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (0x38, 0xbd, 0xf8),
    }
}

#[inline]
fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    (
        (f32::from(a.0) * inv + f32::from(b.0) * t).round() as u8,
        (f32::from(a.1) * inv + f32::from(b.1) * t).round() as u8,
        (f32::from(a.2) * inv + f32::from(b.2) * t).round() as u8,
    )
}

#[inline]
fn scale_rgb(c: (u8, u8, u8), factor: f32) -> (u8, u8, u8) {
    let f = factor.clamp(0.0, 1.0);
    (
        (f32::from(c.0) * f).round() as u8,
        (f32::from(c.1) * f).round() as u8,
        (f32::from(c.2) * f).round() as u8,
    )
}

#[inline]
fn boost_vibrant_rgb(c: (u8, u8, u8)) -> (u8, u8, u8) {
    let max = c.0.max(c.1).max(c.2).max(1);
    let scale = 255.0 / f32::from(max);
    (
        (f32::from(c.0) * scale).min(255.0) as u8,
        (f32::from(c.1) * scale).min(255.0) as u8,
        (f32::from(c.2) * scale).min(255.0) as u8,
    )
}

fn truncate_or_wrap_first(s: &str, max_chars: usize) -> &str {
    if s.chars().count() <= max_chars {
        return s;
    }
    let mut last_space = None;
    for (ci, (b, ch)) in s.char_indices().enumerate() {
        if ci >= max_chars {
            return &s[..last_space.unwrap_or(b)];
        }
        if ch.is_whitespace() {
            last_space = Some(b);
        }
    }
    s
}

fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_responsive_layout_hugs_media_tightly() {
        let term = Rect::new(0, 0, 140, 40);
        let (outer, inner, right) =
            compute_responsive_layout(term, (1000, 1000), 0.5, AspectFit::Fit);
        assert_eq!(outer.width, inner.width + 2);
        assert_eq!(outer.height, inner.height + 2);
        assert!(right.x >= outer.x + outer.width);
        assert!(right.width >= 60);

        let narrow = Rect::new(0, 0, 80, 40);
        let (v_outer, v_inner, v_right) =
            compute_responsive_layout(narrow, (900, 1600), 0.5, AspectFit::Fit);
        assert_eq!(v_outer.width, v_inner.width + 2);
        assert!(v_right.y >= v_outer.y + v_outer.height);
    }
}

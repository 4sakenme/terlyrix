use crate::canvas_fetcher::VisualSource;
use crate::config::AspectFit;
use ratatui::layout::Rect;
use ratatui::style::Color;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const ASCII_RAMP: &[u8] = b"@%#*+=-:. ";
const DEFAULT_ACCENT: (u8, u8, u8) = (0x38, 0xbd, 0xf8);

pub type MeshPalette = [(u8, u8, u8); 4];
pub type AuraPalette = [(u8, u8, u8); 3];

pub const DEFAULT_MESH_PALETTE: MeshPalette = [
    (22, 38, 64),
    (36, 26, 62),
    (18, 44, 54),
    (30, 22, 48),
];

pub const DEFAULT_AURA_PALETTE: AuraPalette = [
    (56, 189, 248),
    (168, 85, 247),
    (34, 211, 238),
];

const QUADRANT_CHARS: [char; 16] = [
    ' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛',
    '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
];

const BRAILLE_BITS: [[u8; 4]; 2] = [
    [0x01, 0x02, 0x04, 0x40],
    [0x08, 0x10, 0x20, 0x80],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderMode {
    Auto,
    HdNative,
    Quadrant,
    Braille,
    HalfBlock,
    Ascii,
}

impl RenderMode {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::HdNative,
            Self::HdNative => Self::Quadrant,
            Self::Quadrant => Self::Braille,
            Self::Braille => Self::HalfBlock,
            Self::HalfBlock => Self::Ascii,
            Self::Ascii => Self::Auto,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Ascii,
            Self::HdNative => Self::Auto,
            Self::Quadrant => Self::HdNative,
            Self::Braille => Self::Quadrant,
            Self::HalfBlock => Self::Braille,
            Self::Ascii => Self::HalfBlock,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::HdNative => "HD (Native)",
            Self::Quadrant => "Quadrant",
            Self::Braille => "Braille",
            Self::HalfBlock => "Half-Block",
            Self::Ascii => "ASCII",
        }
    }

    pub fn resolve_effective(self, has_native_gfx: bool) -> Self {
        match self {
            Self::Auto => {
                if has_native_gfx {
                    Self::HdNative
                } else {
                    Self::Quadrant
                }
            }
            other => other,
        }
    }

    pub fn subpixel_dims(self) -> (u16, u16) {
        match self {
            Self::Auto | Self::HdNative => (1, 1),
            Self::Quadrant => (2, 2),
            Self::Braille => (2, 4),
            Self::HalfBlock => (1, 2),
            Self::Ascii => (1, 1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderedCell {
    pub ch: char,
    pub fg: Color,
    pub bg: Option<Color>,
}

#[derive(Clone, Debug)]
pub struct RenderedFrame {
    pub gen_id: u64,
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<RenderedCell>,
    pub raw_rgb: Option<(u32, u32, Vec<u8>)>,
    pub media_dims: (u32, u32),
    pub dominant_color: Color,
    pub mesh_palette: MeshPalette,
    pub aura_palette: AuraPalette,
    pub wallpaper_cols: u16,
    pub wallpaper_rows: u16,
    pub wallpaper_rgb: Vec<(u8, u8, u8)>,
}

impl RenderedFrame {
    pub fn empty(cols: u16, rows: u16) -> Self {
        Self {
            gen_id: 0,
            cols,
            rows,
            cells: Vec::new(),
            raw_rgb: None,
            media_dims: (1000, 1000),
            dominant_color: Color::Rgb(DEFAULT_ACCENT.0, DEFAULT_ACCENT.1, DEFAULT_ACCENT.2),
            mesh_palette: DEFAULT_MESH_PALETTE,
            aura_palette: DEFAULT_AURA_PALETTE,
            wallpaper_cols: 0,
            wallpaper_rows: 0,
            wallpaper_rgb: Vec::new(),
        }
    }
}

pub fn sample_center_crop_wallpaper(
    rgb: &[u8],
    px_w: usize,
    px_h: usize,
    term_cols: u16,
    term_rows: u16,
    cell_aspect: f32,
) -> Vec<(u8, u8, u8)> {
    let tc = term_cols as usize;
    let tr = term_rows as usize;
    if tc == 0 || tr == 0 || px_w == 0 || px_h == 0 || rgb.len() < px_w * px_h * 3 {
        return Vec::new();
    }

    let ca = cell_aspect.clamp(0.25, 1.5);
    let term_aspect = ((tc as f32) * ca) / (tr as f32);
    let src_aspect = (px_w as f32) / (px_h as f32);

    let (crop_u0, crop_u1, crop_v0, crop_v1) = if src_aspect > term_aspect {
        let keep_u = (term_aspect / src_aspect).clamp(0.05, 1.0);
        let pad = (1.0 - keep_u) * 0.5;
        (pad, 1.0 - pad, 0.0, 1.0)
    } else {
        let keep_v = (src_aspect / term_aspect).clamp(0.05, 1.0);
        let pad = (1.0 - keep_v) * 0.5;
        (0.0, 1.0, pad, 1.0 - pad)
    };

    let mut out = Vec::with_capacity(tc * tr);
    for y in 0..tr {
        let v = crop_v0 + ((y as f32 + 0.5) / (tr as f32)) * (crop_v1 - crop_v0);
        let sy = ((v * (px_h as f32)).floor() as usize).min(px_h - 1);
        for x in 0..tc {
            let u = crop_u0 + ((x as f32 + 0.5) / (tc as f32)) * (crop_u1 - crop_u0);
            let sx = ((u * (px_w as f32)).floor() as usize).min(px_w - 1);
            let off = (sy * px_w + sx) * 3;
            out.push((rgb[off], rgb[off + 1], rgb[off + 2]));
        }
    }
    out
}

pub fn compute_fit_rect(
    area: Rect,
    media_w: u32,
    media_h: u32,
    cell_aspect: f32,
    fit: AspectFit,
) -> Rect {
    if fit == AspectFit::Fill || area.width == 0 || area.height == 0 || media_w == 0 || media_h == 0 {
        return area;
    }

    let ca = cell_aspect.clamp(0.25, 1.5);
    let media_aspect = (media_w as f32) / (media_h as f32);
    let box_px_w = (area.width as f32) * ca;
    let box_px_h = area.height as f32;

    let (target_w, target_h) = if (box_px_w / box_px_h) > media_aspect {
        let h = area.height;
        let w = ((box_px_h * media_aspect) / ca)
            .round()
            .clamp(1.0, area.width as f32) as u16;
        (w, h)
    } else {
        let w = area.width;
        let h = (box_px_w / media_aspect)
            .round()
            .clamp(1.0, area.height as f32) as u16;
        (w, h)
    };

    let x = area.x + (area.width.saturating_sub(target_w)) / 2;
    let y = area.y + (area.height.saturating_sub(target_h)) / 2;
    Rect::new(x, y, target_w, target_h)
}

async fn probe_media_dimensions(path: &Path, source_hint: &str) -> (u32, u32) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=s=x:p=0",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .output()
        .await;

    if let Ok(output) = out {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some((w_str, h_str)) = text.trim().split_once('x') {
                if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                    if w > 0 && h > 0 {
                        return (w, h);
                    }
                }
            }
        }
    }

    if source_hint == "spotify" {
        (900, 1600)
    } else {
        (1000, 1000)
    }
}

pub fn spawn_decoder(
    gen_id: u64,
    source: VisualSource,
    cols: u16,
    rows: u16,
    term_cols: u16,
    term_rows: u16,
    mode: RenderMode,
    aspect_fit: AspectFit,
    cell_aspect: f32,
    font_size: (u16, u16),
    tx: watch::Sender<RenderedFrame>,
) -> Option<JoinHandle<()>> {
    if cols == 0 || rows == 0 {
        let _ = tx.send(RenderedFrame::empty(cols, rows));
        return None;
    }

    let (path, is_video, source_hint): (PathBuf, bool, &'static str) = match source {
        VisualSource::Video(p, hint) => (p, true, hint),
        VisualSource::Image(p) => (p, false, "cover"),
        VisualSource::None => {
            let _ = tx.send(RenderedFrame::empty(cols, rows));
            return None;
        }
    };

    Some(tokio::spawn(async move {
        let media_dims = probe_media_dimensions(&path, source_hint).await;
        let fit_rect = compute_fit_rect(
            Rect::new(0, 0, cols, rows),
            media_dims.0,
            media_dims.1,
            cell_aspect,
            aspect_fit,
        );

        let (px_w, px_h, out_cols, out_rows) = if mode == RenderMode::HdNative {
            let fw = font_size.0.max(6) as f32;
            let fh = font_size.1.max(12) as f32;
            let max_px_w = (fit_rect.width as f32) * fw;
            let max_px_h = (fit_rect.height as f32) * fh;
            let media_aspect = (media_dims.0.max(1) as f32) / (media_dims.1.max(1) as f32);

            let (mut w, mut h) = if aspect_fit == AspectFit::Fill {
                (max_px_w, max_px_h)
            } else if (max_px_w / max_px_h.max(1.0)) > media_aspect {
                (max_px_h * media_aspect, max_px_h)
            } else {
                (max_px_w, max_px_w / media_aspect.max(0.01))
            };

            let max_dim = w.max(h).max(1.0);
            if max_dim > 2048.0 {
                let scale = 2048.0 / max_dim;
                w *= scale;
                h *= scale;
            }
            let w_even = ((w.round() as u32) & !1).max(2);
            let h_even = ((h.round() as u32) & !1).max(2);
            (w_even as usize, h_even as usize, fit_rect.width, fit_rect.height)
        } else {
            let (sx, sy) = mode.subpixel_dims();
            (
                (fit_rect.width as usize) * (sx as usize),
                (fit_rect.height as usize) * (sy as usize),
                fit_rect.width,
                fit_rect.height,
            )
        };

        let frame_bytes = px_w * px_h * 3;
        if frame_bytes == 0 {
            let _ = tx.send(RenderedFrame::empty(cols, rows));
            return;
        }

        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error"]);
        if is_video {
            cmd.args(["-stream_loop", "-1", "-re"]);
        }
        cmd.arg("-i").arg(&path);

        let vf = if is_video {
            format!(
                "scale={px_w}:{px_h}:force_original_aspect_ratio=increase:flags=lanczos,crop={px_w}:{px_h},unsharp=3:3:0.8:3:3:0.0,fps=24"
            )
        } else {
            format!(
                "scale={px_w}:{px_h}:force_original_aspect_ratio=increase:flags=lanczos,crop={px_w}:{px_h},unsharp=3:3:0.8:3:3:0.0"
            )
        };
        cmd.args(["-vf", &vf]);
        if !is_video {
            cmd.args(["-frames:v", "1"]);
        }
        cmd.args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"]);
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .kill_on_drop(true);

        let Ok(mut child) = cmd.spawn() else {
            let _ = tx.send(RenderedFrame::empty(cols, rows));
            return;
        };
        let Some(mut stdout) = child.stdout.take() else {
            return;
        };

        let mut buf = vec![0u8; frame_bytes];
        let mut cached_accent: Option<(u8, u8, u8)> = None;
        let mut cached_mesh: Option<MeshPalette> = None;
        let mut cached_aura: Option<AuraPalette> = None;

        while stdout.read_exact(&mut buf).await.is_ok() {
            let accent = *cached_accent.get_or_insert_with(|| extract_dominant_color(&buf));
            let aura = *cached_aura.get_or_insert_with(|| extract_aura_palette(&buf));
            let mesh = *cached_mesh.get_or_insert_with(|| {
                let mut m = extract_mesh_palette(&buf, px_w, px_h);
                let dom_max = accent.0.max(accent.1).max(accent.2).max(1) as f32;
                let dom_scale = 78.0 / dom_max;
                let dom_ambient = (
                    (f32::from(accent.0) * dom_scale).round().clamp(10.0, 88.0) as u8,
                    (f32::from(accent.1) * dom_scale).round().clamp(10.0, 88.0) as u8,
                    (f32::from(accent.2) * dom_scale).round().clamp(10.0, 88.0) as u8,
                );
                m[0] = (
                    ((u16::from(m[0].0) * 65 + u16::from(dom_ambient.0) * 35) / 100) as u8,
                    ((u16::from(m[0].1) * 65 + u16::from(dom_ambient.1) * 35) / 100) as u8,
                    ((u16::from(m[0].2) * 65 + u16::from(dom_ambient.2) * 35) / 100) as u8,
                );
                m
            });
            let wallpaper_rgb =
                sample_center_crop_wallpaper(&buf, px_w, px_h, term_cols, term_rows, cell_aspect);
            let frame = if mode == RenderMode::HdNative {
                RenderedFrame {
                    gen_id,
                    cols: out_cols,
                    rows: out_rows,
                    cells: Vec::new(),
                    raw_rgb: Some((px_w as u32, px_h as u32, buf.clone())),
                    media_dims,
                    dominant_color: Color::Rgb(accent.0, accent.1, accent.2),
                    mesh_palette: mesh,
                    aura_palette: aura,
                    wallpaper_cols: term_cols,
                    wallpaper_rows: term_rows,
                    wallpaper_rgb,
                }
            } else {
                let mut f = convert_rgb_to_frame(&buf, out_cols, out_rows, mode, accent, mesh);
                f.gen_id = gen_id;
                f.media_dims = media_dims;
                f.aura_palette = aura;
                f.wallpaper_cols = term_cols;
                f.wallpaper_rows = term_rows;
                f.wallpaper_rgb = wallpaper_rgb;
                f
            };
            if tx.send(frame).is_err() {
                break;
            }
            if !is_video {
                break;
            }
        }
        let _ = child.kill().await;
    }))
}

pub fn convert_rgb_to_frame(
    rgb: &[u8],
    cols: u16,
    rows: u16,
    mode: RenderMode,
    accent: (u8, u8, u8),
    mesh_palette: MeshPalette,
) -> RenderedFrame {
    let cells = match mode {
        RenderMode::Auto | RenderMode::HdNative => Vec::new(),
        RenderMode::Quadrant => rgb_to_quadrant(rgb, cols, rows),
        RenderMode::Braille => rgb_to_braille(rgb, cols, rows),
        RenderMode::HalfBlock => rgb_to_halfblock(rgb, cols, rows),
        RenderMode::Ascii => rgb_to_ascii(rgb, cols, rows),
    };
    RenderedFrame {
        gen_id: 0,
        cols,
        rows,
        cells,
        raw_rgb: None,
        media_dims: (1000, 1000),
        dominant_color: Color::Rgb(accent.0, accent.1, accent.2),
        mesh_palette,
        aura_palette: DEFAULT_AURA_PALETTE,
        wallpaper_cols: 0,
        wallpaper_rows: 0,
        wallpaper_rgb: Vec::new(),
    }
}

#[inline]
fn luminance(r: u8, g: u8, b: u8) -> u32 {
    (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000
}

pub fn rgb_to_quadrant(rgb: &[u8], cols: u16, rows: u16) -> Vec<RenderedCell> {
    let w = (cols as usize) * 2;
    let mut cells = Vec::with_capacity((cols as usize) * (rows as usize));

    for cy in 0..(rows as usize) {
        let py0 = cy * 2;
        let py1 = py0 + 1;
        for cx in 0..(cols as usize) {
            let px0 = cx * 2;
            let px1 = px0 + 1;

            let coords = [(px0, py0), (px1, py0), (px0, py1), (px1, py1)];
            let mut pxs = [(0u8, 0u8, 0u8); 4];
            let mut lums = [0u32; 4];
            let mut lum_sum = 0u32;

            for (i, (px, py)) in coords.iter().enumerate() {
                let idx = (py * w + px) * 3;
                if idx + 2 < rgb.len() {
                    let (r, g, b) = (rgb[idx], rgb[idx + 1], rgb[idx + 2]);
                    pxs[i] = (r, g, b);
                    let l = luminance(r, g, b);
                    lums[i] = l;
                    lum_sum += l;
                }
            }

            let mean = lum_sum / 4;
            let mut mask = 0usize;
            let mut fg_sum = [0u32; 3];
            let mut fg_cnt = 0u32;
            let mut bg_sum = [0u32; 3];
            let mut bg_cnt = 0u32;

            for i in 0..4 {
                if lums[i] > mean {
                    mask |= 1 << i;
                    fg_sum[0] += u32::from(pxs[i].0);
                    fg_sum[1] += u32::from(pxs[i].1);
                    fg_sum[2] += u32::from(pxs[i].2);
                    fg_cnt += 1;
                } else {
                    bg_sum[0] += u32::from(pxs[i].0);
                    bg_sum[1] += u32::from(pxs[i].1);
                    bg_sum[2] += u32::from(pxs[i].2);
                    bg_cnt += 1;
                }
            }

            let bg_rgb = if bg_cnt > 0 {
                (
                    (bg_sum[0] / bg_cnt) as u8,
                    (bg_sum[1] / bg_cnt) as u8,
                    (bg_sum[2] / bg_cnt) as u8,
                )
            } else {
                pxs[0]
            };

            let fg_rgb = if fg_cnt > 0 {
                (
                    (fg_sum[0] / fg_cnt) as u8,
                    (fg_sum[1] / fg_cnt) as u8,
                    (fg_sum[2] / fg_cnt) as u8,
                )
            } else {
                bg_rgb
            };

            cells.push(RenderedCell {
                ch: QUADRANT_CHARS[mask],
                fg: Color::Rgb(fg_rgb.0, fg_rgb.1, fg_rgb.2),
                bg: Some(Color::Rgb(bg_rgb.0, bg_rgb.1, bg_rgb.2)),
            });
        }
    }

    cells
}

pub fn rgb_to_braille(rgb: &[u8], cols: u16, rows: u16) -> Vec<RenderedCell> {
    let w = (cols as usize) * 2;
    let mut cells = Vec::with_capacity((cols as usize) * (rows as usize));

    for cy in 0..(rows as usize) {
        for cx in 0..(cols as usize) {
            let mut pxs = [(0u8, 0u8, 0u8); 8];
            let mut lums = [0u32; 8];
            let mut lum_sum = 0u32;
            let mut min_lum = 255u32;
            let mut max_lum = 0u32;

            for dy in 0..4 {
                let py = cy * 4 + dy;
                for dx in 0..2 {
                    let px = cx * 2 + dx;
                    let slot = dy * 2 + dx;
                    let idx = (py * w + px) * 3;
                    if idx + 2 < rgb.len() {
                        let (r, g, b) = (rgb[idx], rgb[idx + 1], rgb[idx + 2]);
                        pxs[slot] = (r, g, b);
                        let l = luminance(r, g, b);
                        lums[slot] = l;
                        lum_sum += l;
                        min_lum = min_lum.min(l);
                        max_lum = max_lum.max(l);
                    }
                }
            }

            let mean = lum_sum / 8;
            let spread = max_lum.saturating_sub(min_lum);
            let mut mask: u8 = 0;
            let mut fg_sum = [0u32; 3];
            let mut fg_cnt = 0u32;
            let mut bg_sum = [0u32; 3];
            let mut bg_cnt = 0u32;

            for dy in 0..4 {
                for dx in 0..2 {
                    let slot = dy * 2 + dx;
                    let lit = if spread < 14 {
                        false
                    } else {
                        lums[slot] > mean
                    };
                    if lit {
                        mask |= BRAILLE_BITS[dx][dy];
                        fg_sum[0] += u32::from(pxs[slot].0);
                        fg_sum[1] += u32::from(pxs[slot].1);
                        fg_sum[2] += u32::from(pxs[slot].2);
                        fg_cnt += 1;
                    } else {
                        bg_sum[0] += u32::from(pxs[slot].0);
                        bg_sum[1] += u32::from(pxs[slot].1);
                        bg_sum[2] += u32::from(pxs[slot].2);
                        bg_cnt += 1;
                    }
                }
            }

            let bg_rgb = if bg_cnt > 0 {
                (
                    (bg_sum[0] / bg_cnt) as u8,
                    (bg_sum[1] / bg_cnt) as u8,
                    (bg_sum[2] / bg_cnt) as u8,
                )
            } else {
                pxs[0]
            };

            let fg_rgb = if fg_cnt > 0 {
                (
                    (fg_sum[0] / fg_cnt) as u8,
                    (fg_sum[1] / fg_cnt) as u8,
                    (fg_sum[2] / fg_cnt) as u8,
                )
            } else {
                bg_rgb
            };

            let ch = char::from_u32(0x2800 + u32::from(mask)).unwrap_or(' ');
            cells.push(RenderedCell {
                ch,
                fg: Color::Rgb(fg_rgb.0, fg_rgb.1, fg_rgb.2),
                bg: Some(Color::Rgb(bg_rgb.0, bg_rgb.1, bg_rgb.2)),
            });
        }
    }
    cells
}

pub fn rgb_to_halfblock(rgb: &[u8], cols: u16, rows: u16) -> Vec<RenderedCell> {
    let w = cols as usize;
    let mut cells = Vec::with_capacity(w * (rows as usize));

    for cy in 0..(rows as usize) {
        let top_y = cy * 2;
        let bot_y = top_y + 1;
        for cx in 0..w {
            let top_idx = (top_y * w + cx) * 3;
            let bot_idx = (bot_y * w + cx) * 3;

            let (tr, tg, tb) = if top_idx + 2 < rgb.len() {
                (rgb[top_idx], rgb[top_idx + 1], rgb[top_idx + 2])
            } else {
                (0, 0, 0)
            };
            let (br, bg, bb) = if bot_idx + 2 < rgb.len() {
                (rgb[bot_idx], rgb[bot_idx + 1], rgb[bot_idx + 2])
            } else {
                (0, 0, 0)
            };

            cells.push(RenderedCell {
                ch: '▀',
                fg: Color::Rgb(tr, tg, tb),
                bg: Some(Color::Rgb(br, bg, bb)),
            });
        }
    }
    cells
}

pub fn rgb_to_ascii(rgb: &[u8], cols: u16, rows: u16) -> Vec<RenderedCell> {
    let w = cols as usize;
    let total = w * (rows as usize);
    let mut cells = Vec::with_capacity(total);
    let ramp_len = ASCII_RAMP.len();

    for i in 0..total {
        let idx = i * 3;
        if idx + 2 >= rgb.len() {
            cells.push(RenderedCell {
                ch: ' ',
                fg: Color::Reset,
                bg: None,
            });
            continue;
        }
        let r = rgb[idx];
        let g = rgb[idx + 1];
        let b = rgb[idx + 2];
        let lum = luminance(r, g, b);
        let ramp_idx = ((255 - lum) as usize * (ramp_len - 1)) / 255;
        cells.push(RenderedCell {
            ch: ASCII_RAMP[ramp_idx] as char,
            fg: Color::Rgb(r, g, b),
            bg: None,
        });
    }
    cells
}

pub fn extract_dominant_color(rgb: &[u8]) -> (u8, u8, u8) {
    let mut buckets = [(0u64, 0u64, 0u64, 0u64); 12];

    for px in rgb.chunks_exact(3).step_by(4) {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;

        if max < 40 || delta < 25 {
            continue;
        }

        let hue_deg = compute_hue_degrees(r, g, b, max, delta);
        let bucket = ((hue_deg / 30.0) as usize).min(11);
        let weight = u64::from(delta) * u64::from(max);
        buckets[bucket].0 += u64::from(r) * weight;
        buckets[bucket].1 += u64::from(g) * weight;
        buckets[bucket].2 += u64::from(b) * weight;
        buckets[bucket].3 += weight;
    }

    let best = buckets.iter().max_by_key(|b| b.3).copied();
    let Some((sr, sg, sb, w)) = best else {
        return DEFAULT_ACCENT;
    };
    if w == 0 {
        return DEFAULT_ACCENT;
    }

    let mut r = (sr / w) as u8;
    let mut g = (sg / w) as u8;
    let mut b = (sb / w) as u8;

    let max = r.max(g).max(b);
    if max > 0 && max < 140 {
        let scale = 180.0 / f32::from(max);
        r = (f32::from(r) * scale).min(255.0) as u8;
        g = (f32::from(g) * scale).min(255.0) as u8;
        b = (f32::from(b) * scale).min(255.0) as u8;
    }

    (r, g, b)
}

pub fn extract_aura_palette(rgb: &[u8]) -> AuraPalette {
    let mut buckets = [(0u64, 0u64, 0u64, 0u64); 12];

    for px in rgb.chunks_exact(3).step_by(4) {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;

        if max < 36 || delta < 22 {
            continue;
        }

        let hue_deg = compute_hue_degrees(r, g, b, max, delta);
        let bucket = ((hue_deg / 30.0) as usize).min(11);
        let weight = u64::from(delta) * u64::from(max);
        buckets[bucket].0 += u64::from(r) * weight;
        buckets[bucket].1 += u64::from(g) * weight;
        buckets[bucket].2 += u64::from(b) * weight;
        buckets[bucket].3 += weight;
    }

    let mut ranked: Vec<(usize, u64, (u8, u8, u8))> = buckets
        .iter()
        .enumerate()
        .filter(|(_, b)| b.3 > 0)
        .map(|(i, b)| {
            let mut r = (b.0 / b.3) as u8;
            let mut g = (b.1 / b.3) as u8;
            let mut bl = (b.2 / b.3) as u8;
            let max = r.max(g).max(bl).max(1);
            let scale = 235.0 / f32::from(max);
            r = (f32::from(r) * scale).min(255.0) as u8;
            g = (f32::from(g) * scale).min(255.0) as u8;
            bl = (f32::from(bl) * scale).min(255.0) as u8;
            (i, b.3, (r, g, bl))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));

    if ranked.is_empty() {
        return DEFAULT_AURA_PALETTE;
    }

    let mut chosen: Vec<(usize, (u8, u8, u8))> = Vec::with_capacity(3);
    for &(bin, _, col) in &ranked {
        let far_enough = chosen.iter().all(|&(cb, _)| {
            let d = bin.abs_diff(cb);
            d.min(12 - d) >= 2
        });
        if far_enough {
            chosen.push((bin, col));
            if chosen.len() == 3 {
                break;
            }
        }
    }
    for &(bin, _, col) in &ranked {
        if chosen.len() == 3 {
            break;
        }
        if !chosen.iter().any(|&(cb, _)| cb == bin) {
            chosen.push((bin, col));
        }
    }

    let c0 = chosen[0].1;
    let c1 = chosen.get(1).map(|x| x.1).unwrap_or((
        (u16::from(c0.0) * 60 / 100 + 40) as u8,
        (u16::from(c0.1) * 60 / 100 + 25) as u8,
        (u16::from(c0.2) * 80 / 100 + 45) as u8,
    ));
    let c2 = chosen.get(2).map(|x| x.1).unwrap_or((
        (u16::from(c0.2) * 70 / 100 + 20) as u8,
        (u16::from(c0.0) * 60 / 100 + 30) as u8,
        (u16::from(c0.1) * 70 / 100 + 40) as u8,
    ));

    [c0, c1, c2]
}

pub fn extract_mesh_palette(rgb: &[u8], px_w: usize, px_h: usize) -> MeshPalette {
    if px_w == 0 || px_h == 0 || rgb.len() < px_w * px_h * 3 {
        return DEFAULT_MESH_PALETTE;
    }
    let mid_x = px_w / 2;
    let mid_y = px_h / 2;
    let regions = [
        (0, mid_x.max(1), 0, mid_y.max(1)),
        (mid_x, px_w, 0, mid_y.max(1)),
        (0, mid_x.max(1), mid_y, px_h),
        (mid_x, px_w, mid_y, px_h),
    ];

    let mut out = DEFAULT_MESH_PALETTE;
    for (idx, &(x0, x1, y0, y1)) in regions.iter().enumerate() {
        let mut sr = 0u64;
        let mut sg = 0u64;
        let mut sb = 0u64;
        let mut sw = 0u64;

        let step_y = ((y1 - y0) / 16).max(1);
        let step_x = ((x1 - x0) / 16).max(1);

        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                let off = (y * px_w + x) * 3;
                if off + 2 < rgb.len() {
                    let r = rgb[off];
                    let g = rgb[off + 1];
                    let b = rgb[off + 2];
                    let max = r.max(g).max(b);
                    let min = r.min(g).min(b);
                    let sat = u64::from(max - min);
                    let weight = 1 + sat * 2;
                    sr += u64::from(r) * weight;
                    sg += u64::from(g) * weight;
                    sb += u64::from(b) * weight;
                    sw += weight;
                }
                x += step_x;
            }
            y += step_y;
        }

        if sw > 0 {
            let r = (sr / sw) as f32;
            let g = (sg / sw) as f32;
            let b = (sb / sw) as f32;
            let max_ch = r.max(g).max(b);
            if max_ch > 4.0 {
                // Normalize into 26% - 34% brightness band (66..=88 out of 255)
                let target_max = 78.0f32;
                let scale = target_max / max_ch;
                out[idx] = (
                    (r * scale).round().clamp(10.0, 88.0) as u8,
                    (g * scale).round().clamp(10.0, 88.0) as u8,
                    (b * scale).round().clamp(10.0, 88.0) as u8,
                );
            }
        }
    }
    out
}

fn compute_hue_degrees(r: u8, g: u8, b: u8, max: u8, delta: u8) -> f32 {
    let rf = f32::from(r);
    let gf = f32::from(g);
    let bf = f32::from(b);
    let df = f32::from(delta);

    let mut h = if max == r {
        ((gf - bf) / df) % 6.0
    } else if max == g {
        ((bf - rf) / df) + 2.0
    } else {
        ((rf - gf) / df) + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quadrant_maps_2x2_subpixels_with_two_colors() {
        let rgb = vec![
            255, 255, 255, // top-left bright
            0, 0, 0,       // top-right dark
            0, 0, 0,       // bottom-left dark
            0, 0, 0,       // bottom-right dark
        ];
        let cells = rgb_to_quadrant(&rgb, 1, 1);
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].ch, '▘');
        assert_eq!(cells[0].fg, Color::Rgb(255, 255, 255));
        assert_eq!(cells[0].bg, Some(Color::Rgb(0, 0, 0)));
    }

    #[test]
    fn braille_maps_2x4_pixels_with_adaptive_threshold() {
        let mut rgb = vec![0u8; 2 * 4 * 3];
        rgb[0..3].copy_from_slice(&[255, 255, 255]);
        let cells = rgb_to_braille(&rgb, 1, 1);
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].ch, '\u{2801}');
        assert_eq!(cells[0].fg, Color::Rgb(255, 255, 255));
    }

    #[test]
    fn halfblock_maps_top_to_fg_and_bottom_to_bg() {
        let rgb = vec![
            10, 20, 30, // top
            40, 50, 60, // bottom
        ];
        let cells = rgb_to_halfblock(&rgb, 1, 1);
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].ch, '▀');
        assert_eq!(cells[0].fg, Color::Rgb(10, 20, 30));
        assert_eq!(cells[0].bg, Some(Color::Rgb(40, 50, 60)));
    }

    #[test]
    fn ascii_maps_bright_and_dark_pixels() {
        let rgb = vec![
            255, 255, 255, // bright -> '@'
            0, 0, 0,       // dark -> ' '
        ];
        let cells = rgb_to_ascii(&rgb, 2, 1);
        assert_eq!(cells[0].ch, '@');
        assert_eq!(cells[1].ch, ' ');
    }

    #[test]
    fn extract_dominant_color_picks_vibrant_hue() {
        let mut rgb = Vec::new();
        for _ in 0..40 {
            rgb.extend_from_slice(&[240, 40, 80]);
        }
        let (r, g, b) = extract_dominant_color(&rgb);
        assert!(r > g && r > b);
    }

    #[test]
    fn extract_mesh_palette_normalizes_to_dim_ambient_band() {
        let mut rgb = vec![0u8; 4 * 4 * 3];
        for px in rgb.chunks_exact_mut(3) {
            px.copy_from_slice(&[220, 120, 60]);
        }
        let pal = extract_mesh_palette(&rgb, 4, 4);
        for c in pal {
            let max = c.0.max(c.1).max(c.2);
            assert!((66..=88).contains(&max), "unexpected brightness {max}");
        }
    }

    #[test]
    fn compute_fit_rect_preserves_square_and_vertical_aspect_ratios() {
        let box_area = Rect::new(0, 0, 80, 30);
        // 1:1 square with cell_aspect=0.5 -> width=60, height=30, centered x=10
        let sq = compute_fit_rect(box_area, 1000, 1000, 0.5, AspectFit::Fit);
        assert_eq!(sq, Rect::new(10, 0, 60, 30));

        // 9:16 vertical with cell_aspect=0.5 -> width=34, height=30, centered x=23
        let vert = compute_fit_rect(box_area, 900, 1600, 0.5, AspectFit::Fit);
        assert_eq!(vert.height, 30);
        assert_eq!(vert.width, 34);
        assert_eq!(vert.x, 23);

        // Fill returns original area
        let fill = compute_fit_rect(box_area, 900, 1600, 0.5, AspectFit::Fill);
        assert_eq!(fill, box_area);
    }

    #[test]
    fn sample_center_crop_wallpaper_fills_target_grid() {
        let rgb = vec![120u8; 8 * 8 * 3];
        let grid = sample_center_crop_wallpaper(&rgb, 8, 8, 20, 10, 0.5);
        assert_eq!(grid.len(), 200);
        assert_eq!(grid[0], (120, 120, 120));
    }

    #[test]
    fn extract_aura_palette_returns_three_vibrant_colors() {
        let mut rgb = Vec::new();
        for _ in 0..20 {
            rgb.extend_from_slice(&[240, 40, 60]);
            rgb.extend_from_slice(&[30, 190, 240]);
            rgb.extend_from_slice(&[140, 60, 240]);
        }
        let pal = extract_aura_palette(&rgb);
        assert_ne!(pal[0], pal[1]);
        assert!(pal.iter().all(|c| c.0.max(c.1).max(c.2) >= 200));
    }
}

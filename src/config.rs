use crate::lyrics::LyricAnimationMode;
use crate::renderer::RenderMode;
use ratatui::style::Color;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AspectFit {
    Fit,
    Fill,
}

impl AspectFit {
    pub fn toggle(self) -> Self {
        match self {
            Self::Fit => Self::Fill,
            Self::Fill => Self::Fit,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit (Original Aspect)",
            Self::Fill => "Fill (Crop to Box)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackgroundMode {
    SpotifyAura,
    AnimatedMesh,
    CanvasWallpaper,
    StaticAmbient,
    Transparent,
}

impl BackgroundMode {
    pub fn next(self) -> Self {
        match self {
            Self::SpotifyAura => Self::AnimatedMesh,
            Self::AnimatedMesh => Self::CanvasWallpaper,
            Self::CanvasWallpaper => Self::StaticAmbient,
            Self::StaticAmbient => Self::Transparent,
            Self::Transparent => Self::SpotifyAura,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::SpotifyAura => Self::Transparent,
            Self::AnimatedMesh => Self::SpotifyAura,
            Self::CanvasWallpaper => Self::AnimatedMesh,
            Self::StaticAmbient => Self::CanvasWallpaper,
            Self::Transparent => Self::StaticAmbient,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SpotifyAura => "Spotify Aura",
            Self::AnimatedMesh => "Animated Mesh",
            Self::CanvasWallpaper => "Canvas Wallpaper",
            Self::StaticAmbient => "Static Ambient",
            Self::Transparent => "Transparent",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BgSpeed {
    Slow,
    Normal,
    Fast,
}

impl BgSpeed {
    pub fn next(self) -> Self {
        match self {
            Self::Slow => Self::Normal,
            Self::Normal => Self::Fast,
            Self::Fast => Self::Slow,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Slow => Self::Fast,
            Self::Normal => Self::Slow,
            Self::Fast => Self::Normal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Slow => "Slow",
            Self::Normal => "Normal",
            Self::Fast => "Fast",
        }
    }

    pub fn multiplier(self) -> f32 {
        match self {
            Self::Slow => 0.45,
            Self::Normal => 1.0,
            Self::Fast => 1.85,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionEffect {
    SwwwGrow,
    SwwwWipe,
    Burning,
    Flip3D,
    BayerDither,
    AsciiWave,
    Random,
    None,
}

impl TransitionEffect {
    pub fn next(self) -> Self {
        match self {
            Self::SwwwGrow => Self::SwwwWipe,
            Self::SwwwWipe => Self::Burning,
            Self::Burning => Self::Flip3D,
            Self::Flip3D => Self::BayerDither,
            Self::BayerDither => Self::AsciiWave,
            Self::AsciiWave => Self::Random,
            Self::Random => Self::None,
            Self::None => Self::SwwwGrow,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::SwwwGrow => Self::None,
            Self::SwwwWipe => Self::SwwwGrow,
            Self::Burning => Self::SwwwWipe,
            Self::Flip3D => Self::Burning,
            Self::BayerDither => Self::Flip3D,
            Self::AsciiWave => Self::BayerDither,
            Self::Random => Self::AsciiWave,
            Self::None => Self::Random,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SwwwGrow => "swww Grow",
            Self::SwwwWipe => "swww Wipe",
            Self::Burning => "Burning",
            Self::Flip3D => "3D Flip",
            Self::BayerDither => "Bayer Dither",
            Self::AsciiWave => "ASCII Wave",
            Self::Random => "Random",
            Self::None => "None",
        }
    }

    pub fn resolve_concrete(self, seed: u64) -> Self {
        const POOL: [TransitionEffect; 6] = [
            TransitionEffect::SwwwGrow,
            TransitionEffect::SwwwWipe,
            TransitionEffect::Burning,
            TransitionEffect::Flip3D,
            TransitionEffect::BayerDither,
            TransitionEffect::AsciiWave,
        ];
        match self {
            Self::Random => POOL[(seed as usize) % POOL.len()],
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentOverride {
    Auto,
    Cyan,
    Pink,
    Gold,
    Green,
    White,
}

impl AccentOverride {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Cyan,
            Self::Cyan => Self::Pink,
            Self::Pink => Self::Gold,
            Self::Gold => Self::Green,
            Self::Green => Self::White,
            Self::White => Self::Auto,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Auto => Self::White,
            Self::Cyan => Self::Auto,
            Self::Pink => Self::Cyan,
            Self::Gold => Self::Pink,
            Self::Green => Self::Gold,
            Self::White => Self::Green,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Cover)",
            Self::Cyan => "Cyan",
            Self::Pink => "Pink",
            Self::Gold => "Gold",
            Self::Green => "Green",
            Self::White => "White",
        }
    }

    pub fn resolve(self, dominant: Color) -> Color {
        match self {
            Self::Auto => dominant,
            Self::Cyan => Color::Rgb(56, 189, 248),
            Self::Pink => Color::Rgb(244, 114, 182),
            Self::Gold => Color::Rgb(250, 204, 21),
            Self::Green => Color::Rgb(74, 222, 128),
            Self::White => Color::Rgb(245, 245, 245),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub show_artwork_card: bool,
    pub render_mode: RenderMode,
    pub aspect_fit: AspectFit,
    pub bg_mode: BackgroundMode,
    pub bg_brightness: u8,
    pub bg_speed: BgSpeed,
    pub transition_effect: TransitionEffect,
    #[serde(alias = "lyric_style")]
    pub lyric_animation: LyricAnimationMode,
    pub sync_offset_ms: i64,
    pub accent_override: AccentOverride,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            show_artwork_card: true,
            render_mode: RenderMode::Auto,
            aspect_fit: AspectFit::Fit,
            bg_mode: BackgroundMode::SpotifyAura,
            bg_brightness: 30,
            bg_speed: BgSpeed::Normal,
            transition_effect: TransitionEffect::SwwwGrow,
            lyric_animation: LyricAnimationMode::AppleSpring,
            sync_offset_ms: -150,
            accent_override: AccentOverride::Auto,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("terlyrix")
            .join("config.toml")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut cfg: Self = toml::from_str(&raw).unwrap_or_default();
        cfg.bg_brightness = cfg.bg_brightness.clamp(15, 60);
        cfg
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(serialized) = toml::to_string_pretty(self) {
            let _ = fs::write(path, serialized);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_toml_preserves_values() {
        let mut cfg = AppConfig::default();
        cfg.render_mode = RenderMode::Braille;
        cfg.bg_brightness = 36;
        cfg.sync_offset_ms = -200;
        cfg.accent_override = AccentOverride::Pink;

        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(cfg, decoded);
    }

    #[test]
    fn default_config_uses_expected_values() {
        let cfg = AppConfig::default();
        assert!(cfg.show_artwork_card);
        assert_eq!(cfg.bg_mode, BackgroundMode::SpotifyAura);
        assert_eq!(cfg.render_mode, RenderMode::Auto);
        assert_eq!(cfg.bg_brightness, 30);
        assert_eq!(cfg.sync_offset_ms, -150);
        assert_eq!(cfg.aspect_fit, AspectFit::Fit);
        assert_eq!(cfg.lyric_animation, LyricAnimationMode::AppleSpring);
        assert_eq!(cfg.transition_effect, TransitionEffect::SwwwGrow);
    }
}

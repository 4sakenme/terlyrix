<div align="center">
  <img src="assets/logo.svg" width="120" alt="terlyrix logo" />
  <h1>terlyrix</h1>
  <p><em>A 60 FPS animated terminal music visualizer, Apple Music/Spotify Canvas renderer &amp; kinetic synced lyrics player written in Rust.</em></p>

  <p>
    <img src="https://img.shields.io/badge/Rust-1.86%2B-orange?style=flat-square&logo=rust" alt="Rust" />
    <img src="https://img.shields.io/badge/License-MIT-blue?style=flat-square" alt="License: MIT" />
    <img src="https://img.shields.io/github/v/release/4sakenme/terlyrix?style=flat-square&color=38bdf8" alt="Release" />
  </p>

  <br />

  ![Demo](assets/demo.gif)
</div>

---

## Highlights

- **HD Native Graphics & Multi-Mode Canvas:** Automatically detects Kitty Graphics Protocol (Ghostty, Kitty, WezTerm) and Sixel (Konsole, Foot) to render crisp Cover Art & Animated Canvas, with automatic fallback to `Quadrant`, `Braille`, `Half-Block`, or `ASCII` on any terminal.
- **60 FPS Kinetic Synced Lyrics:** Includes 6 smooth lyric animation presets (`Apple Spring`, `Spicy Glow`, `Cyber Decode`, `Sine Wave`, `Center Bloom`, `Minimal Focus`) synchronized in real time via MPRIS D-Bus and `lrclib.net` + NetEase fallback.
- **Dynamic Backgrounds & `swww`-style Transitions:** Animated backgrounds (`Spotify Aura`, `Animated Mesh`, `Canvas Wallpaper`, `Static Ambient`, `Transparent`) paired with `swww Grow/Wipe`, `Burning Dissolve`, `3D Flip`, `Bayer Dither`, and `ASCII Wave` track transitions.
- **Interactive Settings & Zero-Latency Pre-fetching:** Pre-fetches the next track in the background, dynamically rescales to preserve original aspect ratios on window resize, and saves your live preferences to `~/.config/terlyrix/config.toml` via `Settings (s)`.

---

## Installation

### Quick Install (Linux x86_64)

```bash
curl -sSL https://raw.githubusercontent.com/4sakenme/terlyrix/main/install.sh | bash
```

### Build from Source (Cargo)

```bash
git clone https://github.com/4sakenme/terlyrix.git
cd terlyrix
cargo install --path .
```

### Runtime Dependency

`terlyrix` requires **`ffmpeg`** (and `ffprobe`) for decoding and scaling Animated Canvas streams:

- **Arch Linux:** `sudo pacman -S ffmpeg`
- **Ubuntu / Debian:** `sudo apt install ffmpeg`

*(Building from source also requires `pkg-config`, `libdbus-1-dev`/`dbus`, and `libsqlite3-dev`/`sqlite3`.)*

---

## Keybindings

| Key | Action |
| :--- | :--- |
| `Space` | Play / Pause via MPRIS |
| `n` / `p` | Next / Previous track |
| `m` | Cycle Canvas render mode (`Auto` / `HD` / `Quadrant` / `Braille` / `Half-Block` / `ASCII`) |
| `l` | Cycle Lyric animation (`Apple Spring` / `Spicy Glow` / `Cyber Decode` / `Sine Wave` / `Center Bloom` / `Minimal Focus`) |
| `b` | Cycle Background style (`Spotify Aura` / `Animated Mesh` / `Canvas Wallpaper` / `Static Ambient` / `Transparent`) |
| `t` | Cycle & preview Transition effect (`swww Grow` / `swww Wipe` / `Burning` / `3D Flip` / `Bayer Dither` / `ASCII Wave` / `Random`) |
| `a` | Toggle Artwork Card (`On` / `Off`) |
| `[` / `]` | Adjust Lyric Sync Offset (`±100ms`) |
| `h` | Open Help modal |
| `s` | Open interactive Settings modal |
| `c` | Clear cache for current track & refetch |
| `q` | Quit |

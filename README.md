<div align="center">
  <img src="assets/logo.svg" width="110" alt="terlyrix logo" />
  <h1>terlyrix</h1>
  <p><em>A sleek terminal music player, Apple Music/Spotify Canvas renderer, and kinetic synced lyrics visualizer written in Rust.</em></p>

  <p>
    <img src="https://img.shields.io/badge/Rust-1.86%2B-orange?style=flat-square&logo=rust" alt="Rust" />
    <img src="https://img.shields.io/badge/License-MIT-blue?style=flat-square" alt="License: MIT" />
    <img src="https://img.shields.io/github/v/release/4sakenme/terlyrix?style=flat-square&color=38bdf8" alt="Release" />
  </p>

  <br />

  ![Demo](assets/demo.gif)
</div>

---

## Showcase

<table>
  <tr>
    <td align="center"><img src="assets/showcase-1.jpg" alt="terlyrix Canvas Wallpaper & Synced Lyrics" /></td>
    <td align="center"><img src="assets/showcase-2.jpg" alt="terlyrix HD Native Artwork & Interlude Beat Dots" /></td>
  </tr>
</table>

---

## Features

- **Standalone & MPRIS Modes:** Play any song or playlist directly from your terminal (`terlyrix "song name"` or URL), or automatically sync with Spotify, Apple Music, and browsers via MPRIS (`terlyrix`).
- **Safe Ephemeral Playback & Offline Saving:** Automatically cleans up temporary session media on exit to keep your system lightweight, or use `--keep` and `--playlist` to save tracks, cover art, Canvas videos, and lyrics locally to `~/Music/terlyrix/`.
- **HD Native & Adaptive Terminal Graphics:** Renders crisp cover art and animated Canvas videos on terminals supporting Kitty Graphics or Sixel (Ghostty, Kitty, WezTerm, Konsole), with automatic fallbacks (`Quadrant`, `Braille`, `Half-Block`, `ASCII`) for any terminal.
- **Kinetic Synced Lyrics & Dynamic Backgrounds:** Smooth lyric animations (`Apple Spring`, `Spicy Glow`, `Cyber Decode`, `Sine Wave`, `Center Bloom`, `Minimal Focus`), album-adaptive backgrounds (`Spotify Aura`, `Animated Mesh`, `Canvas Wallpaper`), and `swww`-inspired track transitions.

---

## Dependencies

- **Required:** `ffmpeg` (image and video Canvas decoding).
- **Optional** *(for standalone playback `terlyrix <query/URL>`)*: `yt-dlp`, `mpv`.

**Arch Linux:**
```bash
sudo pacman -S ffmpeg yt-dlp mpv
```

**Ubuntu / Debian:**
```bash
sudo apt install ffmpeg yt-dlp mpv
```

*(Building from source also requires `pkg-config`, `libdbus-1-dev`/`dbus`, and `libsqlite3-dev`/`sqlite3`.)*

---

## System-Wide Installation

### Quick Install (Linux x86_64)

```bash
curl -sSL https://raw.githubusercontent.com/4sakenme/terlyrix/main/install.sh | bash
```

### Build & Install from Source

```bash
git clone https://github.com/4sakenme/terlyrix.git
cd terlyrix
cargo build --release
sudo install -Dm755 target/release/terlyrix /usr/local/bin/terlyrix
```

---

## Usage

```bash
# Sync with an active MPRIS player (Spotify, Apple Music, Browser, mpv)
terlyrix

# Search and play a track directly in your terminal (ephemeral session cache)
terlyrix "Blinding Lights"

# Save audio, cover art, animated Canvas, and lyrics to ~/Music/terlyrix/
terlyrix --keep "Blinding Lights"

# Queue and play a playlist (or search mix), pre-fetching the next track
terlyrix --playlist "https://www.youtube.com/playlist?list=..."

# Save an entire playlist offline
terlyrix --playlist --keep "lofi chill mix"
```

---

## Keybindings

| Key | Action |
| :--- | :--- |
| `Space` | Play / Pause |
| `Left` / `Right` | Seek `-5s` / `+5s` (Standalone `mpv`) |
| `Up` / `Down` | Volume `+5%` / `-5%` (Standalone `mpv`) |
| `n` / `p` | Next / Previous track (MPRIS or Playlist) |
| `m` | Cycle Canvas render mode (`Auto` / `HD` / `Quadrant` / `Braille` / `Half-Block` / `ASCII`) |
| `l` | Cycle Lyric animation (`Apple Spring` / `Spicy Glow` / `Cyber Decode` / `Sine Wave` / `Center Bloom` / `Minimal Focus`) |
| `b` | Cycle Background style (`Spotify Aura` / `Animated Mesh` / `Canvas Wallpaper` / `Static Ambient` / `Transparent`) |
| `t` | Cycle & preview Transition effect (`swww Grow` / `swww Wipe` / `Burning` / `3D Flip` / `Bayer Dither` / `ASCII Wave` / `Random`) |
| `a` | Toggle Artwork Card (`On` / `Off`) |
| `[` / `]` | Adjust Lyric Sync Offset (`±100ms`) |
| `s` | Open interactive Settings (`~/.config/terlyrix/config.toml`) |
| `h` | Open Help modal |
| `c` | Clear cache for current track & refetch |
| `q` | Quit |

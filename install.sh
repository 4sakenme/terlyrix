#!/usr/bin/env bash
set -euo pipefail

REPO="4sakenme/terlyrix"
BIN_NAME="terlyrix"
ASSET_NAME="terlyrix-linux-x86_64"
URL="https://github.com/${REPO}/releases/latest/download/${ASSET_NAME}"

if [ "$(id -u)" -eq 0 ]; then
  INSTALL_DIR="/usr/local/bin"
else
  INSTALL_DIR="${HOME}/.local/bin"
  mkdir -p "${INSTALL_DIR}"
fi

TMP_BIN="$(mktemp)"
trap 'rm -f "${TMP_BIN}"' EXIT

echo "Downloading ${BIN_NAME} from ${URL}..."
curl -fsSL "${URL}" -o "${TMP_BIN}"
chmod +x "${TMP_BIN}"
mv "${TMP_BIN}" "${INSTALL_DIR}/${BIN_NAME}"

echo "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"

if ! command -v ffmpeg >/dev/null 2>&1; then
  echo "Warning: 'ffmpeg' was not found in PATH. Install it (e.g. 'sudo pacman -S ffmpeg' or 'sudo apt install ffmpeg') for Animated Canvas support."
fi

if ! command -v yt-dlp >/dev/null 2>&1 || ! command -v mpv >/dev/null 2>&1; then
  echo "Tip: Install 'yt-dlp' and 'mpv' to use standalone playback mode ('terlyrix \"song name\"')."
fi

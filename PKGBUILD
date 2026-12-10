# Maintainer: 4sakenme <https://github.com/4sakenme/terlyrix>
pkgname=terlyrix
pkgver=0.1.0
pkgrel=1
pkgdesc="A 60 FPS animated terminal music visualizer, Apple Music/Spotify Canvas renderer & kinetic synced lyrics player"
arch=('x86_64')
url="https://github.com/4sakenme/terlyrix"
license=('MIT')
depends=('ffmpeg' 'dbus' 'sqlite')
optdepends=(
  'yt-dlp: standalone search & audio streaming'
  'mpv: standalone audio playback via IPC'
)
makedepends=('cargo' 'pkgconf')
source=("$pkgname-$pkgver.tar.gz::https://github.com/4sakenme/terlyrix/archive/refs/tags/v$pkgver.tar.gz")
sha256sums=('SKIP')

prepare() {
  cd "$srcdir/$pkgname-$pkgver"
  export RUSTUP_TOOLCHAIN=stable
  cargo fetch --locked --target "$(rustc -vV | sed -n 's/host: //p')"
}

build() {
  cd "$srcdir/$pkgname-$pkgver"
  export RUSTUP_TOOLCHAIN=stable
  export CARGO_TARGET_DIR=target
  cargo build --frozen --release
}

package() {
  cd "$srcdir/$pkgname-$pkgver"
  install -Dm755 "target/release/terlyrix" "$pkgdir/usr/bin/terlyrix"
  install -Dm644 "assets/logo.svg" "$pkgdir/usr/share/icons/hicolor/scalable/apps/terlyrix.svg"
  install -Dm644 "LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}

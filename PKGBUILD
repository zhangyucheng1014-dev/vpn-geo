# Maintainer: zhangyucheng1014-dev <zhangyucheng1014-dev@users.noreply.github.com>
pkgname=vpn-geo
pkgver=5.0.1
pkgrel=1
pkgdesc='Proxy-aware cross-distro mirror accelerator for Linux package managers'
arch=('x86_64' 'aarch64' 'armv7h')
url='https://github.com/zhangyucheng1014-dev/vpn-geo'
license=('MIT')
depends=('bash' 'ca-certificates' 'coreutils')
optdepends=(
  'pacman: Arch Linux package mirror and proxy management'
  'yay: Arch AUR helper proxy support'
  'paru: Arch AUR helper proxy support'
  'npm: Node.js package registry and proxy management'
  'pnpm: pnpm registry and proxy management'
  'yarn: Yarn v1/Berry registry and proxy management'
)
makedepends=('rust' 'cargo')
source=("${pkgname}-${pkgver}.tar.gz::${url}/archive/refs/tags/v${pkgver}.tar.gz")
sha256sums=('SKIP')

build() {
  cd "${pkgname}-${pkgver}"
  unset CFLAGS CXXFLAGS LDFLAGS LTOFLAGS DEBUG_CFLAGS DEBUG_CXXFLAGS
  export CARGO_TARGET_DIR=target
  cargo build --frozen --release --workspace --target-dir target
}

check() {
  cd "${pkgname}-${pkgver}"
  unset CFLAGS CXXFLAGS LDFLAGS LTOFLAGS DEBUG_CFLAGS DEBUG_CXXFLAGS
  cargo test --frozen --workspace --all-targets
}

package() {
  cd "${pkgname}-${pkgver}"
  install -Dm755 target/release/vpn-geo "${pkgdir}/usr/bin/vpn-geo"
  install -Dm644 packaging/vpn-geo-helper.service \
    "${pkgdir}/usr/lib/systemd/system/vpn-geo-helper.service"
  install -Dm644 packaging/vpn-geo.service "${pkgdir}/usr/lib/systemd/user/vpn-geo.service"
  install -Dm644 packaging/vpn-geo.tmpfiles "${pkgdir}/usr/lib/tmpfiles.d/vpn-geo.conf"
  install -Dm644 examples/config.toml "${pkgdir}/usr/share/doc/vpn-geo/config.toml"
  install -Dm644 README.md "${pkgdir}/usr/share/doc/vpn-geo/README.md"
  install -Dm644 README.en.md "${pkgdir}/usr/share/doc/vpn-geo/README.en.md"
  install -Dm644 LICENSE "${pkgdir}/usr/share/licenses/vpn-geo/LICENSE"
  install -d "${pkgdir}/etc/systemd/user/default.target.wants"
  ln -s /usr/lib/systemd/user/vpn-geo.service \
    "${pkgdir}/etc/systemd/user/default.target.wants/vpn-geo.service"
}

post_install() {
  systemctl daemon-reload || true
  systemctl enable --now vpn-geo-helper.service || true
  systemd-tmpfiles --create /usr/lib/tmpfiles.d/vpn-geo.conf || true
}

pre_remove() {
  systemctl disable --now vpn-geo-helper.service || true
}

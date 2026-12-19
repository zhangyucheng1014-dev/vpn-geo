Name:           vpn-geo
Version:        5.0.0
Release:        1%{?dist}
Summary:        Proxy-aware cross-distro mirror accelerator
License:        MIT
URL:            https://github.com/zhangyucheng1014-dev/vpn-geo
Source0:        %{url}/archive/refs/tags/v%{version}.tar.gz
BuildRequires:  cargo
BuildRequires:  rust >= 1.85
Requires:       ca-certificates

%description
Detects active proxies, identifies the egress country, benchmarks package
mirrors, and keeps dnf, zypper, apt, pacman, AUR helpers, npm, pnpm and yarn
configured for the fastest healthy source.

%prep
%autosetup -n vpn-geo-%{version}

%build
cargo build --locked --release --workspace --bin vpn-geo

%check
cargo test --locked --workspace --all-targets

%install
install -Dm755 target/release/vpn-geo %{buildroot}%{_bindir}/vpn-geo
install -Dm644 packaging/vpn-geo-helper.service %{buildroot}%{_unitdir}/vpn-geo-helper.service
install -Dm644 packaging/vpn-geo.service %{buildroot}%{_userunitdir}/vpn-geo.service
install -Dm644 packaging/vpn-geo.tmpfiles %{buildroot}%{_tmpfilesdir}/vpn-geo.conf
install -Dm644 examples/config.toml %{buildroot}%{_docdir}/vpn-geo/config.toml
install -Dm644 README.md %{buildroot}%{_docdir}/vpn-geo/README.md
install -Dm644 LICENSE %{buildroot}%{_docdir}/vpn-geo/LICENSE

%post
systemctl daemon-reload >/dev/null 2>&1 || true
systemctl enable --now vpn-geo-helper.service >/dev/null 2>&1 || true
systemd-tmpfiles --create %{_tmpfilesdir}/vpn-geo.conf >/dev/null 2>&1 || true
systemctl --global enable vpn-geo.service >/dev/null 2>&1 || true

%preun
if [ $1 -eq 0 ]; then
  systemctl disable --now vpn-geo-helper.service >/dev/null 2>&1 || true
fi

%files
%{_bindir}/vpn-geo
%{_unitdir}/vpn-geo-helper.service
%{_userunitdir}/vpn-geo.service
%{_tmpfilesdir}/vpn-geo.conf
%{_docdir}/vpn-geo/config.toml
%{_docdir}/vpn-geo/README.md
%{_docdir}/vpn-geo/LICENSE

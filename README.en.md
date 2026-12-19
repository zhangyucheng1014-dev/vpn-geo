# vpn-geo 5.0: proxy-aware cross-distro mirror accelerator

[![CI](https://github.com/zhangyucheng1014-dev/vpn-geo/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/zhangyucheng1014-dev/vpn-geo/actions/workflows/ci.yml) [![Release](https://img.shields.io/github/v/release/zhangyucheng1014-dev/vpn-geo?display_name=tag)](https://github.com/zhangyucheng1014-dev/vpn-geo/releases) [![License](https://img.shields.io/github/license/zhangyucheng1014-dev/vpn-geo)](LICENSE)

**English** | [中文](README.md)

`vpn-geo` fixes slow package downloads on Linux even when a proxy is already running.

It discovers the active proxy, determines the egress country through that proxy, benchmarks country-preferred mirror candidates, and applies the fastest healthy mirror plus matching proxy settings to installed package managers. When the proxy is disabled or unreachable, it switches to direct mode and selects mirrors again over the direct route.

Version 5.0 is a full rewrite. The old NetworkManager VPN autoconnect-priority feature has been removed; the program now focuses on proxy discovery, egress-country detection, mirror benchmarking, and unattended configuration.

## Supported tools

- Arch Linux: `pacman`, `yay`, `paru`
- Debian / Ubuntu: `apt`
- Fedora / RHEL: `dnf`
- openSUSE: `zypper`
- Node.js: `npm`, `pnpm`, `yarn` (v1 and Berry)

The program detects the distribution and installed managers at startup and only manages tools that exist. `yay` and `paru` use pacman mirrors for official repositories; AUR has no independent mirror list, so only proxy support and pacman mirrors are managed.

## Behavior

- Proxy discovery order: explicit config, proxy environment variables, GNOME/KDE/openSUSE system proxy, then common loopback ports.
- Every candidate is verified with real GeoIP requests. HTTP, HTTPS, and SOCKS5 are supported without depending on a specific proxy client API.
- Equal-priority candidates are selected deterministically in discovery order. HTTP and SOCKS5 views of the same `host:port` are grouped as one route, preventing protocol-view flapping from triggering repeated scans.
- A single-source lightweight IP check runs every 30 seconds. When the public IP, egress country, proxy state, or proxy address is unchanged, no benchmark runs. A change triggers one full detection and benchmark. Periodic re-benchmarking is disabled by default and can be enabled with `rebenchmark_interval`.
- Mirror selection is country-first: test mirrors in the egress country; if fewer than three exist or all fail, expand to the same region and then globally. Candidates are ranked by `throughput / ln(1 + latency)`.
- Changes are applied automatically without prompts and logged to systemd journal and state files.
- In steady state the daemon sends one single-source IP request every 30 seconds; unchanged IPs trigger no benchmark or catalog refresh.
- HTTP and SOCKS5 candidates on the same `host:port` are merged into one route; alternate schemes are only tried when no preferred route responds.
- Existing environment or desktop proxy endpoints skip loopback scanning. A full default scan tests at most 8 candidates with 2 samples of up to 2 MiB and parallelism 2.
- Mirror catalogs are cached for 24 hours, so an IP change only re-benchmarks candidates. A daemon singleton lock prevents duplicate background instances.
- Proxy probes are capped at 5 seconds so a hung proxy falls back to direct mode promptly. For rapidly rotating exit IPs, set `stable_samples = 2` to require two matching observations.
- After package installation, the privileged helper starts at boot and the user daemon auto-starts at desktop login. It runs silently under low CPU/IO priority and bounded restart limits.
- On daemon startup, the last mirror selections are reconciled into runtime proxy files, wrappers, and environment configuration without re-benchmarking, so `/run/vpn-geo/proxy.env` is restored after a reboot or re-login.

## Commands

```bash
vpn-geo status [--json] [--direct]
vpn-geo scan [--json] [--direct]
vpn-geo daemon
vpn-geo mirrors list [--ecosystem npm]
vpn-geo mirrors refresh [--direct]
vpn-geo doctor [--json]
vpn-geo logs [-n 100]
vpn-geo restore --yes
```

Running `vpn-geo` without a subcommand defaults to `status`. Global flags: `-c/--config PATH` and `-v/--verbose`.

## Configuration

No configuration file is required; all defaults are automatic. See [examples/config.toml](examples/config.toml). Explicit `--config` takes precedence; otherwise `/etc/vpn-geo/config.toml` is merged with `~/.config/vpn-geo/config.toml`, with user values overriding system values.

Custom mirrors use `[[mirrors]]` with `ecosystem`, optional `target`, `name`, `country_code`, `base_url`, optional `test_url`, `priority`, and `enabled`. Legacy mirror entries from 1.x–4.x are imported; old VPN `[[nodes]]` entries are ignored.

## Mirror catalogs

- Arch: dynamic official mirror status API with all active HTTPS mirrors (400+ mirrors across 60+ countries in live testing).
- Fedora: MirrorManager metalink/mirrorlist entries from existing repositories.
- Debian / Ubuntu: built-in regional mirrors plus official mirror-list refresh.
- openSUSE: MirrorCache mirror lists from existing repositories.
- npm / pnpm / yarn: official npmjs/yarnpkg plus regional registries such as npmmirror, Tencent, and Huawei, with custom extensions.

## Installation

### curl installer (systemd Linux)

The installer supports `x86_64`, `aarch64`, and `armv7`. It detects the CPU architecture, downloads the matching release archive, verifies its SHA-256 checksum, checks the binary version, installs the units, and enables the system helper plus the global user service:

```bash
curl -fsSL https://github.com/zhangyucheng1014-dev/vpn-geo/releases/latest/download/vpn-geo-install.sh | sudo bash
```

For a pinned release, replace `latest/download` with the release tag:

```bash
curl -fsSL https://github.com/zhangyucheng1014-dev/vpn-geo/releases/download/v5.0.4/vpn-geo-install.sh | sudo bash
```

If the current shell sets `HTTP_PROXY`, `HTTPS_PROXY`, or `ALL_PROXY`, the installer restores those proxy variables from its invoking `sudo` process before downloading release assets. Other environment variables are not imported.

To inspect the installer before running it:

```bash
curl -fsSL https://github.com/zhangyucheng1014-dev/vpn-geo/releases/latest/download/vpn-geo-install.sh -o /tmp/vpn-geo-install.sh
less /tmp/vpn-geo-install.sh
sudo bash /tmp/vpn-geo-install.sh
```

### Arch Linux

```bash
makepkg -si
```

Other systemd distributions can use the curl installer above. Packaging templates are available under `packaging/debian/` and `packaging/rpm/`, or you can build from source:

```bash
cargo build --locked --workspace --release
sudo install -Dm755 target/release/vpn-geo /usr/bin/vpn-geo
```

Unattended operation uses `packaging/vpn-geo-helper.service` (privileged helper) and `packaging/vpn-geo.service` (user daemon). The helper socket is group-restricted, all changes are backed up and atomic, and `vpn-geo restore --yes` restores the pre-takeover state. Only official repositories are modified; third-party repositories, apt security repositories, and `ubuntu-ports` are skipped.

The curl installer does not register files in a distribution package database. To remove it, stop and disable the units, delete the installed files, and reload systemd. Run `vpn-geo restore --yes` first if you want to restore the mirror configuration from before vpn-geo took it over.

## Build and test

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo build --locked --workspace --release
```

See [CHANGELOG.md](CHANGELOG.md) for release notes. Licensed under [MIT](LICENSE).

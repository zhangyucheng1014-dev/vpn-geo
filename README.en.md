# vpn-geo 5.0: proxy-aware cross-distro mirror accelerator

[![CI](https://github.com/zhangyucheng1014-dev/vpn-geo/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/zhangyucheng1014-dev/vpn-geo/actions/workflows/ci.yml) [![Release](https://img.shields.io/github/v/release/zhangyucheng1014-dev/vpn-geo?display_name=tag)](https://github.com/zhangyucheng1014-dev/vpn-geo/releases) [![License](https://img.shields.io/github/license/zhangyucheng1014-dev/vpn-geo)](LICENSE)

**English** | [中文](README.md)

`vpn-geo` fixes slow package downloads on Linux even when a proxy is already running.

It discovers the active proxy, determines the proxy egress IP, benchmarks a mix that reserves slots for the egress country while also covering other countries in the same region and across regions, and applies the fastest healthy mirror plus matching proxy settings to installed package managers. While a usable proxy is available, vpn-geo remembers and compares only the proxy address and proxy exit IP; local/private IPs are never used to decide that the proxy changed. Only when the proxy is disabled or unreachable does it fall back to probing the direct public IP and switching managed tools to direct mode.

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
- A single-source lightweight check runs every 30 seconds. With a healthy proxy it probes only the proxy exit IP and remembers the proxy address plus exit-IP hash; when both are unchanged, no benchmark or configuration rewrite runs. Periodic re-benchmarking is disabled by default and can be enabled with `rebenchmark_interval`.
- At boot, one lightweight check runs first. If the egress matches the saved state, the previous selections are reconciled into runtime proxy files, wrappers, and environment configuration without re-benchmarking; otherwise one full benchmark runs.
- Enabling or recovering the proxy switches managed tools back to the proxy and benchmarks once. Disabling the proxy or losing its node first performs a short confirmation retry to avoid flapping during Clash startup or node switching. After the proxy is confirmed unavailable and the direct public IP is reachable, vpn-geo switches managed tools to direct mode and benchmarks once; it switches back immediately when the proxy recovers, even if the recovered exit IP equals the pre-failure IP.
- Mirror selection balances egress-region preference with measured speed: reserve three candidate slots for the egress country, fill remaining slots with different countries in the same region (ordered by how many usable mirrors that country has) and then representatives from other regions, and keep up to eight candidates total. If vpn-geo previously observed a direct connection, that remembered direct country is also added to the proxy-mode pool without probing the local IP again while the proxy is healthy. The previously selected mirror is re-tested when still available. Candidates are ranked by `throughput / ln(1 + latency)`, so a slow egress-country pool cannot lock downloads onto slow mirrors.
- Changes are applied automatically without prompts and logged to systemd journal and state files.
- In steady state the daemon sends one single-source proxy IP request every 30 seconds and never probes the direct IP while the proxy is healthy; unchanged IPs trigger no benchmark or catalog refresh.
- HTTP and SOCKS5 candidates on the same `host:port` are merged into one route; alternate schemes are only tried when no preferred route responds.
- Existing environment or desktop proxy endpoints skip loopback scanning. A full default scan tests at most 8 candidates with 2 samples of up to 1 MiB and parallelism 2 (about 16 MiB per group worst case). If the first sample succeeds but a later sample times out, the completed sample's throughput is kept instead of discarding a working mirror.
- Arch benchmarks the mirror's `extra/os/<arch>/extra.db.tar.gz` while reading at most 1 MiB, instead of the roughly 131 KB `core.db.tar.gz`, so throughput ranking reflects real package downloads more closely.
- Mirror catalogs are cached for 24 hours, so an IP change only re-benchmarks candidates. A daemon singleton lock prevents duplicate background instances.
- Proxy probes are capped at 5 seconds. A missing endpoint or unreachable node gets a short confirmation retry; if direct connectivity is also unavailable, the existing configuration is kept and retried instead of being rewritten while offline. For rapidly rotating exit IPs, set `stable_samples = 2` to require two matching observations.
- After package installation, the privileged helper starts at boot and the user daemon auto-starts at desktop login. It runs silently under low CPU/IO priority and bounded restart limits.
- On daemon startup, the last mirror selections are reconciled into runtime proxy files, wrappers, and environment configuration without re-benchmarking, so `/run/vpn-geo/proxy.env` is restored after a reboot or re-login. If the proxy process starts a moment after the daemon, the confirmation retry gives it a short grace window rather than immediately switching to direct and scanning twice.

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
curl -fsSL https://github.com/zhangyucheng1014-dev/vpn-geo/releases/download/v5.0.5/vpn-geo-install.sh | sudo bash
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

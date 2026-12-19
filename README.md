# vpn-geo 5.0：代理感知的跨发行版镜像加速器

[![CI](https://github.com/zhangyucheng1014-dev/vpn-geo/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/zhangyucheng1014-dev/vpn-geo/actions/workflows/ci.yml) [![Release](https://img.shields.io/github/v/release/zhangyucheng1014-dev/vpn-geo?display_name=tag)](https://github.com/zhangyucheng1014-dev/vpn-geo/releases) [![License](https://img.shields.io/github/license/zhangyucheng1014-dev/vpn-geo)](LICENSE) [![Rust](https://img.shields.io/badge/Rust-1.85%2B-dea584?logo=rust&logoColor=white)](Cargo.toml)

**中文** | [English](README.en.md)

`vpn-geo` 用来解决 Linux 上“代理已经开了，但包管理器下载仍然很慢”的问题。

它会自动发现当前代理，通过代理识别出口国家，在出口国家优先的候选源中测速，选择延迟和下载吞吐综合最快的镜像，并把对应包管理器和代理配置一起改好。代理关闭或不可用时，会自动切回直连，重新检测位置并测速选源。

5.0 是完全重写版本：移除了旧版的 NetworkManager VPN 自动连接优先级功能，核心转向代理发现、出口国家识别、全生态镜像测速与自动配置。

## 支持范围

- Arch Linux：`pacman`、`yay`、`paru`
- Debian / Ubuntu：`apt`
- Fedora / RHEL：`dnf`
- openSUSE：`zypper`
- Node.js：`npm`、`pnpm`、`yarn`（v1 与 Berry）

程序启动时会自动识别发行版和实际安装的包管理器，只管理存在的组件。`yay/paru` 的官方仓库下载使用 pacman 镜像；AUR 本身没有可切换的 mirrorlist，因此只管理代理与 pacman 镜像。

## 工作方式

1. 代理发现顺序：显式配置 → 代理环境变量 → GNOME/KDE/openSUSE 系统代理 → 常见本机回环端口（`7890/7891/7897/1080/10808/2080/20171/8080`）。
2. 每个代理候选都会通过真实 GeoIP 请求验证；支持 HTTP、HTTPS 和 SOCKS5，不依赖 Clash/Mihomo 控制接口。
   同优先级的候选按发现顺序稳定选择；同一 `host:port` 的 HTTP/SOCKS 视图会合并为一个路由，避免协议视图抖动导致反复切换。
3. 每 30 秒只做一次单源轻量 IP 检查；IP、出口国家、代理开关或代理地址不变时不做任何测速。发生变化时完整检测一次、测速一次并应用结果。默认不设定时重测；如需周期校准可设置 `rebenchmark_interval`。
4. 选源规则是“国家优先，再测速”：先测出口国家的源；同国候选少于 3 个或全部失败时扩展到同地区，再扩展到全球。按 `吞吐量 / ln(1 + 延迟)` 排序，保留前 5 个可用源作为回退。
5. 代理开启时，为已管理下载工具写入代理配置；代理关闭或不可用时，恢复直连配置并用直连重新测速。
6. 所有变更自动完成，不需要交互确认；结果写入 systemd journal、状态文件和 `vpn-geo logs`。
7. 守护进程启动时先做一次单源轻量 IP 快检；出口未变时复用上次镜像选择对齐运行时代理文件、包装器和环境配置，不发起完整多源探测也不重新测速；因此重启或重新登录后 `/run/vpn-geo/proxy.env` 仍会恢复。

### 性能与流量

- 后台稳态每 30 秒只发一次单源 IP 请求；IP 不变时不测速，也不刷新大型镜像目录。
- 同一代理地址的 HTTP/SOCKS 候选按 `host:port` 合并；只有首选路由全部不可用时才回退到同端口的备用协议，因此双桌面代理配置不会把轮询流量翻倍。
- 如果环境变量或桌面代理已经给出端点，就跳过本机端口扫描；GNOME 也优先只查询 HTTP 代理。
- 发生 IP/代理变化后，默认最多比较 8 个候选、每个 2 次采样、每次最多 2 MiB、并发 2；单组理论上限约 32 MiB，可通过配置继续调低。
- 镜像目录缓存 24 小时；IP 变化只重新测速和切换源，不重复拉取大型官方目录。daemon 带单实例锁，重复启动不会叠加流量。
- 代理探测单次默认最多等 5 秒，假死代理会较快回退直连；如果代理出口 IP 高频旋转，可把 `stable_samples` 设为 `2`，只接受连续两次一致的 IP。
- daemon 使用较低 CPU/IO 优先级、内存上限和重启次数限制；配置错误不会无限重启。
- 系统助手保留运行目录，守护启动时自动恢复运行时文件，重启后 pacman/yay/paru 不会丢失代理而重新产生测速流量。

## 命令

```bash
vpn-geo status [--json] [--direct]       # 当前代理、出口国家、管理器状态、上次选择
vpn-geo scan [--json] [--direct]         # 立即检测、测速并应用
vpn-geo daemon                           # 后台监听代理/出口变化
vpn-geo mirrors list [--ecosystem npm]   # 查看内置、缓存和自定义源
vpn-geo mirrors refresh [--direct]       # 刷新官方动态镜像目录
vpn-geo doctor [--json]                  # 检查代理、出口、管理器与系统助手
vpn-geo logs [-n 100]                    # 查看 systemd 日志
vpn-geo restore --yes                    # 恢复首次接管前的配置
```

不带子命令时默认显示 `status`。全局参数支持 `-c/--config PATH` 与 `-v/--verbose`。

## 配置

无需配置文件即可运行，默认全部自动。完整示例见 [examples/config.toml](examples/config.toml)。

配置读取顺序：`--config` 指定文件；否则合并 `/etc/vpn-geo/config.toml` 与 `~/.config/vpn-geo/config.toml`，用户配置覆盖系统配置。

常用字段：

```toml
version = 5
poll_interval = "30s"
rebenchmark_interval = "0s"  # 0s 表示不周期重测
stable_samples = 1

[proxy]
# 留空自动发现；需要固定代理时可写：
# url = "http://127.0.0.1:7897"
scan_loopback = true
loopback_ports = [7890, 7891, 7897, 1080, 10808, 2080, 20171, 8080]

[benchmark]
candidate_limit = 8
samples = 2
request_timeout = "8s"
download_bytes = 2097152
parallel = 2

[managers]
enabled = []          # 留空表示管理全部已安装管理器
apply_system = true
apply_user = true
```

自定义源通过 `[[mirrors]]` 添加，可指定 `ecosystem`、`target`、`name`、`country_code`、`base_url`、`test_url`、`priority` 与 `enabled`。旧版 1.x–4.x 配置中的 `[[mirrors]]` 可导入，旧 VPN `[[nodes]]` 会被忽略。

## 镜像目录

不再硬编码少量固定源：

- Arch：从 [官方镜像状态](https://archlinux.org/mirrors/status/json/) 动态获取全部活跃 HTTPS 源；实测可得到 400+ 个源、覆盖 60+ 个国家。
- Fedora：从现有 repo 的 MirrorManager metalink/mirrorlist 解析 HTTPS 镜像及国家信息。
- Debian / Ubuntu：内置跨区域源，并可从 Ubuntu/Debian 官方镜像列表刷新。
- openSUSE：从现有 repo 的 MirrorCache mirrorlist 解析镜像和国家。
- npm / pnpm / yarn：内置官方 npmjs、yarnpkg 及 npmmirror、腾讯、华为等区域 registry，可自定义扩展。

## 安装

### curl 一键安装（systemd Linux）

支持 `x86_64`、`aarch64`、`armv7`，自动识别当前架构并安装与发行版无关的通用二进制：

```bash
curl -fsSL https://github.com/zhangyucheng1014-dev/vpn-geo/releases/latest/download/vpn-geo-install.sh | sudo bash
```

需要固定版本时，将 URL 中的 `latest/download` 换成对应标签，例如：

```bash
curl -fsSL https://github.com/zhangyucheng1014-dev/vpn-geo/releases/download/v5.0.4/vpn-geo-install.sh | sudo bash
```

安装脚本本身只是一个下载和执行入口：它会下载当前架构的 Release 压缩包，核对 `.sha256` 校验值，执行一次二进制 `--version` 检查，再安装 `/usr/bin/vpn-geo`、systemd 单元和 tmpfiles 配置。启用系统助手和全局用户服务后，如果当前登录会话可用，会直接重启用户守护进程；否则下次桌面登录自动启动。

如果当前终端配置了 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`，即使通过 `sudo bash` 执行，脚本也会从 `sudo` 调用进程恢复这些代理变量，使 Release 下载同样走当前代理；其他环境变量不会被带入 root 进程。

如果希望先检查脚本内容再运行：

```bash
curl -fsSL https://github.com/zhangyucheng1014-dev/vpn-geo/releases/latest/download/vpn-geo-install.sh -o /tmp/vpn-geo-install.sh
less /tmp/vpn-geo-install.sh
sudo bash /tmp/vpn-geo-install.sh
```

### Arch Linux

```bash
makepkg -si
```

`PKGBUILD` 会安装：

- `/usr/bin/vpn-geo`
- `/usr/lib/systemd/system/vpn-geo-helper.service`（受限 root 系统助手）
- `/usr/lib/systemd/user/vpn-geo.service`（用户级检测/测速守护）
- `/usr/lib/tmpfiles.d/vpn-geo.conf`

安装脚本会自动启用系统助手；用户级服务通过 `/etc/systemd/user/default.target.wants` 全局启用。安装完成后运行时不请求 sudo/polkit。

安装后系统助手随开机启动，用户级守护会随桌面登录自动启动并常驻后台，不弹窗、不需要终端保持打开。当前会话如需立即启动可执行：

```bash
systemctl --user daemon-reload
systemctl --user start vpn-geo.service
```

### 其他发行版

可以通过上面的 `curl` 脚本通用安装。仓库同时提供 `packaging/debian/` 与 `packaging/rpm/vpn-geo.spec` 打包模板；也可以从源码构建：

```bash
cargo build --locked --workspace --release
sudo install -Dm755 target/release/vpn-geo /usr/bin/vpn-geo
```

无人值守运行需要按发行版安装并启用 `packaging/vpn-geo-helper.service` 和 `packaging/vpn-geo.service`。

`curl` 安装不写入发行版软件包数据库。卸载前先停止服务并清理文件：

```bash
sudo systemctl disable --now vpn-geo-helper.service
sudo systemctl --global disable vpn-geo.service
systemctl --user disable --now vpn-geo.service
sudo rm -f /usr/bin/vpn-geo /usr/lib/systemd/system/vpn-geo-helper.service \
  /usr/lib/systemd/user/vpn-geo.service /usr/lib/tmpfiles.d/vpn-geo.conf
sudo rm -rf /usr/share/doc/vpn-geo
sudo systemctl daemon-reload
```

如需先恢复 vpn-geo 接管前的镜像配置，在卸载前运行 `vpn-geo restore --yes`。

## 安全与恢复

- 系统助手只接受固定 JSON 协议，通过 root:wheel/sudo 权限的 Unix socket 通信；运行时代理文件权限为 `0640`（无可用组时为 `0600`）。
- 所有系统与用户配置修改都通过临时文件原子替换，首次接管前保存备份和 manifest；`vpn-geo restore --yes` 可完整恢复。
- 只修改官方仓库配置，不触碰第三方仓库；apt 的 security 仓库和 `ubuntu-ports` 会跳过。
- 状态文件只保存出口国家和出口 IP 的 SHA-256 前 16 位，不保存公网 IP 原文；日志中的代理凭据会脱敏。
- 镜像同步与测速默认只读；只有 `scan`、`daemon`、`mirrors refresh` 会更新缓存，`scan/daemon` 才会写配置。

## 构建与验证

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo build --locked --workspace --release
```

完整变更说明见 [CHANGELOG.md](CHANGELOG.md)；项目使用 [MIT License](LICENSE)。

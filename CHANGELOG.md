# Changelog

## 5.0.5 — 2026-12-19

### 修复与策略完善

- 守护进程统一为明确事件状态机：开机、代理开启/恢复、代理地址变化、代理出口 IP 变化、代理关闭/节点不可达及直连公网 IP 变化时各完整测速一次；稳态下出口不变不做测速和配置改写。
- 健康代理下只探测并记住代理出口 IP 和代理地址，不再让直连探测参与变化判断；GeoIP 多源检测固定使用配置顺序中的首个 IP 摘要，避免直连 IPv4/IPv6 或多源差异把“未变化”误判成反复切换。
- 代理关闭或节点不可达时先短间隔确认再回退，避免 Clash 启动、切节点或单次超时造成抖动和开机双重测速；直连也不可达时保持原配置继续重试。代理恢复时立即切回代理，不要求出口 IP 必须与断线前不同。
- 全量测速只有成功写回状态后才确认新出口；扫描失败不会消耗这次变化，下一次轮询会继续重试。
- 镜像候选池改为“出口国保留 3 个槽位 + 同地区不同国家（按可用镜像数量排序）+ 跨地区代表”，并保留上次选中源参与复测；曾直连过时还会记住直连出口国家并加入代理模式候选，代理健康时仍不重新探测本地 IP。按实测吞吐/延迟选最快源，避免出口国家镜像普遍很慢时把下载锁死在慢源。
- Arch 测速地址从约 131 KB 的 `core.db.tar.gz` 改为 `extra.db.tar.gz`，并将默认单次样本上限从 2 MiB 调整为 1 MiB（每组 2 次采样理论上限约 16 MiB），既避免小文件延迟主导排名，也缩短代理切换时的占网时间。
- 测速采样改为“首轮成功、后续采样超时则保留已完成结果”，不再因为第二轮抖动把可用镜像整个丢弃，提升回退源完整性。

### 验证

- 单元测试增至 86 项并全部通过，覆盖开机复用、代理开关、代理地址变化、代理出口 IP 变化、直连公网 IP 变化、节点连续失败确认后回退、代理恢复、扫描失败重试及开机代理晚启动宽限。
- 验证健康代理下不发起直连 IP 查询、全量/快检 IP 摘要一致、跨区域候选池会包含同区其他国家及已记住的直连国家候选。
- 通过本机真实代理链路验证：开机快检出口未变时不触发完整测速；同代理下 `pacman` 从约 1.3 MB/s 的 JP 慢源切换到约 35.7 MB/s 的 JLU 源，全量扫描由约 70 秒缩短至约 21 秒。

## 5.0.4 — 2026-12-19

### 修复

- 修复系统助手重启或主机重启后 `/run/vpn-geo/proxy.env` 消失、而守护因出口未变化跳过应用，导致 `pacman` / `yay` / `paru` 包装器失去代理的问题。
- 守护启动时若出口与上次一致，会复用上次镜像选择直接对齐运行时代理文件、包装器、环境和镜像配置；启动阶段只做一次单源轻量 IP 快检，不发起完整多源探测、不重新测速、也不刷新镜像目录。
- 系统助手单元新增 `RuntimeDirectoryPreserve=yes`，避免助手重启清空运行目录。

### 验证

- 新增“启动对齐不产生完整探测/测速”单元测试，确认仍然下发用户与系统代理计划。
- 通过真实升级链路验证：升级后 `/run/vpn-geo/proxy.env` 恢复、`/run` 保留，且上次扫描时间不变。

## 5.0.3 — 2026-12-19

### 修复

- `curl ... | sudo bash` 安装时，即使 `sudo` 清空了代理环境变量，安装脚本也会从调用它的 `sudo` 进程环境中恢复 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`（含小写形式），让 Release 压缩包下载也走用户当前代理，避免 GitHub 下载变慢或失败。
- 只读取并导出上述 8 个代理变量，且不覆盖脚本内已显式设置的值；不会把其他用户环境变量带入 root 进程。

### 验证

- 模拟 `sudo` 清空环境变量后验证代理变量恢复和显式值优先逻辑。
- 通过真实 `curl ... | sudo bash` 链路验证一键升级。

## 5.0.2 — 2026-12-19

### 修复

- 代理候选在同优先级内改为按发现顺序稳定选择，不再因延迟微小波动在 GNOME/KDE 等候选间来回切换。
- 同一 `host:port` 的 HTTP/SOCKS 候选合并为一个路由：默认只探测首选方案，所有首选路由不可用时才回退到同端口备用方案，避免双写法把每 30 秒轮询流量翻倍。
- 出口观测标识改用 `host:port`（不包含代理协议），同一代理端口的不同协议视图不再被误判为代理切换并触发全量测速。
- 默认 GeoIP 源更新为无需密钥的 HTTPS 接口 `ipwho.is`、`api.ip.sb` 与 `free.freeipapi.com`，并支持 freeipapi 的 `ipAddress` 字段；修复 `ipapi.co` 限流与 `ip-api.com` HTTPS 403 导致的共识降级警告。

### 验证

- 新增同优先级稳定选择、同端口跨协议只探测一次、观测标识忽略协议以及 freeipapi 响应解析测试。
- 在开启 KDE/GNOME 双代理视图的本机环境中验证长时间稳态轮询不再重复测速。

## 5.0.1 — 2026-12-19

### 修复

- 修复 Arch `PKGBUILD` 在开启 makepkg `-flto=auto` / `CFLAGS` 时触发 `ring` 静态符号链接失败的问题。
- 在 `build()` 与 `check()` 中为 Rust/cc 构建清空 makepkg 的 C/C++ 编译与 LTO 环境变量；GitHub 三平台 release 二进制和运行行为不变。
- 修正 Release 压缩包内 `vpn-geo.service` 的可执行路径，使其与 `/usr/bin/vpn-geo` 一致。

### 新增

- 新增 `packaging/install.sh`，Release 自动生成 `vpn-geo-install.sh` 与 `.sha256`。
- 支持 `curl -fsSL .../vpn-geo-install.sh | sudo bash` 一键安装：自动识别 `amd64` / `arm64` / `armv7`、校验压缩包 SHA-256、核对二进制版本、启用系统助手与全局用户守护，并在当前登录会话可用时直接启动用户服务。

## 5.0.0 — 2026-12-19

### 完全重写

`vpn-geo` 从 1.x 的 Go/NetworkManager VPN 节点优先级工具重写为 Rust 5.0 的代理感知跨发行版镜像加速器。

- 移除 NetworkManager、D-Bus、`nmcli`、VPN profile UUID、节点自动连接优先级和旧 `[[nodes]]` 逻辑。
- 重写为 `domain / app / infra / cli` 四层 Cargo workspace，业务规则与系统 I/O 分离。
- 新增受限 root 系统助手、用户级 systemd 守护进程、单实例锁、原子写入、备份 manifest 与完整恢复。
- 保留旧配置中可导入的 `[[mirrors]]`，旧 VPN `[[nodes]]` 会被忽略。

### 代理与 IP 变动检测

- 自动发现代理顺序：显式配置、代理环境变量、GNOME/KDE/openSUSE 系统代理、常见本机回环端口。
- 支持 HTTP、HTTPS、SOCKS5；不依赖 Clash/Mihomo 控制接口。
- 后台稳态每 30 秒只执行一次单源 IP 快检；IP、出口国家或代理状态不变时不做完整测速。
- IP 或代理变化时只完整检测一次；镜像是国家优先、再按延迟与下载吞吐综合评分选最快。
- 默认关闭周期重测；镜像目录缓存 24 小时，IP 变化不重复拉取大型官方目录。
- 代理探测单次最多等待 5 秒；代理假死时自动回退直连。

### 下载工具与镜像

- Arch：`pacman`、`yay`、`paru`；管理 mirrorlist 与代理环境包装器。AUR 无独立镜像列表，只管理代理。
- Debian/Ubuntu：`apt`；只重写官方非 security 源，保留第三方仓库和 `ubuntu-ports`。
- Fedora/RHEL：`dnf`；从 MirrorManager metalink/mirrorlist 获取 HTTPS 镜像并按 repo 覆盖。
- openSUSE：`zypper`；从 MirrorCache 获取候选并管理 `/etc/sysconfig/proxy`。
- Node.js：`npm`、`pnpm`、`yarn`（v1 与 Berry），支持官方、npmmirror、腾讯、华为等 registry。
- Arch 官方目录实测获取 380+ 个去重 HTTPS 镜像，覆盖 60+ 个国家；目录响应上限 16 MiB。

### 性能与稳定性

- 默认测速最多 8 个候选（实际按同国候选数量动态取 3–8 个）、2 次采样、每次最多 2 MiB、并发 2。
- 代理端口保持存活时，按目标 + URL 去重，避免同一镜像被重复测速。
- daemon 单实例锁与 scan 文件锁，避免重复常驻或并发扫描放大流量。
- systemd 服务使用低 CPU/IO 优先级、内存上限、重启次数限制和 `RestartPreventExitStatus=2`。
- 运行时代理文件权限为 `0640`（无可用特权组时为 `0600`）；日志中代理凭据脱敏；状态只保存出口 IP 哈希前缀。
- 隔离压力测试：稳态约 5.4 MiB RSS；重复 daemon 被拒绝；8 个并发 scan 仅 1 个执行；代理假死约 5 秒回退直连。

### 打包与发布

- 提供 Arch `PKGBUILD` / `.SRCINFO`、Debian 打包模板、RPM spec 和 systemd 单元。
- 发布包包含 Linux `amd64`、`arm64`、`armv7` 二进制、示例配置、服务单元与 SHA-256 校验文件。
- 安装后系统助手随开机启动，用户级服务在桌面登录时自动常驻后台，不弹窗、不依赖终端。

### 验证

- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --workspace --all-targets`（65 项测试）
- `cargo build --locked --workspace --release`
- 隔离代理/GeoIP 模拟、并发扫描、重复 daemon、代理黑洞与 IP 抖动测试

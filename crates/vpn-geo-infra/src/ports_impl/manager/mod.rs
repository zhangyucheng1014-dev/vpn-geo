use std::{
    env, fs,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use vpn_geo_app::{
    AppResult,
    ports::{ManagerApplyPlan, ManagerGateway},
};
use vpn_geo_domain::model::{ApplyReport, Ecosystem, ManagerStatus, SelectionResult};

use super::backup::FileManager;
use super::layout::{Scope, SystemLayout, command_in_path};

pub(crate) mod apt;
pub(crate) mod dnf;
mod env_files;
mod js;
mod pacman;
pub(crate) mod zypper;

#[derive(Clone, Debug)]
pub struct SystemManagerGateway {
    layout: SystemLayout,
}

impl SystemManagerGateway {
    pub fn new(layout: SystemLayout) -> Self {
        Self { layout }
    }
}

#[derive(Clone, Debug)]
pub struct UserManagerGateway {
    layout: SystemLayout,
}

impl UserManagerGateway {
    pub fn new(layout: SystemLayout) -> Self {
        Self { layout }
    }
}

#[async_trait]
impl ManagerGateway for SystemManagerGateway {
    async fn detect(&self) -> AppResult<Vec<Ecosystem>> {
        Ok(installed_system(&self.layout))
    }

    async fn status(&self) -> AppResult<Vec<ManagerStatus>> {
        let fm = FileManager::load(&self.layout, Scope::System).ok();
        let proxy_env = proxy_env_active(&self.layout);
        let pacman_mirror = pacman::current_mirror(&self.layout);
        let apt_mirror = apt::current_mirror(&self.layout);
        let dnf_mirror = dnf::current_mirror(&self.layout);
        let zypper_mirror = zypper::current_mirror(&self.layout);
        let installed = installed_system(&self.layout);
        let mut statuses = Vec::new();
        for manager in [
            Ecosystem::Pacman,
            Ecosystem::Yay,
            Ecosystem::Paru,
            Ecosystem::Apt,
            Ecosystem::Dnf,
            Ecosystem::Zypper,
        ] {
            let is_installed = installed.contains(&manager);
            let paths = system_paths(&self.layout, manager);
            let managed = fm
                .as_ref()
                .is_some_and(|fm| paths.iter().any(|path| fm.is_managed(path)));
            let current_mirror = match manager {
                Ecosystem::Pacman | Ecosystem::Yay | Ecosystem::Paru => pacman_mirror.clone(),
                Ecosystem::Apt => apt_mirror.clone(),
                Ecosystem::Dnf => dnf_mirror.clone(),
                Ecosystem::Zypper => zypper_mirror.clone(),
                _ => None,
            };
            let proxy_configured = match manager {
                Ecosystem::Pacman | Ecosystem::Yay | Ecosystem::Paru => proxy_env,
                Ecosystem::Apt => file_contains_any(
                    &self.layout.path("/etc/apt/apt.conf.d/99vpn-geo"),
                    &[
                        "Acquire::http::Proxy \"http",
                        "Acquire::https::Proxy \"http",
                        "socks5://",
                    ],
                ),
                Ecosystem::Dnf => file_contains_proxy_value(&self.layout.path("/etc/dnf/dnf.conf")),
                Ecosystem::Zypper => file_contains_any(
                    &self.layout.path("/etc/sysconfig/proxy"),
                    &["PROXY_ENABLED=\"yes\"", "PROXY_ENABLED='yes'"],
                ),
                _ => false,
            };
            let config_path = paths
                .first()
                .map(|path| path.to_string_lossy().into_owned());
            let mut notes = Vec::new();
            if managed {
                notes.push("managed files present".to_owned());
            }
            statuses.push(ManagerStatus {
                manager,
                installed: is_installed,
                managed,
                proxy_configured,
                config_path,
                current_mirror,
                notes,
            });
        }
        Ok(statuses)
    }

    async fn apply(&self, plan: &ManagerApplyPlan) -> AppResult<Vec<ApplyReport>> {
        let managers = dedup(
            plan.managers
                .iter()
                .copied()
                .filter(|manager| manager.is_system_level())
                .collect(),
        );
        if managers.is_empty() {
            return Ok(Vec::new());
        }
        let mut fm = FileManager::load(&self.layout, Scope::System)?;
        let env_changed = env_files::apply_system(&mut fm, &self.layout, plan.proxy.as_ref())?;

        let pacman_selection = first_selection(plan, Ecosystem::Pacman);
        let needs_pacman = managers.iter().any(|manager| {
            matches!(
                manager,
                Ecosystem::Pacman | Ecosystem::Yay | Ecosystem::Paru
            )
        });
        let (pacman_changed, pacman_summary) = if needs_pacman {
            match pacman_selection {
                Some(selection) => pacman::apply(&mut fm, &self.layout, selection)?,
                None => (
                    false,
                    "proxy environment updated; no pacman mirror selection".to_owned(),
                ),
            }
        } else {
            (false, String::new())
        };
        let (apt_changed, apt_summary) = if managers.contains(&Ecosystem::Apt) {
            apt::apply(&mut fm, &self.layout, plan)?
        } else {
            (false, String::new())
        };
        let (dnf_changed, dnf_summary) = if managers.contains(&Ecosystem::Dnf) {
            dnf::apply(&mut fm, &self.layout, plan)?
        } else {
            (false, String::new())
        };
        let (zypper_changed, zypper_summary) = if managers.contains(&Ecosystem::Zypper) {
            zypper::apply(&mut fm, &self.layout, plan)?
        } else {
            (false, String::new())
        };

        let mut reports = Vec::new();
        for manager in managers {
            let (changed, summary) = match manager {
                Ecosystem::Pacman => (env_changed || pacman_changed, pacman_summary.clone()),
                Ecosystem::Yay | Ecosystem::Paru => (
                    env_changed || pacman_changed,
                    if pacman_changed {
                        format!("proxy wrapper updated; {pacman_summary}")
                    } else {
                        "proxy wrapper and environment updated".to_owned()
                    },
                ),
                Ecosystem::Apt => (env_changed || apt_changed, apt_summary.clone()),
                Ecosystem::Dnf => (env_changed || dnf_changed, dnf_summary.clone()),
                Ecosystem::Zypper => (env_changed || zypper_changed, zypper_summary.clone()),
                _ => continue,
            };
            reports.push(ApplyReport {
                manager,
                changed,
                summary,
            });
        }
        Ok(reports)
    }

    async fn restore(&self) -> AppResult<Vec<ApplyReport>> {
        let mut fm = FileManager::load(&self.layout, Scope::System)?;
        let restored = fm.restore_all()?;
        let mut managers = installed_system(&self.layout);
        if managers.is_empty() && !restored.is_empty() {
            managers = vec![
                Ecosystem::Pacman,
                Ecosystem::Apt,
                Ecosystem::Dnf,
                Ecosystem::Zypper,
            ];
        }
        Ok(managers
            .into_iter()
            .map(|manager| ApplyReport {
                manager,
                changed: !restored.is_empty(),
                summary: if restored.is_empty() {
                    "nothing to restore".to_owned()
                } else {
                    format!("restored {} managed file(s)", restored.len())
                },
            })
            .collect())
    }
}

#[async_trait]
impl ManagerGateway for UserManagerGateway {
    async fn detect(&self) -> AppResult<Vec<Ecosystem>> {
        Ok(installed_user(&self.layout))
    }

    async fn status(&self) -> AppResult<Vec<ManagerStatus>> {
        let fm = FileManager::load(&self.layout, Scope::User).ok();
        let installed = installed_user(&self.layout);
        let npm_mirror = js::current_npm_registry(&self.layout);
        let yarn_mirror = js::current_yarn_registry(&self.layout);
        let npm_proxy = js::npm_proxy_configured(&self.layout);
        let yarn_proxy = js::yarn_proxy_configured(&self.layout);
        let mut statuses = Vec::new();
        for manager in [Ecosystem::Npm, Ecosystem::Pnpm, Ecosystem::Yarn] {
            let paths = user_paths(&self.layout, manager);
            let managed = fm
                .as_ref()
                .is_some_and(|fm| paths.iter().any(|path| fm.is_managed(path)));
            let (current_mirror, proxy_configured) = match manager {
                Ecosystem::Npm | Ecosystem::Pnpm => (npm_mirror.clone(), npm_proxy),
                Ecosystem::Yarn => (yarn_mirror.clone(), yarn_proxy),
                _ => (None, false),
            };
            statuses.push(ManagerStatus {
                manager,
                installed: installed.contains(&manager),
                managed,
                proxy_configured,
                config_path: paths
                    .first()
                    .map(|path| path.to_string_lossy().into_owned()),
                current_mirror,
                notes: Vec::new(),
            });
        }
        Ok(statuses)
    }

    async fn apply(&self, plan: &ManagerApplyPlan) -> AppResult<Vec<ApplyReport>> {
        let managers = dedup(
            plan.managers
                .iter()
                .copied()
                .filter(|manager| manager.is_user_level())
                .collect(),
        );
        if managers.is_empty() {
            return Ok(Vec::new());
        }
        let mut fm = FileManager::load(&self.layout, Scope::User)?;
        let env_changed = env_files::apply_user(&mut fm, &self.layout, plan.proxy.as_ref())?;

        let npm_selection = managers.iter().find_map(|manager| {
            matches!(manager, Ecosystem::Npm | Ecosystem::Pnpm)
                .then(|| first_selection(plan, *manager))
                .flatten()
        });
        let (npm_changed, npm_summary) = if managers
            .iter()
            .any(|manager| matches!(manager, Ecosystem::Npm | Ecosystem::Pnpm))
        {
            js::apply_npm(&mut fm, &self.layout, npm_selection, plan.proxy.as_ref())?
        } else {
            (false, String::new())
        };
        let (yarn_changed, yarn_summary) = if managers.contains(&Ecosystem::Yarn) {
            js::apply_yarn(
                &mut fm,
                &self.layout,
                first_selection(plan, Ecosystem::Yarn),
                plan.proxy.as_ref(),
            )?
        } else {
            (false, String::new())
        };

        Ok(managers
            .into_iter()
            .map(|manager| match manager {
                Ecosystem::Npm | Ecosystem::Pnpm => ApplyReport {
                    manager,
                    changed: env_changed || npm_changed,
                    summary: npm_summary.clone(),
                },
                Ecosystem::Yarn => ApplyReport {
                    manager,
                    changed: env_changed || yarn_changed,
                    summary: yarn_summary.clone(),
                },
                _ => unreachable!("filtered to user-level managers"),
            })
            .collect())
    }

    async fn restore(&self) -> AppResult<Vec<ApplyReport>> {
        let mut fm = FileManager::load(&self.layout, Scope::User)?;
        let restored = fm.restore_all()?;
        let mut managers = installed_user(&self.layout);
        if managers.is_empty() && !restored.is_empty() {
            managers = vec![Ecosystem::Npm, Ecosystem::Pnpm, Ecosystem::Yarn];
        }
        Ok(managers
            .into_iter()
            .map(|manager| ApplyReport {
                manager,
                changed: !restored.is_empty(),
                summary: if restored.is_empty() {
                    "nothing to restore".to_owned()
                } else {
                    format!("restored {} managed file(s)", restored.len())
                },
            })
            .collect())
    }
}

fn installed_system(layout: &SystemLayout) -> Vec<Ecosystem> {
    let mut installed = Vec::new();
    if layout.path("/usr/bin/pacman").is_file()
        || layout.path("/etc/pacman.d/mirrorlist").exists()
        || layout.path("/etc/pacman.conf").exists()
        || binary_in_path(layout, "pacman")
    {
        installed.push(Ecosystem::Pacman);
    }
    if layout.path("/usr/bin/yay").is_file()
        || layout.path("/usr/local/bin/yay").is_file()
        || binary_in_path(layout, "yay")
    {
        installed.push(Ecosystem::Yay);
    }
    if layout.path("/usr/bin/paru").is_file()
        || layout.path("/usr/local/bin/paru").is_file()
        || binary_in_path(layout, "paru")
    {
        installed.push(Ecosystem::Paru);
    }
    if layout.path("/usr/bin/apt").is_file()
        || layout.path("/usr/bin/apt-get").is_file()
        || layout.path("/etc/apt").is_dir()
    {
        installed.push(Ecosystem::Apt);
    }
    if layout.path("/usr/bin/dnf").is_file()
        || layout.path("/usr/bin/dnf5").is_file()
        || layout.path("/etc/dnf").is_dir()
        || layout.path("/etc/yum.repos.d").is_dir()
    {
        installed.push(Ecosystem::Dnf);
    }
    if layout.path("/usr/bin/zypper").is_file() || layout.path("/etc/zypp").is_dir() {
        installed.push(Ecosystem::Zypper);
    }
    installed
}

fn installed_user(layout: &SystemLayout) -> Vec<Ecosystem> {
    let mut installed = Vec::new();
    if binary_in_path(layout, "npm") || layout.home_path(".npmrc").is_file() {
        installed.push(Ecosystem::Npm);
    }
    if binary_in_path(layout, "pnpm")
        || layout.home_path(".config/pnpm/rc").is_file()
        || layout.home_path(".config/pnpm/rc.yml").is_file()
    {
        installed.push(Ecosystem::Pnpm);
    }
    if binary_in_path(layout, "yarn")
        || layout.home_path(".yarnrc").is_file()
        || layout.home_path(".yarnrc.yml").is_file()
    {
        installed.push(Ecosystem::Yarn);
    }
    installed
}

fn binary_in_path(layout: &SystemLayout, name: &str) -> bool {
    path_detection_enabled(layout) && command_in_path(name)
}

fn path_detection_enabled(layout: &SystemLayout) -> bool {
    let real_home = env::var_os("HOME").map(PathBuf::from);
    layout.root() == Path::new("/") && real_home.as_deref() == Some(layout.home())
}

fn system_paths(layout: &SystemLayout, manager: Ecosystem) -> Vec<PathBuf> {
    let shared = vec![
        layout.runtime_env(),
        layout.path("/etc/profile.d/vpn-geo-proxy.sh"),
    ];
    let mut paths = match manager {
        Ecosystem::Pacman => vec![layout.pacman_mirrorlist()],
        Ecosystem::Yay => vec![layout.path("/usr/local/bin/yay")],
        Ecosystem::Paru => vec![layout.path("/usr/local/bin/paru")],
        Ecosystem::Apt => vec![layout.path("/etc/apt/apt.conf.d/99vpn-geo")],
        Ecosystem::Dnf => vec![
            layout.path("/etc/dnf/dnf.conf"),
            layout.path("/etc/dnf/repos.override.d/99-vpn-geo.repo"),
        ],
        Ecosystem::Zypper => vec![layout.path("/etc/sysconfig/proxy")],
        _ => Vec::new(),
    };
    paths.extend(shared);
    paths
}

fn user_paths(layout: &SystemLayout, manager: Ecosystem) -> Vec<PathBuf> {
    let env_paths = vec![
        layout.home_path(".config/environment.d/90-vpn-geo.conf"),
        layout.home_path(".config/vpn-geo/proxy.env"),
    ];
    let mut paths = match manager {
        Ecosystem::Npm | Ecosystem::Pnpm => vec![layout.home_path(".npmrc")],
        Ecosystem::Yarn => vec![layout.home_path(".yarnrc"), layout.home_path(".yarnrc.yml")],
        _ => Vec::new(),
    };
    paths.extend(env_paths);
    paths
}

fn first_selection(plan: &ManagerApplyPlan, ecosystem: Ecosystem) -> Option<&SelectionResult> {
    plan.selections
        .iter()
        .find(|selection| selection.ecosystem == ecosystem)
}

fn dedup(managers: Vec<Ecosystem>) -> Vec<Ecosystem> {
    let mut unique = Vec::new();
    for manager in managers {
        if !unique.contains(&manager) {
            unique.push(manager);
        }
    }
    unique
}

fn proxy_env_active(layout: &SystemLayout) -> bool {
    fs::read_to_string(layout.runtime_env())
        .map(|contents| {
            contents
                .lines()
                .any(|line| line.trim_start().starts_with("export http_proxy="))
        })
        .unwrap_or(false)
}

fn file_contains_any(path: &Path, needles: &[&str]) -> bool {
    fs::read_to_string(path)
        .map(|contents| needles.iter().any(|needle| contents.contains(needle)))
        .unwrap_or(false)
}

fn file_contains_proxy_value(path: &Path) -> bool {
    fs::read_to_string(path)
        .map(|contents| {
            contents.lines().any(|line| {
                let line = line.trim();
                line.strip_prefix("proxy=")
                    .is_some_and(|value| !value.trim().is_empty())
            })
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use vpn_geo_domain::model::{BenchmarkResult, MirrorCandidate, ProxyEndpoint, SelectionResult};

    fn selection(ecosystem: Ecosystem, base: &str) -> SelectionResult {
        SelectionResult {
            ecosystem,
            target: None,
            exit_country: Some("JP".to_owned()),
            proxied: true,
            tested: 1,
            selected: Some(BenchmarkResult {
                candidate: MirrorCandidate {
                    ecosystem,
                    target: None,
                    name: "fast".to_owned(),
                    country_code: "JP".to_owned(),
                    region: "asia".to_owned(),
                    base_url: base.to_owned(),
                    test_url: None,
                    priority: 100,
                    source: "test".to_owned(),
                    enabled: true,
                },
                latency_ms: Some(10.0),
                bytes: 100,
                mbps: 20.0,
                error: None,
            }),
            fallbacks: Vec::new(),
        }
    }

    #[tokio::test]
    async fn system_gateway_applies_and_restores_pacman_and_wrappers() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        for path in ["/usr/bin/pacman", "/usr/bin/yay"] {
            let full = layout.path(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, b"binary").unwrap();
        }
        let mirrorlist = layout.pacman_mirrorlist();
        fs::create_dir_all(mirrorlist.parent().unwrap()).unwrap();
        fs::write(&mirrorlist, "Server = https://old/$repo/os/$arch\n").unwrap();
        let gateway = SystemManagerGateway::new(layout.clone());
        let detected = gateway.detect().await.unwrap();
        assert!(detected.contains(&Ecosystem::Pacman));
        assert!(detected.contains(&Ecosystem::Yay));
        let plan = ManagerApplyPlan {
            proxied: true,
            proxy: Some(ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap()),
            managers: vec![Ecosystem::Pacman, Ecosystem::Yay],
            selections: vec![selection(
                Ecosystem::Pacman,
                "https://mirrors.tuna.tsinghua.edu.cn/archlinux",
            )],
        };
        let reports = gateway.apply(&plan).await.unwrap();
        assert_eq!(reports.len(), 2);
        assert!(
            fs::read_to_string(&mirrorlist)
                .unwrap()
                .contains("mirrors.tuna.tsinghua.edu.cn/archlinux")
        );
        assert!(layout.path("/usr/local/bin/yay").is_file());
        assert!(layout.path("/run/vpn-geo/proxy.env").is_file());
        let status = gateway.status().await.unwrap();
        let pacman = status
            .iter()
            .find(|item| item.manager == Ecosystem::Pacman)
            .unwrap();
        assert!(pacman.managed);
        assert!(pacman.proxy_configured);

        gateway.restore().await.unwrap();
        assert!(
            fs::read_to_string(&mirrorlist)
                .unwrap()
                .contains("https://old/")
        );
        assert!(!layout.path("/usr/local/bin/yay").exists());
    }

    #[tokio::test]
    async fn user_gateway_applies_npm_and_yarn_and_restores() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let layout = SystemLayout::new(temp.path(), &home);
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(".npmrc"), "fund=false\n").unwrap();
        fs::write(home.join(".yarnrc"), "save-exact true\n").unwrap();
        let gateway = UserManagerGateway::new(layout.clone());
        let plan = ManagerApplyPlan {
            proxied: true,
            proxy: Some(ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap()),
            managers: vec![Ecosystem::Npm, Ecosystem::Pnpm, Ecosystem::Yarn],
            selections: vec![
                selection(Ecosystem::Npm, "https://registry.npmmirror.com"),
                selection(Ecosystem::Yarn, "https://registry.yarnpkg.com"),
            ],
        };
        let reports = gateway.apply(&plan).await.unwrap();
        assert_eq!(reports.len(), 3);
        let npmrc = fs::read_to_string(home.join(".npmrc")).unwrap();
        assert!(npmrc.contains("fund=false"));
        assert!(npmrc.contains("registry=https://registry.npmmirror.com/"));
        let yarnrc = fs::read_to_string(home.join(".yarnrc")).unwrap();
        assert!(yarnrc.contains("registry \"https://registry.yarnpkg.com/\""));
        assert!(home.join(".config/environment.d/90-vpn-geo.conf").is_file());

        gateway.restore().await.unwrap();
        assert_eq!(
            fs::read_to_string(home.join(".npmrc")).unwrap(),
            "fund=false\n"
        );
        assert_eq!(
            fs::read_to_string(home.join(".yarnrc")).unwrap(),
            "save-exact true\n"
        );
    }
}

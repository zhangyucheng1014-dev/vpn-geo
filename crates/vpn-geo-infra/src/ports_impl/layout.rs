use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    System,
    User,
}

#[derive(Clone, Debug)]
pub struct SystemLayout {
    root: PathBuf,
    home: PathBuf,
}

impl SystemLayout {
    pub fn real() -> Self {
        let root = env::var_os("VPN_GEO_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let home = env::var_os("VPN_GEO_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        Self { root, home }
    }

    pub fn new(root: impl Into<PathBuf>, home: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            home: home.into(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn path(&self, absolute: &str) -> PathBuf {
        self.root.join(absolute.trim_start_matches('/'))
    }

    pub fn home_path(&self, relative: &str) -> PathBuf {
        self.home.join(relative.trim_start_matches('/'))
    }

    pub fn state_dir(&self) -> PathBuf {
        self.home_path(".local/state/vpn-geo")
    }

    pub fn system_state_dir(&self) -> PathBuf {
        self.path("/var/lib/vpn-geo")
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.path("/run/vpn-geo")
    }

    pub fn runtime_env(&self) -> PathBuf {
        self.runtime_dir().join("proxy.env")
    }

    pub fn helper_socket(&self) -> PathBuf {
        env::var_os("VPN_GEO_HELPER_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.runtime_dir().join("helper.sock"))
    }

    pub fn pacman_mirrorlist(&self) -> PathBuf {
        env::var_os("VPN_GEO_PACMAN_MIRRORLIST")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.path("/etc/pacman.d/mirrorlist"))
    }

    pub fn helper_group(&self) -> Option<String> {
        env::var("VPN_GEO_HELPER_GROUP")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                ["wheel", "sudo", "adm"].into_iter().find_map(|group| {
                    let output = std::process::Command::new("getent")
                        .args(["group", group])
                        .output()
                        .ok()?;
                    output.status.success().then(|| group.to_owned())
                })
            })
    }
}

pub fn pacman_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64".to_owned(),
        "aarch64" => "aarch64".to_owned(),
        "arm" => "armv7h".to_owned(),
        other => other.to_owned(),
    }
}

pub fn command_in_path(name: &str) -> bool {
    env::var_os("PATH")
        .map(|paths| {
            env::split_paths(&paths).any(|directory| {
                let candidate = directory.join(name);
                candidate.is_file()
            })
        })
        .unwrap_or(false)
}

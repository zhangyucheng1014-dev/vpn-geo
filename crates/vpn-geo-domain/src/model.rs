use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ecosystem {
    Pacman,
    Yay,
    Paru,
    Apt,
    Dnf,
    Zypper,
    Npm,
    Pnpm,
    Yarn,
}

impl Ecosystem {
    pub const ALL: [Self; 9] = [
        Self::Pacman,
        Self::Yay,
        Self::Paru,
        Self::Apt,
        Self::Dnf,
        Self::Zypper,
        Self::Npm,
        Self::Pnpm,
        Self::Yarn,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Yay => "yay",
            Self::Paru => "paru",
            Self::Apt => "apt",
            Self::Dnf => "dnf",
            Self::Zypper => "zypper",
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
        }
    }

    pub fn mirror_ecosystem(self) -> Option<Self> {
        match self {
            Self::Pacman | Self::Yay | Self::Paru => Some(Self::Pacman),
            Self::Apt | Self::Dnf | Self::Zypper | Self::Npm | Self::Pnpm | Self::Yarn => {
                Some(self)
            }
        }
    }

    pub fn is_user_level(self) -> bool {
        matches!(self, Self::Npm | Self::Pnpm | Self::Yarn)
    }

    pub fn is_system_level(self) -> bool {
        !self.is_user_level()
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|ecosystem| ecosystem.as_str().eq_ignore_ascii_case(value.trim()))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyScheme {
    Http,
    Https,
    Socks5,
}

impl ProxyScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Socks5 => "socks5",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct ProxyEndpoint {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl ProxyEndpoint {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("proxy URL is empty".to_owned());
        }
        let normalized = if trimmed.contains("://") {
            trimmed.to_owned()
        } else {
            format!("http://{trimmed}")
        };
        let parsed =
            Url::parse(&normalized).map_err(|error| format!("invalid proxy URL: {error}"))?;
        let scheme = match parsed.scheme().to_ascii_lowercase().as_str() {
            "http" => ProxyScheme::Http,
            "https" => ProxyScheme::Https,
            "socks5" | "socks5h" | "socks" => ProxyScheme::Socks5,
            other => return Err(format!("unsupported proxy scheme {other:?}")),
        };
        let host = parsed
            .host_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "proxy URL is missing a host".to_owned())?
            .to_owned();
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| "proxy URL is missing a port".to_owned())?;
        let username = (!parsed.username().is_empty()).then(|| parsed.username().to_owned());
        let password = parsed.password().map(str::to_owned);
        Ok(Self {
            scheme,
            host,
            port,
            username,
            password,
        })
    }

    pub fn to_url_string(&self) -> String {
        let authority_host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let mut raw = format!(
            "{}://{}:{}",
            self.scheme.as_str(),
            authority_host,
            self.port
        );
        if self.username.is_some() || self.password.is_some() {
            if let Ok(mut url) = Url::parse(&raw) {
                if let Some(username) = &self.username {
                    let _ = url.set_username(username);
                }
                if let Some(password) = &self.password {
                    let _ = url.set_password(Some(password));
                }
                return url.to_string().trim_end_matches('/').to_owned();
            }
            raw = format!(
                "{}://{}:{}@{}:{}",
                self.scheme.as_str(),
                self.username.as_deref().unwrap_or(""),
                self.password.as_deref().unwrap_or(""),
                authority_host,
                self.port
            );
        }
        raw
    }

    pub fn redacted(&self) -> String {
        let authority_host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.username.is_some() || self.password.is_some() {
            format!(
                "{}://***@{}:{}",
                self.scheme.as_str(),
                authority_host,
                self.port
            )
        } else {
            format!(
                "{}://{}:{}",
                self.scheme.as_str(),
                authority_host,
                self.port
            )
        }
    }

    pub fn route_id(&self) -> String {
        let authority_host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{authority_host}:{}", self.port)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProxySource {
    Config,
    Environment,
    Gnome,
    Kde,
    OpenSuse,
    Loopback,
}

impl ProxySource {
    pub fn priority(self) -> u8 {
        match self {
            Self::Config => 0,
            Self::Environment => 10,
            Self::Gnome | Self::Kde | Self::OpenSuse => 20,
            Self::Loopback => 30,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Environment => "environment",
            Self::Gnome => "gnome",
            Self::Kde => "kde",
            Self::OpenSuse => "opensuse",
            Self::Loopback => "loopback",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProxyCandidate {
    pub endpoint: ProxyEndpoint,
    pub source: ProxySource,
    pub priority: u8,
}

impl ProxyCandidate {
    pub fn new(endpoint: ProxyEndpoint, source: ProxySource) -> Self {
        Self {
            endpoint,
            source,
            priority: source.priority(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Location {
    pub country_code: String,
    pub latitude: f64,
    pub longitude: f64,
    pub source: String,
    pub agreement: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_hash: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GeoIpProbe {
    pub location: Location,
    pub latency_ms: f64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ObservationKey {
    pub proxied: bool,
    pub proxy: Option<String>,
    pub country_code: Option<String>,
    pub fingerprint: Option<String>,
}

impl ObservationKey {
    pub fn same_egress(&self, other: &Self) -> bool {
        if self.proxied != other.proxied || self.proxy != other.proxy {
            return false;
        }
        match (&self.fingerprint, &other.fingerprint) {
            (Some(left), Some(right)) => left == right,
            _ => self.country_code == other.country_code,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorCandidate {
    pub ecosystem: Ecosystem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub name: String,
    #[serde(default = "default_country")]
    pub country_code: String,
    #[serde(default = "default_region")]
    pub region: String,
    #[serde(alias = "url")]
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_url: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub source: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_country() -> String {
    "GLOBAL".to_owned()
}

fn default_region() -> String {
    "global".to_owned()
}

fn default_true() -> bool {
    true
}

impl MirrorCandidate {
    pub fn benchmark_url(&self) -> Option<&str> {
        self.test_url.as_deref().or(Some(self.base_url.as_str()))
    }

    pub fn identity(&self) -> (Option<&str>, &str) {
        (self.target.as_deref(), self.base_url.as_str())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BenchmarkResult {
    pub candidate: MirrorCandidate,
    pub latency_ms: Option<f64>,
    pub bytes: u64,
    pub mbps: f64,
    pub error: Option<String>,
}

impl BenchmarkResult {
    pub fn score(&self) -> f64 {
        if self.error.is_some() {
            return f64::NEG_INFINITY;
        }
        let latency = self.latency_ms.unwrap_or(1000.0).max(1.0);
        self.mbps / latency.ln_1p()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SelectionResult {
    pub ecosystem: Ecosystem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub exit_country: Option<String>,
    pub proxied: bool,
    pub tested: usize,
    pub selected: Option<BenchmarkResult>,
    #[serde(default)]
    pub fallbacks: Vec<BenchmarkResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApplyReport {
    pub manager: Ecosystem,
    pub changed: bool,
    pub summary: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ManagerStatus {
    pub manager: Ecosystem,
    pub installed: bool,
    pub managed: bool,
    pub proxy_configured: bool,
    pub config_path: Option<String>,
    pub current_mirror: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProxyView {
    pub active: bool,
    pub source: Option<ProxySource>,
    pub endpoint: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ScanReport {
    pub generated_at: u64,
    pub proxied: bool,
    pub proxy: ProxyView,
    pub exit_country: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub egress_latency_ms: f64,
    pub selections: Vec<SelectionResult>,
    pub applied: Vec<ApplyReport>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DaemonState {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub last_observation: Option<ObservationKey>,
    #[serde(default)]
    pub last_direct_country: Option<String>,
    #[serde(default)]
    pub last_report: Option<ScanReport>,
    #[serde(default)]
    pub last_benchmark_at: Option<u64>,
    #[serde(default)]
    pub catalog_refreshed_at: Option<u64>,
    #[serde(default)]
    pub catalog_cache: BTreeMap<String, Vec<MirrorCandidate>>,
}

fn default_schema() -> u32 {
    1
}

impl Default for DaemonState {
    fn default() -> Self {
        Self {
            schema_version: default_schema(),
            last_observation: None,
            last_direct_country: None,
            last_report: None,
            last_benchmark_at: None,
            catalog_refreshed_at: None,
            catalog_cache: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_url_redacts_credentials_and_round_trips() {
        let proxy = ProxyEndpoint::parse("socks5://alice:secret@127.0.0.1:7897").unwrap();
        assert_eq!(proxy.scheme, ProxyScheme::Socks5);
        assert_eq!(proxy.host, "127.0.0.1");
        assert_eq!(proxy.port, 7897);
        assert_eq!(proxy.redacted(), "socks5://***@127.0.0.1:7897");
        assert_eq!(proxy.route_id(), "127.0.0.1:7897");
        let reparsed = ProxyEndpoint::parse(&proxy.to_url_string()).unwrap();
        assert_eq!(reparsed.username.as_deref(), Some("alice"));
        assert_eq!(reparsed.password.as_deref(), Some("secret"));
    }

    #[test]
    fn proxy_route_id_ignores_scheme_and_credentials() {
        let http = ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap();
        let socks = ProxyEndpoint::parse("socks5://alice:secret@127.0.0.1:7897").unwrap();
        let other = ProxyEndpoint::parse("socks5://127.0.0.1:7890").unwrap();
        let ipv6 = ProxyEndpoint::parse("http://[::1]:7897").unwrap();
        assert_eq!(http.route_id(), socks.route_id());
        assert_ne!(http.route_id(), other.route_id());
        assert_eq!(ipv6.route_id(), "[::1]:7897");
    }

    #[test]
    fn bare_proxy_defaults_to_http() {
        let proxy = ProxyEndpoint::parse("127.0.0.1:7890").unwrap();
        assert_eq!(proxy.scheme, ProxyScheme::Http);
    }

    #[test]
    fn ecosystem_maps_aur_helpers_to_pacman_mirrors() {
        assert_eq!(Ecosystem::Yay.mirror_ecosystem(), Some(Ecosystem::Pacman));
        assert_eq!(Ecosystem::Paru.mirror_ecosystem(), Some(Ecosystem::Pacman));
        assert!(Ecosystem::Npm.is_user_level());
    }
}

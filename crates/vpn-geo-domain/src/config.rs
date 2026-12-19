use std::{collections::HashSet, time::Duration};

use serde::Deserialize;
use url::Url;

use crate::{
    DomainError, DomainResult,
    model::{Ecosystem, MirrorCandidate, ProxyEndpoint},
};

#[derive(Clone, Debug)]
pub struct Config {
    pub version: u32,
    pub poll_interval: Duration,
    pub rebenchmark_interval: Duration,
    pub stable_samples: usize,
    pub country_min_candidates: usize,
    pub fallback_count: usize,
    pub proxy: ProxyConfig,
    pub geoip: GeoIpConfig,
    pub benchmark: BenchmarkConfig,
    pub managers: ManagerConfig,
    pub mirrors: Vec<MirrorCandidate>,
}

#[derive(Clone, Debug)]
pub struct ProxyConfig {
    pub url: Option<ProxyEndpoint>,
    pub scan_loopback: bool,
    pub loopback_ports: Vec<u16>,
}

#[derive(Clone, Debug)]
pub struct GeoIpConfig {
    pub urls: Vec<String>,
    pub timeout: Duration,
    pub min_agreement: usize,
}

#[derive(Clone, Debug)]
pub struct BenchmarkConfig {
    pub candidate_limit: usize,
    pub samples: usize,
    pub request_timeout: Duration,
    pub download_bytes: u64,
    pub parallel: usize,
}

#[derive(Clone, Debug)]
pub struct ManagerConfig {
    pub enabled: Vec<Ecosystem>,
    pub apply_system: bool,
    pub apply_user: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 5,
            poll_interval: Duration::from_secs(30),
            rebenchmark_interval: Duration::ZERO,
            stable_samples: 1,
            country_min_candidates: 3,
            fallback_count: 4,
            proxy: ProxyConfig {
                url: None,
                scan_loopback: true,
                loopback_ports: vec![7890, 7891, 7897, 1080, 10808, 2080, 20171, 8080],
            },
            geoip: GeoIpConfig {
                urls: default_geoip_urls()
                    .iter()
                    .map(|value| (*value).to_owned())
                    .collect(),
                timeout: Duration::from_secs(10),
                min_agreement: 2,
            },
            benchmark: BenchmarkConfig {
                candidate_limit: 8,
                samples: 2,
                request_timeout: Duration::from_secs(8),
                download_bytes: 2 * 1024 * 1024,
                parallel: 2,
            },
            managers: ManagerConfig {
                enabled: Vec::new(),
                apply_system: true,
                apply_user: true,
            },
            mirrors: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    version: Option<u32>,
    poll_interval: Option<String>,
    rebenchmark_interval: Option<String>,
    stable_samples: Option<usize>,
    country_min_candidates: Option<usize>,
    fallback_count: Option<usize>,
    proxy: Option<RawProxy>,
    geoip: Option<RawGeoIp>,
    benchmark: Option<RawBenchmark>,
    managers: Option<RawManagers>,
    mirrors: Vec<RawMirror>,
    #[serde(rename = "settle_delay")]
    _settle_delay: Option<String>,
    #[serde(rename = "quiet_period")]
    _quiet_period: Option<String>,
    #[serde(rename = "nodes")]
    _legacy_nodes: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawProxy {
    url: Option<String>,
    scan_loopback: Option<bool>,
    loopback_ports: Option<Vec<u16>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawGeoIp {
    url: Option<String>,
    urls: Option<Vec<String>>,
    timeout: Option<String>,
    min_agreement: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawBenchmark {
    candidate_limit: Option<usize>,
    samples: Option<usize>,
    request_timeout: Option<String>,
    download_bytes: Option<u64>,
    parallel: Option<usize>,
    #[serde(rename = "candidate_countries")]
    _legacy_candidate_countries: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawManagers {
    enabled: Option<Vec<Ecosystem>>,
    apply_system: Option<bool>,
    apply_user: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawMirror {
    ecosystem: Option<Ecosystem>,
    target: Option<String>,
    name: Option<String>,
    country_code: Option<String>,
    region: Option<String>,
    base_url: Option<String>,
    url: Option<String>,
    test_url: Option<String>,
    priority: Option<i32>,
    source: Option<String>,
    enabled: Option<bool>,
    #[serde(rename = "kind")]
    _legacy_kind: Option<String>,
}

impl Config {
    pub fn parse(text: &str) -> DomainResult<Self> {
        Self::parse_overlay(None, Some(text))
    }

    pub fn parse_overlay(base: Option<&str>, user: Option<&str>) -> DomainResult<Self> {
        let mut merged = toml::Value::Table(toml::map::Map::new());
        for text in [base, user].into_iter().flatten() {
            if text.trim().is_empty() {
                continue;
            }
            let value: toml::Value = toml::from_str(text)
                .map_err(|error| DomainError::config(format!("parse TOML: {error}")))?;
            if !value.is_table() {
                return Err(DomainError::config("configuration root must be a table"));
            }
            merge_values(&mut merged, value);
        }
        let raw: RawConfig = merged
            .try_into()
            .map_err(|error| DomainError::config(format!("decode configuration: {error}")))?;
        Self::from_raw(raw)
    }

    fn from_raw(raw: RawConfig) -> DomainResult<Self> {
        let version = raw.version.unwrap_or(5);
        if version > 5 {
            return Err(DomainError::config(format!(
                "unsupported config version {version}"
            )));
        }
        let poll_interval = parse_duration(
            "poll_interval",
            raw.poll_interval.as_deref().unwrap_or("30s"),
        )?;
        if poll_interval < Duration::from_secs(1) {
            return Err(DomainError::config(
                "poll_interval must be at least one second",
            ));
        }
        let rebenchmark_interval = parse_duration(
            "rebenchmark_interval",
            raw.rebenchmark_interval.as_deref().unwrap_or("0s"),
        )?;
        let stable_samples = raw.stable_samples.unwrap_or(1).max(1);
        if stable_samples > 10 {
            return Err(DomainError::config("stable_samples must be at most 10"));
        }
        let country_min_candidates = raw.country_min_candidates.unwrap_or(3);
        if !(1..=20).contains(&country_min_candidates) {
            return Err(DomainError::config(
                "country_min_candidates must be between 1 and 20",
            ));
        }
        let fallback_count = raw.fallback_count.unwrap_or(4);
        if fallback_count > 10 {
            return Err(DomainError::config("fallback_count must be at most 10"));
        }

        let proxy_raw = raw.proxy.unwrap_or_default();
        let proxy_url = proxy_raw
            .url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ProxyEndpoint::parse)
            .transpose()
            .map_err(DomainError::config)?;
        let loopback_ports = proxy_raw
            .loopback_ports
            .unwrap_or_else(|| vec![7890, 7891, 7897, 1080, 10808, 2080, 20171, 8080]);
        if loopback_ports.len() > 64 {
            return Err(DomainError::config(
                "proxy.loopback_ports must contain at most 64 ports",
            ));
        }

        let geoip_raw = raw.geoip.unwrap_or_default();
        let mut urls = geoip_raw.urls.unwrap_or_default();
        if let Some(url) = geoip_raw.url {
            urls.insert(0, url);
        }
        if urls.is_empty() {
            urls = default_geoip_urls()
                .iter()
                .map(|value| (*value).to_owned())
                .collect();
        }
        if urls.is_empty() || urls.len() > 8 {
            return Err(DomainError::config("geoip needs between 1 and 8 sources"));
        }
        let mut seen_urls = HashSet::new();
        for url in &urls {
            validate_url("geoip source", url)?;
            if !seen_urls.insert(url.clone()) {
                return Err(DomainError::config(format!(
                    "duplicate GeoIP source: {url}"
                )));
            }
        }
        let min_agreement = geoip_raw.min_agreement.unwrap_or(2).clamp(1, urls.len());

        let benchmark_raw = raw.benchmark.unwrap_or_default();
        let candidate_limit = benchmark_raw.candidate_limit.unwrap_or(8);
        let samples = benchmark_raw.samples.unwrap_or(2);
        let request_timeout = parse_duration(
            "benchmark.request_timeout",
            benchmark_raw.request_timeout.as_deref().unwrap_or("8s"),
        )?;
        let download_bytes = benchmark_raw.download_bytes.unwrap_or(2 * 1024 * 1024);
        let parallel = benchmark_raw.parallel.unwrap_or(2);
        if !(1..=100).contains(&candidate_limit)
            || !(1..=20).contains(&samples)
            || request_timeout.is_zero()
            || download_bytes == 0
            || download_bytes > 1024 * 1024 * 1024
            || !(1..=32).contains(&parallel)
        {
            return Err(DomainError::config("benchmark values exceed safe limits"));
        }

        let managers_raw = raw.managers.unwrap_or_default();
        let enabled = managers_raw.enabled.unwrap_or_default();
        let mut seen_managers = HashSet::new();
        for manager in &enabled {
            if !seen_managers.insert(*manager) {
                return Err(DomainError::config(format!(
                    "managers.enabled repeats {}",
                    manager.as_str()
                )));
            }
        }

        let mut mirrors = Vec::new();
        let mut mirror_names = HashSet::new();
        for (index, mirror) in raw.mirrors.into_iter().enumerate() {
            let name = mirror.name.unwrap_or_default().trim().to_owned();
            let base_url = mirror
                .base_url
                .or(mirror.url)
                .unwrap_or_default()
                .trim()
                .to_owned();
            if name.is_empty() || base_url.is_empty() {
                return Err(DomainError::config(format!(
                    "mirrors[{index}] needs name and base_url/url"
                )));
            }
            let ecosystem = mirror.ecosystem.unwrap_or(Ecosystem::Pacman);
            let identity = format!("{}:{name}", ecosystem.as_str());
            if !mirror_names.insert(identity) {
                return Err(DomainError::config(format!(
                    "mirrors[{index}] repeats name {name:?} for {}",
                    ecosystem.as_str()
                )));
            }
            validate_url(&format!("mirrors[{index}].base_url"), &base_url)?;
            if let Some(test_url) = mirror.test_url.as_deref() {
                validate_url(&format!("mirrors[{index}].test_url"), test_url)?;
            }
            let (country_code, region) =
                resolve_country_region(mirror.country_code.as_deref(), mirror.region.as_deref());
            mirrors.push(MirrorCandidate {
                ecosystem,
                target: mirror.target.filter(|value| !value.trim().is_empty()),
                name,
                country_code,
                region,
                base_url,
                test_url: mirror.test_url.filter(|value| !value.trim().is_empty()),
                priority: mirror.priority.unwrap_or(100),
                source: mirror.source.unwrap_or_else(|| "config".to_owned()),
                enabled: mirror.enabled.unwrap_or(true),
            });
        }

        Ok(Self {
            version,
            poll_interval,
            rebenchmark_interval,
            stable_samples,
            country_min_candidates,
            fallback_count,
            proxy: ProxyConfig {
                url: proxy_url,
                scan_loopback: proxy_raw.scan_loopback.unwrap_or(true),
                loopback_ports,
            },
            geoip: GeoIpConfig {
                urls,
                timeout: parse_duration(
                    "geoip.timeout",
                    geoip_raw.timeout.as_deref().unwrap_or("10s"),
                )?,
                min_agreement,
            },
            benchmark: BenchmarkConfig {
                candidate_limit,
                samples,
                request_timeout,
                download_bytes,
                parallel,
            },
            managers: ManagerConfig {
                enabled,
                apply_system: managers_raw.apply_system.unwrap_or(true),
                apply_user: managers_raw.apply_user.unwrap_or(true),
            },
            mirrors,
        })
    }
}

fn merge_values(base: &mut toml::Value, overlay: toml::Value) {
    match (base, overlay) {
        (toml::Value::Table(base_table), toml::Value::Table(overlay_table)) => {
            for (key, value) in overlay_table {
                match base_table.get_mut(&key) {
                    Some(existing) => merge_values(existing, value),
                    None => {
                        base_table.insert(key, value);
                    }
                }
            }
        }
        (base_value, overlay_value) => *base_value = overlay_value,
    }
}

fn resolve_country_region(
    country_code: Option<&str>,
    legacy_region: Option<&str>,
) -> (String, String) {
    if let Some(country) = country_code {
        let country = country.trim().to_ascii_uppercase();
        let region = crate::catalog::region_for_country(&country).to_owned();
        return (country, region);
    }
    if let Some(region) = legacy_region {
        let normalized = region.trim().to_ascii_lowercase();
        let country = match normalized.as_str() {
            "cn" | "china" => "CN",
            "hk" | "hongkong" | "hong-kong" => "HK",
            "jp" | "japan" => "JP",
            "us" | "usa" => "US",
            "sg" | "singapore" => "SG",
            "de" | "germany" => "DE",
            "gb" | "uk" => "GB",
            "fr" | "france" => "FR",
            "global" | "all" => "GLOBAL",
            _ if normalized.len() == 2 => {
                return (normalized.to_ascii_uppercase(), "global".to_owned());
            }
            _ => "GLOBAL",
        };
        return (
            country.to_owned(),
            crate::catalog::region_for_country(country).to_owned(),
        );
    }
    ("GLOBAL".to_owned(), "global".to_owned())
}

pub fn default_geoip_urls() -> &'static [&'static str] {
    &[
        "https://ipwho.is/",
        "https://ipapi.co/json/",
        "https://ip-api.com/json/?fields=status,countryCode,lat,lon,query,message",
    ]
}

pub fn parse_duration(field: &str, value: &str) -> DomainResult<Duration> {
    let value = value.trim();
    let (number, unit) = match value.find(|character: char| character.is_ascii_alphabetic()) {
        Some(index) => (&value[..index], &value[index..]),
        None => (value, "s"),
    };
    let number: f64 = number
        .parse()
        .map_err(|_| DomainError::config(format!("{field} must be a non-negative duration")))?;
    let multiplier = match unit {
        "ns" => 1e-9,
        "us" | "µs" => 1e-6,
        "ms" => 1e-3,
        "s" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => {
            return Err(DomainError::config(format!(
                "{field} has an unsupported duration unit"
            )));
        }
    };
    let seconds = number * multiplier;
    if !seconds.is_finite() || seconds < 0.0 || seconds > 30.0 * 86400.0 {
        return Err(DomainError::config(format!(
            "{field} must be between 0 and 30 days"
        )));
    }
    Ok(Duration::from_secs_f64(seconds))
}

pub fn validate_url(field: &str, raw: &str) -> DomainResult<()> {
    let parsed = Url::parse(raw)
        .map_err(|_| DomainError::config(format!("{field} must be an absolute http(s) URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(DomainError::config(format!(
            "{field} must be an absolute http(s) URL"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_proxy_and_mirror_focused() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.version, 5);
        assert_eq!(config.poll_interval, Duration::from_secs(30));
        assert_eq!(config.rebenchmark_interval, Duration::ZERO);
        assert_eq!(config.stable_samples, 1);
        assert_eq!(config.geoip.urls.len(), 3);
        assert_eq!(config.benchmark.candidate_limit, 8);
        assert_eq!(config.benchmark.samples, 2);
        assert_eq!(config.benchmark.download_bytes, 2 * 1024 * 1024);
        assert_eq!(config.benchmark.parallel, 2);
        assert!(config.proxy.scan_loopback);
        assert!(config.mirrors.is_empty());
    }

    #[test]
    fn overlay_replaces_arrays_and_merges_tables() {
        let base = r#"
poll_interval = "45s"
[proxy]
scan_loopback = true
[benchmark]
samples = 5
"#;
        let user = r#"
[proxy]
url = "http://127.0.0.1:7897"
[benchmark]
samples = 2
"#;
        let config = Config::parse_overlay(Some(base), Some(user)).unwrap();
        assert_eq!(config.poll_interval, Duration::from_secs(45));
        assert_eq!(
            config.proxy.url.unwrap().to_url_string(),
            "http://127.0.0.1:7897"
        );
        assert_eq!(config.benchmark.samples, 2);
    }

    #[test]
    fn legacy_vpn_nodes_are_ignored_while_mirrors_are_imported() {
        let text = r#"
version = 4
settle_delay = "3s"
[[nodes]]
name = "old"
uuid = "uuid"
country = "JP"
[[mirrors]]
name = "tuna"
kind = "pacman"
region = "cn"
url = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch"
test_url = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db.tar.gz"
"#;
        let config = Config::parse(text).unwrap();
        assert_eq!(config.mirrors.len(), 1);
        assert_eq!(config.mirrors[0].ecosystem, Ecosystem::Pacman);
        assert_eq!(config.mirrors[0].country_code, "CN");
        assert_eq!(config.mirrors[0].region, "asia");
    }

    #[test]
    fn invalid_proxy_and_duplicate_sources_are_rejected() {
        assert!(Config::parse("[proxy]\nurl = \"ftp://example.test:21\"").is_err());
        assert!(
            Config::parse("[geoip]\nurls = [\"https://example.test/\", \"https://example.test/\"]")
                .is_err()
        );
    }
}

use std::{collections::HashSet, fs, time::Duration};

use async_trait::async_trait;
use futures_util::future::join_all;
use log::{debug, warn};
use tokio::{net::TcpStream, process::Command};
use vpn_geo_app::{AppResult, ports::ProxyDiscoverer};
use vpn_geo_domain::{
    config::Config,
    model::{ProxyCandidate, ProxyEndpoint, ProxyScheme, ProxySource},
};

use super::layout::{SystemLayout, command_in_path};

const ENV_PROXY_KEYS: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

pub struct ProxyDiscovery {
    layout: SystemLayout,
}

impl ProxyDiscovery {
    pub fn new(layout: SystemLayout) -> Self {
        Self { layout }
    }
}

#[async_trait]
impl ProxyDiscoverer for ProxyDiscovery {
    async fn discover(&self, config: &Config) -> AppResult<Vec<ProxyCandidate>> {
        let mut candidates = Vec::new();
        if let Some(endpoint) = &config.proxy.url {
            return Ok(vec![ProxyCandidate::new(
                endpoint.clone(),
                ProxySource::Config,
            )]);
        }
        candidates.extend(
            discover_environment()
                .into_iter()
                .map(|endpoint| ProxyCandidate::new(endpoint, ProxySource::Environment)),
        );
        candidates.extend(
            discover_gnome()
                .await
                .into_iter()
                .map(|endpoint| ProxyCandidate::new(endpoint, ProxySource::Gnome)),
        );
        candidates.extend(
            discover_kde(&self.layout)
                .into_iter()
                .map(|endpoint| ProxyCandidate::new(endpoint, ProxySource::Kde)),
        );
        candidates.extend(
            discover_opensuse(&self.layout)
                .into_iter()
                .map(|endpoint| ProxyCandidate::new(endpoint, ProxySource::OpenSuse)),
        );
        if config.proxy.scan_loopback && candidates.is_empty() {
            candidates.extend(
                discover_loopback(&config.proxy.loopback_ports)
                    .await
                    .into_iter()
                    .map(|endpoint| ProxyCandidate::new(endpoint, ProxySource::Loopback)),
            );
        }
        Ok(deduplicate_candidates(candidates))
    }
}

fn deduplicate_candidates(mut candidates: Vec<ProxyCandidate>) -> Vec<ProxyCandidate> {
    candidates.sort_by(|left, right| {
        left.priority
            .cmp(&right.priority)
            .then_with(|| left.source.cmp(&right.source))
            .then_with(|| left.endpoint.redacted().cmp(&right.endpoint.redacted()))
    });
    let mut seen = HashSet::new();
    candidates.retain(|candidate| seen.insert(candidate.endpoint.to_url_string()));
    candidates
}

fn discover_environment() -> Vec<ProxyEndpoint> {
    parse_environment(|name| std::env::var(name).ok())
}

fn parse_environment<F>(mut get: F) -> Vec<ProxyEndpoint>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut endpoints = Vec::new();
    for name in ENV_PROXY_KEYS {
        let Some(value) = get(name) else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        match ProxyEndpoint::parse(&value) {
            Ok(endpoint) => endpoints.push(endpoint),
            Err(_) => warn!("ignoring invalid {name} proxy value"),
        }
    }
    endpoints
}

async fn discover_gnome() -> Vec<ProxyEndpoint> {
    if !command_in_path("gsettings") {
        return Vec::new();
    }
    let Some(mode) = gsettings_get("org.gnome.system.proxy", "mode").await else {
        return Vec::new();
    };
    if !unquote(&mode).eq_ignore_ascii_case("manual") {
        return Vec::new();
    }
    if let Some(endpoint) =
        gnome_schema_endpoint("org.gnome.system.proxy.http", ProxyScheme::Http).await
    {
        return vec![endpoint];
    }
    let (https, socks) = tokio::join!(
        gnome_schema_endpoint("org.gnome.system.proxy.https", ProxyScheme::Http),
        gnome_schema_endpoint("org.gnome.system.proxy.socks", ProxyScheme::Socks5),
    );
    let mut endpoints = Vec::new();
    endpoints.extend(https);
    endpoints.extend(socks);
    endpoints
}

async fn gnome_schema_endpoint(schema: &str, scheme: ProxyScheme) -> Option<ProxyEndpoint> {
    let (host, port) = tokio::join!(gsettings_get(schema, "host"), gsettings_get(schema, "port"));
    let host = unquote(&host?);
    if host.is_empty() {
        return None;
    }
    let port = match unquote(&port?).parse::<u16>() {
        Ok(port) if port != 0 => port,
        Ok(_) => return None,
        Err(_) => {
            debug!("ignoring invalid GNOME proxy port for {schema}");
            return None;
        }
    };
    endpoint_from_parts(scheme, &host, port).ok()
}

async fn gsettings_get(schema: &str, key: &str) -> Option<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(2),
        Command::new("gsettings")
            .args(["get", schema, key])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn discover_kde(layout: &SystemLayout) -> Vec<ProxyEndpoint> {
    let path = layout.home_path(".config/kioslaverc");
    match fs::read_to_string(path) {
        Ok(text) => parse_kioslaverc(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            debug!("cannot read KDE proxy settings: {error}");
            Vec::new()
        }
    }
}

fn parse_kioslaverc(text: &str) -> Vec<ProxyEndpoint> {
    let mut in_proxy_section = false;
    let mut proxy_type = None;
    let mut raw_entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_proxy_section = line[1..line.len() - 1].eq_ignore_ascii_case("proxy settings");
            continue;
        }
        if !in_proxy_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = unquote(value.trim());
        match key.as_str() {
            "proxytype" => proxy_type = Some(value),
            "httpproxy" | "httpsproxy" | "socksproxy" if !value.is_empty() => {
                raw_entries.push((key, value));
            }
            _ => {}
        }
    }
    if proxy_type.is_some_and(|value| value != "1") {
        return Vec::new();
    }
    let mut endpoints = Vec::new();
    for (key, value) in raw_entries {
        let is_socks = key == "socksproxy";
        let normalized = normalize_kde_proxy(&value, is_socks);
        match ProxyEndpoint::parse(&normalized) {
            Ok(endpoint) => endpoints.push(endpoint),
            Err(_) => warn!("ignoring invalid KDE {key} proxy value"),
        }
    }
    endpoints
}

fn normalize_kde_proxy(value: &str, is_socks: bool) -> String {
    let value = unquote(value.trim());
    let mut normalized = value.to_owned();
    let parts: Vec<String> = normalized.split_whitespace().map(str::to_owned).collect();
    if parts.len() == 2 {
        if parts[0].contains("://") {
            normalized = format!("{}:{}", parts[0], parts[1]);
        } else if is_socks {
            normalized = format!("socks5://{}:{}", parts[0], parts[1]);
        } else {
            normalized = format!("http://{}:{}", parts[0], parts[1]);
        }
    }
    if is_socks && normalized.starts_with("socks://") {
        normalized = normalized.replacen("socks://", "socks5://", 1);
    }
    if !normalized.contains("://") {
        let scheme = if is_socks { "socks5" } else { "http" };
        normalized = format!("{scheme}://{normalized}");
    }
    normalized
}

fn discover_opensuse(layout: &SystemLayout) -> Vec<ProxyEndpoint> {
    let path = layout.path("/etc/sysconfig/proxy");
    match fs::read_to_string(path) {
        Ok(text) => parse_sysconfig_proxy(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            debug!("cannot read openSUSE proxy settings: {error}");
            Vec::new()
        }
    }
}

fn parse_sysconfig_proxy(text: &str) -> Vec<ProxyEndpoint> {
    let mut values = std::collections::BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        values.insert(key.trim().to_owned(), unquote(value.trim()).to_owned());
    }
    if let Some(enabled) = values.get("PROXY_ENABLED") {
        if !matches!(
            enabled.trim().to_ascii_lowercase().as_str(),
            "yes" | "true" | "1" | "on"
        ) {
            return Vec::new();
        }
    }
    let mut endpoints = Vec::new();
    let mut seen = HashSet::new();
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        let Some(value) = values.get(key) else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        match ProxyEndpoint::parse(value) {
            Ok(endpoint) => {
                if seen.insert(endpoint.to_url_string()) {
                    endpoints.push(endpoint);
                }
            }
            Err(_) => warn!("ignoring invalid openSUSE {key} proxy value"),
        }
    }
    endpoints
}

async fn discover_loopback(ports: &[u16]) -> Vec<ProxyEndpoint> {
    let checks = ports.iter().map(|port| async move {
        let open = tokio::time::timeout(
            Duration::from_millis(250),
            TcpStream::connect(("127.0.0.1", *port)),
        )
        .await
        .is_ok_and(|result| result.is_ok());
        (*port, open)
    });
    let mut endpoints = Vec::new();
    for (port, open) in join_all(checks).await {
        if open {
            endpoints.push(ProxyEndpoint {
                scheme: ProxyScheme::Http,
                host: "127.0.0.1".to_owned(),
                port,
                username: None,
                password: None,
            });
            endpoints.push(ProxyEndpoint {
                scheme: ProxyScheme::Socks5,
                host: "127.0.0.1".to_owned(),
                port,
                username: None,
                password: None,
            });
        }
    }
    endpoints
}

fn endpoint_from_parts(
    scheme: ProxyScheme,
    host: &str,
    port: u16,
) -> Result<ProxyEndpoint, String> {
    let host = host.trim().trim_matches('\'').trim_matches('"');
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    let raw = if host.contains(':') {
        format!("{}://[{}]:{}", scheme.as_str(), host, port)
    } else {
        format!("{}://{}:{}", scheme.as_str(), host, port)
    };
    ProxyEndpoint::parse(&raw)
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 {
        let first = value.as_bytes()[0];
        let last = value.as_bytes()[value.len() - 1];
        if (first == b'\'' && last == b'\'') || (first == b'"' && last == b'"') {
            return value[1..value.len() - 1].to_owned();
        }
    }
    value.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_values_are_parsed_in_priority_order() {
        let mut values = std::collections::HashMap::new();
        values.insert("HTTP_PROXY", "http://127.0.0.1:7890");
        values.insert("HTTPS_PROXY", "socks5://127.0.0.1:1080");
        let endpoints = parse_environment(|name| values.get(name).map(|value| (*value).to_owned()));
        assert_eq!(endpoints.len(), 2);
        assert_eq!(endpoints[0].scheme, ProxyScheme::Socks5);
        assert_eq!(endpoints[1].port, 7890);
    }

    #[test]
    fn kde_manual_proxy_supports_space_separated_host_and_port() {
        let text = r#"
[Proxy Settings]
ProxyType=1
httpProxy=http://127.0.0.1 7897
"#;
        let endpoints = parse_kioslaverc(text);
        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0].host, "127.0.0.1");
        assert_eq!(endpoints[0].port, 7897);
        assert_eq!(endpoints[0].scheme, ProxyScheme::Http);
    }

    #[test]
    fn kde_disabled_proxy_is_ignored() {
        let text = "[Proxy Settings]\nProxyType=0\nhttpProxy=http://127.0.0.1:7897\n";
        assert!(parse_kioslaverc(text).is_empty());
    }

    #[test]
    fn opensuse_sysconfig_proxy_requires_enabled_flag() {
        let text = r#"
PROXY_ENABLED="yes"
HTTP_PROXY="http://127.0.0.1:7890"
HTTPS_PROXY="socks5://127.0.0.1:1080"
"#;
        let endpoints = parse_sysconfig_proxy(text);
        assert_eq!(endpoints.len(), 2);
        assert_eq!(endpoints[0].scheme, ProxyScheme::Socks5);

        let disabled = "PROXY_ENABLED=\"no\"\nHTTP_PROXY=\"http://127.0.0.1:7890\"\n";
        assert!(parse_sysconfig_proxy(disabled).is_empty());
    }

    #[test]
    fn duplicate_sources_keep_highest_priority_candidate() {
        let endpoint = ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap();
        let candidates = deduplicate_candidates(vec![
            ProxyCandidate::new(endpoint.clone(), ProxySource::Loopback),
            ProxyCandidate::new(endpoint.clone(), ProxySource::Environment),
            ProxyCandidate::new(endpoint, ProxySource::Environment),
        ]);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].source, ProxySource::Environment);
    }

    #[tokio::test]
    async fn explicit_config_proxy_short_circuits_other_discovery() {
        let config = Config {
            proxy: vpn_geo_domain::config::ProxyConfig {
                url: Some(ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap()),
                scan_loopback: true,
                loopback_ports: vec![7897],
            },
            ..Config::default()
        };
        let layout = SystemLayout::new("/nonexistent-vpn-geo-root", "/nonexistent-vpn-geo-home");
        let candidates = ProxyDiscovery::new(layout).discover(&config).await.unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].source, ProxySource::Config);
    }
}

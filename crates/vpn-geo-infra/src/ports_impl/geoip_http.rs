use std::{
    fmt::Write as _,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use futures_util::future::join_all;
use log::debug;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use vpn_geo_app::{AppError, AppResult, ports::GeoIpGateway};
use vpn_geo_domain::{
    config::Config,
    decision::{geoip_best_effort, geoip_consensus},
    model::{GeoIpProbe, Location, ProxyEndpoint},
};

use super::http_support::build_client;

pub struct HttpGeoIpGateway;

#[derive(Debug, Deserialize)]
struct GenericResponse {
    #[serde(default, alias = "ipAddress")]
    ip: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    success: Option<bool>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    country_code: Option<String>,
    #[serde(default, alias = "countryCode", alias = "country")]
    country: Option<String>,
    #[serde(default)]
    latitude: Option<f64>,
    #[serde(default, alias = "lat")]
    lat: Option<f64>,
    #[serde(default)]
    longitude: Option<f64>,
    #[serde(default, alias = "lon")]
    lon: Option<f64>,
    #[serde(default)]
    message: Option<String>,
}

#[async_trait]
impl GeoIpGateway for HttpGeoIpGateway {
    async fn probe(&self, config: &Config, proxy: Option<&ProxyEndpoint>) -> AppResult<GeoIpProbe> {
        let started = Instant::now();
        let timeout = probe_timeout(config, proxy);
        let client = build_client(timeout, proxy)?;
        let requests = config.geoip.urls.iter().cloned().map(|url| {
            let client = client.clone();
            async move { fetch_one(&client, &url, timeout).await }
        });
        let mut votes = Vec::new();
        let mut last_error = None;
        for outcome in join_all(requests).await {
            match outcome {
                Ok(location) => votes.push(location),
                Err(error) => {
                    debug!("GeoIP source failed: {error}");
                    last_error = Some(error);
                }
            }
        }
        if votes.is_empty() {
            return Err(last_error.unwrap_or_else(|| AppError::http("no GeoIP source succeeded")));
        }
        let canonical_hash = canonical_ip_hash(&votes);
        let mut location = match geoip_consensus(votes.clone(), config.geoip.min_agreement) {
            Ok(location) => location,
            Err(error) => {
                let fallback =
                    geoip_best_effort(votes).ok_or_else(|| AppError::http(error.clone()))?;
                log::warn!(
                    "{error}; using best-effort {} vote from {}",
                    fallback.country_code,
                    fallback.source
                );
                fallback
            }
        };
        location.ip_hash = canonical_hash;
        Ok(GeoIpProbe {
            location,
            latency_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    async fn probe_quick(
        &self,
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
    ) -> AppResult<GeoIpProbe> {
        let timeout = probe_timeout(config, proxy);
        let client = build_client(timeout, proxy)?;
        let mut last_error = None;
        let mut fallback = None;
        for url in &config.geoip.urls {
            let started = Instant::now();
            match fetch_one(&client, url, timeout).await {
                Ok(location) => {
                    let has_ip = location.ip_hash.is_some();
                    let probe = GeoIpProbe {
                        location,
                        latency_ms: started.elapsed().as_secs_f64() * 1000.0,
                    };
                    if has_ip {
                        return Ok(probe);
                    }
                    fallback.get_or_insert(probe);
                }
                Err(error) => {
                    debug!("quick GeoIP source {url} failed: {error}");
                    last_error = Some(error);
                }
            }
        }
        if let Some(probe) = fallback {
            return Ok(probe);
        }
        Err(last_error.unwrap_or_else(|| AppError::http("no GeoIP source succeeded")))
    }
}

fn canonical_ip_hash(votes: &[Location]) -> Option<String> {
    votes.iter().find_map(|location| location.ip_hash.clone())
}

fn probe_timeout(config: &Config, proxy: Option<&ProxyEndpoint>) -> Duration {
    if proxy.is_some() {
        config.geoip.timeout.min(Duration::from_secs(5))
    } else {
        config.geoip.timeout
    }
}

async fn fetch_one(client: &reqwest::Client, url: &str, timeout: Duration) -> AppResult<Location> {
    let response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| AppError::http(format!("request {url} failed: {error}")))?;
    if !response.status().is_success() {
        return Err(AppError::http(format!(
            "request {url} returned HTTP {}",
            response.status()
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| AppError::http(format!("read response from {url}: {error}")))?;
    if bytes.len() > 1024 * 1024 {
        return Err(AppError::http(format!(
            "response from {url} is unexpectedly large"
        )));
    }
    parse_response(url, &bytes)
}

fn parse_response(url: &str, bytes: &[u8]) -> AppResult<Location> {
    let parsed: GenericResponse = serde_json::from_slice(bytes)
        .map_err(|error| AppError::http(format!("decode JSON response from {url}: {error}")))?;
    if parsed.success == Some(false) || parsed.status.as_deref() == Some("fail") {
        return Err(AppError::http(format!(
            "GeoIP API {url} reported failure: {}",
            parsed.message.unwrap_or_default()
        )));
    }
    let country = parsed
        .country_code
        .or(parsed.country)
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if !valid_country_code(&country) {
        return Err(AppError::http(format!(
            "GeoIP API {url} returned invalid country code {country:?}"
        )));
    }
    let latitude = parsed.latitude.or(parsed.lat).unwrap_or(0.0);
    let longitude = parsed.longitude.or(parsed.lon).unwrap_or(0.0);
    if !latitude.is_finite()
        || !(-90.0..=90.0).contains(&latitude)
        || !longitude.is_finite()
        || !(-180.0..=180.0).contains(&longitude)
    {
        return Err(AppError::http(format!(
            "GeoIP API {url} returned invalid coordinates"
        )));
    }
    let ip = parsed
        .ip
        .or(parsed.query)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    Ok(Location {
        country_code: country,
        latitude,
        longitude,
        source: url.to_owned(),
        agreement: 1,
        ip_hash: ip.as_deref().and_then(hash_ip),
    })
}

fn valid_country_code(country: &str) -> bool {
    country.len() == 2 && country.bytes().all(|byte| byte.is_ascii_uppercase())
}

fn hash_ip(ip: &str) -> Option<String> {
    let ip = ip.trim();
    if ip.is_empty() {
        return None;
    }
    let digest = Sha256::digest(ip.as_bytes());
    let mut output = String::with_capacity(16);
    for byte in &digest[..8] {
        let _ = write!(&mut output, "{byte:02x}");
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ipwho_is_and_hashes_exit_ip() {
        let body = br#"{
            "ip": "203.0.113.7",
            "success": true,
            "country_code": "JP",
            "latitude": 35.6762,
            "longitude": 139.6503
        }"#;
        let location = parse_response("https://ipwho.is/", body).unwrap();
        assert_eq!(location.country_code, "JP");
        assert_eq!(location.latitude, 35.6762);
        assert_eq!(location.ip_hash.as_deref(), Some("fec52565aa0cf18f"));
    }

    #[test]
    fn parses_ip_api_and_ipapi_co_shapes() {
        let ip_api = br#"{
            "status": "success",
            "countryCode": "US",
            "lat": 37.751,
            "lon": -97.822,
            "query": "198.51.100.9"
        }"#;
        let location = parse_response("https://ip-api.com/json/", ip_api).unwrap();
        assert_eq!(location.country_code, "US");
        assert_eq!(location.longitude, -97.822);
        assert!(location.ip_hash.is_some());

        let ipapi = br#"{
            "ip": "192.0.2.8",
            "country_code": "DE",
            "latitude": 51.1,
            "longitude": 10.4
        }"#;
        let location = parse_response("https://ipapi.co/json/", ipapi).unwrap();
        assert_eq!(location.country_code, "DE");
        assert_eq!(location.ip_hash.unwrap().len(), 16);
    }

    #[test]
    fn parses_freeipapi_shape() {
        let body = br#"{
            "ipAddress": "203.0.113.20",
            "countryCode": "SG",
            "latitude": 1.3521,
            "longitude": 103.8198
        }"#;
        let location = parse_response("https://free.freeipapi.com/api/v1/json", body).unwrap();
        assert_eq!(location.country_code, "SG");
        assert_eq!(location.latitude, 1.3521);
        assert_eq!(location.ip_hash.as_deref(), Some("89d523ed9039790f"));
    }

    #[test]
    fn rejects_failed_or_invalid_responses() {
        assert!(
            parse_response(
                "https://example.test/",
                br#"{"status":"fail","message":"reserved range"}"#
            )
            .is_err()
        );
        assert!(
            parse_response(
                "https://example.test/",
                br#"{"country_code":"JPN","latitude":0,"longitude":0}"#
            )
            .is_err()
        );
        assert!(
            parse_response(
                "https://example.test/",
                br#"{"country_code":"JP","latitude":95,"longitude":0}"#
            )
            .is_err()
        );
    }

    #[test]
    fn hash_is_stable_and_does_not_expose_input() {
        let first = hash_ip("203.0.113.7").unwrap();
        let second = hash_ip("203.0.113.7").unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), 16);
        assert!(!first.contains("203.0.113.7"));
        assert!(hash_ip("   ").is_none());
    }

    #[test]
    fn canonical_ip_hash_follows_configured_source_order() {
        let votes = vec![
            Location {
                country_code: "CN".to_owned(),
                latitude: 28.2,
                longitude: 112.9,
                source: "https://ipwho.is/".to_owned(),
                agreement: 2,
                ip_hash: Some("ipv4-first".to_owned()),
            },
            Location {
                country_code: "CN".to_owned(),
                latitude: 28.2,
                longitude: 112.9,
                source: "https://api.ip.sb/geoip".to_owned(),
                agreement: 2,
                ip_hash: Some("ipv6-second".to_owned()),
            },
        ];
        assert_eq!(canonical_ip_hash(&votes).as_deref(), Some("ipv4-first"));
    }

    #[test]
    fn proxy_probe_timeout_is_capped_at_five_seconds() {
        let mut config = Config::default();
        let proxy = ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap();
        assert_eq!(probe_timeout(&config, None), Duration::from_secs(10));
        assert_eq!(probe_timeout(&config, Some(&proxy)), Duration::from_secs(5));
        config.geoip.timeout = Duration::from_secs(2);
        assert_eq!(probe_timeout(&config, Some(&proxy)), Duration::from_secs(2));
    }
}

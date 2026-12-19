use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use log::debug;
use vpn_geo_app::{AppError, AppResult, ports::SpeedGateway};
use vpn_geo_domain::{
    config::Config,
    model::{BenchmarkResult, MirrorCandidate, ProxyEndpoint},
};

use super::http_support::build_client;

pub struct HttpSpeedGateway;

#[derive(Clone, Copy, Debug)]
struct Options {
    samples: usize,
    timeout: Duration,
    bytes: u64,
}

#[derive(Debug)]
struct Measurement {
    latency_ms: Option<f64>,
    bytes: u64,
    mbps: f64,
}

#[async_trait]
impl SpeedGateway for HttpSpeedGateway {
    async fn measure(
        &self,
        candidates: &[MirrorCandidate],
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
    ) -> AppResult<Vec<BenchmarkResult>> {
        let client = build_client(config.benchmark.request_timeout, proxy)?;
        let options = Options {
            samples: config.benchmark.samples.max(1),
            timeout: config.benchmark.request_timeout,
            bytes: config.benchmark.download_bytes.max(1),
        };
        let parallel = config.benchmark.parallel.max(1);
        let results = stream::iter(candidates.iter().cloned())
            .map(|candidate| {
                let client = client.clone();
                async move {
                    let Some(url) = candidate.benchmark_url().map(str::to_owned) else {
                        return BenchmarkResult {
                            candidate,
                            latency_ms: None,
                            bytes: 0,
                            mbps: 0.0,
                            error: Some("candidate has no benchmark URL".to_owned()),
                        };
                    };
                    match measure_one(&client, &url, options).await {
                        Ok(measurement) => BenchmarkResult {
                            candidate,
                            latency_ms: measurement.latency_ms,
                            bytes: measurement.bytes,
                            mbps: measurement.mbps,
                            error: None,
                        },
                        Err(error) => {
                            debug!("speed benchmark failed for {url}: {error}");
                            BenchmarkResult {
                                candidate,
                                latency_ms: None,
                                bytes: 0,
                                mbps: 0.0,
                                error: Some(error.to_string()),
                            }
                        }
                    }
                }
            })
            .buffer_unordered(parallel)
            .collect::<Vec<_>>()
            .await;
        let mut results = results;
        sort_results(&mut results);
        Ok(results)
    }
}

async fn measure_one(
    client: &reqwest::Client,
    url: &str,
    options: Options,
) -> AppResult<Measurement> {
    let mut total_bytes = 0u64;
    let mut total_duration = Duration::ZERO;
    let mut first_latency = None;
    for sample in 0..options.samples {
        match measure_sample(client, url, options).await {
            Ok((sample_bytes, duration, latency_ms)) => {
                first_latency.get_or_insert(latency_ms);
                total_bytes += sample_bytes;
                total_duration += duration;
            }
            Err(error) if sample == 0 => return Err(error),
            Err(error) => {
                debug!(
                    "speed sample {} failed for {url}; keeping completed samples: {error}",
                    sample + 1
                );
                break;
            }
        }
    }
    Ok(Measurement {
        latency_ms: first_latency,
        bytes: total_bytes,
        mbps: throughput_mbps(total_bytes, total_duration),
    })
}

async fn measure_sample(
    client: &reqwest::Client,
    url: &str,
    options: Options,
) -> AppResult<(u64, Duration, f64)> {
    let start = Instant::now();
    let request = client
        .get(url)
        .header("Range", format!("bytes=0-{}", options.bytes - 1))
        .header("Cache-Control", "no-cache")
        .timeout(options.timeout)
        .send();
    let mut response = tokio::time::timeout(options.timeout, request)
        .await
        .map_err(|_| AppError::Timeout("speed request".to_owned()))?
        .map_err(|error| AppError::http(format!("speed request failed: {error}")))?;
    if !response.status().is_success() {
        return Err(AppError::http(format!(
            "speed request returned HTTP {}",
            response.status()
        )));
    }
    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut sample_bytes = 0u64;
    while sample_bytes < options.bytes {
        let chunk = tokio::time::timeout(options.timeout, response.chunk())
            .await
            .map_err(|_| AppError::Timeout("speed download".to_owned()))?
            .map_err(|error| AppError::http(format!("speed download failed: {error}")))?;
        let Some(chunk) = chunk else {
            break;
        };
        sample_bytes += (chunk.len() as u64).min(options.bytes - sample_bytes);
    }
    if sample_bytes == 0 {
        return Err(AppError::http("speed request returned an empty body"));
    }
    Ok((sample_bytes, start.elapsed(), latency_ms))
}

fn throughput_mbps(bytes: u64, duration: Duration) -> f64 {
    if duration.is_zero() {
        0.0
    } else {
        bytes as f64 * 8.0 / 1_000_000.0 / duration.as_secs_f64()
    }
}

fn sort_results(results: &mut [BenchmarkResult]) {
    results.sort_by(|left, right| {
        right
            .score()
            .total_cmp(&left.score())
            .then_with(|| left.candidate.name.cmp(&right.candidate.name))
            .then_with(|| left.candidate.base_url.cmp(&right.candidate.base_url))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use vpn_geo_domain::model::Ecosystem;

    fn candidate(name: &str, url: &str) -> MirrorCandidate {
        MirrorCandidate {
            ecosystem: Ecosystem::Pacman,
            target: None,
            name: name.to_owned(),
            country_code: "US".to_owned(),
            region: "north-america".to_owned(),
            base_url: url.to_owned(),
            test_url: Some(url.to_owned()),
            priority: 0,
            source: "test".to_owned(),
            enabled: true,
        }
    }

    #[test]
    fn throughput_formula_matches_bits_per_second() {
        assert_eq!(throughput_mbps(1_000_000, Duration::from_secs(1)), 8.0);
        assert_eq!(throughput_mbps(100, Duration::ZERO), 0.0);
    }

    #[test]
    fn results_sort_by_score_and_keep_failures_last() {
        let mut results = vec![
            BenchmarkResult {
                candidate: candidate("failed", "https://bad.example/"),
                latency_ms: None,
                bytes: 0,
                mbps: 0.0,
                error: Some("failed".to_owned()),
            },
            BenchmarkResult {
                candidate: candidate("slow", "https://slow.example/"),
                latency_ms: Some(100.0),
                bytes: 1000,
                mbps: 10.0,
                error: None,
            },
            BenchmarkResult {
                candidate: candidate("fast", "https://fast.example/"),
                latency_ms: Some(10.0),
                bytes: 1000,
                mbps: 50.0,
                error: None,
            },
        ];
        sort_results(&mut results);
        assert_eq!(results[0].candidate.name, "fast");
        assert_eq!(results[1].candidate.name, "slow");
        assert_eq!(results[2].candidate.name, "failed");
    }

    #[tokio::test]
    async fn invalid_url_is_recorded_as_candidate_error_without_network() {
        let gateway = HttpSpeedGateway;
        let config = Config {
            benchmark: vpn_geo_domain::config::BenchmarkConfig {
                candidate_limit: 1,
                samples: 1,
                request_timeout: Duration::from_millis(100),
                download_bytes: 1024,
                parallel: 1,
            },
            ..Config::default()
        };
        let results = gateway
            .measure(&[candidate("invalid", "not a valid url")], &config, None)
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].error.is_some());
        assert_eq!(results[0].bytes, 0);
    }
}

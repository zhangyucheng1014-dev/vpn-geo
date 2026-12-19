use std::collections::{BTreeMap, HashSet};

use crate::{
    catalog,
    model::{BenchmarkResult, Location, MirrorCandidate},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CandidateScope {
    Country,
    Region,
    Global,
}

pub fn geoip_consensus(votes: Vec<Location>, minimum: usize) -> Result<Location, String> {
    let Some(location) = geoip_best_effort(votes) else {
        return Err("no GeoIP source succeeded".to_owned());
    };
    if location.agreement < minimum {
        return Err(format!(
            "GeoIP consensus is too weak: {} < {minimum}",
            location.agreement
        ));
    }
    Ok(location)
}

pub fn geoip_best_effort(votes: Vec<Location>) -> Option<Location> {
    let mut groups: BTreeMap<String, Vec<Location>> = BTreeMap::new();
    for vote in votes {
        groups
            .entry(vote.country_code.clone())
            .or_default()
            .push(vote);
    }
    let (_, mut group) =
        groups
            .into_iter()
            .max_by(|(left_country, left), (right_country, right)| {
                left.len()
                    .cmp(&right.len())
                    .then_with(|| left[0].source.cmp(&right[0].source))
                    .then_with(|| right_country.cmp(left_country))
            })?;
    group.sort_by(|left, right| left.source.cmp(&right.source));
    let agreement = group.len();
    let mut best = group.remove(0);
    best.agreement = agreement;
    Some(best)
}

pub fn candidate_pool(
    candidates: &[MirrorCandidate],
    exit_country: Option<&str>,
    min_count: usize,
    limit: usize,
) -> (Vec<MirrorCandidate>, CandidateScope) {
    let limit = limit.max(min_count).max(1);
    let mut enabled: Vec<_> = candidates
        .iter()
        .filter(|candidate| candidate.enabled)
        .cloned()
        .collect();
    enabled.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.base_url.cmp(&right.base_url))
    });
    let mut seen = HashSet::new();
    let unique: Vec<_> = enabled
        .into_iter()
        .filter(|candidate| seen.insert((candidate.target.clone(), candidate.base_url.clone())))
        .collect();

    let Some(country) = exit_country
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_uppercase())
    else {
        return (
            unique.into_iter().take(limit).collect(),
            CandidateScope::Global,
        );
    };
    let region = catalog::region_for_country(&country);
    let same_country: Vec<_> = unique
        .iter()
        .filter(|candidate| candidate.country_code.eq_ignore_ascii_case(&country))
        .cloned()
        .collect();
    let same_region: Vec<_> = unique
        .iter()
        .filter(|candidate| {
            !candidate.country_code.eq_ignore_ascii_case(&country)
                && region != "global"
                && candidate.region.eq_ignore_ascii_case(region)
        })
        .cloned()
        .collect();
    let global: Vec<_> = unique
        .iter()
        .filter(|candidate| {
            !candidate.country_code.eq_ignore_ascii_case(&country)
                && (region == "global" || !candidate.region.eq_ignore_ascii_case(region))
        })
        .cloned()
        .collect();

    let mut pool = Vec::new();
    let mut seen_pool = HashSet::new();
    let mut append = |items: &[MirrorCandidate], target: &mut Vec<MirrorCandidate>| {
        for item in items {
            if target.len() >= limit {
                break;
            }
            let identity = (item.target.clone(), item.base_url.clone());
            if seen_pool.insert(identity) {
                target.push(item.clone());
            }
        }
    };

    append(&same_country, &mut pool);
    if pool.len() >= min_count {
        return (pool, CandidateScope::Country);
    }
    append(&same_region, &mut pool);
    if pool.len() >= min_count {
        return (pool, CandidateScope::Region);
    }
    append(&global, &mut pool);
    let scope = if pool.iter().all(|item| {
        item.country_code.eq_ignore_ascii_case(&country)
            || (region != "global" && item.region.eq_ignore_ascii_case(region))
    }) {
        CandidateScope::Region
    } else {
        CandidateScope::Global
    };
    (pool, scope)
}

pub fn global_pool(candidates: &[MirrorCandidate], limit: usize) -> Vec<MirrorCandidate> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    let mut enabled: Vec<_> = candidates
        .iter()
        .filter(|candidate| candidate.enabled)
        .cloned()
        .collect();
    enabled.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.base_url.cmp(&right.base_url))
    });
    for candidate in enabled {
        let identity = (candidate.target.clone(), candidate.base_url.clone());
        if seen.insert(identity) {
            unique.push(candidate);
            if unique.len() >= limit.max(1) {
                break;
            }
        }
    }
    unique
}

pub fn best_result(results: &[BenchmarkResult]) -> Option<&BenchmarkResult> {
    results
        .iter()
        .filter(|result| result.error.is_none())
        .max_by(|left, right| left.score().total_cmp(&right.score()))
}

pub fn rank_results(results: &[BenchmarkResult]) -> Vec<BenchmarkResult> {
    let mut ranked = results.to_vec();
    ranked.sort_by(|left, right| {
        right
            .score()
            .total_cmp(&left.score())
            .then_with(|| left.candidate.name.cmp(&right.candidate.name))
            .then_with(|| left.candidate.base_url.cmp(&right.candidate.base_url))
    });
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(name: &str, country: &str, region: &str, priority: i32) -> MirrorCandidate {
        MirrorCandidate {
            ecosystem: crate::model::Ecosystem::Pacman,
            target: None,
            name: name.to_owned(),
            country_code: country.to_owned(),
            region: region.to_owned(),
            base_url: format!("https://{name}.example/archlinux"),
            test_url: Some(format!("https://{name}.example/core.db")),
            priority,
            source: "test".to_owned(),
            enabled: true,
        }
    }

    fn location(country: &str, source: &str) -> Location {
        Location {
            country_code: country.to_owned(),
            latitude: 0.0,
            longitude: 0.0,
            source: source.to_owned(),
            agreement: 1,
            ip_hash: Some(source.to_owned()),
        }
    }

    #[test]
    fn consensus_requires_minimum_agreement() {
        let votes = vec![
            location("JP", "a"),
            location("JP", "b"),
            location("US", "c"),
        ];
        assert_eq!(
            geoip_consensus(votes.clone(), 2).unwrap().country_code,
            "JP"
        );
        assert!(geoip_consensus(votes, 3).is_err());
    }

    #[test]
    fn best_effort_returns_the_highest_vote_when_consensus_is_weak() {
        let votes = vec![location("JP", "a"), location("US", "b")];
        let best = geoip_best_effort(votes).unwrap();
        assert_eq!(best.agreement, 1);
        assert!(matches!(best.country_code.as_str(), "JP" | "US"));
    }

    #[test]
    fn country_candidates_are_preferred_before_region_and_global() {
        let candidates = vec![
            candidate("jp-1", "JP", "asia", 10),
            candidate("jp-2", "JP", "asia", 9),
            candidate("jp-3", "JP", "asia", 8),
            candidate("sg-1", "SG", "asia", 100),
            candidate("us-1", "US", "north-america", 100),
        ];
        let (pool, scope) = candidate_pool(&candidates, Some("JP"), 3, 12);
        assert_eq!(scope, CandidateScope::Country);
        assert!(pool.iter().all(|item| item.country_code == "JP"));

        let small = vec![
            candidate("jp-1", "JP", "asia", 10),
            candidate("sg-1", "SG", "asia", 100),
            candidate("us-1", "US", "north-america", 100),
        ];
        let (pool, scope) = candidate_pool(&small, Some("JP"), 3, 12);
        assert_eq!(scope, CandidateScope::Global);
        assert_eq!(pool.len(), 3);
        assert_eq!(pool[0].country_code, "JP");
    }

    #[test]
    fn failed_results_are_ignored() {
        let mut failed = BenchmarkResult {
            candidate: candidate("bad", "US", "north-america", 0),
            latency_ms: None,
            bytes: 0,
            mbps: 999.0,
            error: Some("bad".to_owned()),
        };
        let ok = BenchmarkResult {
            candidate: candidate("ok", "US", "north-america", 0),
            latency_ms: Some(10.0),
            bytes: 100,
            mbps: 10.0,
            error: None,
        };
        assert_eq!(
            best_result(&[failed.clone(), ok.clone()])
                .unwrap()
                .candidate
                .name,
            "ok"
        );
        failed.error = None;
        assert_eq!(best_result(&[failed, ok]).unwrap().candidate.name, "bad");
    }

    #[test]
    fn duplicate_urls_are_collapsed_even_when_names_differ() {
        let first = candidate("built-in", "JP", "asia", 0);
        let mut second = candidate("dynamic", "JP", "asia", 90);
        second.base_url = first.base_url.clone();
        let candidates = vec![first, second];
        let (pool, _) = candidate_pool(&candidates, Some("JP"), 3, 8);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool[0].name, "dynamic");
        assert_eq!(global_pool(&candidates, 8).len(), 1);
    }
}

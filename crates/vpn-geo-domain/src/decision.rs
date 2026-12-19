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

    let mut pool = Vec::new();
    let mut seen_pool = HashSet::new();
    let mut append = |candidate: &MirrorCandidate, target: &mut Vec<MirrorCandidate>| {
        if target.len() < limit {
            let identity = (candidate.target.clone(), candidate.base_url.clone());
            if seen_pool.insert(identity) {
                target.push(candidate.clone());
            }
        }
    };

    let mut country_groups: Vec<(String, Vec<MirrorCandidate>)> = Vec::new();
    for candidate in &unique {
        let candidate_country = candidate.country_code.to_ascii_uppercase();
        if let Some((_, group)) = country_groups
            .iter_mut()
            .find(|(code, _)| *code == candidate_country)
        {
            group.push(candidate.clone());
        } else {
            country_groups.push((candidate_country, vec![candidate.clone()]));
        }
    }

    if let Some((_, group)) = country_groups.iter().find(|(code, _)| *code == country) {
        for candidate in group.iter().take(min_count.min(limit)) {
            append(candidate, &mut pool);
        }
    }

    let mut order: Vec<usize> = country_groups
        .iter()
        .enumerate()
        .filter(|(_, (code, _))| *code != country)
        .map(|(index, _)| index)
        .collect();
    order.sort_by(|&left, &right| {
        let (left_country, left_group) = &country_groups[left];
        let (right_country, right_group) = &country_groups[right];
        let left_same_region =
            region != "global" && left_group[0].region.eq_ignore_ascii_case(region);
        let right_same_region =
            region != "global" && right_group[0].region.eq_ignore_ascii_case(region);
        right_same_region
            .cmp(&left_same_region)
            .then_with(|| right_group.len().cmp(&left_group.len()))
            .then_with(|| right_group[0].priority.cmp(&left_group[0].priority))
            .then_with(|| left_country.cmp(right_country))
    });

    for index in order {
        if pool.len() >= limit {
            break;
        }
        append(&country_groups[index].1[0], &mut pool);
    }

    for candidate in &unique {
        if pool.len() >= limit {
            break;
        }
        append(candidate, &mut pool);
    }

    let scope = if pool
        .iter()
        .all(|item| item.country_code.eq_ignore_ascii_case(&country))
    {
        CandidateScope::Country
    } else if region != "global"
        && pool
            .iter()
            .all(|item| item.region.eq_ignore_ascii_case(region))
    {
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
    fn exit_country_keeps_reserved_slots_while_other_countries_are_sampled() {
        let candidates = vec![
            candidate("jp-1", "JP", "asia", 100),
            candidate("jp-2", "JP", "asia", 99),
            candidate("jp-3", "JP", "asia", 98),
            candidate("jp-4", "JP", "asia", 97),
            candidate("sg-1", "SG", "asia", 96),
            candidate("kr-1", "KR", "asia", 95),
            candidate("cn-1", "CN", "asia", 94),
            candidate("us-1", "US", "north-america", 93),
            candidate("de-1", "DE", "europe", 92),
        ];
        let (pool, scope) = candidate_pool(&candidates, Some("JP"), 3, 8);
        assert_eq!(scope, CandidateScope::Global);
        assert_eq!(pool.len(), 8);
        assert_eq!(
            pool.iter()
                .take(3)
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            vec!["jp-1", "jp-2", "jp-3"]
        );
        assert!(pool.iter().any(|item| item.name == "cn-1"));
        assert!(pool.iter().any(|item| item.name == "sg-1"));
        assert!(pool.iter().any(|item| item.name == "us-1"));
    }

    #[test]
    fn region_mirrors_fill_before_distant_regions() {
        let candidates = vec![
            candidate("jp-1", "JP", "asia", 100),
            candidate("jp-2", "JP", "asia", 99),
            candidate("jp-3", "JP", "asia", 98),
            candidate("sg-1", "SG", "asia", 96),
            candidate("cn-1", "CN", "asia", 95),
            candidate("us-1", "US", "north-america", 100),
        ];
        let (pool, scope) = candidate_pool(&candidates, Some("JP"), 3, 5);
        assert_eq!(scope, CandidateScope::Region);
        assert!(pool.iter().all(|item| item.region == "asia"));
        assert!(pool.iter().any(|item| item.name == "cn-1"));
        assert!(pool.iter().all(|item| item.name != "us-1"));
        assert!(pool.len() <= 5);
    }

    #[test]
    fn larger_mirror_ecosystems_fill_region_slots_before_priority_ties() {
        let candidates = vec![
            candidate("jp-1", "JP", "asia", 97),
            candidate("jp-2", "JP", "asia", 96),
            candidate("jp-3", "JP", "asia", 95),
            candidate("cn-1", "CN", "asia", 98),
            candidate("cn-2", "CN", "asia", 93),
            candidate("kr-1", "KR", "asia", 98),
            candidate("kr-2", "KR", "asia", 97),
            candidate("in-1", "IN", "asia", 99),
            candidate("sg-1", "SG", "asia", 98),
            candidate("tw-1", "TW", "asia", 97),
        ];
        let (pool, scope) = candidate_pool(&candidates, Some("JP"), 3, 8);
        assert_eq!(scope, CandidateScope::Region);
        assert_eq!(pool.len(), 8);
        assert!(pool.iter().any(|item| item.country_code == "CN"));
        assert!(pool.iter().any(|item| item.country_code == "KR"));
        assert!(pool.iter().all(|item| item.region == "asia"));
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

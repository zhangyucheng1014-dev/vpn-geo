use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use futures_util::future::join_all;
use log::{debug, info, warn};
use vpn_geo_domain::{
    catalog,
    config::Config,
    decision::{self, CandidateScope},
    model::{
        ApplyReport, DaemonState, DoctorCheck, DoctorReport, Ecosystem, GeoIpProbe, Location,
        ManagerStatus, MirrorCandidate, ObservationKey, ProxyCandidate, ProxyEndpoint, ProxySource,
        ProxyView, ScanReport, SelectionResult,
    },
    policy::{ObservationDebouncer, should_rebenchmark},
};

use crate::{
    AppError, AppResult,
    ports::{AppPorts, ManagerApplyPlan, ScanOptions},
};

const CATALOG_REFRESH_SECONDS: u64 = 24 * 60 * 60;

pub struct App<P: AppPorts> {
    pub config: Config,
    pub config_path: PathBuf,
    pub ports: P,
}

struct SelectionContext<'a> {
    proxy: Option<&'a ProxyEndpoint>,
    location: &'a Location,
    proxied: bool,
}

impl<P: AppPorts> App<P> {
    pub fn new(config: Config, config_path: PathBuf, ports: P) -> Self {
        Self {
            config,
            config_path,
            ports,
        }
    }
}

pub fn epoch_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub async fn scan<P: AppPorts>(app: &App<P>, options: ScanOptions) -> AppResult<ScanReport> {
    if !app.ports.state().lock().await? {
        return Err(AppError::state("another vpn-geo scan is already running"));
    }
    let result = scan_locked(app, options).await;
    app.ports.state().unlock().await;
    result
}

async fn scan_locked<P: AppPorts>(app: &App<P>, options: ScanOptions) -> AppResult<ScanReport> {
    let mut state = app.ports.state().load().await?;
    let now = epoch_seconds();
    let mut warnings = Vec::new();
    let (proxy_candidate, probe) = resolve_egress(app, options.direct, &mut warnings).await?;
    let observation = observation_key(proxy_candidate.as_ref(), &probe);
    let proxied = proxy_candidate.is_some();
    let proxy_endpoint = proxy_candidate
        .as_ref()
        .map(|candidate| candidate.endpoint.clone());

    let installed = detect_managers(app).await?;

    let mirror_ecosystems = canonical_mirror_ecosystems(&installed);
    let mut selections = Vec::new();
    let catalog_fresh = state
        .catalog_refreshed_at
        .is_some_and(|refreshed| now.saturating_sub(refreshed) < CATALOG_REFRESH_SECONDS);
    let mut refreshed_catalogs = false;
    for ecosystem in &mirror_ecosystems {
        let refresh = options.refresh
            || !catalog_fresh
            || state
                .catalog_cache
                .get(ecosystem.as_str())
                .is_none_or(Vec::is_empty);
        let live = match app
            .ports
            .catalog()
            .candidates(*ecosystem, &app.config, proxy_endpoint.as_ref(), refresh)
            .await
        {
            Ok(candidates) => Some(candidates),
            Err(error) => {
                warnings.push(format!(
                    "{} catalog query failed: {error}",
                    ecosystem.as_str()
                ));
                None
            }
        };
        if refresh {
            if let Some(live) = &live {
                state
                    .catalog_cache
                    .insert(ecosystem.as_str().to_owned(), live.clone());
                refreshed_catalogs = true;
            }
        }
        let candidates =
            merge_candidates_with_live(app, &state, *ecosystem, live.as_deref().unwrap_or(&[]));
        if candidates.is_empty() {
            warnings.push(format!(
                "no mirror candidates are available for {}",
                ecosystem.as_str()
            ));
            continue;
        }
        let groups = group_candidates(candidates);
        for (target, group) in groups {
            let context = SelectionContext {
                proxy: proxy_endpoint.as_ref(),
                location: &probe.location,
                proxied,
            };
            if let Some(selection) =
                select_and_measure(app, *ecosystem, target, &group, &context, &mut warnings).await?
            {
                selections.push(selection);
            }
        }
    }

    let applied = apply_manager_plans(
        app,
        &installed,
        &selections,
        proxied,
        proxy_endpoint.as_ref(),
        &mut warnings,
    )
    .await;

    let report = ScanReport {
        generated_at: now,
        proxied,
        proxy: ProxyView {
            active: proxied,
            source: proxy_candidate.as_ref().map(|candidate| candidate.source),
            endpoint: proxy_candidate
                .as_ref()
                .map(|candidate| candidate.endpoint.redacted()),
        },
        exit_country: Some(probe.location.country_code.clone()),
        latitude: Some(probe.location.latitude),
        longitude: Some(probe.location.longitude),
        egress_latency_ms: probe.latency_ms,
        selections,
        applied,
        warnings,
    };
    state.last_observation = Some(observation);
    state.last_report = Some(report.clone());
    state.last_benchmark_at = Some(now);
    if refreshed_catalogs {
        state.catalog_refreshed_at = Some(now);
    }
    app.ports.state().save(&state).await?;
    Ok(report)
}

async fn detect_managers<P: AppPorts>(app: &App<P>) -> AppResult<Vec<Ecosystem>> {
    let mut installed = app.ports.user_managers().detect().await?;
    for manager in app.ports.system_managers().detect().await? {
        if !installed.contains(&manager) {
            installed.push(manager);
        }
    }
    if !app.config.managers.enabled.is_empty() {
        installed.retain(|manager| app.config.managers.enabled.contains(manager));
    }
    Ok(installed)
}

async fn apply_manager_plans<P: AppPorts>(
    app: &App<P>,
    installed: &[Ecosystem],
    selections: &[SelectionResult],
    proxied: bool,
    proxy: Option<&ProxyEndpoint>,
    warnings: &mut Vec<String>,
) -> Vec<ApplyReport> {
    let user_managers: Vec<_> = installed
        .iter()
        .copied()
        .filter(|manager| manager.is_user_level())
        .collect();
    let system_managers: Vec<_> = installed
        .iter()
        .copied()
        .filter(|manager| manager.is_system_level())
        .collect();
    let user_mirror_set: HashSet<_> = user_managers
        .iter()
        .filter_map(|manager| canonical_mirror(*manager))
        .collect();
    let system_mirror_set: HashSet<_> = system_managers
        .iter()
        .filter_map(|manager| canonical_mirror(*manager))
        .collect();

    let mut applied = Vec::new();
    if app.config.managers.apply_user && !user_managers.is_empty() {
        let plan = ManagerApplyPlan {
            proxied,
            proxy: proxy.cloned(),
            managers: user_managers,
            selections: selections
                .iter()
                .filter(|selection| user_mirror_set.contains(&selection.ecosystem))
                .cloned()
                .collect(),
        };
        match app.ports.user_managers().apply(&plan).await {
            Ok(reports) => applied.extend(reports),
            Err(error) => warnings.push(format!("user configuration update failed: {error}")),
        }
    }
    if app.config.managers.apply_system && !system_managers.is_empty() {
        let mut system_managers = system_managers;
        if system_managers
            .iter()
            .any(|manager| matches!(manager, Ecosystem::Yay | Ecosystem::Paru))
            && !system_managers.contains(&Ecosystem::Pacman)
        {
            system_managers.push(Ecosystem::Pacman);
        }
        let plan = ManagerApplyPlan {
            proxied,
            proxy: proxy.cloned(),
            managers: system_managers,
            selections: selections
                .iter()
                .filter(|selection| system_mirror_set.contains(&selection.ecosystem))
                .cloned()
                .collect(),
        };
        match app.ports.system_apply().apply(&plan).await {
            Ok(reports) => applied.extend(reports),
            Err(error) => warnings.push(format!("system configuration update failed: {error}")),
        }
    }
    applied
}

async fn reconcile_runtime_configuration<P: AppPorts>(
    app: &App<P>,
    report: &ScanReport,
    proxy: Option<&ProxyEndpoint>,
) -> AppResult<()> {
    let installed = detect_managers(app).await?;
    let mut warnings = Vec::new();
    let applied = apply_manager_plans(
        app,
        &installed,
        &report.selections,
        proxy.is_some(),
        proxy,
        &mut warnings,
    )
    .await;
    for warning in warnings {
        warn!("initial configuration reconciliation: {warning}");
    }
    if applied.iter().any(|item| item.changed) {
        info!("reconciled runtime proxy/mirror files from last scan without re-benchmarking");
    }
    Ok(())
}

fn merge_candidates_with_live<P: AppPorts>(
    app: &App<P>,
    state: &DaemonState,
    ecosystem: Ecosystem,
    live: &[MirrorCandidate],
) -> Vec<MirrorCandidate> {
    let mut candidates: Vec<MirrorCandidate> = app
        .config
        .mirrors
        .iter()
        .filter(|mirror| mirror.ecosystem == ecosystem && mirror.enabled)
        .cloned()
        .collect();
    candidates.extend(catalog::built_in(ecosystem, &pacman_arch()));
    if let Some(cached) = state.catalog_cache.get(ecosystem.as_str()) {
        candidates.extend(cached.iter().cloned());
    }
    candidates.extend(live.iter().cloned());
    merge_candidates(candidates)
}

async fn select_and_measure<P: AppPorts>(
    app: &App<P>,
    ecosystem: Ecosystem,
    target: Option<String>,
    candidates: &[MirrorCandidate],
    context: &SelectionContext<'_>,
    warnings: &mut Vec<String>,
) -> AppResult<Option<SelectionResult>> {
    let (pool, scope) = decision::candidate_pool(
        candidates,
        Some(&context.location.country_code),
        app.config.country_min_candidates,
        app.config.benchmark.candidate_limit,
    );
    if pool.is_empty() {
        return Ok(None);
    }
    let mut results = app
        .ports
        .speed()
        .measure(&pool, &app.config, context.proxy)
        .await?;
    if decision::best_result(&results).is_none() && scope != CandidateScope::Global {
        let fallback = decision::global_pool(candidates, app.config.benchmark.candidate_limit);
        if !fallback.is_empty() {
            let mut extra = app
                .ports
                .speed()
                .measure(&fallback, &app.config, context.proxy)
                .await?;
            results.append(&mut extra);
        }
    }
    let ranked = decision::rank_results(&results);
    let Some(selected) = ranked.iter().find(|result| result.error.is_none()).cloned() else {
        warnings.push(format!(
            "all {} candidates failed for {}{}",
            results.len(),
            ecosystem.as_str(),
            target
                .as_deref()
                .map(|value| format!("[{value}]"))
                .unwrap_or_default()
        ));
        return Ok(None);
    };
    let fallbacks = ranked
        .into_iter()
        .filter(|result| {
            result.error.is_none() && result.candidate.base_url != selected.candidate.base_url
        })
        .take(app.config.fallback_count)
        .collect();
    Ok(Some(SelectionResult {
        ecosystem,
        target,
        exit_country: Some(context.location.country_code.clone()),
        proxied: context.proxied,
        tested: results.len(),
        selected: Some(selected),
        fallbacks,
    }))
}

pub async fn probe_status<P: AppPorts>(
    app: &App<P>,
    direct: bool,
) -> AppResult<(
    ProxyView,
    GeoIpProbe,
    Vec<ManagerStatus>,
    Option<ScanReport>,
)> {
    let state = app.ports.state().load().await?;
    let mut warnings = Vec::new();
    let (proxy_candidate, probe) = resolve_egress(app, direct, &mut warnings).await?;
    let mut statuses = app.ports.user_managers().status().await?;
    statuses.extend(app.ports.system_managers().status().await?);
    statuses.sort_by_key(|status| status.manager);
    let view = ProxyView {
        active: proxy_candidate.is_some(),
        source: proxy_candidate.as_ref().map(|candidate| candidate.source),
        endpoint: proxy_candidate
            .as_ref()
            .map(|candidate| candidate.endpoint.redacted()),
    };
    Ok((view, probe, statuses, state.last_report))
}

pub async fn resolve_egress<P: AppPorts>(
    app: &App<P>,
    direct_override: bool,
    warnings: &mut Vec<String>,
) -> AppResult<(Option<ProxyCandidate>, GeoIpProbe)> {
    resolve_egress_with(app, direct_override, false, warnings).await
}

async fn resolve_egress_quick<P: AppPorts>(
    app: &App<P>,
    direct_override: bool,
    warnings: &mut Vec<String>,
) -> AppResult<(Option<ProxyCandidate>, GeoIpProbe)> {
    resolve_egress_with(app, direct_override, true, warnings).await
}

async fn resolve_egress_with<P: AppPorts>(
    app: &App<P>,
    direct_override: bool,
    quick: bool,
    warnings: &mut Vec<String>,
) -> AppResult<(Option<ProxyCandidate>, GeoIpProbe)> {
    if !direct_override {
        let mut discovered = match app.ports.proxy_discovery().discover(&app.config).await {
            Ok(candidates) => candidates,
            Err(error) => {
                warnings.push(format!("proxy discovery failed: {error}"));
                Vec::new()
            }
        };
        if discovered
            .iter()
            .any(|candidate| candidate.source == ProxySource::Config)
        {
            discovered.retain(|candidate| candidate.source == ProxySource::Config);
        }
        discovered.sort_by_key(|candidate| candidate.priority);
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for candidate in discovered {
            if seen.insert(candidate.endpoint.to_url_string()) {
                unique.push(candidate);
            }
        }
        let mut index = 0;
        while index < unique.len() {
            let priority = unique[index].priority;
            let mut end = index + 1;
            while end < unique.len() && unique[end].priority == priority {
                end += 1;
            }
            let group = &unique[index..end];
            if let Some((candidate, probe)) = probe_proxy_group(app, group, quick).await {
                return Ok((Some(candidate), probe));
            }
            index = end;
        }
        warnings
            .push("no configured or discovered proxy is reachable; using direct route".to_owned());
    }
    let probe = if quick {
        app.ports.geoip().probe_quick(&app.config, None).await?
    } else {
        app.ports.geoip().probe(&app.config, None).await?
    };
    Ok((None, probe))
}

async fn probe_proxy_group<P: AppPorts>(
    app: &App<P>,
    group: &[ProxyCandidate],
    quick: bool,
) -> Option<(ProxyCandidate, GeoIpProbe)> {
    let mut routes: Vec<(String, Vec<ProxyCandidate>)> = Vec::new();
    for candidate in group {
        let route_id = candidate.endpoint.route_id();
        if let Some((_, existing)) = routes.iter_mut().find(|(id, _)| *id == route_id) {
            existing.push(candidate.clone());
        } else {
            routes.push((route_id, vec![candidate.clone()]));
        }
    }

    let primary: Vec<ProxyCandidate> = routes
        .iter()
        .filter_map(|(_, candidates)| candidates.first().cloned())
        .collect();
    let outcomes = join_all(primary.iter().map(|candidate| async {
        let result = probe_candidate(app, candidate, quick).await;
        (candidate.clone(), result)
    }))
    .await;
    let mut first_success = None;
    let mut failed_routes = Vec::new();
    for (index, (candidate, outcome)) in outcomes.into_iter().enumerate() {
        match outcome {
            Ok(probe) => {
                if first_success.is_none() {
                    first_success = Some((candidate, probe));
                }
            }
            Err(error) => {
                debug!("proxy candidate failed: {error}");
                failed_routes.push(index);
            }
        }
    }
    if first_success.is_some() {
        return first_success;
    }

    let fallbacks: Vec<ProxyCandidate> = failed_routes
        .iter()
        .flat_map(|index| routes[*index].1.iter().skip(1).cloned())
        .collect();
    if fallbacks.is_empty() {
        return None;
    }
    let outcomes = join_all(fallbacks.iter().map(|candidate| async {
        let result = probe_candidate(app, candidate, quick).await;
        (candidate.clone(), result)
    }))
    .await;
    for (candidate, outcome) in outcomes {
        match outcome {
            Ok(probe) => return Some((candidate, probe)),
            Err(error) => debug!("proxy candidate failed: {error}"),
        }
    }
    None
}

async fn probe_candidate<P: AppPorts>(
    app: &App<P>,
    candidate: &ProxyCandidate,
    quick: bool,
) -> AppResult<GeoIpProbe> {
    if quick {
        app.ports
            .geoip()
            .probe_quick(&app.config, Some(&candidate.endpoint))
            .await
    } else {
        app.ports
            .geoip()
            .probe(&app.config, Some(&candidate.endpoint))
            .await
    }
}

pub async fn list_mirrors<P: AppPorts>(
    app: &App<P>,
    ecosystem: Option<Ecosystem>,
    refresh: bool,
    direct: bool,
) -> AppResult<Vec<MirrorCandidate>> {
    let state = app.ports.state().load().await?;
    let proxy = if refresh {
        let mut warnings = Vec::new();
        resolve_egress(app, direct, &mut warnings)
            .await
            .ok()
            .and_then(|(candidate, _)| candidate.map(|candidate| candidate.endpoint))
    } else {
        None
    };
    let requested: Vec<_> = ecosystem.map(|value| vec![value]).unwrap_or_else(|| {
        vec![
            Ecosystem::Pacman,
            Ecosystem::Apt,
            Ecosystem::Dnf,
            Ecosystem::Zypper,
            Ecosystem::Npm,
            Ecosystem::Pnpm,
            Ecosystem::Yarn,
        ]
    });
    let mut result = Vec::new();
    let mut cache = state.catalog_cache.clone();
    for item in requested {
        let canonical = item.mirror_ecosystem().unwrap_or(item);
        let mut candidates: Vec<_> = app
            .config
            .mirrors
            .iter()
            .filter(|mirror| mirror.ecosystem == canonical && mirror.enabled)
            .cloned()
            .collect();
        candidates.extend(catalog::built_in(canonical, &pacman_arch()));
        if let Some(cached) = state.catalog_cache.get(canonical.as_str()) {
            candidates.extend(cached.iter().cloned());
        }
        let live = app
            .ports
            .catalog()
            .candidates(canonical, &app.config, proxy.as_ref(), refresh)
            .await?;
        if refresh {
            cache.insert(canonical.as_str().to_owned(), live.clone());
        }
        candidates.extend(live);
        result.extend(merge_candidates(candidates));
    }
    if refresh {
        let mut state = state;
        state.catalog_cache = cache;
        app.ports.state().save(&state).await?;
    }
    result.sort_by(|left, right| {
        left.ecosystem
            .cmp(&right.ecosystem)
            .then_with(|| right.priority.cmp(&left.priority))
            .then_with(|| left.country_code.cmp(&right.country_code))
            .then_with(|| left.name.cmp(&right.name))
    });
    result.dedup_by(|left, right| left.identity() == right.identity());
    Ok(result)
}

pub async fn restore<P: AppPorts>(app: &App<P>) -> AppResult<Vec<ApplyReport>> {
    let mut reports = app.ports.user_managers().restore().await?;
    reports.extend(app.ports.system_apply().restore().await?);
    let mut state = app.ports.state().load().await?;
    state.last_observation = None;
    state.last_report = None;
    state.last_benchmark_at = None;
    app.ports.state().save(&state).await?;
    Ok(reports)
}

pub async fn doctor<P: AppPorts>(app: &App<P>) -> DoctorReport {
    let state = app.ports.state().load().await.unwrap_or_default();
    let mut checks = vec![DoctorCheck {
        name: "configuration".to_owned(),
        ok: true,
        detail: app.config_path.display().to_string(),
    }];
    match app.ports.proxy_discovery().discover(&app.config).await {
        Ok(candidates) => checks.push(DoctorCheck {
            name: "proxy_discovery".to_owned(),
            ok: !candidates.is_empty(),
            detail: if candidates.is_empty() {
                "no proxy candidate found".to_owned()
            } else {
                candidates
                    .iter()
                    .map(|candidate| {
                        format!(
                            "{}={}",
                            candidate.source.as_str(),
                            candidate.endpoint.redacted()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        }),
        Err(error) => checks.push(DoctorCheck {
            name: "proxy_discovery".to_owned(),
            ok: false,
            detail: error.to_string(),
        }),
    }
    let mut warnings = Vec::new();
    match resolve_egress(app, false, &mut warnings).await {
        Ok((proxy, probe)) => checks.push(DoctorCheck {
            name: "egress".to_owned(),
            ok: true,
            detail: format!(
                "{} via {} ({:.1} ms)",
                probe.location.country_code,
                proxy
                    .map(|candidate| candidate.endpoint.redacted())
                    .unwrap_or_else(|| "direct".to_owned()),
                probe.latency_ms
            ),
        }),
        Err(error) => checks.push(DoctorCheck {
            name: "egress".to_owned(),
            ok: false,
            detail: error.to_string(),
        }),
    }
    let mut statuses = app.ports.user_managers().status().await.unwrap_or_default();
    statuses.extend(
        app.ports
            .system_managers()
            .status()
            .await
            .unwrap_or_default(),
    );
    let installed = statuses.iter().filter(|status| status.installed).count();
    checks.push(DoctorCheck {
        name: "managers".to_owned(),
        ok: installed > 0,
        detail: statuses
            .iter()
            .map(|status| {
                format!(
                    "{}={}",
                    status.manager.as_str(),
                    if status.installed {
                        "installed"
                    } else {
                        "absent"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
    });
    let helper_available = app.ports.system_apply().available().await;
    checks.push(DoctorCheck {
        name: "system_helper".to_owned(),
        ok: helper_available,
        detail: if helper_available {
            "available".to_owned()
        } else {
            "unavailable; system mirror/proxy writes may be skipped".to_owned()
        },
    });
    checks.push(DoctorCheck {
        name: "catalog_cache".to_owned(),
        ok: true,
        detail: format!("{} cached ecosystems", state.catalog_cache.len()),
    });
    DoctorReport { checks }
}

pub async fn daemon<P: AppPorts>(app: &App<P>) -> AppResult<()> {
    if !app.ports.state().lock_daemon().await? {
        return Err(AppError::state("another vpn-geo daemon is already running"));
    }
    let result = daemon_locked(app).await;
    app.ports.state().unlock_daemon().await;
    result
}

async fn daemon_locked<P: AppPorts>(app: &App<P>) -> AppResult<()> {
    let mut state = app.ports.state().load().await?;
    let mut debouncer = ObservationDebouncer::new(app.config.stable_samples);
    if let Some(observation) = state.last_observation.clone() {
        debouncer.seed(observation);
    }
    let mut last_benchmark_at = state.last_benchmark_at;
    let mut initial_scan_needed = state.last_report.is_none()
        || should_rebenchmark(
            last_benchmark_at,
            epoch_seconds(),
            app.config.rebenchmark_interval,
        );
    if !initial_scan_needed {
        let mut warnings = Vec::new();
        match resolve_egress_quick(app, false, &mut warnings).await {
            Ok((proxy, probe)) => {
                let observation = observation_key(proxy.as_ref(), &probe);
                let had_stable_observation = debouncer.stable().is_some();
                let previously_stable = debouncer.stable() == Some(&observation);
                let changed = debouncer.observe(observation).is_some();
                initial_scan_needed = !had_stable_observation || changed;
                if !initial_scan_needed && previously_stable {
                    if let Some(report) = state.last_report.as_ref() {
                        let proxy_endpoint = proxy.as_ref().map(|candidate| &candidate.endpoint);
                        if let Err(error) =
                            reconcile_runtime_configuration(app, report, proxy_endpoint).await
                        {
                            warn!("initial configuration reconciliation failed: {error}");
                        }
                    }
                }
            }
            Err(error) => warn!("initial egress probe failed: {error}"),
        }
    }
    if initial_scan_needed {
        match scan(
            app,
            ScanOptions {
                direct: false,
                refresh: false,
            },
        )
        .await
        {
            Ok(report) => {
                last_benchmark_at = Some(report.generated_at);
                state = app.ports.state().load().await?;
                if let Some(observation) = state.last_observation.clone() {
                    debouncer.seed(observation);
                }
            }
            Err(error) => warn!("initial scan failed: {error}"),
        }
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|error| AppError::io(format!("install SIGTERM handler: {error}")))?;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = term.recv() => break,
            _ = tokio::time::sleep(app.config.poll_interval) => {}
        }
        let mut warnings = Vec::new();
        match resolve_egress_quick(app, false, &mut warnings).await {
            Ok((proxy, probe)) => {
                let observation = observation_key(proxy.as_ref(), &probe);
                let changed = debouncer.observe(observation).is_some();
                let due = should_rebenchmark(
                    last_benchmark_at,
                    epoch_seconds(),
                    app.config.rebenchmark_interval,
                );
                if changed || due {
                    info!(
                        "proxy/egress change detected; refreshing mirrors (proxied={}, country={})",
                        proxy.is_some(),
                        probe.location.country_code
                    );
                    match scan(
                        app,
                        ScanOptions {
                            direct: false,
                            refresh: false,
                        },
                    )
                    .await
                    {
                        Ok(report) => {
                            last_benchmark_at = Some(report.generated_at);
                            state = app.ports.state().load().await?;
                            if let Some(observation) = state.last_observation.clone() {
                                debouncer.seed(observation);
                            }
                        }
                        Err(error) => warn!("scan failed: {error}"),
                    }
                }
            }
            Err(error) => warn!("egress probe failed: {error}"),
        }
    }
    debug!("daemon stopped");
    Ok(())
}

fn observation_key(proxy: Option<&ProxyCandidate>, probe: &GeoIpProbe) -> ObservationKey {
    ObservationKey {
        proxied: proxy.is_some(),
        proxy: proxy.map(|candidate| candidate.endpoint.route_id()),
        country_code: Some(probe.location.country_code.clone()),
        fingerprint: probe.location.ip_hash.clone(),
    }
}

fn canonical_mirror_ecosystems(installed: &[Ecosystem]) -> Vec<Ecosystem> {
    let mut result = Vec::new();
    for manager in installed {
        if let Some(mirror) = canonical_mirror(*manager) {
            if !result.contains(&mirror) {
                result.push(mirror);
            }
        }
    }
    result
}

fn canonical_mirror(manager: Ecosystem) -> Option<Ecosystem> {
    match manager {
        Ecosystem::Pnpm => Some(Ecosystem::Npm),
        other => other.mirror_ecosystem(),
    }
}

fn group_candidates(
    candidates: Vec<MirrorCandidate>,
) -> BTreeMap<Option<String>, Vec<MirrorCandidate>> {
    let mut groups: BTreeMap<Option<String>, Vec<MirrorCandidate>> = BTreeMap::new();
    for candidate in candidates {
        groups
            .entry(candidate.target.clone())
            .or_default()
            .push(candidate);
    }
    groups
}

fn merge_candidates(candidates: Vec<MirrorCandidate>) -> Vec<MirrorCandidate> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    let mut sorted = candidates;
    sorted.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.base_url.cmp(&right.base_url))
    });
    for candidate in sorted {
        let identity = (
            candidate.ecosystem,
            candidate.target.clone(),
            candidate.base_url.clone(),
        );
        if seen.insert(identity) {
            unique.push(candidate);
        }
    }
    unique
}

pub fn pacman_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64".to_owned(),
        "aarch64" => "aarch64".to_owned(),
        "arm" => "armv7h".to_owned(),
        other => other.to_owned(),
    }
}

pub fn empty_scan_report() -> ScanReport {
    ScanReport {
        generated_at: epoch_seconds(),
        proxied: false,
        proxy: ProxyView {
            active: false,
            source: None,
            endpoint: None,
        },
        exit_country: None,
        latitude: None,
        longitude: None,
        egress_latency_ms: 0.0,
        selections: Vec::new(),
        applied: Vec::new(),
        warnings: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use async_trait::async_trait;
    use vpn_geo_domain::model::{
        ApplyReport, BenchmarkResult, Ecosystem, GeoIpProbe, Location, ManagerStatus,
        MirrorCandidate, ProxyCandidate, ProxyEndpoint, ProxyScheme, ProxySource,
    };

    use super::*;
    use crate::ports::{
        AppPorts, GeoIpGateway, ManagerGateway, MirrorCatalogGateway, ProxyDiscoverer,
        SpeedGateway, StateStore, SystemApplyGateway,
    };

    struct FakeProxy(Vec<ProxyCandidate>);

    #[async_trait]
    impl ProxyDiscoverer for FakeProxy {
        async fn discover(&self, _config: &Config) -> AppResult<Vec<ProxyCandidate>> {
            Ok(self.0.clone())
        }
    }

    #[derive(Default)]
    struct FakeGeoIp {
        full: AtomicUsize,
        quick: AtomicUsize,
        second_faster: bool,
    }

    impl FakeGeoIp {
        fn sample(proxy: Option<&ProxyEndpoint>, latency_ms: f64) -> GeoIpProbe {
            GeoIpProbe {
                location: Location {
                    country_code: if proxy.is_some() { "JP" } else { "US" }.to_owned(),
                    latitude: 35.0,
                    longitude: 139.0,
                    source: "fake".to_owned(),
                    agreement: 2,
                    ip_hash: Some(
                        if proxy.is_some() {
                            "proxy-jp"
                        } else {
                            "direct-us"
                        }
                        .to_owned(),
                    ),
                },
                latency_ms,
            }
        }
    }

    #[async_trait]
    impl GeoIpGateway for FakeGeoIp {
        async fn probe(
            &self,
            _config: &Config,
            proxy: Option<&ProxyEndpoint>,
        ) -> AppResult<GeoIpProbe> {
            self.full.fetch_add(1, Ordering::Relaxed);
            let latency_ms = if self.second_faster
                && proxy.is_some_and(|endpoint| endpoint.scheme == ProxyScheme::Socks5)
            {
                1.0
            } else {
                100.0
            };
            Ok(Self::sample(proxy, latency_ms))
        }

        async fn probe_quick(
            &self,
            _config: &Config,
            proxy: Option<&ProxyEndpoint>,
        ) -> AppResult<GeoIpProbe> {
            self.quick.fetch_add(1, Ordering::Relaxed);
            let latency_ms = if self.second_faster
                && proxy.is_some_and(|endpoint| endpoint.scheme == ProxyScheme::Socks5)
            {
                1.0
            } else {
                100.0
            };
            Ok(Self::sample(proxy, latency_ms))
        }
    }

    struct FakeSpeed;

    #[async_trait]
    impl SpeedGateway for FakeSpeed {
        async fn measure(
            &self,
            candidates: &[MirrorCandidate],
            _config: &Config,
            _proxy: Option<&ProxyEndpoint>,
        ) -> AppResult<Vec<BenchmarkResult>> {
            Ok(candidates
                .iter()
                .map(|candidate| BenchmarkResult {
                    candidate: candidate.clone(),
                    latency_ms: Some(10.0),
                    bytes: 1024,
                    mbps: 100.0,
                    error: None,
                })
                .collect())
        }
    }

    struct FakeCatalog;

    #[async_trait]
    impl MirrorCatalogGateway for FakeCatalog {
        async fn candidates(
            &self,
            ecosystem: Ecosystem,
            _config: &Config,
            _proxy: Option<&ProxyEndpoint>,
            _refresh: bool,
        ) -> AppResult<Vec<MirrorCandidate>> {
            Ok(vec![MirrorCandidate {
                ecosystem,
                target: None,
                name: "jp-fast".to_owned(),
                country_code: "JP".to_owned(),
                region: "asia".to_owned(),
                base_url: "https://jp.example/".to_owned(),
                test_url: Some("https://jp.example/file".to_owned()),
                priority: 100,
                source: "fake".to_owned(),
                enabled: true,
            }])
        }
    }

    struct FakeManagers {
        installed: Vec<Ecosystem>,
        applied: Mutex<Vec<ManagerApplyPlan>>,
    }

    #[async_trait]
    impl ManagerGateway for FakeManagers {
        async fn detect(&self) -> AppResult<Vec<Ecosystem>> {
            Ok(self.installed.clone())
        }

        async fn status(&self) -> AppResult<Vec<ManagerStatus>> {
            Ok(self
                .installed
                .iter()
                .map(|manager| ManagerStatus {
                    manager: *manager,
                    installed: true,
                    managed: false,
                    proxy_configured: false,
                    config_path: None,
                    current_mirror: None,
                    notes: Vec::new(),
                })
                .collect())
        }

        async fn apply(&self, plan: &ManagerApplyPlan) -> AppResult<Vec<ApplyReport>> {
            self.applied.lock().unwrap().push(plan.clone());
            Ok(plan
                .managers
                .iter()
                .map(|manager| ApplyReport {
                    manager: *manager,
                    changed: true,
                    summary: "fake".to_owned(),
                })
                .collect())
        }

        async fn restore(&self) -> AppResult<Vec<ApplyReport>> {
            Ok(Vec::new())
        }
    }

    struct FakeSystemApply {
        available: bool,
        applied: Mutex<Vec<ManagerApplyPlan>>,
    }

    #[async_trait]
    impl SystemApplyGateway for FakeSystemApply {
        async fn apply(&self, plan: &ManagerApplyPlan) -> AppResult<Vec<ApplyReport>> {
            self.applied.lock().unwrap().push(plan.clone());
            Ok(plan
                .managers
                .iter()
                .map(|manager| ApplyReport {
                    manager: *manager,
                    changed: true,
                    summary: "fake-system".to_owned(),
                })
                .collect())
        }

        async fn restore(&self) -> AppResult<Vec<ApplyReport>> {
            Ok(Vec::new())
        }

        async fn available(&self) -> bool {
            self.available
        }
    }

    #[derive(Default)]
    struct MemoryState {
        state: Mutex<DaemonState>,
    }

    #[async_trait]
    impl StateStore for MemoryState {
        async fn load(&self) -> AppResult<DaemonState> {
            Ok(self.state.lock().unwrap().clone())
        }

        async fn save(&self, state: &DaemonState) -> AppResult<()> {
            *self.state.lock().unwrap() = state.clone();
            Ok(())
        }

        async fn lock(&self) -> AppResult<bool> {
            Ok(true)
        }

        async fn unlock(&self) {}

        async fn lock_daemon(&self) -> AppResult<bool> {
            Ok(true)
        }

        async fn unlock_daemon(&self) {}
    }

    struct Fakes {
        proxy: FakeProxy,
        geoip: FakeGeoIp,
        speed: FakeSpeed,
        catalog: FakeCatalog,
        user: FakeManagers,
        system: FakeManagers,
        system_apply: FakeSystemApply,
        state: MemoryState,
    }

    impl AppPorts for Fakes {
        fn proxy_discovery(&self) -> &dyn ProxyDiscoverer {
            &self.proxy
        }
        fn geoip(&self) -> &dyn GeoIpGateway {
            &self.geoip
        }
        fn speed(&self) -> &dyn SpeedGateway {
            &self.speed
        }
        fn catalog(&self) -> &dyn MirrorCatalogGateway {
            &self.catalog
        }
        fn user_managers(&self) -> &dyn ManagerGateway {
            &self.user
        }
        fn system_managers(&self) -> &dyn ManagerGateway {
            &self.system
        }
        fn system_apply(&self) -> &dyn SystemApplyGateway {
            &self.system_apply
        }
        fn state(&self) -> &dyn StateStore {
            &self.state
        }
    }

    fn fakes(with_proxy: bool) -> Fakes {
        Fakes {
            proxy: FakeProxy(if with_proxy {
                vec![ProxyCandidate::new(
                    ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap(),
                    ProxySource::Loopback,
                )]
            } else {
                Vec::new()
            }),
            geoip: FakeGeoIp::default(),
            speed: FakeSpeed,
            catalog: FakeCatalog,
            user: FakeManagers {
                installed: vec![Ecosystem::Npm],
                applied: Mutex::new(Vec::new()),
            },
            system: FakeManagers {
                installed: vec![Ecosystem::Pacman],
                applied: Mutex::new(Vec::new()),
            },
            system_apply: FakeSystemApply {
                available: true,
                applied: Mutex::new(Vec::new()),
            },
            state: MemoryState::default(),
        }
    }

    #[tokio::test]
    async fn scan_uses_proxy_country_and_applies_both_scopes() {
        let app = App::new(Config::default(), PathBuf::from("test.toml"), fakes(true));
        let report = scan(
            &app,
            ScanOptions {
                direct: false,
                refresh: true,
            },
        )
        .await
        .unwrap();
        assert!(report.proxied);
        assert_eq!(report.exit_country.as_deref(), Some("JP"));
        assert_eq!(app.ports.user.applied.lock().unwrap().len(), 1);
        assert_eq!(app.ports.system_apply.applied.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn direct_scan_switches_to_direct_country() {
        let app = App::new(Config::default(), PathBuf::from("test.toml"), fakes(true));
        let report = scan(
            &app,
            ScanOptions {
                direct: true,
                refresh: false,
            },
        )
        .await
        .unwrap();
        assert!(!report.proxied);
        assert_eq!(report.exit_country.as_deref(), Some("US"));
    }

    #[tokio::test]
    async fn startup_reconciliation_reapplies_without_rebenchmarking() {
        let app = App::new(Config::default(), PathBuf::from("test.toml"), fakes(true));
        let report = scan(
            &app,
            ScanOptions {
                direct: false,
                refresh: true,
            },
        )
        .await
        .unwrap();
        app.ports.user.applied.lock().unwrap().clear();
        app.ports.system_apply.applied.lock().unwrap().clear();
        let full_before = app.ports.geoip.full.load(Ordering::Relaxed);
        let quick_before = app.ports.geoip.quick.load(Ordering::Relaxed);

        let proxy = ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap();
        reconcile_runtime_configuration(&app, &report, Some(&proxy))
            .await
            .unwrap();

        assert_eq!(app.ports.geoip.full.load(Ordering::Relaxed), full_before);
        assert_eq!(app.ports.geoip.quick.load(Ordering::Relaxed), quick_before);
        let user_plans = app.ports.user.applied.lock().unwrap();
        let system_plans = app.ports.system_apply.applied.lock().unwrap();
        assert_eq!(user_plans.len(), 1);
        assert_eq!(system_plans.len(), 1);
        assert!(user_plans[0].proxied);
        assert!(system_plans[0].proxied);
        assert_eq!(user_plans[0].selections.len(), 1);
        assert_eq!(user_plans[0].selections[0].ecosystem, Ecosystem::Npm);
        assert_eq!(system_plans[0].selections.len(), 1);
        assert_eq!(system_plans[0].selections[0].ecosystem, Ecosystem::Pacman);
    }

    #[test]
    fn pnpm_reuses_the_npm_registry_selection() {
        assert_eq!(canonical_mirror(Ecosystem::Pnpm), Some(Ecosystem::Npm));
        assert_eq!(canonical_mirror(Ecosystem::Yay), Some(Ecosystem::Pacman));
    }

    #[tokio::test]
    async fn quick_egress_probe_uses_single_source_gateway() {
        let app = App::new(Config::default(), PathBuf::from("test.toml"), fakes(true));
        let mut warnings = Vec::new();
        let (proxy, probe) = resolve_egress_quick(&app, false, &mut warnings)
            .await
            .unwrap();
        assert!(proxy.is_some());
        assert_eq!(probe.location.country_code, "JP");
        assert_eq!(app.ports.geoip.full.load(Ordering::Relaxed), 0);
        assert!(app.ports.geoip.quick.load(Ordering::Relaxed) >= 1);
    }

    #[tokio::test]
    async fn equal_priority_proxy_selection_is_deterministic() {
        let mut ports = fakes(true);
        ports.proxy = FakeProxy(vec![
            ProxyCandidate::new(
                ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap(),
                ProxySource::Gnome,
            ),
            ProxyCandidate::new(
                ProxyEndpoint::parse("socks5://127.0.0.1:7898").unwrap(),
                ProxySource::Kde,
            ),
        ]);
        ports.geoip.second_faster = true;
        let app = App::new(Config::default(), PathBuf::from("test.toml"), ports);
        let mut warnings = Vec::new();
        let (proxy, _) = resolve_egress_quick(&app, false, &mut warnings)
            .await
            .unwrap();
        let proxy = proxy.unwrap();
        assert_eq!(proxy.source, ProxySource::Gnome);
        assert_eq!(proxy.endpoint.scheme, ProxyScheme::Http);
        assert_eq!(app.ports.geoip.quick.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn same_proxy_authority_is_probed_once_across_schemes() {
        let mut ports = fakes(true);
        ports.proxy = FakeProxy(vec![
            ProxyCandidate::new(
                ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap(),
                ProxySource::Gnome,
            ),
            ProxyCandidate::new(
                ProxyEndpoint::parse("socks5://127.0.0.1:7897").unwrap(),
                ProxySource::Kde,
            ),
        ]);
        let app = App::new(Config::default(), PathBuf::from("test.toml"), ports);
        let mut warnings = Vec::new();
        let (proxy, _) = resolve_egress_quick(&app, false, &mut warnings)
            .await
            .unwrap();
        assert_eq!(proxy.unwrap().source, ProxySource::Gnome);
        assert_eq!(app.ports.geoip.quick.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn observation_key_ignores_same_authority_scheme() {
        let http = ProxyCandidate::new(
            ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap(),
            ProxySource::Gnome,
        );
        let socks = ProxyCandidate::new(
            ProxyEndpoint::parse("socks5://127.0.0.1:7897").unwrap(),
            ProxySource::Kde,
        );
        let probe = FakeGeoIp::sample(Some(&http.endpoint), 10.0);
        assert_eq!(
            observation_key(Some(&http), &probe),
            observation_key(Some(&socks), &probe)
        );
    }
}

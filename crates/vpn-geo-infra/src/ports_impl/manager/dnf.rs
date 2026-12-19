use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use vpn_geo_app::{AppError, AppResult, ports::ManagerApplyPlan};
use vpn_geo_domain::model::{Ecosystem, ProxyEndpoint, SelectionResult};

use crate::ports_impl::{backup::FileManager, layout::SystemLayout};

const BLOCK_START: &str = "# BEGIN vpn-geo";
const BLOCK_END: &str = "# END vpn-geo";

#[derive(Clone, Debug)]
pub(crate) struct RepoDef {
    pub id: String,
    pub file: PathBuf,
    pub enabled: bool,
    pub metalink: Option<String>,
    pub mirrorlist: Option<String>,
    pub baseurls: Vec<String>,
}

pub(crate) fn discover_repos(layout: &SystemLayout) -> AppResult<Vec<RepoDef>> {
    let dir = layout.path("/etc/yum.repos.d");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<_> = fs::read_dir(&dir)
        .map_err(|error| AppError::io(format!("read {}: {error}", dir.display())))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("repo"))
        .collect();
    files.sort();
    let mut repos = Vec::new();
    for file in files {
        let contents = fs::read_to_string(&file)
            .map_err(|error| AppError::io(format!("read {}: {error}", file.display())))?;
        repos.extend(parse_repo_file(&file, &contents));
    }
    Ok(repos)
}

pub fn current_mirror(layout: &SystemLayout) -> Option<String> {
    discover_repos(layout)
        .ok()?
        .into_iter()
        .find(|repo| repo.enabled)
        .and_then(|repo| {
            repo.baseurls
                .into_iter()
                .next()
                .or(repo.metalink)
                .or(repo.mirrorlist)
        })
}

pub fn apply(
    fm: &mut FileManager,
    layout: &SystemLayout,
    plan: &ManagerApplyPlan,
) -> AppResult<(bool, String)> {
    let mut changed = apply_proxy(fm, layout, plan.proxy.as_ref())?;
    let selections: Vec<_> = plan
        .selections
        .iter()
        .filter(|selection| selection.ecosystem == Ecosystem::Dnf)
        .collect();
    if selections.is_empty() {
        return Ok((
            changed,
            "dnf proxy configuration updated; no mirror selection".to_owned(),
        ));
    }
    let mut targets = BTreeMap::new();
    for selection in selections {
        let Some(target) = selection.target.as_deref() else {
            continue;
        };
        let Some(urls) = render_baseurls(selection) else {
            continue;
        };
        targets.insert(target.to_owned(), urls);
    }
    if targets.is_empty() {
        return Ok((
            changed,
            "dnf proxy configuration updated; no repository target matched".to_owned(),
        ));
    }

    let use_override =
        layout.path("/usr/bin/dnf5").is_file() || layout.path("/etc/dnf/repos.override.d").is_dir();
    let mut rewritten = 0usize;
    if use_override {
        let override_path = layout.path("/etc/dnf/repos.override.d/99-vpn-geo.repo");
        let body = render_override(&targets);
        changed |= fm.write(&override_path, body.as_bytes(), Some(0o644))?;
        rewritten = targets.len();
    } else {
        let repos = discover_repos(layout)?;
        let mut by_file: BTreeMap<PathBuf, BTreeMap<String, String>> = BTreeMap::new();
        for repo in repos {
            if let Some(urls) = targets.get(&repo.id) {
                by_file
                    .entry(repo.file)
                    .or_default()
                    .insert(repo.id, urls.clone());
            }
        }
        for (file, section_targets) in by_file {
            let original = fs::read_to_string(&file)
                .map_err(|error| AppError::io(format!("read {}: {error}", file.display())))?;
            let updated = rewrite_repo_file(&original, &section_targets);
            if updated != original {
                changed |= fm.write(&file, updated.as_bytes(), None)?;
                rewritten += section_targets.len();
            }
        }
    }
    Ok((
        changed,
        format!(
            "dnf proxy updated; {} repository mirror override(s) applied",
            rewritten
        ),
    ))
}

fn apply_proxy(
    fm: &mut FileManager,
    layout: &SystemLayout,
    proxy: Option<&ProxyEndpoint>,
) -> AppResult<bool> {
    let path = layout.path("/etc/dnf/dnf.conf");
    let original = fs::read_to_string(&path).unwrap_or_else(|_| "[main]\n".to_owned());
    let (proxy_url, username, password) = match proxy {
        Some(proxy) => (
            proxy.to_url_string(),
            proxy.username.clone().unwrap_or_default(),
            proxy.password.clone().unwrap_or_default(),
        ),
        None => (String::new(), String::new(), String::new()),
    };
    let block = format!(
        "{BLOCK_START}\nproxy={proxy_url}\nproxy_username={username}\nproxy_password={password}\n{BLOCK_END}\n"
    );
    let updated = upsert_main_block(&original, &block);
    fm.write(&path, updated.as_bytes(), None)
}

fn parse_repo_file(file: &Path, contents: &str) -> Vec<RepoDef> {
    let mut repos = Vec::new();
    let mut current: Option<RepoAccumulator> = None;
    let mut active_key: Option<String> = None;
    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            active_key = None;
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if let Some(accumulator) = current.take() {
                repos.push(accumulator.finish(file));
            }
            current = Some(RepoAccumulator::new(
                trimmed[1..trimmed.len() - 1].trim().to_owned(),
            ));
            active_key = None;
            continue;
        }
        let Some(accumulator) = current.as_mut() else {
            continue;
        };
        if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
            if let Some(key) = active_key.as_deref() {
                accumulator.add_continuation(key, trimmed);
            }
            continue;
        }
        let Some((key, value)) = raw_line.split_once('=') else {
            active_key = None;
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        accumulator.set(&key, value.trim());
        active_key = Some(key);
    }
    if let Some(accumulator) = current {
        repos.push(accumulator.finish(file));
    }
    repos
}

#[derive(Clone, Debug)]
struct RepoAccumulator {
    id: String,
    enabled: bool,
    metalink: Option<String>,
    mirrorlist: Option<String>,
    baseurls: Vec<String>,
}

impl RepoAccumulator {
    fn new(id: String) -> Self {
        Self {
            id,
            enabled: true,
            metalink: None,
            mirrorlist: None,
            baseurls: Vec::new(),
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        match key {
            "enabled" => {
                self.enabled = matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                );
            }
            "metalink" => self.metalink = non_empty(value),
            "mirrorlist" => self.mirrorlist = non_empty(value),
            "baseurl" => {
                self.baseurls
                    .extend(value.split_whitespace().map(str::to_owned));
            }
            _ => {}
        }
    }

    fn add_continuation(&mut self, key: &str, value: &str) {
        if key == "baseurl" {
            self.baseurls
                .extend(value.split_whitespace().map(str::to_owned));
        }
    }

    fn finish(self, file: &Path) -> RepoDef {
        RepoDef {
            id: self.id,
            file: file.to_path_buf(),
            enabled: self.enabled,
            metalink: self.metalink,
            mirrorlist: self.mirrorlist,
            baseurls: self.baseurls,
        }
    }
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn render_baseurls(selection: &SelectionResult) -> Option<String> {
    let selected = selection.selected.as_ref()?;
    let mut urls = Vec::new();
    urls.push(selected.candidate.base_url.trim_end_matches('/').to_owned());
    for result in selection
        .fallbacks
        .iter()
        .filter(|result| result.error.is_none())
    {
        let base = result.candidate.base_url.trim_end_matches('/').to_owned();
        if !urls.contains(&base) {
            urls.push(base);
        }
    }
    Some(urls.join(" "))
}

fn render_override(targets: &BTreeMap<String, String>) -> String {
    let mut output = String::from("# Generated by vpn-geo\n");
    for (repo, urls) in targets {
        output.push_str(&format!(
            "[{repo}]\nmetalink=\nmirrorlist=\nbaseurl={urls}\n\n"
        ));
    }
    output
}

fn rewrite_repo_file(contents: &str, targets: &BTreeMap<String, String>) -> String {
    let mut output = Vec::new();
    let mut current_section: Option<String> = None;
    let mut inserted: BTreeSet<String> = BTreeSet::new();
    let mut skip_continuation = false;
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            flush_section(
                &mut output,
                current_section.as_deref(),
                targets,
                &mut inserted,
            );
            current_section = Some(trimmed[1..trimmed.len() - 1].trim().to_owned());
            skip_continuation = false;
            output.push(line.to_owned());
            continue;
        }
        if skip_continuation && (line.starts_with(' ') || line.starts_with('\t')) {
            continue;
        }
        skip_continuation = false;
        let is_target = current_section
            .as_deref()
            .is_some_and(|section| targets.contains_key(section));
        if is_target && !trimmed.starts_with('#') && !trimmed.starts_with(';') {
            if let Some((key, _)) = line.split_once('=') {
                let key = key.trim().to_ascii_lowercase();
                if matches!(key.as_str(), "metalink" | "mirrorlist" | "baseurl") {
                    skip_continuation = true;
                    continue;
                }
            }
        }
        output.push(line.to_owned());
    }
    flush_section(
        &mut output,
        current_section.as_deref(),
        targets,
        &mut inserted,
    );
    let mut rendered = output.join("\n");
    if contents.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

fn flush_section(
    output: &mut Vec<String>,
    section: Option<&str>,
    targets: &BTreeMap<String, String>,
    inserted: &mut BTreeSet<String>,
) {
    let Some(section) = section else {
        return;
    };
    if let Some(urls) = targets.get(section) {
        if inserted.insert(section.to_owned()) {
            output.push(format!("baseurl={urls}"));
        }
    }
}

fn upsert_main_block(contents: &str, block: &str) -> String {
    let mut lines: Vec<String> = strip_managed_block(contents)
        .lines()
        .map(str::to_owned)
        .collect();
    let main_start = lines
        .iter()
        .position(|line| line.trim().eq_ignore_ascii_case("[main]"));
    let Some(main_start) = main_start else {
        let mut output = format!("[main]\n{block}");
        if !contents.is_empty() {
            output.push('\n');
            output.push_str(contents);
        }
        return output;
    };
    let main_end = lines
        .iter()
        .enumerate()
        .skip(main_start + 1)
        .find_map(|(index, line)| {
            let trimmed = line.trim();
            (trimmed.starts_with('[') && trimmed.ends_with(']')).then_some(index)
        })
        .unwrap_or(lines.len());
    let block_lines: Vec<String> = block.lines().map(str::to_owned).collect();
    lines.splice(main_end..main_end, block_lines);
    let mut output = lines.join("\n");
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output
}

fn strip_managed_block(contents: &str) -> String {
    let mut output = Vec::new();
    let mut inside = false;
    for line in contents.lines() {
        if line.trim() == BLOCK_START {
            inside = true;
            continue;
        }
        if inside {
            if line.trim() == BLOCK_END {
                inside = false;
            }
            continue;
        }
        output.push(line);
    }
    let mut rendered = output.join("\n");
    if contents.ends_with('\n') && !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;
    use vpn_geo_domain::model::{BenchmarkResult, MirrorCandidate};

    fn selection(target: &str, base: &str) -> SelectionResult {
        SelectionResult {
            ecosystem: Ecosystem::Dnf,
            target: Some(target.to_owned()),
            exit_country: Some("JP".to_owned()),
            proxied: true,
            tested: 1,
            selected: Some(BenchmarkResult {
                candidate: MirrorCandidate {
                    ecosystem: Ecosystem::Dnf,
                    target: Some(target.to_owned()),
                    name: "jp".to_owned(),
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

    #[test]
    fn discovers_repo_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let repo = layout.path("/etc/yum.repos.d/fedora.repo");
        fs::create_dir_all(repo.parent().unwrap()).unwrap();
        fs::write(
            &repo,
            "[fedora]\nname=Fedora\nmetalink=https://mirrors.fedoraproject.org/metalink?repo=fedora-44&arch=x86_64\nenabled=1\n",
        )
        .unwrap();
        let repos = discover_repos(&layout).unwrap();
        assert_eq!(repos.len(), 1);
        assert!(repos[0].enabled);
        assert!(repos[0].metalink.as_deref().unwrap().contains("fedora-44"));
    }

    #[test]
    fn override_mode_writes_dnf5_override_and_proxy() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        fs::create_dir_all(layout.path("/etc/dnf/repos.override.d")).unwrap();
        let mut fm = FileManager::load(&layout, crate::ports_impl::layout::Scope::System).unwrap();
        let plan = ManagerApplyPlan {
            proxied: true,
            proxy: Some(ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap()),
            managers: vec![Ecosystem::Dnf],
            selections: vec![selection("fedora", "https://jp.example/fedora")],
        };
        let (changed, _) = apply(&mut fm, &layout, &plan).unwrap();
        assert!(changed);
        let override_file =
            fs::read_to_string(layout.path("/etc/dnf/repos.override.d/99-vpn-geo.repo")).unwrap();
        assert!(override_file.contains("[fedora]"));
        assert!(override_file.contains("baseurl=https://jp.example/fedora"));
        let main = fs::read_to_string(layout.path("/etc/dnf/dnf.conf")).unwrap();
        assert!(main.contains("proxy=http://127.0.0.1:7897"));
    }

    #[test]
    fn legacy_mode_rewrites_only_target_repo_section() {
        let contents = "[fedora]\nmetalink=https://mirror/old\nenabled=1\n\n[thirdparty]\nbaseurl=https://third.example/repo\n";
        let mut targets = BTreeMap::new();
        targets.insert("fedora".to_owned(), "https://jp.example/fedora".to_owned());
        let updated = rewrite_repo_file(contents, &targets);
        assert!(!updated.contains("metalink=https://mirror/old"));
        assert!(updated.contains("baseurl=https://jp.example/fedora"));
        assert!(updated.contains("baseurl=https://third.example/repo"));
    }
}

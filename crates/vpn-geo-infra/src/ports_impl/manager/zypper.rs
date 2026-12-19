use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use vpn_geo_app::{AppError, AppResult, ports::ManagerApplyPlan};
use vpn_geo_domain::model::{Ecosystem, ProxyEndpoint};

use crate::ports_impl::{backup::FileManager, layout::SystemLayout};

const BLOCK_START: &str = "# BEGIN vpn-geo";
const BLOCK_END: &str = "# END vpn-geo";

#[derive(Clone, Debug)]
pub(crate) struct RepoDef {
    pub id: String,
    pub file: PathBuf,
    pub enabled: bool,
    pub baseurl: Option<String>,
}

pub(crate) fn discover_repos(layout: &SystemLayout) -> AppResult<Vec<RepoDef>> {
    let dir = layout.path("/etc/zypp/repos.d");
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
        .and_then(|repo| repo.baseurl)
}

pub fn apply(
    fm: &mut FileManager,
    layout: &SystemLayout,
    plan: &ManagerApplyPlan,
) -> AppResult<(bool, String)> {
    let mut changed = apply_proxy(fm, layout, plan.proxy.as_ref())?;
    let targets: BTreeMap<String, String> = plan
        .selections
        .iter()
        .filter(|selection| selection.ecosystem == Ecosystem::Zypper)
        .filter_map(|selection| {
            let target = selection.target.as_deref()?;
            let base = selection
                .selected
                .as_ref()?
                .candidate
                .base_url
                .trim_end_matches('/')
                .to_owned();
            Some((target.to_owned(), base))
        })
        .collect();
    if targets.is_empty() {
        return Ok((
            changed,
            "zypper proxy configuration updated; no mirror selection".to_owned(),
        ));
    }
    let repos = discover_repos(layout)?;
    let mut by_file: BTreeMap<PathBuf, BTreeMap<String, String>> = BTreeMap::new();
    for repo in repos {
        if let Some(base) = targets.get(&repo.id) {
            by_file
                .entry(repo.file)
                .or_default()
                .insert(repo.id, base.clone());
        }
    }
    let mut rewritten = 0usize;
    for (file, section_targets) in by_file {
        let original = fs::read_to_string(&file)
            .map_err(|error| AppError::io(format!("read {}: {error}", file.display())))?;
        let updated = rewrite_repo_file(&original, &section_targets);
        if updated != original {
            changed |= fm.write(&file, updated.as_bytes(), None)?;
            rewritten += section_targets.len();
        }
    }
    Ok((
        changed,
        format!(
            "zypper proxy updated; {} repository base URL(s) applied",
            rewritten
        ),
    ))
}

fn apply_proxy(
    fm: &mut FileManager,
    layout: &SystemLayout,
    proxy: Option<&ProxyEndpoint>,
) -> AppResult<bool> {
    let path = layout.path("/etc/sysconfig/proxy");
    let original = fs::read_to_string(&path).unwrap_or_default();
    let block = render_proxy_block(proxy);
    let updated = replace_or_append_block(&original, &block);
    fm.write(&path, updated.as_bytes(), None)
}

fn render_proxy_block(proxy: Option<&ProxyEndpoint>) -> String {
    let (enabled, http, https, all) = match proxy {
        Some(proxy) => {
            let url = shell_double_quote(&proxy.to_url_string());
            ("yes", url.clone(), url.clone(), url)
        }
        None => ("no", String::new(), String::new(), String::new()),
    };
    format!(
        "{BLOCK_START}\nPROXY_ENABLED=\"{enabled}\"\nHTTP_PROXY=\"{http}\"\nHTTPS_PROXY=\"{https}\"\nALL_PROXY=\"{all}\"\nNO_PROXY=\"localhost,127.0.0.1,::1\"\n{BLOCK_END}\n"
    )
}

fn shell_double_quote(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn replace_or_append_block(original: &str, block: &str) -> String {
    let stripped = strip_managed_block(original);
    let mut output = stripped.trim_end_matches('\n').to_owned();
    if !output.is_empty() {
        output.push_str("\n\n");
    }
    output.push_str(block);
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
    if !rendered.is_empty() {
        rendered.push('\n');
    }
    rendered
}

fn parse_repo_file(file: &Path, contents: &str) -> Vec<RepoDef> {
    let mut repos = Vec::new();
    let mut current: Option<RepoAccumulator> = None;
    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if let Some(accumulator) = current.take() {
                repos.push(accumulator.finish(file));
            }
            current = Some(RepoAccumulator::new(
                trimmed[1..trimmed.len() - 1].trim().to_owned(),
            ));
            continue;
        }
        let Some(accumulator) = current.as_mut() else {
            continue;
        };
        let Some((key, value)) = raw_line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if key == "enabled" {
            accumulator.enabled = matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        } else if key == "baseurl" && accumulator.baseurl.is_none() {
            let value = value.trim();
            if !value.is_empty() {
                accumulator.baseurl = Some(value.to_owned());
            }
        }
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
    baseurl: Option<String>,
}

impl RepoAccumulator {
    fn new(id: String) -> Self {
        Self {
            id,
            enabled: true,
            baseurl: None,
        }
    }

    fn finish(self, file: &Path) -> RepoDef {
        RepoDef {
            id: self.id,
            file: file.to_path_buf(),
            enabled: self.enabled,
            baseurl: self.baseurl,
        }
    }
}

fn rewrite_repo_file(contents: &str, targets: &BTreeMap<String, String>) -> String {
    let mut output = Vec::new();
    let mut current_section: Option<String> = None;
    let mut inserted = false;
    let mut skip_continuation = false;
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if current_section
                .as_deref()
                .is_some_and(|section| targets.contains_key(section))
                && !inserted
            {
                if let Some(section) = current_section.as_deref() {
                    if let Some(base) = targets.get(section) {
                        output.push(format!("baseurl={base}"));
                    }
                }
            }
            current_section = Some(trimmed[1..trimmed.len() - 1].trim().to_owned());
            inserted = false;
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
                if key.trim().eq_ignore_ascii_case("baseurl") {
                    skip_continuation = true;
                    if !inserted {
                        if let Some(section) = current_section.as_deref() {
                            if let Some(base) = targets.get(section) {
                                output.push(format!("baseurl={base}"));
                                inserted = true;
                            }
                        }
                    }
                    continue;
                }
            }
        }
        output.push(line.to_owned());
    }
    if current_section
        .as_deref()
        .is_some_and(|section| targets.contains_key(section))
        && !inserted
    {
        if let Some(section) = current_section.as_deref() {
            if let Some(base) = targets.get(section) {
                output.push(format!("baseurl={base}"));
            }
        }
    }
    let mut rendered = output.join("\n");
    if contents.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;
    use vpn_geo_domain::model::{BenchmarkResult, MirrorCandidate, SelectionResult};

    fn selection(target: &str, base: &str) -> SelectionResult {
        SelectionResult {
            ecosystem: Ecosystem::Zypper,
            target: Some(target.to_owned()),
            exit_country: Some("JP".to_owned()),
            proxied: true,
            tested: 1,
            selected: Some(BenchmarkResult {
                candidate: MirrorCandidate {
                    ecosystem: Ecosystem::Zypper,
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
    fn discovers_zypper_repositories() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let file = layout.path("/etc/zypp/repos.d/repo-oss.repo");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "[repo-oss]\nname=Main Repository\nenabled=1\nbaseurl=https://download.opensuse.org/tumbleweed/repo/oss\n",
        )
        .unwrap();
        let repos = discover_repos(&layout).unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].id, "repo-oss");
        assert!(repos[0].baseurl.as_deref().unwrap().contains("opensuse"));
    }

    #[test]
    fn apply_rewrites_baseurl_and_manages_sysconfig_proxy() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let file = layout.path("/etc/zypp/repos.d/repo-oss.repo");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "[repo-oss]\nname=Main\nenabled=1\nbaseurl=https://download.opensuse.org/tumbleweed/repo/oss\n",
        )
        .unwrap();
        let mut fm = FileManager::load(&layout, crate::ports_impl::layout::Scope::System).unwrap();
        let plan = ManagerApplyPlan {
            proxied: true,
            proxy: Some(ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap()),
            managers: vec![Ecosystem::Zypper],
            selections: vec![selection(
                "repo-oss",
                "https://mirror.freedif.org/opensuse/tumbleweed/repo/oss",
            )],
        };
        apply(&mut fm, &layout, &plan).unwrap();
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .contains("mirror.freedif.org/opensuse")
        );
        assert!(
            fs::read_to_string(layout.path("/etc/sysconfig/proxy"))
                .unwrap()
                .contains("PROXY_ENABLED=\"yes\"")
        );
    }
}

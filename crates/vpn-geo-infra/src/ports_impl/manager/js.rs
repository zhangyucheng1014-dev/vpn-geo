use std::fs;

use vpn_geo_app::AppResult;
use vpn_geo_domain::model::{ProxyEndpoint, SelectionResult};

use crate::ports_impl::{backup::FileManager, layout::SystemLayout};

const MARKER_START: &str = "# BEGIN vpn-geo managed";
const MARKER_END: &str = "# END vpn-geo managed";

pub fn apply_npm(
    fm: &mut FileManager,
    layout: &SystemLayout,
    selection: Option<&SelectionResult>,
    proxy: Option<&ProxyEndpoint>,
) -> AppResult<(bool, String)> {
    let path = layout.home_path(".npmrc");
    let original = fs::read_to_string(&path).unwrap_or_default();
    let registry =
        selected_registry(selection).or_else(|| extract_registry(&original, RegistrySyntax::Npm));
    let block = render_npm_block(registry.as_deref(), proxy);
    let updated = upsert_managed_block(&original, &block);
    let changed = fm.write(&path, updated.as_bytes(), None)?;
    Ok((
        changed,
        registry
            .map(|value| format!("npm/pnpm registry set to {value}"))
            .unwrap_or_else(|| "npm/pnpm proxy configuration updated".to_owned()),
    ))
}

pub fn apply_yarn(
    fm: &mut FileManager,
    layout: &SystemLayout,
    selection: Option<&SelectionResult>,
    proxy: Option<&ProxyEndpoint>,
) -> AppResult<(bool, String)> {
    let v1_path = layout.home_path(".yarnrc");
    let berry_path = layout.home_path(".yarnrc.yml");
    let v1_exists = v1_path.is_file();
    let berry_exists = berry_path.is_file();
    let manage_berry = berry_exists || !v1_exists;
    let manage_v1 = v1_exists;
    let mut changed = false;
    let mut registry = selected_registry(selection);

    if manage_v1 {
        let original = fs::read_to_string(&v1_path).unwrap_or_default();
        let target = registry
            .clone()
            .or_else(|| extract_registry(&original, RegistrySyntax::YarnV1));
        let block = render_yarn_v1_block(target.as_deref(), proxy);
        let updated = upsert_managed_block(&original, &block);
        changed |= fm.write(&v1_path, updated.as_bytes(), None)?;
        registry = registry.or(target);
    }
    if manage_berry {
        let original = fs::read_to_string(&berry_path).unwrap_or_default();
        let target = registry
            .clone()
            .or_else(|| extract_registry(&original, RegistrySyntax::YarnBerry));
        let block = render_yarn_berry_block(target.as_deref(), proxy);
        let updated = upsert_managed_block(&original, &block);
        changed |= fm.write(&berry_path, updated.as_bytes(), None)?;
        registry = registry.or(target);
    }
    Ok((
        changed,
        registry
            .map(|value| format!("yarn registry set to {value}"))
            .unwrap_or_else(|| "yarn proxy configuration updated".to_owned()),
    ))
}

pub fn current_npm_registry(layout: &SystemLayout) -> Option<String> {
    let contents = fs::read_to_string(layout.home_path(".npmrc")).ok()?;
    extract_registry(&contents, RegistrySyntax::Npm)
}

pub fn current_yarn_registry(layout: &SystemLayout) -> Option<String> {
    let berry = layout.home_path(".yarnrc.yml");
    if let Ok(contents) = fs::read_to_string(&berry) {
        if let Some(value) = extract_registry(&contents, RegistrySyntax::YarnBerry) {
            return Some(value);
        }
    }
    let v1 = layout.home_path(".yarnrc");
    let contents = fs::read_to_string(v1).ok()?;
    extract_registry(&contents, RegistrySyntax::YarnV1)
}

pub fn npm_proxy_configured(layout: &SystemLayout) -> bool {
    fs::read_to_string(layout.home_path(".npmrc"))
        .map(|contents| {
            contents.lines().any(|line| {
                let line = line.trim();
                line.starts_with("proxy=") || line.starts_with("https-proxy=")
            })
        })
        .unwrap_or(false)
}

pub fn yarn_proxy_configured(layout: &SystemLayout) -> bool {
    [layout.home_path(".yarnrc"), layout.home_path(".yarnrc.yml")]
        .into_iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .any(|contents| {
            contents.lines().any(|line| {
                let line = line.trim();
                line.starts_with("proxy ")
                    || line.starts_with("https-proxy ")
                    || line.starts_with("httpProxy:")
                    || line.starts_with("httpsProxy:")
            })
        })
}

fn selected_registry(selection: Option<&SelectionResult>) -> Option<String> {
    selection
        .and_then(|selection| selection.selected.as_ref())
        .map(|result| normalize_registry(&result.candidate.base_url))
}

fn normalize_registry(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    format!("{trimmed}/")
}

fn render_npm_block(registry: Option<&str>, proxy: Option<&ProxyEndpoint>) -> String {
    let mut lines = vec![MARKER_START.to_owned()];
    if let Some(registry) = registry {
        lines.push(format!("registry={registry}"));
    }
    if let Some(proxy) = proxy {
        let url = proxy.to_url_string();
        lines.push(format!("proxy={url}"));
        lines.push(format!("https-proxy={url}"));
    }
    lines.push(MARKER_END.to_owned());
    lines.join("\n")
}

fn render_yarn_v1_block(registry: Option<&str>, proxy: Option<&ProxyEndpoint>) -> String {
    let mut lines = vec![MARKER_START.to_owned()];
    if let Some(registry) = registry {
        lines.push(format!("registry \"{}\"", escape_quoted(registry)));
    }
    if let Some(proxy) = proxy {
        let url = escape_quoted(&proxy.to_url_string());
        lines.push(format!("proxy \"{url}\""));
        lines.push(format!("https-proxy \"{url}\""));
    }
    lines.push(MARKER_END.to_owned());
    lines.join("\n")
}

fn render_yarn_berry_block(registry: Option<&str>, proxy: Option<&ProxyEndpoint>) -> String {
    let mut lines = vec![MARKER_START.to_owned()];
    if let Some(registry) = registry {
        lines.push(format!(
            "npmRegistryServer: \"{}\"",
            escape_quoted(registry)
        ));
    }
    if let Some(proxy) = proxy {
        let url = escape_quoted(&proxy.to_url_string());
        lines.push(format!("httpProxy: \"{url}\""));
        lines.push(format!("httpsProxy: \"{url}\""));
    }
    lines.push(MARKER_END.to_owned());
    lines.join("\n")
}

fn escape_quoted(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn upsert_managed_block(original: &str, block: &str) -> String {
    let block = format!("{block}\n");
    if let Some(start) = original.find(MARKER_START) {
        if let Some(end_relative) = original[start..].find(MARKER_END) {
            let end = start + end_relative + MARKER_END.len();
            let mut updated = String::with_capacity(original.len() + block.len());
            updated.push_str(&original[..start]);
            updated.push_str(&block);
            updated.push_str(original[end..].trim_start_matches('\n'));
            if !updated.ends_with('\n') {
                updated.push('\n');
            }
            return updated;
        }
        let mut updated = original[..start].to_owned();
        updated.push_str(&block);
        return updated;
    }
    let mut updated = original.trim_end_matches('\n').to_owned();
    if !updated.is_empty() {
        updated.push_str("\n\n");
    }
    updated.push_str(&block);
    updated
}

enum RegistrySyntax {
    Npm,
    YarnV1,
    YarnBerry,
}

fn extract_registry(contents: &str, syntax: RegistrySyntax) -> Option<String> {
    contents.lines().rev().find_map(|line| {
        let line = line.trim();
        match syntax {
            RegistrySyntax::Npm => line
                .strip_prefix("registry=")
                .map(|value| value.trim().to_owned()),
            RegistrySyntax::YarnV1 => line
                .strip_prefix("registry ")
                .map(|value| value.trim().trim_matches('"').to_owned()),
            RegistrySyntax::YarnBerry => line
                .strip_prefix("npmRegistryServer:")
                .map(|value| value.trim().trim_matches('"').to_owned()),
        }
        .filter(|value| !value.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vpn_geo_domain::model::{BenchmarkResult, Ecosystem, MirrorCandidate};

    fn selection(ecosystem: Ecosystem, base: &str) -> SelectionResult {
        SelectionResult {
            ecosystem,
            target: None,
            exit_country: Some("JP".to_owned()),
            proxied: true,
            tested: 1,
            selected: Some(BenchmarkResult {
                candidate: MirrorCandidate {
                    ecosystem,
                    target: None,
                    name: "registry".to_owned(),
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
    fn npm_block_replaces_previous_block_and_preserves_user_lines() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let path = layout.home_path(".npmrc");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "fund=false\n# BEGIN vpn-geo managed\nregistry=https://old/\n# END vpn-geo managed\n",
        )
        .unwrap();
        let mut fm = FileManager::load(&layout, crate::ports_impl::layout::Scope::User).unwrap();
        let proxy = ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap();
        apply_npm(
            &mut fm,
            &layout,
            Some(&selection(Ecosystem::Npm, "https://registry.npmmirror.com")),
            Some(&proxy),
        )
        .unwrap();
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("fund=false"));
        assert!(contents.contains("registry=https://registry.npmmirror.com/"));
        assert!(contents.contains("https-proxy=http://127.0.0.1:7897"));
        assert!(!contents.contains("https://old/"));
        assert_eq!(contents.matches(MARKER_START).count(), 1);
    }

    #[test]
    fn direct_mode_removes_proxy_keys_but_keeps_registry() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let path = layout.home_path(".npmrc");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "# BEGIN vpn-geo managed\nregistry=https://registry.npmjs.org/\nproxy=http://old\nhttps-proxy=http://old\n# END vpn-geo managed\n",
        )
        .unwrap();
        let mut fm = FileManager::load(&layout, crate::ports_impl::layout::Scope::User).unwrap();
        apply_npm(
            &mut fm,
            &layout,
            Some(&selection(Ecosystem::Npm, "https://registry.npmjs.org")),
            None,
        )
        .unwrap();
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("registry=https://registry.npmjs.org/"));
        assert!(!contents.contains("proxy="));
    }

    #[test]
    fn yarn_defaults_to_berry_and_keeps_v1_when_present() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let mut fm = FileManager::load(&layout, crate::ports_impl::layout::Scope::User).unwrap();
        let proxy = ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap();
        apply_yarn(
            &mut fm,
            &layout,
            Some(&selection(Ecosystem::Yarn, "https://registry.yarnpkg.com")),
            Some(&proxy),
        )
        .unwrap();
        let berry = fs::read_to_string(layout.home_path(".yarnrc.yml")).unwrap();
        assert!(berry.contains("npmRegistryServer: \"https://registry.yarnpkg.com/\""));
        assert!(berry.contains("httpsProxy: \"http://127.0.0.1:7897\""));
        assert!(!layout.home_path(".yarnrc").exists());

        fs::write(layout.home_path(".yarnrc"), "save-exact true\n").unwrap();
        apply_yarn(
            &mut fm,
            &layout,
            Some(&selection(Ecosystem::Yarn, "https://registry.yarnpkg.com")),
            Some(&proxy),
        )
        .unwrap();
        let v1 = fs::read_to_string(layout.home_path(".yarnrc")).unwrap();
        assert!(v1.contains("save-exact true"));
        assert!(v1.contains("registry \"https://registry.yarnpkg.com/\""));
        assert!(v1.contains("proxy \"http://127.0.0.1:7897\""));
    }
}

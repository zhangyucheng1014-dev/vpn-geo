use std::fs;

use vpn_geo_app::{AppError, AppResult};
use vpn_geo_domain::model::SelectionResult;

use crate::ports_impl::{backup::FileManager, layout::SystemLayout};

const MARKER_START: &str = "# BEGIN vpn-geo managed mirrors";
const MARKER_END: &str = "# END vpn-geo managed mirrors";
const MAX_SERVERS: usize = 5;

pub fn apply(
    fm: &mut FileManager,
    layout: &SystemLayout,
    selection: &SelectionResult,
) -> AppResult<(bool, String)> {
    let Some(selected) = selection.selected.as_ref() else {
        return Ok((false, "no mirror selection available".to_owned()));
    };
    let mut mirrors = vec![selected];
    mirrors.extend(
        selection
            .fallbacks
            .iter()
            .filter(|result| result.error.is_none()),
    );
    let mut servers = Vec::new();
    for result in mirrors.into_iter().take(MAX_SERVERS) {
        let base = result.candidate.base_url.trim_end_matches('/');
        let server = if base.contains("$repo") {
            base.to_owned()
        } else {
            format!("{base}/$repo/os/$arch")
        };
        if !servers.contains(&server) {
            servers.push(server);
        }
    }
    if servers.is_empty() {
        return Ok((false, "no valid pacman server candidate".to_owned()));
    }
    let mut block = format!("{MARKER_START}\n");
    block.push_str(&format!(
        "## vpn-geo selected: {} ({})\n",
        selected.candidate.name, selected.candidate.country_code
    ));
    for server in &servers {
        block.push_str(&format!("Server = {server}\n"));
    }
    block.push_str(MARKER_END);
    block.push('\n');

    let target = layout.pacman_mirrorlist();
    let original = fs::read_to_string(&target).unwrap_or_default();
    let updated = replace_managed_block(&original, &block)?;
    let changed = fm.write(&target, updated.as_bytes(), None)?;
    Ok((
        changed,
        format!(
            "{} with {} server(s)",
            selected.candidate.name,
            servers.len()
        ),
    ))
}

pub fn current_mirror(layout: &SystemLayout) -> Option<String> {
    let contents = fs::read_to_string(layout.pacman_mirrorlist()).ok()?;
    contents.lines().find_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix("Server =")
            .or_else(|| trimmed.strip_prefix("Server="))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    })
}

fn replace_managed_block(original: &str, block: &str) -> AppResult<String> {
    if let Some(start) = original.find(MARKER_START) {
        let end_relative = original[start..]
            .find(MARKER_END)
            .ok_or_else(|| AppError::state("pacman mirrorlist has an incomplete vpn-geo block"))?;
        let end = start + end_relative + MARKER_END.len();
        let mut updated = String::with_capacity(original.len() + block.len());
        updated.push_str(&original[..start]);
        updated.push_str(block);
        updated.push_str(original[end..].trim_start_matches('\n'));
        if !updated.ends_with('\n') {
            updated.push('\n');
        }
        return Ok(updated);
    }
    let mut updated = String::with_capacity(original.len() + block.len() + 1);
    updated.push_str(block);
    if !original.is_empty() {
        updated.push('\n');
        updated.push_str(original);
        if !updated.ends_with('\n') {
            updated.push('\n');
        }
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vpn_geo_domain::model::{BenchmarkResult, Ecosystem, MirrorCandidate};

    fn selection(base: &str) -> SelectionResult {
        let candidate = MirrorCandidate {
            ecosystem: Ecosystem::Pacman,
            target: None,
            name: "tuna".to_owned(),
            country_code: "CN".to_owned(),
            region: "asia".to_owned(),
            base_url: base.to_owned(),
            test_url: None,
            priority: 0,
            source: "test".to_owned(),
            enabled: true,
        };
        SelectionResult {
            ecosystem: Ecosystem::Pacman,
            target: None,
            exit_country: Some("CN".to_owned()),
            proxied: false,
            tested: 1,
            selected: Some(BenchmarkResult {
                candidate,
                latency_ms: Some(10.0),
                bytes: 100,
                mbps: 10.0,
                error: None,
            }),
            fallbacks: Vec::new(),
        }
    }

    #[test]
    fn prepends_managed_block_and_preserves_existing_content() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let mirrorlist = layout.pacman_mirrorlist();
        fs::create_dir_all(mirrorlist.parent().unwrap()).unwrap();
        fs::write(
            &mirrorlist,
            "# existing\nServer = https://old/$repo/os/$arch\n",
        )
        .unwrap();
        let mut fm = FileManager::load(&layout, crate::ports_impl::layout::Scope::System).unwrap();
        apply(
            &mut fm,
            &layout,
            &selection("https://mirrors.tuna.tsinghua.edu.cn/archlinux"),
        )
        .unwrap();
        let updated = fs::read_to_string(&mirrorlist).unwrap();
        assert!(updated.starts_with(MARKER_START));
        assert!(
            updated
                .contains("Server = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch")
        );
        assert!(updated.contains("Server = https://old/$repo/os/$arch"));
    }

    #[test]
    fn replaces_only_the_managed_block() {
        let original = "# before\n# BEGIN vpn-geo managed mirrors\nServer = old\n# END vpn-geo managed mirrors\n# after\n";
        let block =
            "# BEGIN vpn-geo managed mirrors\nServer = new\n# END vpn-geo managed mirrors\n";
        let updated = replace_managed_block(original, block).unwrap();
        assert!(updated.contains("# before"));
        assert!(updated.contains("Server = new"));
        assert!(!updated.contains("Server = old"));
        assert!(updated.contains("# after"));
    }
}

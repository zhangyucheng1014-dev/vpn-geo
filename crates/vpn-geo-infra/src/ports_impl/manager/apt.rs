use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use url::Url;
use vpn_geo_app::{AppError, AppResult, ports::ManagerApplyPlan};
use vpn_geo_domain::{catalog, model::Ecosystem};

use crate::ports_impl::{backup::FileManager, layout::SystemLayout};

#[derive(Clone, Debug)]
pub(crate) struct AptSource {
    pub file: PathBuf,
    pub uri: String,
    pub suite: Option<String>,
    pub security: bool,
    pub deb822: bool,
}

pub fn detect_distro(layout: &SystemLayout) -> String {
    let os_release = fs::read_to_string(layout.path("/etc/os-release")).unwrap_or_default();
    let mut id = String::new();
    let mut like = String::new();
    for line in os_release.lines() {
        if let Some(value) = line.strip_prefix("ID=") {
            id = value.trim_matches('"').to_ascii_lowercase();
        } else if let Some(value) = line.strip_prefix("ID_LIKE=") {
            like = value.trim_matches('"').to_ascii_lowercase();
        }
    }
    if id.contains("ubuntu") || like.contains("ubuntu") {
        return "ubuntu".to_owned();
    }
    if id.contains("debian") || like.contains("debian") {
        return "debian".to_owned();
    }
    let sources = discover_sources(layout).unwrap_or_default();
    if sources
        .iter()
        .any(|source| source.uri.to_ascii_lowercase().contains("/ubuntu"))
    {
        "ubuntu".to_owned()
    } else {
        "debian".to_owned()
    }
}

pub(crate) fn discover_sources(layout: &SystemLayout) -> AppResult<Vec<AptSource>> {
    let mut files = Vec::new();
    let main = layout.path("/etc/apt/sources.list");
    if main.is_file() {
        files.push(main);
    }
    let dir = layout.path("/etc/apt/sources.list.d");
    if dir.is_dir() {
        let mut extra: Vec<_> = fs::read_dir(&dir)
            .map_err(|error| AppError::io(format!("read {}: {error}", dir.display())))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|value| value.to_str())
                        .is_some_and(|ext| ext == "list" || ext == "sources")
            })
            .collect();
        extra.sort();
        files.extend(extra);
    }
    let mut sources = Vec::new();
    for file in files {
        let contents = fs::read_to_string(&file)
            .map_err(|error| AppError::io(format!("read {}: {error}", file.display())))?;
        if file.extension().and_then(|value| value.to_str()) == Some("sources") {
            sources.extend(parse_deb822_file(&file, &contents));
        } else {
            sources.extend(parse_list_file(&file, &contents));
        }
    }
    Ok(sources)
}

pub fn apply(
    fm: &mut FileManager,
    layout: &SystemLayout,
    plan: &ManagerApplyPlan,
) -> AppResult<(bool, String)> {
    let distro = detect_distro(layout);
    let proxy_path = layout.path("/etc/apt/apt.conf.d/99vpn-geo");
    let proxy_body = render_apt_proxy(plan.proxy.as_ref());
    let mut changed = fm.write(&proxy_path, proxy_body.as_bytes(), Some(0o644))?;

    let selection = plan
        .selection(Ecosystem::Apt, Some(&distro))
        .or_else(|| plan.selection(Ecosystem::Apt, None))
        .or_else(|| {
            plan.selections
                .iter()
                .find(|selection| selection.ecosystem == Ecosystem::Apt)
        });
    let Some(selected_base) = selection
        .and_then(|selection| selection.selected.as_ref())
        .map(|result| result.candidate.base_url.trim_end_matches('/').to_owned())
    else {
        return Ok((
            changed,
            "apt proxy configuration updated; no mirror selection".to_owned(),
        ));
    };

    let sources = discover_sources(layout)?;
    let files: BTreeSet<_> = sources.iter().map(|source| source.file.clone()).collect();
    let mut rewritten = 0usize;
    for file in files {
        let original = fs::read_to_string(&file)
            .map_err(|error| AppError::io(format!("read {}: {error}", file.display())))?;
        let is_deb822 = sources
            .iter()
            .any(|source| source.file == file && source.deb822);
        let updated = if is_deb822 {
            rewrite_deb822(&original, &distro, &selected_base)
        } else {
            rewrite_list(&original, &distro, &selected_base)
        };
        if updated != original {
            changed |= fm.write(&file, updated.as_bytes(), None)?;
            rewritten += 1;
        }
    }
    Ok((
        changed,
        format!(
            "apt proxy updated; {} official source file(s) rewritten to {}",
            rewritten, selected_base
        ),
    ))
}

pub fn current_mirror(layout: &SystemLayout) -> Option<String> {
    discover_sources(layout)
        .ok()?
        .into_iter()
        .find(|source| !source.security)
        .map(|source| source.uri)
}

fn parse_list_file(file: &Path, contents: &str) -> Vec<AptSource> {
    let mut sources = Vec::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut tokens = trimmed.split_whitespace();
        let Some(kind) = tokens.next() else {
            continue;
        };
        if kind != "deb" && kind != "deb-src" {
            continue;
        }
        let mut rest: Vec<&str> = tokens.collect();
        if rest.first().is_some_and(|token| token.starts_with('[')) {
            while let Some(token) = rest.first() {
                let ends = token.ends_with(']');
                rest.remove(0);
                if ends {
                    break;
                }
            }
        }
        let Some(uri) = rest.first().copied() else {
            continue;
        };
        if Url::parse(uri).is_err() {
            continue;
        }
        let suite = rest.get(1).copied().map(str::to_owned);
        let security = is_security(uri, suite.as_deref());
        sources.push(AptSource {
            file: file.to_path_buf(),
            uri: uri.to_owned(),
            suite,
            security,
            deb822: false,
        });
    }
    sources
}

fn parse_deb822_file(file: &Path, contents: &str) -> Vec<AptSource> {
    let mut sources = Vec::new();
    for stanza in split_stanzas(contents) {
        let fields = parse_stanza_fields(&stanza);
        let types = field_values(&fields, "types");
        if !types
            .iter()
            .any(|value| value.eq_ignore_ascii_case("deb") || value.eq_ignore_ascii_case("deb-src"))
        {
            continue;
        }
        let uris = field_values(&fields, "uris");
        let suites = field_values(&fields, "suites");
        for uri in uris {
            if Url::parse(&uri).is_err() {
                continue;
            }
            let security = (!suites.is_empty()
                && suites
                    .iter()
                    .all(|suite| suite.to_ascii_lowercase().contains("security")))
                || is_security(&uri, suites.first().map(String::as_str));
            sources.push(AptSource {
                file: file.to_path_buf(),
                uri,
                suite: suites.first().cloned(),
                security,
                deb822: true,
            });
        }
    }
    sources
}

fn rewrite_list(contents: &str, distro: &str, selected_base: &str) -> String {
    let mut output = String::with_capacity(contents.len() + 64);
    for line in contents.lines() {
        let rewritten = rewrite_list_line(line, distro, selected_base);
        output.push_str(&rewritten);
        output.push('\n');
    }
    if !contents.ends_with('\n') && output.ends_with('\n') {
        output.pop();
    }
    output
}

fn rewrite_list_line(line: &str, distro: &str, selected_base: &str) -> String {
    let leading_len = line.len() - line.trim_start().len();
    let leading = &line[..leading_len];
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return line.to_owned();
    }
    let comment_index = trimmed.char_indices().find_map(|(index, character)| {
        (character == '#'
            && (index == 0
                || trimmed[..index]
                    .chars()
                    .last()
                    .is_some_and(char::is_whitespace)))
        .then_some(index)
    });
    let (body, comment) = match comment_index {
        Some(index) => (&trimmed[..index], &trimmed[index..]),
        None => (trimmed, ""),
    };
    let mut tokens: Vec<String> = body.split_whitespace().map(str::to_owned).collect();
    if tokens.is_empty() || (tokens[0] != "deb" && tokens[0] != "deb-src") {
        return line.to_owned();
    }
    let mut index = 1;
    if tokens
        .get(index)
        .is_some_and(|token| token.starts_with('['))
    {
        while index < tokens.len() {
            let ends = tokens[index].ends_with(']');
            index += 1;
            if ends {
                break;
            }
        }
    }
    let Some(uri) = tokens.get(index).cloned() else {
        return line.to_owned();
    };
    let suite = tokens.get(index + 1).map(String::as_str);
    if is_security(&uri, suite) || !is_official_uri(&uri, distro) {
        return line.to_owned();
    }
    tokens[index] = selected_base.to_owned();
    let mut rewritten = format!("{leading}{}", tokens.join(" "));
    if !comment.is_empty() {
        rewritten.push(' ');
        rewritten.push_str(comment);
    }
    rewritten
}

fn rewrite_deb822(contents: &str, distro: &str, selected_base: &str) -> String {
    let trailing_newline = contents.ends_with('\n');
    let mut stanzas = split_stanzas(contents)
        .into_iter()
        .map(|stanza| rewrite_deb822_stanza(&stanza, distro, selected_base))
        .collect::<Vec<_>>();
    stanzas.retain(|stanza| !stanza.trim().is_empty());
    let mut output = stanzas.join("\n\n");
    if trailing_newline && !output.is_empty() {
        output.push('\n');
    }
    output
}

fn rewrite_deb822_stanza(stanza: &str, distro: &str, selected_base: &str) -> String {
    let mut fields = parse_stanza_fields(stanza);
    let types = field_values(&fields, "types");
    if !types
        .iter()
        .any(|value| value.eq_ignore_ascii_case("deb") || value.eq_ignore_ascii_case("deb-src"))
    {
        return stanza.to_owned();
    }
    let uris = field_values(&fields, "uris");
    let suites = field_values(&fields, "suites");
    if uris.is_empty()
        || !uris.iter().all(|uri| is_official_uri(uri, distro))
        || uris.iter().any(|uri| {
            is_security(uri, suites.first().map(String::as_str))
                || suites
                    .iter()
                    .all(|suite| suite.to_ascii_lowercase().contains("security"))
        })
    {
        return stanza.to_owned();
    }
    for field in &mut fields {
        if field.key.as_deref() == Some("uris") {
            field.lines = vec![format!("URIs: {selected_base}")];
        }
    }
    fields
        .into_iter()
        .flat_map(|field| field.lines)
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Debug)]
struct Deb822Field {
    key: Option<String>,
    lines: Vec<String>,
}

fn split_stanzas(contents: &str) -> Vec<String> {
    let mut stanzas = Vec::new();
    let mut current = Vec::new();
    for line in contents.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                stanzas.push(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line.to_owned());
        }
    }
    if !current.is_empty() {
        stanzas.push(current.join("\n"));
    }
    stanzas
}

fn parse_stanza_fields(stanza: &str) -> Vec<Deb822Field> {
    let mut fields: Vec<Deb822Field> = Vec::new();
    for line in stanza.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(field) = fields.last_mut() {
                field.lines.push(line.to_owned());
            }
            continue;
        }
        if line.trim_start().starts_with('#') {
            fields.push(Deb822Field {
                key: None,
                lines: vec![line.to_owned()],
            });
            continue;
        }
        let key = line
            .split_once(':')
            .map(|(key, _)| key.trim().to_ascii_lowercase());
        fields.push(Deb822Field {
            key,
            lines: vec![line.to_owned()],
        });
    }
    fields
}

fn field_values(fields: &[Deb822Field], wanted: &str) -> Vec<String> {
    fields
        .iter()
        .filter(|field| field.key.as_deref() == Some(wanted))
        .flat_map(|field| {
            let mut values = Vec::new();
            for (index, line) in field.lines.iter().enumerate() {
                let content = if index == 0 {
                    line.split_once(':').map(|(_, value)| value).unwrap_or("")
                } else {
                    line.as_str()
                };
                values.extend(content.split_whitespace().map(str::to_owned));
            }
            values
        })
        .collect()
}

fn render_apt_proxy(proxy: Option<&vpn_geo_domain::model::ProxyEndpoint>) -> String {
    if let Some(proxy) = proxy {
        let url = escape_apt_value(&proxy.to_url_string());
        format!(
            "// Generated by vpn-geo\nAcquire::http::Proxy \"{url}\";\nAcquire::https::Proxy \"{url}\";\n"
        )
    } else {
        "// Generated by vpn-geo: direct mode\nAcquire::http::Proxy \"false\";\nAcquire::https::Proxy \"false\";\n"
            .to_owned()
    }
}

fn escape_apt_value(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn is_security(uri: &str, suite: Option<&str>) -> bool {
    let suite_security = suite.is_some_and(|suite| {
        let suite = suite.to_ascii_lowercase();
        suite.contains("security")
    });
    let host_security = Url::parse(uri)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| host.to_ascii_lowercase().starts_with("security."));
    suite_security || host_security
}

fn is_official_uri(uri: &str, distro: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let path = url.path().to_ascii_lowercase();
    let expected = if distro.eq_ignore_ascii_case("ubuntu") {
        "/ubuntu"
    } else {
        "/debian"
    };
    if distro.eq_ignore_ascii_case("ubuntu") && path.starts_with("/ubuntu-ports") {
        return false;
    }
    if path != expected
        && !path.starts_with(&format!("{expected}/"))
        && !path.ends_with(expected)
        && !path.contains(&format!("{expected}/"))
    {
        return false;
    }
    if host.ends_with("ubuntu.com") || host.ends_with("debian.org") {
        return true;
    }
    catalog::mirror_bases().into_iter().any(|base| {
        Url::parse(base.prefix)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .is_some_and(|known| host == known || host.ends_with(&format!(".{known}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vpn_geo_domain::model::{BenchmarkResult, MirrorCandidate, ProxyEndpoint, SelectionResult};

    fn selection(base: &str) -> SelectionResult {
        SelectionResult {
            ecosystem: Ecosystem::Apt,
            target: Some("ubuntu".to_owned()),
            exit_country: Some("JP".to_owned()),
            proxied: true,
            tested: 1,
            selected: Some(BenchmarkResult {
                candidate: MirrorCandidate {
                    ecosystem: Ecosystem::Apt,
                    target: Some("ubuntu".to_owned()),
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
    fn list_rewrite_changes_only_official_non_security_entries() {
        let input = "# comment\n\
deb http://archive.ubuntu.com/ubuntu noble main\n\
deb [arch=amd64] https://security.ubuntu.com/ubuntu noble-security main\n\
deb https://download.docker.com/linux/ubuntu noble stable\n";
        let output = rewrite_list(
            input,
            "ubuntu",
            "https://mirrors.tuna.tsinghua.edu.cn/ubuntu",
        );
        assert!(output.contains("deb https://mirrors.tuna.tsinghua.edu.cn/ubuntu noble main"));
        assert!(output.contains("security.ubuntu.com"));
        assert!(output.contains("download.docker.com"));
    }

    #[test]
    fn deb822_rewrite_preserves_other_fields() {
        let input = "Types: deb\nURIs: http://archive.ubuntu.com/ubuntu\nSuites: noble noble-updates\nComponents: main\nSigned-By: /usr/share/keyrings/key.gpg\n";
        let output = rewrite_deb822(
            input,
            "ubuntu",
            "https://mirrors.tuna.tsinghua.edu.cn/ubuntu",
        );
        assert!(output.contains("URIs: https://mirrors.tuna.tsinghua.edu.cn/ubuntu"));
        assert!(output.contains("Signed-By: /usr/share/keyrings/key.gpg"));
    }

    #[tokio::test]
    async fn apply_writes_proxy_and_rewrites_sources_with_backup() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let os_release = layout.path("/etc/os-release");
        fs::create_dir_all(os_release.parent().unwrap()).unwrap();
        fs::write(&os_release, "ID=ubuntu\nID_LIKE=debian\n").unwrap();
        let list = layout.path("/etc/apt/sources.list");
        fs::create_dir_all(list.parent().unwrap()).unwrap();
        fs::write(&list, "deb https://archive.ubuntu.com/ubuntu noble main\n").unwrap();
        let mut fm = FileManager::load(&layout, crate::ports_impl::layout::Scope::System).unwrap();
        let proxy = ProxyEndpoint::parse("http://127.0.0.1:7897").unwrap();
        let plan = ManagerApplyPlan {
            proxied: true,
            proxy: Some(proxy),
            managers: vec![Ecosystem::Apt],
            selections: vec![selection("https://mirrors.tuna.tsinghua.edu.cn/ubuntu")],
        };
        let (changed, _) = apply(&mut fm, &layout, &plan).unwrap();
        assert!(changed);
        assert!(
            fs::read_to_string(&list)
                .unwrap()
                .contains("mirrors.tuna.tsinghua.edu.cn/ubuntu")
        );
        assert!(
            fs::read_to_string(layout.path("/etc/apt/apt.conf.d/99vpn-geo"))
                .unwrap()
                .contains("127.0.0.1:7897")
        );
        let mut restorer =
            FileManager::load(&layout, crate::ports_impl::layout::Scope::System).unwrap();
        restorer.restore_all().unwrap();
        assert!(
            fs::read_to_string(&list)
                .unwrap()
                .contains("archive.ubuntu.com")
        );
    }

    #[test]
    fn discover_deb822_uris() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let file = layout.path("/etc/apt/sources.list.d/ubuntu.sources");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "Types: deb\nURIs: https://archive.ubuntu.com/ubuntu\nSuites: noble\nComponents: main\n",
        )
        .unwrap();
        let sources = discover_sources(&layout).unwrap();
        assert_eq!(sources.len(), 1);
        assert!(sources[0].deb822);
        assert_eq!(sources[0].suite.as_deref(), Some("noble"));
    }
}

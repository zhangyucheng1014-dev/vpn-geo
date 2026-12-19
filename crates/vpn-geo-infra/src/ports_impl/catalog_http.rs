use std::{collections::HashSet, time::Duration};

use async_trait::async_trait;
use serde::Deserialize;
use url::Url;
use vpn_geo_app::{AppError, AppResult, ports::MirrorCatalogGateway};
use vpn_geo_domain::{
    catalog,
    config::Config,
    model::{Ecosystem, MirrorCandidate, ProxyEndpoint},
};

use super::{
    http_support::build_client,
    layout::{SystemLayout, pacman_arch},
    manager::{apt, dnf, zypper},
};

const ARCH_STATUS_URL: &str = "https://archlinux.org/mirrors/status/json/";
const UBUNTU_MIRRORS_URL: &str = "https://mirrors.ubuntu.com/mirrors.txt";
const UBUNTU_MIRRORS_HTTP_URL: &str = "http://mirrors.ubuntu.com/mirrors.txt";
const DEBIAN_MIRRORS_URL: &str = "https://www.debian.org/mirror/list";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct HttpCatalogGateway {
    layout: SystemLayout,
}

impl HttpCatalogGateway {
    pub fn new(layout: SystemLayout) -> Self {
        Self { layout }
    }

    async fn apt_candidates(
        &self,
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
        refresh: bool,
    ) -> AppResult<Vec<MirrorCandidate>> {
        let distro = apt::detect_distro(&self.layout);
        let sources = apt::discover_sources(&self.layout).unwrap_or_default();
        let suite = sources
            .iter()
            .find(|source| !source.security)
            .and_then(|source| source.suite.clone());
        let mut candidates = catalog::apt_candidates(&distro, suite.as_deref());
        candidates.extend(
            config
                .mirrors
                .iter()
                .filter(|mirror| mirror.ecosystem == Ecosystem::Apt && mirror.enabled)
                .map(|mirror| {
                    let mut mirror = mirror.clone();
                    if mirror.target.is_none() {
                        mirror.target = Some(distro.to_ascii_lowercase());
                    }
                    mirror
                }),
        );
        if refresh {
            let live = if distro.eq_ignore_ascii_case("ubuntu") {
                fetch_ubuntu_mirrors(proxy, suite.as_deref(), &distro)
                    .await
                    .unwrap_or_default()
            } else {
                fetch_debian_mirrors(proxy, suite.as_deref(), &distro)
                    .await
                    .unwrap_or_default()
            };
            candidates.extend(live);
        }
        Ok(dedupe(candidates))
    }

    async fn dnf_candidates(
        &self,
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
        refresh: bool,
    ) -> AppResult<Vec<MirrorCandidate>> {
        let mut candidates: Vec<MirrorCandidate> = config
            .mirrors
            .iter()
            .filter(|mirror| mirror.ecosystem == Ecosystem::Dnf && mirror.enabled)
            .cloned()
            .collect();
        let repos = dnf::discover_repos(&self.layout)?;
        let mut errors = Vec::new();
        for repo in repos.into_iter().filter(|repo| repo.enabled) {
            let official = repo
                .metalink
                .iter()
                .chain(repo.mirrorlist.iter())
                .chain(repo.baseurls.iter())
                .any(|url| is_official_rpm_url(url));
            if !official {
                continue;
            }
            let mut added = 0usize;
            if refresh {
                if let Some(metalink) = repo.metalink.as_deref() {
                    match fetch_text(metalink, proxy).await {
                        Ok(text) => {
                            let parsed = parse_fedora_metalink(
                                &text,
                                &repo.id,
                                Ecosystem::Dnf,
                                "fedora-metalink",
                            );
                            added += parsed.len();
                            candidates.extend(parsed);
                        }
                        Err(error) => {
                            errors.push(format!("{} metalink {metalink}: {error}", repo.id))
                        }
                    }
                }
                if let Some(mirrorlist) = repo.mirrorlist.as_deref() {
                    match fetch_text(mirrorlist, proxy).await {
                        Ok(text) => {
                            let parsed = parse_fedora_mirrorlist(
                                &text,
                                &repo.id,
                                Ecosystem::Dnf,
                                "fedora-mirrorlist",
                            );
                            added += parsed.len();
                            candidates.extend(parsed);
                        }
                        Err(error) => {
                            errors.push(format!("{} mirrorlist {mirrorlist}: {error}", repo.id))
                        }
                    }
                }
            }
            if added == 0 {
                for base in &repo.baseurls {
                    candidates.extend(candidate_from_base_url(
                        Ecosystem::Dnf,
                        Some(&repo.id),
                        base,
                        "GLOBAL",
                        "dnf-baseurl",
                        50,
                    ));
                }
            }
        }
        if candidates.is_empty() && !errors.is_empty() {
            return Err(AppError::http(errors.join("; ")));
        }
        Ok(dedupe(candidates))
    }

    async fn zypper_candidates(
        &self,
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
        refresh: bool,
    ) -> AppResult<Vec<MirrorCandidate>> {
        let mut candidates: Vec<MirrorCandidate> = config
            .mirrors
            .iter()
            .filter(|mirror| mirror.ecosystem == Ecosystem::Zypper && mirror.enabled)
            .cloned()
            .collect();
        let repos = zypper::discover_repos(&self.layout)?;
        let mut errors = Vec::new();
        for repo in repos.into_iter().filter(|repo| repo.enabled) {
            if !is_official_zypper_repo(&repo) {
                continue;
            }
            let Some(base) = repo.baseurl.as_deref() else {
                continue;
            };
            let base = normalize_base_url(base);
            let mut added = 0usize;
            if refresh {
                let mirrorlist_url = format!("{base}/repodata/repomd.xml.mirrorlist");
                match fetch_text(&mirrorlist_url, proxy).await {
                    Ok(text) => {
                        let parsed =
                            parse_opensuse_mirrorlist(&text, &repo.id, &base, Ecosystem::Zypper);
                        added += parsed.len();
                        candidates.extend(parsed);
                    }
                    Err(error) => {
                        errors.push(format!("{} mirrorlist {mirrorlist_url}: {error}", repo.id))
                    }
                }
            }
            if added == 0 {
                candidates.push(MirrorCandidate {
                    ecosystem: Ecosystem::Zypper,
                    target: Some(repo.id.clone()),
                    name: format!("{}-current", repo.id),
                    country_code: "GLOBAL".to_owned(),
                    region: "global".to_owned(),
                    base_url: base.clone(),
                    test_url: Some(format!("{base}/repodata/repomd.xml")),
                    priority: 50,
                    source: "zypper-baseurl".to_owned(),
                    enabled: true,
                });
            }
        }
        if candidates.is_empty() && !errors.is_empty() {
            return Err(AppError::http(errors.join("; ")));
        }
        Ok(dedupe(candidates))
    }
}

#[async_trait]
impl MirrorCatalogGateway for HttpCatalogGateway {
    async fn candidates(
        &self,
        ecosystem: Ecosystem,
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
        refresh: bool,
    ) -> AppResult<Vec<MirrorCandidate>> {
        let mut candidates: Vec<MirrorCandidate> = config
            .mirrors
            .iter()
            .filter(|mirror| mirror.ecosystem == ecosystem && mirror.enabled)
            .cloned()
            .collect();
        match ecosystem {
            Ecosystem::Pacman => {
                candidates.extend(catalog::built_in(Ecosystem::Pacman, &pacman_arch()));
                if refresh {
                    let live = fetch_arch_mirrors(proxy).await?;
                    candidates.extend(live);
                }
            }
            Ecosystem::Apt => {
                candidates.extend(self.apt_candidates(config, proxy, refresh).await?);
            }
            Ecosystem::Dnf => {
                candidates.extend(self.dnf_candidates(config, proxy, refresh).await?);
            }
            Ecosystem::Zypper => {
                candidates.extend(self.zypper_candidates(config, proxy, refresh).await?);
            }
            Ecosystem::Npm | Ecosystem::Pnpm | Ecosystem::Yarn => {
                candidates.extend(catalog::built_in(ecosystem, &pacman_arch()));
            }
            Ecosystem::Yay | Ecosystem::Paru => {}
        }
        Ok(dedupe(candidates))
    }
}

async fn fetch_arch_mirrors(proxy: Option<&ProxyEndpoint>) -> AppResult<Vec<MirrorCandidate>> {
    let text = fetch_text(ARCH_STATUS_URL, proxy).await?;
    parse_arch_status(&text)
}

#[derive(Debug, Deserialize)]
struct ArchStatus {
    #[serde(default)]
    urls: Vec<ArchMirror>,
}

#[derive(Debug, Deserialize)]
struct ArchMirror {
    url: String,
    protocol: String,
    country_code: String,
    active: bool,
    completion_pct: Option<f64>,
    score: Option<f64>,
    delay: Option<u64>,
}

fn parse_arch_status(text: &str) -> AppResult<Vec<MirrorCandidate>> {
    let status: ArchStatus = serde_json::from_str(text)
        .map_err(|error| AppError::http(format!("decode Arch mirror status: {error}")))?;
    let arch = pacman_arch();
    let mut candidates = Vec::new();
    for (index, mirror) in status.urls.into_iter().enumerate() {
        if !mirror.active
            || !mirror.protocol.eq_ignore_ascii_case("https")
            || mirror.completion_pct.unwrap_or_default() < 0.95
            || mirror.score.is_none_or(|score| score > 20.0)
            || mirror.delay.is_none_or(|delay| delay > 30_000)
        {
            continue;
        }
        let Ok(parsed) = Url::parse(&mirror.url) else {
            continue;
        };
        if parsed.scheme() != "https" {
            continue;
        }
        let base_url = normalize_base_url(&mirror.url);
        if base_url.is_empty() {
            continue;
        }
        let host = parsed.host_str().unwrap_or("mirror").replace('.', "-");
        let country = normalize_country(&mirror.country_code);
        let score = mirror.score.unwrap_or(20.0);
        let priority = (100.0 - score * 2.0).round() as i32;
        candidates.push(MirrorCandidate {
            ecosystem: Ecosystem::Pacman,
            target: None,
            name: format!("arch-{host}-{index}"),
            region: catalog::region_for_country(&country).to_owned(),
            country_code: country,
            test_url: Some(format!("{base_url}/extra/os/{arch}/extra.db.tar.gz")),
            base_url,
            priority,
            source: "arch-official".to_owned(),
            enabled: true,
        });
    }
    Ok(candidates)
}

async fn fetch_ubuntu_mirrors(
    proxy: Option<&ProxyEndpoint>,
    suite: Option<&str>,
    distro: &str,
) -> AppResult<Vec<MirrorCandidate>> {
    let text = match fetch_text(UBUNTU_MIRRORS_HTTP_URL, proxy).await {
        Ok(text) => text,
        Err(_) => fetch_text(UBUNTU_MIRRORS_URL, proxy).await?,
    };
    Ok(parse_ubuntu_mirrors(&text, suite, distro))
}

fn parse_ubuntu_mirrors(text: &str, suite: Option<&str>, distro: &str) -> Vec<MirrorCandidate> {
    let bases = catalog::mirror_bases();
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for (index, line) in text.lines().enumerate() {
        let raw = line.trim();
        if raw.is_empty() || raw.starts_with('#') || !raw.starts_with("http") {
            continue;
        }
        let upgraded = if raw.starts_with("http://") {
            format!("https://{}", raw.trim_start_matches("http://"))
        } else {
            raw.to_owned()
        };
        let Ok(url) = Url::parse(&upgraded) else {
            continue;
        };
        let base = normalize_base_url(&upgraded);
        if !seen.insert(base.clone()) {
            continue;
        }
        let host = url.host_str().unwrap_or("ubuntu-mirror").replace('.', "-");
        let known = bases.iter().find(|base| {
            let prefix = base.prefix.trim_end_matches('/');
            upgraded.starts_with(prefix)
        });
        let country = known
            .map(|base| base.country_code.to_owned())
            .unwrap_or_else(|| "GLOBAL".to_owned());
        candidates.push(MirrorCandidate {
            ecosystem: Ecosystem::Apt,
            target: Some(distro.to_ascii_lowercase()),
            name: format!("ubuntu-{host}-{index}"),
            region: catalog::region_for_country(&country).to_owned(),
            country_code: country,
            test_url: suite.map(|value| format!("{base}/dists/{value}/InRelease")),
            base_url: base,
            priority: known.map(|base| base.priority).unwrap_or(60),
            source: "ubuntu-official-list".to_owned(),
            enabled: true,
        });
    }
    candidates
}

async fn fetch_debian_mirrors(
    proxy: Option<&ProxyEndpoint>,
    suite: Option<&str>,
    distro: &str,
) -> AppResult<Vec<MirrorCandidate>> {
    let text = fetch_text(DEBIAN_MIRRORS_URL, proxy).await?;
    Ok(parse_debian_mirrors(&text, suite, distro))
}

fn parse_debian_mirrors(html: &str, suite: Option<&str>, distro: &str) -> Vec<MirrorCandidate> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(start) = rest.find("<tr") {
        rest = &rest[start + 3..];
        let Some(end) = rest.find("</tr>") else {
            break;
        };
        let row = &rest[..end];
        rest = &rest[end + 5..];
        let Some(country_name) = first_td_text(row) else {
            continue;
        };
        let Some(href) = first_href(row) else {
            continue;
        };
        let upgraded = if href.starts_with("http://") {
            format!("https://{}", href.trim_start_matches("http://"))
        } else {
            href.clone()
        };
        let Ok(url) = Url::parse(&upgraded) else {
            continue;
        };
        let base = normalize_base_url(&upgraded);
        if base.is_empty() || !seen.insert(base.clone()) {
            continue;
        }
        let country = country_from_name(&country_name);
        let host = url.host_str().unwrap_or("debian-mirror").replace('.', "-");
        candidates.push(MirrorCandidate {
            ecosystem: Ecosystem::Apt,
            target: Some(distro.to_ascii_lowercase()),
            name: format!("debian-{host}"),
            region: catalog::region_for_country(&country).to_owned(),
            country_code: country,
            test_url: suite.map(|value| format!("{base}/dists/{value}/InRelease")),
            base_url: base,
            priority: 60,
            source: "debian-official-list".to_owned(),
            enabled: true,
        });
    }
    candidates
}

fn first_td_text(row: &str) -> Option<String> {
    let start = row.find("<td")?;
    let body = &row[start..];
    let open_end = body.find('>')?;
    let body = &body[open_end + 1..];
    let end = body.find("</td>")?;
    Some(strip_tags(&body[..end]).trim().to_owned())
}

fn first_href(row: &str) -> Option<String> {
    let start = row.find("<a")?;
    let body = &row[start..];
    let tag_end = body.find('>')?;
    extract_attribute(&body[..tag_end], "href")
}

fn strip_tags(value: &str) -> String {
    let mut output = String::new();
    let mut in_tag = false;
    for character in value.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => output.push(character),
            _ => {}
        }
    }
    output
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn country_from_name(name: &str) -> String {
    let normalized = name.trim().to_ascii_lowercase();
    let code = match normalized.as_str() {
        "australia" => "AU",
        "austria" => "AT",
        "belarus" => "BY",
        "belgium" => "BE",
        "brazil" => "BR",
        "bulgaria" => "BG",
        "canada" => "CA",
        "chile" => "CL",
        "china" => "CN",
        "colombia" => "CO",
        "croatia" => "HR",
        "czech republic" | "czechia" => "CZ",
        "denmark" => "DK",
        "estonia" => "EE",
        "finland" => "FI",
        "france" => "FR",
        "germany" => "DE",
        "greece" => "GR",
        "hong kong" => "HK",
        "hungary" => "HU",
        "iceland" => "IS",
        "india" => "IN",
        "indonesia" => "ID",
        "ireland" => "IE",
        "israel" => "IL",
        "italy" => "IT",
        "japan" => "JP",
        "kazakhstan" => "KZ",
        "korea" | "south korea" | "republic of korea" => "KR",
        "latvia" => "LV",
        "lithuania" => "LT",
        "luxembourg" => "LU",
        "mexico" => "MX",
        "netherlands" => "NL",
        "new zealand" => "NZ",
        "norway" => "NO",
        "poland" => "PL",
        "portugal" => "PT",
        "romania" => "RO",
        "russian federation" | "russia" => "RU",
        "singapore" => "SG",
        "slovakia" => "SK",
        "slovenia" => "SI",
        "south africa" => "ZA",
        "spain" => "ES",
        "sweden" => "SE",
        "switzerland" => "CH",
        "taiwan" => "TW",
        "thailand" => "TH",
        "turkey" | "türkiye" => "TR",
        "ukraine" => "UA",
        "united arab emirates" => "AE",
        "united kingdom" => "GB",
        "united states" => "US",
        "viet nam" | "vietnam" => "VN",
        _ => "GLOBAL",
    };
    code.to_owned()
}

fn parse_fedora_metalink(
    xml: &str,
    repo_id: &str,
    ecosystem: Ecosystem,
    source: &str,
) -> Vec<MirrorCandidate> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<url") {
        let tag_body = &rest[start..];
        let Some(open_end) = tag_body.find('>') else {
            break;
        };
        let tag = &tag_body[..open_end];
        let after = &tag_body[open_end + 1..];
        let Some(close) = after.find("</url>") else {
            rest = after;
            continue;
        };
        let raw_url = unescape_xml(after[..close].trim());
        rest = &after[close + 6..];
        let protocol = extract_attribute(tag, "protocol")
            .or_else(|| extract_attribute(tag, "type"))
            .unwrap_or_default();
        if !protocol.eq_ignore_ascii_case("https")
            || !raw_url.starts_with("https://")
            || !seen.insert(raw_url.clone())
        {
            continue;
        }
        let location = extract_attribute(tag, "location")
            .map(|value| normalize_country(&value))
            .unwrap_or_else(|| "GLOBAL".to_owned());
        let priority = extract_attribute(tag, "preference")
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(50);
        let base_url = strip_repomd_suffix(&raw_url);
        let host = Url::parse(&raw_url)
            .ok()
            .and_then(|url| url.host_str().map(|host| host.replace('.', "-")))
            .unwrap_or_else(|| "mirror".to_owned());
        candidates.push(MirrorCandidate {
            ecosystem,
            target: Some(repo_id.to_owned()),
            name: format!("{repo_id}-{host}-{location}"),
            region: catalog::region_for_country(&location).to_owned(),
            country_code: location,
            test_url: Some(raw_url),
            base_url,
            priority,
            source: source.to_owned(),
            enabled: true,
        });
    }
    candidates
}

fn parse_fedora_mirrorlist(
    text: &str,
    repo_id: &str,
    ecosystem: Ecosystem,
    source: &str,
) -> Vec<MirrorCandidate> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for raw in extract_https_urls(text) {
        if !seen.insert(raw.clone()) {
            continue;
        }
        let base_url = strip_repomd_suffix(&raw);
        let host = Url::parse(&raw)
            .ok()
            .and_then(|url| url.host_str().map(|host| host.replace('.', "-")))
            .unwrap_or_else(|| "mirror".to_owned());
        candidates.push(MirrorCandidate {
            ecosystem,
            target: Some(repo_id.to_owned()),
            name: format!("{repo_id}-{host}"),
            country_code: "GLOBAL".to_owned(),
            region: "global".to_owned(),
            test_url: Some(raw),
            base_url,
            priority: 50,
            source: source.to_owned(),
            enabled: true,
        });
    }
    candidates
}

fn parse_opensuse_mirrorlist(
    html: &str,
    repo_id: &str,
    current_base: &str,
    ecosystem: Ecosystem,
) -> Vec<MirrorCandidate> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(start) = rest.find("<li") {
        let segment = &rest[start..];
        let Some(close) = segment.find("</li>") else {
            break;
        };
        let item = &segment[..close + 5];
        rest = &segment[close + 5..];
        let Some(anchor_start) = item.find("<a") else {
            continue;
        };
        let anchor = &item[anchor_start..];
        let Some(tag_end) = anchor.find('>') else {
            continue;
        };
        let Some(url) = extract_attribute(&anchor[..tag_end], "href") else {
            continue;
        };
        if !url.starts_with("https://") || !seen.insert(url.clone()) {
            continue;
        }
        let tail = anchor[tag_end + 1..]
            .split_once("</a>")
            .map(|(_, tail)| tail)
            .unwrap_or("");
        let country = tail
            .find('(')
            .and_then(|open| {
                tail[open + 1..]
                    .find(')')
                    .map(|close| &tail[open + 1..open + 1 + close])
            })
            .map(normalize_country)
            .unwrap_or_else(|| "GLOBAL".to_owned());
        let base_url = strip_repomd_suffix(&url);
        let host = Url::parse(&url)
            .ok()
            .and_then(|parsed| parsed.host_str().map(|host| host.replace('.', "-")))
            .unwrap_or_else(|| "mirror".to_owned());
        candidates.push(MirrorCandidate {
            ecosystem,
            target: Some(repo_id.to_owned()),
            name: format!("{repo_id}-{host}-{country}"),
            region: catalog::region_for_country(&country).to_owned(),
            country_code: country,
            test_url: Some(url),
            base_url,
            priority: 70,
            source: "opensuse-mirrorcache".to_owned(),
            enabled: true,
        });
    }
    if !current_base.is_empty() {
        candidates.push(MirrorCandidate {
            ecosystem,
            target: Some(repo_id.to_owned()),
            name: format!("{repo_id}-current"),
            country_code: "GLOBAL".to_owned(),
            region: "global".to_owned(),
            base_url: current_base.to_owned(),
            test_url: Some(format!("{current_base}/repodata/repomd.xml")),
            priority: 40,
            source: "zypper-baseurl".to_owned(),
            enabled: true,
        });
    }
    candidates
}

fn candidate_from_base_url(
    ecosystem: Ecosystem,
    target: Option<&str>,
    base: &str,
    country: &str,
    source: &str,
    priority: i32,
) -> Option<MirrorCandidate> {
    let base_url = normalize_base_url(base);
    if base_url.is_empty() {
        return None;
    }
    let host = Url::parse(&base_url)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.replace('.', "-")))
        .unwrap_or_else(|| "mirror".to_owned());
    let country = normalize_country(country);
    Some(MirrorCandidate {
        ecosystem,
        target: target.map(str::to_owned),
        name: format!("{}-{host}", target.unwrap_or_else(|| ecosystem.as_str())),
        region: catalog::region_for_country(&country).to_owned(),
        country_code: country,
        test_url: Some(format!("{base_url}/repodata/repomd.xml")),
        base_url,
        priority,
        source: source.to_owned(),
        enabled: true,
    })
}

async fn fetch_text(url: &str, proxy: Option<&ProxyEndpoint>) -> AppResult<String> {
    let client = build_client(REQUEST_TIMEOUT, proxy)?;
    let response = client
        .get(url)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|error| AppError::http(format!("request {url}: {error}")))?;
    if !response.status().is_success() {
        return Err(AppError::http(format!(
            "{url} returned HTTP {}",
            response.status()
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| AppError::http(format!("read {url}: {error}")))?;
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err(AppError::http(format!(
            "{url} returned an unexpectedly large catalog ({} bytes)",
            bytes.len()
        )));
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|error| AppError::http(format!("decode {url} as UTF-8: {error}")))
}

fn extract_attribute(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let needle = name.as_bytes();
    let mut index = 0;
    while index + needle.len() < bytes.len() {
        if bytes[index..].starts_with(needle) {
            let before_ok = index == 0 || bytes[index - 1].is_ascii_whitespace();
            let mut cursor = index + needle.len();
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if before_ok && cursor < bytes.len() && bytes[cursor] == b'=' {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    return None;
                }
                let quote = bytes[cursor];
                if quote == b'"' || quote == b'\'' {
                    let start = cursor + 1;
                    let end = tag[start..]
                        .find(quote as char)
                        .map(|offset| start + offset)?;
                    return Some(unescape_xml(&tag[start..end]));
                }
                let start = cursor;
                let end = tag[start..]
                    .find(|character: char| character.is_whitespace() || character == '>')
                    .map(|offset| start + offset)
                    .unwrap_or(tag.len());
                return Some(unescape_xml(&tag[start..end]));
            }
        }
        index += 1;
    }
    None
}

fn extract_https_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("https://") {
        rest = &rest[start..];
        let end = rest
            .find(|character: char| {
                character.is_whitespace()
                    || matches!(character, '"' | '\'' | '<' | '>' | ')' | ']' | ',')
            })
            .unwrap_or(rest.len());
        let url = rest[..end].trim_end_matches(['.', ';']);
        if Url::parse(url).is_ok() {
            urls.push(unescape_xml(url));
        }
        rest = &rest[end..];
    }
    urls
}

fn is_official_rpm_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    [
        "fedoraproject.org",
        "rockylinux.org",
        "almalinux.org",
        "centos.org",
        "redhat.com",
    ]
    .iter()
    .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

fn is_official_zypper_repo(repo: &zypper::RepoDef) -> bool {
    let id = repo.id.to_ascii_lowercase();
    if id.starts_with("repo-") || id.contains("opensuse") || id.contains("suse") {
        return true;
    }
    let Some(base) = repo.baseurl.as_deref() else {
        return false;
    };
    let Ok(parsed) = Url::parse(base) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let path = parsed.path().to_ascii_lowercase();
    if path.contains("/repositories/") {
        return false;
    }
    ["opensuse.org", "suse.com", "suse.de"]
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

fn strip_repomd_suffix(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Ok(mut url) = Url::parse(trimmed) {
        let path = url.path().to_owned();
        let lower = path.to_ascii_lowercase();
        if lower.ends_with("/repodata/repomd.xml") {
            let cut = path.len() - "/repodata/repomd.xml".len();
            url.set_path(&path[..cut]);
        }
        url.set_query(None);
        url.set_fragment(None);
        return url.to_string().trim_end_matches('/').to_owned();
    }
    trimmed.to_owned()
}

fn normalize_country(raw: &str) -> String {
    let code = raw.trim().to_ascii_uppercase();
    if code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase()) {
        code
    } else {
        "GLOBAL".to_owned()
    }
}

fn unescape_xml(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn dedupe(candidates: Vec<MirrorCandidate>) -> Vec<MirrorCandidate> {
    let mut sorted = candidates;
    sorted.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.base_url.cmp(&right.base_url))
    });
    let mut seen = HashSet::new();
    sorted
        .into_iter()
        .filter(|candidate| {
            seen.insert((
                candidate.ecosystem,
                candidate.target.clone(),
                candidate.base_url.clone(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn arch_status_filters_and_normalizes_all_countries() {
        let text = r#"{
            "urls": [
                {"url":"https://mirrors.tuna.tsinghua.edu.cn/archlinux/","protocol":"https","country_code":"CN","active":true,"completion_pct":1.0,"score":0.5,"delay":100},
                {"url":"https://ftp.jaist.ac.jp/pub/Linux/ArchLinux/","protocol":"https","country_code":"JP","active":true,"completion_pct":0.99,"score":2.0,"delay":200},
                {"url":"http://insecure.example/archlinux/","protocol":"http","country_code":"US","active":true,"completion_pct":1.0,"score":0.1,"delay":10},
                {"url":"https://slow.example/archlinux/","protocol":"https","country_code":"US","active":true,"completion_pct":0.90,"score":0.1,"delay":10}
            ]
        }"#;
        let mirrors = parse_arch_status(text).unwrap();
        assert_eq!(mirrors.len(), 2);
        assert_eq!(mirrors[0].country_code, "CN");
        assert_eq!(
            mirrors[0].base_url,
            "https://mirrors.tuna.tsinghua.edu.cn/archlinux"
        );
        assert!(
            mirrors[0]
                .test_url
                .as_deref()
                .unwrap()
                .contains("/extra/os/")
        );
        assert_eq!(mirrors[1].country_code, "JP");
    }

    #[test]
    fn fedora_metalink_parses_https_locations_and_entities() {
        let xml = r#"
        <metalink><files><file name="repomd.xml"><resources>
          <url protocol="https" type="https" location="US" preference="100">https://mirror.example/fedora/releases/45/Everything/x86_64/os/repodata/repomd.xml?a=1&amp;b=2</url>
          <url protocol="http" type="http" location="JP" preference="99">http://http.example/fedora/repos/repodata/repomd.xml</url>
          <url protocol="https" type="https" location="JP" preference="98">https://jp.example/fedora/repodata/repomd.xml</url>
        </resources></file></files></metalink>
        "#;
        let mirrors = parse_fedora_metalink(xml, "fedora", Ecosystem::Dnf, "test");
        assert_eq!(mirrors.len(), 2);
        assert_eq!(mirrors[0].country_code, "US");
        assert_eq!(mirrors[0].priority, 100);
        assert_eq!(
            mirrors[0].base_url,
            "https://mirror.example/fedora/releases/45/Everything/x86_64/os"
        );
        assert!(mirrors[0].test_url.as_deref().unwrap().contains("a=1&b=2"));
        assert_eq!(mirrors[1].country_code, "JP");
    }

    #[test]
    fn opensuse_mirrorlist_parses_country_and_current_fallback() {
        let html = r#"
        <ul>
          <li><a href="https://mirrors.tuna.tsinghua.edu.cn/opensuse/tumbleweed/repo/oss/repodata/repomd.xml">tuna</a> (CN)</li>
          <li><a href='https://mirror.freedif.org/opensuse/tumbleweed/repo/oss/repodata/repomd.xml' class='x'>freedif</a> (SG)</li>
        </ul>
        "#;
        let mirrors = parse_opensuse_mirrorlist(
            html,
            "repo-oss",
            "https://download.opensuse.org/tumbleweed/repo/oss",
            Ecosystem::Zypper,
        );
        assert_eq!(mirrors.len(), 3);
        assert_eq!(mirrors[0].country_code, "CN");
        assert_eq!(mirrors[1].country_code, "SG");
        assert_eq!(mirrors[2].country_code, "GLOBAL");
        assert_eq!(
            mirrors[0].base_url,
            "https://mirrors.tuna.tsinghua.edu.cn/opensuse/tumbleweed/repo/oss"
        );
        assert!(
            mirrors
                .iter()
                .all(|mirror| mirror.target.as_deref() == Some("repo-oss"))
        );
    }

    #[test]
    fn ubuntu_list_upgrades_http_and_maps_known_country() {
        let text =
            "http://mirrors.tuna.tsinghua.edu.cn/ubuntu/\nhttp://archive.ubuntu.com/ubuntu/\n";
        let mirrors = parse_ubuntu_mirrors(text, Some("noble"), "ubuntu");
        assert_eq!(mirrors.len(), 2);
        assert_eq!(mirrors[0].country_code, "CN");
        assert_eq!(
            mirrors[0].base_url,
            "https://mirrors.tuna.tsinghua.edu.cn/ubuntu"
        );
        assert_eq!(
            mirrors[0].test_url.as_deref(),
            Some("https://mirrors.tuna.tsinghua.edu.cn/ubuntu/dists/noble/InRelease")
        );
        assert_eq!(mirrors[1].country_code, "GLOBAL");
    }

    #[test]
    fn debian_table_rows_are_parsed() {
        let html = r#"
        <table>
          <tr><td>China</td><td><a rel="nofollow" href="http://mirrors.tuna.tsinghua.edu.cn/debian/">tuna</a></td></tr>
          <tr><td>Japan</td><td><a href="http://ftp.jaist.ac.jp/pub/Linux/debian/">jaist</a></td></tr>
        </table>
        "#;
        let mirrors = parse_debian_mirrors(html, Some("stable"), "debian");
        assert_eq!(mirrors.len(), 2);
        assert_eq!(mirrors[0].country_code, "CN");
        assert_eq!(mirrors[1].country_code, "JP");
        assert!(mirrors[0].base_url.starts_with("https://"));
    }

    #[test]
    fn repomd_suffix_is_removed_case_insensitively() {
        assert_eq!(
            strip_repomd_suffix("https://example.test/repo/repodata/REPOMD.XML/"),
            "https://example.test/repo"
        );
        assert_eq!(
            normalize_base_url(" https://example.test/ubuntu/// "),
            "https://example.test/ubuntu"
        );
    }

    #[test]
    fn third_party_rpm_and_zypper_repositories_are_not_official() {
        assert!(is_official_rpm_url(
            "https://mirrors.fedoraproject.org/metalink?repo=fedora-44&arch=x86_64"
        ));
        assert!(!is_official_rpm_url(
            "https://download1.rpmfusion.org/metalink?repo=free-fedora-44&arch=x86_64"
        ));

        let official = zypper::RepoDef {
            id: "repo-oss".to_owned(),
            file: PathBuf::from("/etc/zypp/repos.d/repo-oss.repo"),
            enabled: true,
            baseurl: Some("https://download.opensuse.org/tumbleweed/repo/oss".to_owned()),
        };
        let packman = zypper::RepoDef {
            id: "packman".to_owned(),
            file: PathBuf::from("/etc/zypp/repos.d/packman.repo"),
            enabled: true,
            baseurl: Some(
                "https://ftp.gwdg.de/pub/linux/packman/suse/openSUSE_Tumbleweed".to_owned(),
            ),
        };
        let obs_home = zypper::RepoDef {
            id: "home:user".to_owned(),
            file: PathBuf::from("/etc/zypp/repos.d/home-user.repo"),
            enabled: true,
            baseurl: Some("https://download.opensuse.org/repositories/home:/user".to_owned()),
        };
        assert!(is_official_zypper_repo(&official));
        assert!(!is_official_zypper_repo(&packman));
        assert!(!is_official_zypper_repo(&obs_home));
    }
}

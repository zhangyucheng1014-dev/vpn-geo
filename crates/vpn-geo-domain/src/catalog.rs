use crate::model::{Ecosystem, MirrorCandidate};

const PACMAN_CATALOG: &[(&str, &str, &str)] = &[
    (
        "cn-tsinghua",
        "CN",
        "https://mirrors.tuna.tsinghua.edu.cn/archlinux",
    ),
    ("cn-ustc", "CN", "https://mirrors.ustc.edu.cn/archlinux"),
    ("cn-aliyun", "CN", "https://mirrors.aliyun.com/archlinux"),
    ("cn-jlu", "CN", "https://mirrors.jlu.edu.cn/archlinux"),
    ("cn-nju", "CN", "https://mirrors.nju.edu.cn/archlinux"),
    ("cn-xjtu", "CN", "https://mirrors.xjtu.edu.cn/archlinux"),
    ("cn-hust", "CN", "https://mirrors.hust.edu.cn/archlinux"),
    ("cn-nyist", "CN", "https://mirror.nyist.edu.cn/archlinux"),
    ("hk-cicku", "HK", "https://hk.mirrors.cicku.me/archlinux"),
    (
        "hk-rackspace",
        "HK",
        "https://hkg.mirror.rackspace.com/archlinux",
    ),
    ("hk-koddos", "HK", "https://mirror-hk.koddos.net/archlinux"),
    ("jp-miraa", "JP", "https://www.miraa.jp/archlinux"),
    (
        "jp-aria",
        "JP",
        "https://mirror.aria-on-the-planet.es/archlinux",
    ),
    (
        "jp-yamagata",
        "JP",
        "https://ftp.yz.yamagata-u.ac.jp/pub/linux/archlinux",
    ),
    (
        "jp-jaist",
        "JP",
        "https://ftp.jaist.ac.jp/pub/Linux/ArchLinux",
    ),
    ("jp-cicku", "JP", "https://jp.mirrors.cicku.me/archlinux"),
    ("jp-rain", "JP", "https://mirror.rain.ne.jp/archlinux"),
    ("jp-hashy", "JP", "https://mirror.hashy0917.net/archlinux"),
    ("us-mtu", "US", "https://mirrors.lug.mtu.edu/archlinux"),
    ("us-rit", "US", "https://mirrors.rit.edu/archlinux"),
    ("us-umd", "US", "https://mirror.umd.edu/archlinux"),
    ("us-osuosl", "US", "https://ftp.osuosl.org/pub/archlinux"),
    (
        "us-pkgbuild-la",
        "US",
        "https://losangeles.mirror.pkgbuild.com",
    ),
    ("us-cicku", "US", "https://us.mirrors.cicku.me/archlinux"),
    ("us-constant", "US", "https://arch.mirror.constant.com"),
    ("us-tzulo", "US", "https://mirror.tzulo.com/archlinux"),
    (
        "us-misaka-iad",
        "US",
        "https://iad.mirrors.misaka.one/archlinux",
    ),
    (
        "us-berkeley",
        "US",
        "https://mirrors.ocf.berkeley.edu/archlinux",
    ),
    (
        "global-cloudflare",
        "GLOBAL",
        "https://cloudflaremirrors.com/archlinux",
    ),
];

const JS_CATALOG: &[(&str, &str, &str, &str, i32)] = &[
    (
        "npm-official",
        "GLOBAL",
        "https://registry.npmjs.org/",
        "https://registry.npmjs.org/typescript/-/typescript-5.7.2.tgz",
        90,
    ),
    (
        "yarnpkg",
        "GLOBAL",
        "https://registry.yarnpkg.com/",
        "https://registry.yarnpkg.com/typescript/-/typescript-5.7.2.tgz",
        80,
    ),
    (
        "npmmirror",
        "CN",
        "https://registry.npmmirror.com/",
        "https://registry.npmmirror.com/typescript/-/typescript-5.7.2.tgz",
        100,
    ),
    (
        "tencent-npm",
        "CN",
        "https://mirrors.cloud.tencent.com/npm/",
        "https://mirrors.cloud.tencent.com/npm/typescript/-/typescript-5.7.2.tgz",
        70,
    ),
    (
        "huawei-npm",
        "CN",
        "https://repo.huaweicloud.com/repository/npm/",
        "https://repo.huaweicloud.com/repository/npm/typescript/-/typescript-5.7.2.tgz",
        60,
    ),
];

#[derive(Clone, Debug)]
pub struct MirrorBase {
    pub name: &'static str,
    pub country_code: &'static str,
    pub prefix: &'static str,
    pub priority: i32,
}

pub fn mirror_bases() -> Vec<MirrorBase> {
    const BASES: &[(&str, &str, &str, i32)] = &[
        (
            "cn-tsinghua",
            "CN",
            "https://mirrors.tuna.tsinghua.edu.cn",
            100,
        ),
        ("cn-ustc", "CN", "https://mirrors.ustc.edu.cn", 95),
        ("cn-aliyun", "CN", "https://mirrors.aliyun.com", 90),
        ("cn-nju", "CN", "https://mirrors.nju.edu.cn", 85),
        ("cn-bfsu", "CN", "https://mirrors.bfsu.edu.cn", 84),
        ("cn-sjtug", "CN", "https://mirrors.sjtug.sjtu.edu.cn", 83),
        ("cn-jlu", "CN", "https://mirrors.jlu.edu.cn", 80),
        ("cn-xjtu", "CN", "https://mirrors.xjtu.edu.cn", 79),
        ("cn-hust", "CN", "https://mirrors.hust.edu.cn", 78),
        ("cn-nyist", "CN", "https://mirror.nyist.edu.cn", 77),
        ("hk-cicku", "HK", "https://hk.mirrors.cicku.me", 75),
        ("hk-koddos", "HK", "https://mirror-hk.koddos.net", 74),
        ("hk-rackspace", "HK", "https://hkg.mirror.rackspace.com", 73),
        ("jp-jaist", "JP", "https://ftp.jaist.ac.jp/pub", 75),
        (
            "jp-yamagata",
            "JP",
            "https://ftp.yz.yamagata-u.ac.jp/pub/linux",
            74,
        ),
        ("jp-cicku", "JP", "https://jp.mirrors.cicku.me", 73),
        ("jp-rain", "JP", "https://mirror.rain.ne.jp", 72),
        ("us-berkeley", "US", "https://mirrors.ocf.berkeley.edu", 75),
        ("us-osuosl", "US", "https://ftp.osuosl.org/pub", 74),
        ("us-rit", "US", "https://mirrors.rit.edu", 73),
        ("us-mtu", "US", "https://mirrors.lug.mtu.edu", 72),
        ("us-umd", "US", "https://mirror.umd.edu", 71),
        ("us-misaka", "US", "https://iad.mirrors.misaka.one", 70),
        ("sg-freedif", "SG", "https://mirror.freedif.org", 75),
        ("tw-nchc", "TW", "https://free.nchc.org.tw", 75),
        ("de-hetzner", "DE", "https://mirror.hetzner.com", 75),
        ("de-halifax", "DE", "https://ftp.halifax.rwth-aachen.de", 74),
        ("fr-ircam", "FR", "https://mirrors.ircam.fr/pub", 75),
        ("nl-leaseweb", "NL", "https://mirror.nl.leaseweb.net", 75),
        ("au-aarnet", "AU", "https://mirror.aarnet.edu.au/pub", 75),
        (
            "global-kernel",
            "GLOBAL",
            "https://mirrors.edge.kernel.org",
            80,
        ),
    ];
    BASES
        .iter()
        .map(|(name, country_code, prefix, priority)| MirrorBase {
            name,
            country_code,
            prefix,
            priority: *priority,
        })
        .collect()
}

pub fn built_in(ecosystem: Ecosystem, arch: &str) -> Vec<MirrorCandidate> {
    match ecosystem {
        Ecosystem::Pacman => PACMAN_CATALOG
            .iter()
            .map(|(name, country_code, base)| MirrorCandidate {
                ecosystem,
                target: None,
                name: (*name).to_owned(),
                country_code: (*country_code).to_owned(),
                region: region_for_country(country_code).to_owned(),
                base_url: (*base).to_owned(),
                test_url: Some(format!("{base}/extra/os/{arch}/extra.db.tar.gz")),
                priority: 0,
                source: "built-in".to_owned(),
                enabled: true,
            })
            .collect(),
        Ecosystem::Npm | Ecosystem::Pnpm | Ecosystem::Yarn => JS_CATALOG
            .iter()
            .map(
                |(name, country_code, base_url, test_url, priority)| MirrorCandidate {
                    ecosystem,
                    target: None,
                    name: (*name).to_owned(),
                    country_code: (*country_code).to_owned(),
                    region: region_for_country(country_code).to_owned(),
                    base_url: (*base_url).to_owned(),
                    test_url: Some((*test_url).to_owned()),
                    priority: *priority,
                    source: "built-in".to_owned(),
                    enabled: true,
                },
            )
            .collect(),
        Ecosystem::Apt | Ecosystem::Dnf | Ecosystem::Zypper | Ecosystem::Yay | Ecosystem::Paru => {
            Vec::new()
        }
    }
}

pub fn apt_candidates(distro: &str, suite: Option<&str>) -> Vec<MirrorCandidate> {
    let path = if distro.eq_ignore_ascii_case("ubuntu") {
        "ubuntu"
    } else {
        "debian"
    };
    let mut candidates: Vec<MirrorCandidate> = mirror_bases()
        .into_iter()
        .map(|base| {
            let base_url = format!("{}/{path}", base.prefix.trim_end_matches('/'));
            let test_url = suite
                .filter(|value| !value.trim().is_empty())
                .map(|value| format!("{base_url}/dists/{value}/InRelease"));
            MirrorCandidate {
                ecosystem: Ecosystem::Apt,
                target: Some(distro.to_ascii_lowercase()),
                name: base.name.to_owned(),
                country_code: base.country_code.to_owned(),
                region: region_for_country(base.country_code).to_owned(),
                base_url,
                test_url,
                priority: base.priority,
                source: "built-in".to_owned(),
                enabled: true,
            }
        })
        .collect();
    let official = if path == "ubuntu" {
        "https://archive.ubuntu.com/ubuntu"
    } else {
        "https://deb.debian.org/debian"
    };
    candidates.push(MirrorCandidate {
        ecosystem: Ecosystem::Apt,
        target: Some(distro.to_ascii_lowercase()),
        name: "official".to_owned(),
        country_code: "GLOBAL".to_owned(),
        region: "global".to_owned(),
        base_url: official.to_owned(),
        test_url: suite.map(|value| format!("{official}/dists/{value}/InRelease")),
        priority: 85,
        source: "built-in".to_owned(),
        enabled: true,
    });
    candidates
}

pub fn region_for_country(code: &str) -> &'static str {
    let code = code.trim().to_ascii_uppercase();
    if code == "GLOBAL" || code.is_empty() {
        return "global";
    }
    const ASIA: &[&str] = &[
        "CN", "HK", "TW", "JP", "KR", "SG", "MY", "TH", "VN", "ID", "PH", "IN", "PK", "BD", "LK",
        "MN", "KZ", "UZ", "AM", "GE", "AZ", "AE", "SA", "QA", "KW", "BH", "OM", "IL", "TR", "IR",
        "IQ", "KG", "TJ", "TM", "MM", "KH", "LA", "BN", "NP", "BT", "MV",
    ];
    const EUROPE: &[&str] = &[
        "DE", "FR", "GB", "IT", "ES", "NL", "BE", "CH", "AT", "SE", "NO", "DK", "FI", "PL", "CZ",
        "SK", "HU", "RO", "BG", "GR", "PT", "IE", "IS", "LU", "EE", "LV", "LT", "SI", "HR", "RS",
        "BA", "MK", "AL", "ME", "XS", "UA", "BY", "MD", "RU", "LI", "MC", "AD", "SM", "VA", "MT",
        "CY",
    ];
    const NORTH_AMERICA: &[&str] = &[
        "US", "CA", "MX", "GT", "BZ", "CR", "PA", "CU", "DO", "PR", "JM", "TT", "BS", "BB", "HT",
        "HN", "NI", "SV",
    ];
    const SOUTH_AMERICA: &[&str] = &[
        "BR", "AR", "CL", "CO", "PE", "VE", "EC", "BO", "PY", "UY", "GY", "SR", "GF",
    ];
    const OCEANIA: &[&str] = &["AU", "NZ", "FJ", "PG", "NC", "PF", "WS", "TO", "VU", "SB"];
    const AFRICA: &[&str] = &[
        "ZA", "EG", "MA", "DZ", "TN", "LY", "NG", "KE", "ET", "GH", "TZ", "UG", "RW", "SN", "CI",
        "CM", "AO", "MZ", "ZM", "ZW", "BW", "NA", "MU", "RE", "MG", "ML", "BF", "NE", "TD", "SD",
        "SO", "DJ", "ER", "GA", "CG", "CD", "LR", "SL", "GN", "GQ", "CV", "GM", "ST", "SC", "KM",
    ];
    if ASIA.contains(&code.as_str()) {
        "asia"
    } else if EUROPE.contains(&code.as_str()) {
        "europe"
    } else if NORTH_AMERICA.contains(&code.as_str()) {
        "north-america"
    } else if SOUTH_AMERICA.contains(&code.as_str()) {
        "south-america"
    } else if OCEANIA.contains(&code.as_str()) {
        "oceania"
    } else if AFRICA.contains(&code.as_str()) {
        "africa"
    } else {
        "global"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacman_catalog_uses_requested_architecture() {
        let catalog = built_in(Ecosystem::Pacman, "aarch64");
        assert_eq!(catalog.len(), 29);
        assert!(
            catalog
                .iter()
                .all(|mirror| mirror.test_url.as_deref().unwrap().contains("/aarch64/"))
        );
    }

    #[test]
    fn js_catalog_has_global_and_chinese_registries() {
        let catalog = built_in(Ecosystem::Npm, "x86_64");
        assert!(catalog.iter().any(|mirror| mirror.country_code == "CN"));
        assert!(catalog.iter().any(|mirror| mirror.country_code == "GLOBAL"));
    }

    #[test]
    fn regions_are_mapped_for_country_first_selection() {
        assert_eq!(region_for_country("jp"), "asia");
        assert_eq!(region_for_country("DE"), "europe");
        assert_eq!(region_for_country("US"), "north-america");
        assert_eq!(region_for_country("GLOBAL"), "global");
    }
}

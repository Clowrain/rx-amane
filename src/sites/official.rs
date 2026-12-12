//! 厂牌官网适配器（Outvision/Will 29 家），移植自 Amane crawlers/sites/official.py。

use crate::net::NetClient;
use crate::sites::{
    parsing::{
        el_text, is_compatible_number, normalize_calendar_date, normalize_long_text,
        parse_first_int, select_all_attrs, select_all_texts, select_text,
    },
    SiteActor, SiteMetadata, SiteOutcome,
};
use regex::Regex;
use scraper::{Html, Selector};
use std::{collections::HashMap, sync::LazyLock};

pub const ALL_URLS: &[&str] = &[
    "https://attackers.net",
    "https://befreebe.com",
    "https://bi-av.com",
    "https://bibian-av.com",
    "https://dasdas.jp",
    "https://www.av-e-body.com",
    "https://fitch-av.com",
    "https://hajimekikaku.com",
    "https://honnaka.jp",
    "https://hhh-av.com",
    "https://ideapocket.com",
    "https://kawaiikawaii.jp",
    "https://kirakira-av.com",
    "https://www.madonna-av.com",
    "https://miman.jp",
    "https://mko-labo.net",
    "https://moodyz.com",
    "https://muku.tv",
    "https://mvg.jp",
    "https://nanpa-japan.jp",
    "https://oppai-av.com",
    "https://av-opera.jp",
    "https://premium-beauty.com",
    "https://rookie-av.jp",
    "https://s1s1s1.com",
    "https://tameikegoro.jp",
    "https://to-satsu.com",
    "https://v-av.com",
    "https://www.wanz-factory.com",
];

const MANUFACTURER_DOMAINS: &[(&str, &str)] = &[
    ("attackers", "attackers.net"),
    ("befree", "befreebe.com"),
    ("bi", "bi-av.com"),
    ("bibian", "bibian-av.com"),
    ("das", "dasdas.jp"),
    ("ebody", "www.av-e-body.com"),
    ("fitch", "fitch-av.com"),
    ("hajime_kikaku", "hajimekikaku.com"),
    ("honnaka", "honnaka.jp"),
    ("hunter", "hhh-av.com"),
    ("idea_pocket", "ideapocket.com"),
    ("kawaii", "kawaiikawaii.jp"),
    ("kirakira", "kirakira-av.com"),
    ("madonna", "www.madonna-av.com"),
    ("miman", "miman.jp"),
    ("mko_labo", "mko-labo.net"),
    ("moodyz", "moodyz.com"),
    ("muku", "muku.tv"),
    ("mvg", "mvg.jp"),
    ("nanpa_japan", "nanpa-japan.jp"),
    ("oppai", "oppai-av.com"),
    ("opera", "av-opera.jp"),
    ("premium_beauty", "premium-beauty.com"),
    ("rookie", "rookie-av.jp"),
    ("s1", "s1s1s1.com"),
    ("tameikegoro", "tameikegoro.jp"),
    ("tosatsu", "to-satsu.com"),
    ("v", "v-av.com"),
    ("wanz_factory", "www.wanz-factory.com"),
];

const SERIES_TABLE: &[(&str, &[&str])] = &[
    ("s1", &["sivr", "ssis", "ssni", "sone", "snos", "snis", "soe", "oned", "one", "onsd", "ofje", "sps", "tksoe"]),
    ("moodyz", &["mdvr", "midv", "mide", "midd", "mibd", "mimk", "miid", "migd", "mifd", "miae", "miad", "miaa", "mdl", "mdj", "mdi", "mdg", "mdf", "mde", "mdld", "mded", "mizd", "mird", "mdjd", "rmid", "mdid", "mdmd", "mimu", "mdpd", "mivd", "mdud", "mdgd", "mdvd", "mias", "miqd", "mint", "rmpd", "mdrd", "tkmide", "tkmidd", "kmide", "tkmigd", "mdfd", "rmwd", "miab"]),
    ("madonna", &["juvr", "jusd", "juq", "juy", "jux", "jul", "juk", "juc", "jukd", "oba", "roeb", "roe", "ure", "mdon", "obe", "jums"]),
    ("wanz_factory", &["wavr", "waaa", "bmw", "wanz"]),
    ("idea_pocket", &["ipvr", "ipx", "ipz", "iptd", "ipsd", "idbd", "supd", "ipit", "and", "hpd", "tkipz", "ipzz", "cosd", "anpd", "dan", "alad", "kipx"]),
    ("kirakira", &["kivr", "blk", "kibd", "kifd", "kird", "kisd", "set"]),
    ("ebody", &["ebvr", "ebod", "mkck", "eyan"]),
    ("bi", &["cjvr", "cjod", "bbi", "bib", "cjob", "beb", "bid", "bist", "bwb"]),
    ("premium_beauty", &["prvr", "pgd", "pred", "pbd", "pjd", "prtd", "pxd", "pid", "ptv"]),
    ("miman", &["mmvr", "mmnd", "mmxd", "aom"]),
    ("tameikegoro", &["mevr", "meyd", "mbyd", "mdyd", "mnyd"]),
    ("fitch", &["fcvr", "jufe", "jufd", "jfb", "juny", "nyb", "finh", "gcf", "nima"]),
    ("kawaii", &["kavr", "cawd", "kwbd", "kawd", "kwsr", "kwsd", "kane"]),
    ("befree", &["bf"]),
    ("muku", &["mucd", "mudr", "mukd", "smcd", "mukc"]),
    ("attackers", &["atvr", "rbk", "rbd", "same", "shkd", "atid", "adn", "atkd", "jbd", "sspd", "atad", "azsd"]),
    ("mko_labo", &["mvr", "mism", "emlb"]),
    ("das", &["dsvr", "dass", "dazd", "dasd", "pla"]),
    ("mvg", &["mvbd", "mvsd"]),
    ("opera", &["opvr", "opbd", "opud"]),
    ("oppai", &["ppvr", "pppe", "ppbd", "pppd", "ppsd", "ppfd"]),
    ("v", &["vvvd", "vicd", "vizd", "vspd"]),
    ("tosatsu", &["clvr", "stol", "club"]),
    ("bibian", &["bbvr", "bban"]),
    ("honnaka", &["hnvr", "hmn", "hndb", "hnd", "krnd", "hnky", "hnjc", "hnse"]),
    ("rookie", &["rvr", "rbb", "rki"]),
    ("nanpa_japan", &["njvr", "nnpj", "npjb"]),
    ("hajime_kikaku", &["hjbb", "hjmo", "avgl"]),
    ("hunter", &["huntb", "hunta", "hunt", "hunbl", "royd", "tysf"]),
];

const ALIAS_TABLE: &[(&str, &[&str])] = &[
    ("attackers", &["Attackers", "Atakkaazu", "アタッカーズ"]),
    ("befree", &["BeFree"]),
    ("bi", &["痴女Heaven", "痴女ヘブン", "痴女天堂", "Bi", "美"]),
    ("bibian", &["ビビアン", "Bibian"]),
    ("das", &["Das!", "ダスッ！", "DAS"]),
    ("ebody", &["E-BODY", "E-body", "イーボディー", "イー-ボディー"]),
    ("fitch", &["Fitch", "フィッチ"]),
    ("hajime_kikaku", &["はじめ企画", "はじめきかく", "Hajime Kikaku"]),
    ("honnaka", &["本中", "ほんなか"]),
    ("hunter", &["Hunter", "HHH"]),
    ("idea_pocket", &["IDEA POCKET", "IDEAPOCKET", "Idea Pocket", "アイデアポケット"]),
    ("kawaii", &["kawaii", "kawaii*", "カワイイ*"]),
    ("kirakira", &["kira☆kira", "kira*kira"]),
    ("madonna", &["Madonna", "マドンナ"]),
    ("miman", &["未満", "Miman"]),
    ("mko_labo", &["えむっ娘ラボ", "Mko Labo"]),
    ("moodyz", &["MOODYZ", "ムーディーズ"]),
    ("muku", &["無垢"]),
    ("mvg", &["エムズ・ビデオ・グループ", "エムズビデオグループ", "M's Video Group", "MVG"]),
    ("nanpa_japan", &["ナンパJAPAN", "Nanpa Japan"]),
    ("oppai", &["OPPAI"]),
    ("opera", &["OPERA", "Opera"]),
    ("premium_beauty", &["プレミアム", "Premium Beauty", "PREMIUM", "Premium"]),
    ("rookie", &["Rookie"]),
    ("s1", &["S1 NO.1 STYLE", "S1", "エスワン", "S1 No.1 Style"]),
    ("tameikegoro", &["溜池ゴロー", "溜池五郎", "溜池GORO", "Tameikegoro"]),
    ("tosatsu", &["変態紳士倶楽部", "变态绅士俱乐部"]),
    ("v", &["ヴィ", "V"]),
    ("wanz_factory", &["ワンズファクトリー", "Wanz Factory"]),
];

static RE_SERIES_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([a-zA-Z]+)").unwrap());
static RE_HINBAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([A-Z]+\d+)").unwrap());
static RE_TITLE_STUDIO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"【(.+?)】").unwrap());

fn domain_of(maker: &str) -> Option<&'static str> {
    MANUFACTURER_DOMAINS
        .iter()
        .find(|(m, _)| *m == maker)
        .map(|(_, d)| *d)
}

pub fn representative_domain(routes: &HashMap<String, String>) -> &'static str {
    routes
        .values()
        .find_map(|maker| domain_of(maker))
        .unwrap_or(MANUFACTURER_DOMAINS[0].1)
}

fn extract_series_prefix(number: &str) -> String {
    let cleaned = number.replace(['-', '_'], "");
    let trimmed = cleaned.trim_start_matches(|c: char| c.is_ascii_digit());
    RE_SERIES_PREFIX
        .captures(trimmed)
        .map(|c| c[1].to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn resolve_domain(
    number: &str,
    custom_routes: &HashMap<String, String>,
    partial_studio: Option<&str>,
) -> Option<&'static str> {
    let upper = number.to_ascii_uppercase();
    for (prefix, maker) in custom_routes {
        if upper.starts_with(&prefix.to_ascii_uppercase()) {
            if let Some(d) = domain_of(maker) {
                return Some(d);
            }
        }
    }

    let series_prefix = extract_series_prefix(number);
    for (maker, prefixes) in SERIES_TABLE {
        if prefixes.iter().any(|p| *p == series_prefix) {
            return domain_of(maker);
        }
    }

    if let Some(studio) = partial_studio.map(str::trim).filter(|s| !s.is_empty()) {
        let key = studio.to_ascii_lowercase();
        for (maker, aliases) in ALIAS_TABLE {
            if aliases.iter().any(|a| a.to_ascii_lowercase() == key) {
                return domain_of(maker);
            }
        }
        for (maker, aliases) in ALIAS_TABLE {
            if aliases.iter().any(|a| {
                let al = a.to_ascii_lowercase();
                al.contains(&key) || key.contains(&al)
            }) {
                return domain_of(maker);
            }
        }
    }
    None
}

fn derive_poster(thumb: Option<&str>) -> Vec<String> {
    let Some(t) = thumb else {
        return vec![];
    };
    if let Some(stem) = t.strip_suffix("-pl.jpg") {
        return vec![format!("{stem}-ps.jpg")];
    }
    if let Some(stem) = t.strip_suffix("_2.jpg") {
        return vec![format!("{stem}_1.jpg")];
    }
    vec![]
}

pub fn parse_detail(html_text: &str, url: &str) -> Option<SiteMetadata> {
    let doc = Html::parse_document(html_text);

    let th_sel = Selector::parse("div.th").ok()?;
    let mut number = None;
    let mut actors = Vec::new();
    let mut release = None;
    let mut runtime_min = None;
    let mut tags = Vec::new();
    let mut directors = Vec::new();
    let mut series = None;

    for th in doc.select(&th_sel) {
        let label = el_text(th);
        let Some(td) = th
            .next_siblings()
            .filter_map(scraper::ElementRef::wrap)
            .find(|el| {
                el.value()
                    .attr("class")
                    .is_some_and(|c| c.split_whitespace().any(|w| w == "td" || w == "item"))
            })
        else {
            continue;
        };
        if label.contains("品番") {
            let raw = td
                .select(&Selector::parse("p").unwrap())
                .next()
                .map(|p| {
                    p.text()
                        .filter(|t| !t.trim().eq_ignore_ascii_case("DVD") && !t.trim().eq_ignore_ascii_case("BD"))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_else(|| el_text(td));
            if let Some(cap) = RE_HINBAN.captures(raw.trim()) {
                number = Some(cap[1].to_owned());
            } else if !raw.trim().is_empty() {
                number = Some(raw.trim().to_owned());
            }
        } else if label.contains("女優") {
            actors = td
                .select(&Selector::parse("a[href*='/actress/detail/']").unwrap())
                .map(el_text)
                .filter(|s| !s.is_empty())
                .collect();
        } else if label.contains("発売日") {
            release = td
                .select(&Selector::parse("a").unwrap())
                .next()
                .map(el_text)
                .and_then(|s| normalize_calendar_date(Some(&s)));
        } else if label.contains("収録時間") {
            runtime_min = td
                .select(&Selector::parse("p").unwrap())
                .next()
                .map(el_text)
                .and_then(|s| parse_first_int(&s));
        } else if label.contains("ジャンル") {
            tags = td
                .select(&Selector::parse("a[href*='/works/list/genre/']").unwrap())
                .map(el_text)
                .filter(|s| !s.is_empty())
                .collect();
        } else if label.trim() == "監督" {
            directors = td
                .select(&Selector::parse("p").unwrap())
                .map(el_text)
                .filter(|s| !s.is_empty() && s != "---")
                .collect();
        } else if label.contains("シリーズ") {
            series = td
                .select(&Selector::parse("a").unwrap())
                .next()
                .map(el_text)
                .filter(|s| !s.is_empty());
        }
    }

    let number = number?;
    let page_title = select_text(&doc, "title").unwrap_or_default();
    let (title, studio) = if let Some((left, right)) = page_title.rsplit_once(" | ") {
        let studio = RE_TITLE_STUDIO
            .captures(right)
            .map(|c| c[1].split('(').next().unwrap_or("").trim().to_owned())
            .filter(|s| !s.is_empty());
        (Some(left.trim().to_owned()), studio)
    } else {
        (
            (!page_title.is_empty()).then_some(page_title),
            None,
        )
    };

    let mut slides = select_all_attrs(&doc, "div.p-slider img.swiper-lazy", "data-src");
    if slides.is_empty() {
        slides = select_all_attrs(&doc, "div.p-slider img", "src");
    }
    let thumb_url = slides.first().cloned();
    let poster_urls = derive_poster(thumb_url.as_deref());
    let extrafanart = slides.into_iter().skip(1).collect();

    let plot = normalize_long_text(
        select_all_texts(&doc, "p.p-workPage__text")
            .join("\n")
            .as_str()
            .into(),
    );

    let mut dedup_actors = Vec::new();
    for a in actors {
        if !dedup_actors.iter().any(|x: &SiteActor| x.name == a) {
            dedup_actors.push(SiteActor {
                name: a,
                gender: "female".into(),
            });
        }
    }

    Some(SiteMetadata {
        site: "official".into(),
        language: "ja".into(),
        number,
        title: title.filter(|s| !s.is_empty()),
        actors: dedup_actors,
        directors,
        studio,
        publisher: None,
        series,
        tags,
        release,
        runtime_min,
        plot,
        poster_urls,
        thumb_urls: thumb_url.into_iter().collect(),
        extrafanart,
        score: None,
        score_max: None,
        source_url: Some(url.to_owned()),
        external_id: Some(url.to_owned()),
    })
}

pub async fn fetch(
    client: &NetClient,
    number: &str,
    partial_studio: Option<&str>,
) -> SiteOutcome {
    let Some(domain) = resolve_domain(number, &client.config.official_routes, partial_studio) else {
        return SiteOutcome::NoMatch;
    };
    let slug = number.replace('-', "").to_ascii_lowercase();
    let url = format!("https://{domain}/works/detail/{slug}");
    let (status, final_url, body) = match client.get_text(&url, "official", &[], None).await {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if status == 404 {
        return SiteOutcome::NoMatch;
    }
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("Official HTTP {status}"),
        };
    }
    let Some(meta) = parse_detail(&body, &final_url) else {
        return SiteOutcome::NoMatch;
    };
    if !is_compatible_number(&meta.number, number) {
        return SiteOutcome::NoMatch;
    }
    SiteOutcome::Found { metadata: meta }
}

#[cfg(test)]
mod tests {
    use super::resolve_domain;
    use std::collections::HashMap;

    #[test]
    fn routes_known_series_prefixes_and_skips_unknown() {
        let empty = HashMap::new();
        assert_eq!(resolve_domain("SONE-123", &empty, None), Some("s1s1s1.com"));
        assert_eq!(resolve_domain("MIDV-456", &empty, None), Some("moodyz.com"));
        assert_eq!(resolve_domain("IPZZ-100", &empty, None), Some("ideapocket.com"));
        assert_eq!(resolve_domain("JUQ-200", &empty, None), Some("www.madonna-av.com"));
        assert_eq!(resolve_domain("WAAA-300", &empty, None), Some("www.wanz-factory.com"));
        assert_eq!(resolve_domain("ZZZZ-999", &empty, None), None);
        assert_eq!(
            resolve_domain("ZZZZ-999", &empty, Some("S1 NO.1 STYLE")),
            Some("s1s1s1.com")
        );
    }
}

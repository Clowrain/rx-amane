//! DMM / FANZA 适配器，移植自 Amane crawlers/sites/dmm.py 与 dmm_cdn.py。

use crate::net::NetClient;
use crate::sites::{
    parsing::{
        is_compatible_number, normalize_calendar_date, normalize_long_text, parse_first_float,
        parse_first_int, select_all_attrs, select_all_texts, select_attr, select_text,
    },
    SiteActor, SiteMetadata, SiteOutcome,
};
use chrono::{FixedOffset, TimeZone};
use regex::Regex;
use scraper::Html;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::LazyLock};

const PICS_CDN: &str = "https://pics.dmm.co.jp";
const HIGH_RES_CDN: &str = "https://awsimgsrc.dmm.co.jp/pics_dig";

static RE_NUM_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([a-z]+)-?(\d+)").unwrap());
static RE_DETAIL_ESC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"detailUrl\\":\\"(.*?)\\""#).unwrap());
static RE_DETAIL_PLAIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""detailUrl":"(.*?)""#).unwrap());
static RE_CID_PARAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:cid|id|content)=([^/&?]+)").unwrap());
static RE_SEASON_PARAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"seasonId=(\d+)").unwrap());
static RE_CID_PARTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d*[a-z]+)(0*)(\d+)").unwrap());
static RE_STRIP_STORE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:d\d+|\d+)").unwrap());
static RE_PREFIX_CLEAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]_\d+").unwrap());
static RE_SUFFIX_CLEAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:so|sp|tk|hd|hhb|hib)$").unwrap());
static RE_SAMPLE_NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-(\d+)\.jpg$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Category {
    Other = 0,
    Rental = 30,
    Monthly = 40,
    Prime = 50,
    Mono = 60,
    DmmTv = 80,
    FanzaTv = 90,
    Digital = 100,
}

fn parse_category(url: &str) -> Category {
    if url.contains("tv.dmm.co.jp") {
        Category::FanzaTv
    } else if url.contains("tv.dmm.com") {
        Category::DmmTv
    } else if url.contains("/digital/") || url.contains("video.dmm.co.jp") {
        Category::Digital
    } else if url.contains("/prime/") {
        Category::Prime
    } else if url.contains("/monthly/") {
        Category::Monthly
    } else if url.contains("/mono/") {
        Category::Mono
    } else if url.contains("/rental/") {
        Category::Rental
    } else {
        Category::Other
    }
}

fn dmm_release_date(value: &str) -> Option<String> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(value.trim()) {
        if dt.offset().local_minus_utc() == 0 {
            let jst = FixedOffset::east_opt(9 * 3600)?;
            return Some(jst.from_utc_datetime(&dt.naive_utc()).date_naive().to_string());
        }
    }
    normalize_calendar_date(Some(value))
}

fn high_res_cdn_url(pics_url: &str) -> Option<String> {
    let rel = pics_url.strip_prefix(&format!("{PICS_CDN}/"))?;
    if let Some(rest) = rel.strip_prefix("mono/movie/") {
        let segs: Vec<_> = rest.split('/').collect();
        let canonical = if segs.len() > 2 {
            format!("mono/movie/{}/{}", segs[segs.len() - 2], segs[segs.len() - 1])
        } else {
            rel.to_owned()
        };
        return Some(format!("{HIGH_RES_CDN}/{canonical}"));
    }
    if rel.starts_with("digital/video/") || rel.starts_with("digital/amateur/") {
        return Some(format!("{HIGH_RES_CDN}/{rel}"));
    }
    None
}

fn image_candidates(raw_url: &str) -> Vec<String> {
    let url = if raw_url.starts_with(&format!("{PICS_CDN}/"))
        || raw_url.starts_with(&format!("{HIGH_RES_CDN}/"))
    {
        raw_url.split(['?', '#']).next().unwrap_or(raw_url)
    } else {
        raw_url
    };
    if url.is_empty() {
        return vec![];
    }
    if url.starts_with(&format!("{HIGH_RES_CDN}/")) {
        return vec![url.to_owned()];
    }
    let mut out = Vec::new();
    if let Some(hi) = high_res_cdn_url(url) {
        out.push(hi);
    }
    out.push(url.to_owned());
    out
}

fn poster_candidates(cover_url: &str) -> Vec<String> {
    let url = cover_url.split(['?', '#']).next().unwrap_or(cover_url);
    let Some(stem) = url.strip_suffix("pl.jpg") else {
        return vec![];
    };
    image_candidates(&format!("{stem}ps.jpg"))
}

fn high_res_sample(raw: &str) -> Option<String> {
    let url = raw.split(['?', '#']).next().unwrap_or(raw);
    let cap = RE_SAMPLE_NUM.captures(url)?;
    let num = &cap[1];
    let prefix = &url[..cap.get(0)?.start()];
    let stem = prefix.strip_suffix("jp").unwrap_or(prefix);
    Some(format!("{stem}jp-{num}.jpg"))
}

pub fn cid_to_number(cid: &str, retail: bool) -> String {
    let stripped = if retail {
        let s = RE_STRIP_STORE.replace(cid, "");
        if s.starts_with(|c: char| c.is_ascii_alphabetic()) {
            s.into_owned()
        } else {
            cid.to_owned()
        }
    } else {
        cid.to_owned()
    };
    let no_prefix = RE_PREFIX_CLEAN.replace(&stripped, "");
    let cleaned = RE_SUFFIX_CLEAN.replace(&no_prefix, "");
    let Some(cap) = RE_CID_PARTS.captures(&cleaned) else {
        return cid.to_ascii_uppercase();
    };
    let prefix = cap[1].to_ascii_uppercase();
    let zeros = &cap[2];
    let digits = &cap[3];
    if retail {
        format!("{prefix}-{zeros}{digits}")
    } else {
        format!("{prefix}-{digits}")
    }
}

pub fn parse_search_results(html_text: &str, prefix: &str, digits: &str) -> Vec<String> {
    let n_padded = format!("{prefix}{digits:0>5}");
    let n_short = format!("{prefix}{digits}");
    let mut raw_urls = BTreeSet::new();

    for cap in RE_DETAIL_ESC.captures_iter(html_text) {
        let u = cap[1].replace("\\/", "/").replace("\\u002F", "/");
        raw_urls.insert(u);
    }
    for cap in RE_DETAIL_PLAIN.captures_iter(html_text) {
        let u = cap[1].replace("\\/", "/").replace("\\u002F", "/");
        raw_urls.insert(u);
    }

    let doc = Html::parse_document(html_text);
    for href in select_all_attrs(&doc, "a[href*='/detail/']", "href") {
        raw_urls.insert(href);
    }

    let mut matched = Vec::new();
    for url in raw_urls {
        let lower = url.to_ascii_lowercase();
        if matches_cid_boundary(&lower, &n_padded) || matches_cid_boundary(&lower, &n_short) {
            matched.push(url);
        }
    }
    matched
}

fn matches_cid_boundary(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_lowercase());
        let after = abs + needle.len();
        let after_ok = after == haystack.len()
            || !haystack[after..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit());
        if before_ok && after_ok {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn select_best_url(urls: Vec<String>, exact_ids: &[String]) -> Option<String> {
    urls.into_iter().max_by(|a, b| {
        let ka = (
            parse_category(a),
            RE_CID_PARAM
                .captures(a)
                .map(|c| exact_ids.iter().any(|id| id == &c[1].to_ascii_lowercase()))
                .unwrap_or(false),
            a.as_str(),
        );
        let kb = (
            parse_category(b),
            RE_CID_PARAM
                .captures(b)
                .map(|c| exact_ids.iter().any(|id| id == &c[1].to_ascii_lowercase()))
                .unwrap_or(false),
            b.as_str(),
        );
        ka.cmp(&kb)
    })
}

pub async fn fetch(client: &NetClient, number: &str) -> SiteOutcome {
    let lower = number.to_ascii_lowercase();
    let Some(cap) = RE_NUM_SPLIT.captures(&lower) else {
        return SiteOutcome::NoMatch;
    };
    let prefix = &cap[1];
    let mut digits = &cap[2];
    if digits.len() >= 5 && digits.starts_with("00") {
        digits = &digits[2..];
    }
    let n_padded = format!("{prefix}{digits:0>5}");
    let n_short = format!("{prefix}{digits}");
    let base = client
        .config
        .site("dmm")
        .base_url
        .unwrap_or_else(|| "https://www.dmm.co.jp".into());

    let search_urls = [
        format!("{base}/search/=/searchstr={n_padded}/sort=ranking/"),
        format!("{base}/search/=/searchstr={n_short}/sort=ranking/"),
    ];

    let mut all_urls = BTreeSet::new();
    let mut last_err = None;
    let mut any_ok = false;

    for search_url in search_urls {
        match client
            .get_text(&search_url, "dmm", &[], Some("age_check_done=1"))
            .await
        {
            Ok((status, _final, body)) => {
                if status >= 400 {
                    last_err = Some(format!("HTTP {status}"));
                    continue;
                }
                any_ok = true;
                for u in parse_search_results(&body, prefix, digits) {
                    let abs = if u.starts_with('/') {
                        format!("{base}{u}")
                    } else {
                        u
                    };
                    all_urls.insert(abs);
                }
                if !all_urls.is_empty() {
                    break;
                }
            }
            Err(e) => {
                last_err = Some(e.to_string());
            }
        }
    }

    if all_urls.is_empty() {
        if !any_ok {
            if let Some(detail) = last_err {
                return SiteOutcome::NetworkError { detail };
            }
        }
        return SiteOutcome::NoMatch;
    }

    let exact_ids = vec![n_padded, n_short];
    let Some(detail_url) = select_best_url(all_urls.into_iter().collect(), &exact_ids) else {
        return SiteOutcome::NoMatch;
    };

    let outcome = match parse_category(&detail_url) {
        Category::Digital => scrape_digital(client, &detail_url).await,
        Category::FanzaTv => scrape_fanza_tv(client, &detail_url).await,
        Category::DmmTv => scrape_dmm_tv(client, &detail_url).await,
        Category::Mono | Category::Prime | Category::Monthly | Category::Rental | Category::Other => {
            scrape_mono_or_rental(client, &detail_url).await
        }
    };

    match outcome {
        SiteOutcome::Found { metadata } => {
            if metadata.number.is_empty() || is_compatible_number(&metadata.number, number) {
                SiteOutcome::Found { metadata }
            } else {
                SiteOutcome::NoMatch
            }
        }
        other => other,
    }
}

async fn scrape_digital(client: &NetClient, url: &str) -> SiteOutcome {
    let Some(cid) = RE_CID_PARAM.captures(url).map(|c| c[1].to_owned()) else {
        return SiteOutcome::NoMatch;
    };
    let query = r#"query FetchDigitalContent($id: ID!) {
  ppvContent(id: $id) {
    title
    description
    deliveryStartDate
    duration
    actresses { name }
    directors { name }
    series { name }
    maker { name }
    label { name }
    genres { name }
    packageImage { largeUrl mediumUrl }
    sampleImages { imageUrl largeImageUrl }
  }
  reviewSummary(contentId: $id) {
    average
  }
}"#;
    let payload = json!({
        "operationName": "FetchDigitalContent",
        "variables": {"id": cid},
        "query": query
    });
    let (status, resp) = match client
        .post_json("https://api.video.dmm.co.jp/graphql", "dmm", &[], payload)
        .await
    {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("DMM GraphQL HTTP {status}"),
        };
    }
    let data = &resp["data"]["ppvContent"];
    let Some(title) = data["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return SiteOutcome::NoMatch;
    };
    let runtime_min = data["duration"].as_i64().filter(|d| *d > 0).map(|d| (d / 60) as i32);
    let extrafanart = data["sampleImages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    s["largeImageUrl"]
                        .as_str()
                        .filter(|u| !u.is_empty())
                        .or_else(|| s["imageUrl"].as_str())
                        .and_then(high_res_sample)
                })
                .collect()
        })
        .unwrap_or_default();
    let pkg = &data["packageImage"];
    let thumb_url = pkg["largeUrl"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| pkg["mediumUrl"].as_str())
        .unwrap_or("");
    let poster_url = pkg["mediumUrl"].as_str().unwrap_or("");

    SiteOutcome::Found {
        metadata: SiteMetadata {
            site: "dmm".into(),
            language: "ja".into(),
            number: cid_to_number(&cid, false),
            title: Some(title.to_owned()),
            actors: json_names(&data["actresses"], "name")
                .into_iter()
                .map(|name| SiteActor {
                    name,
                    gender: "female".into(),
                })
                .collect(),
            directors: json_names(&data["directors"], "name"),
            studio: data["maker"]["name"].as_str().map(str::to_owned),
            publisher: data["label"]["name"].as_str().map(str::to_owned),
            series: data["series"]["name"].as_str().map(str::to_owned),
            tags: json_names(&data["genres"], "name"),
            release: data["deliveryStartDate"].as_str().and_then(dmm_release_date),
            runtime_min,
            plot: normalize_long_text(data["description"].as_str()),
            poster_urls: if poster_url.is_empty() {
                vec![]
            } else {
                vec![poster_url.to_owned()]
            },
            thumb_urls: if thumb_url.is_empty() {
                vec![]
            } else {
                vec![thumb_url.to_owned()]
            },
            extrafanart,
            score: resp["data"]["reviewSummary"]["average"].as_f64(),
            score_max: Some(5.0),
            source_url: Some(url.to_owned()),
            external_id: Some(url.to_owned()),
        },
    }
}

async fn scrape_fanza_tv(client: &NetClient, url: &str) -> SiteOutcome {
    let Some(cid) = RE_CID_PARAM.captures(url).map(|c| c[1].to_owned()) else {
        return SiteOutcome::NoMatch;
    };
    let query = r#"query FetchFanzaTvPlusContent($id: ID!, $device: Device!, $isForeign: Boolean) {
  fanzaTvPlus(device: $device) {
    content(id: $id, isForeign: $isForeign) {
      title
      description(format: HTML)
      packageImage
      packageLargeImage
      startDeliveryAt
      samplePictures { imageLarge }
      actresses { name }
      directors { name }
      series { name }
      maker { name }
      label { name }
      genres { name }
      reviewSummary { averagePoint }
      playInfo { duration }
    }
  }
}"#;
    let payload = json!({
        "operationName": "FetchFanzaTvPlusContent",
        "variables": {"id": cid, "device": "BROWSER", "isForeign": false},
        "query": query
    });
    let (status, resp) = match client
        .post_json("https://api.tv.dmm.co.jp/graphql", "dmm", &[], payload)
        .await
    {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("FANZA TV HTTP {status}"),
        };
    }
    let data = &resp["data"]["fanzaTvPlus"]["content"];
    let Some(title) = data["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return SiteOutcome::NoMatch;
    };
    SiteOutcome::Found {
        metadata: SiteMetadata {
            site: "dmm".into(),
            language: "ja".into(),
            number: cid_to_number(&cid, false),
            title: Some(title.to_owned()),
            actors: json_names(&data["actresses"], "name")
                .into_iter()
                .map(|name| SiteActor {
                    name,
                    gender: "female".into(),
                })
                .collect(),
            directors: json_names(&data["directors"], "name"),
            studio: data["maker"]["name"].as_str().map(str::to_owned),
            publisher: data["label"]["name"].as_str().map(str::to_owned),
            series: data["series"]["name"].as_str().map(str::to_owned),
            tags: json_names(&data["genres"], "name"),
            release: data["startDeliveryAt"].as_str().and_then(dmm_release_date),
            runtime_min: data["playInfo"]["duration"]
                .as_i64()
                .filter(|d| *d > 0)
                .map(|d| (d / 60) as i32),
            plot: normalize_long_text(data["description"].as_str()),
            poster_urls: data["packageImage"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
                .unwrap_or_default(),
            thumb_urls: data["packageLargeImage"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
                .unwrap_or_default(),
            extrafanart: json_names(&data["samplePictures"], "imageLarge"),
            score: data["reviewSummary"]["averagePoint"].as_f64(),
            score_max: Some(5.0),
            source_url: Some(url.to_owned()),
            external_id: Some(url.to_owned()),
        },
    }
}

async fn scrape_dmm_tv(client: &NetClient, url: &str) -> SiteOutcome {
    let Some(season_id) = RE_SEASON_PARAM.captures(url).map(|c| c[1].to_owned()) else {
        return SiteOutcome::NoMatch;
    };
    let query = r#"query FetchVideo($seasonId: ID!, $device: Device!) {
  video(id: $seasonId) {
    titleName
    description(format: HTML)
    packageImage
    keyVisualImage
    startPublicAt
    casts { actorName }
    staffs { roleName staffName }
    genres { name }
    ... on VideoSeason { reviewSummary { averagePoint } }
    ... on VideoLegacySeason { reviewSummary { averagePoint } }
  }
}"#;
    let payload = json!({
        "operationName": "FetchVideo",
        "variables": {"seasonId": season_id, "device": "BROWSER"},
        "query": query
    });
    let (status, resp) = match client
        .post_json("https://api.tv.dmm.com/graphql", "dmm", &[], payload)
        .await
    {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("DMM TV HTTP {status}"),
        };
    }
    let data = &resp["data"]["video"];
    let Some(title) = data["titleName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return SiteOutcome::NoMatch;
    };
    let mut directors = Vec::new();
    let mut studio = None;
    if let Some(staffs) = data["staffs"].as_array() {
        for s in staffs {
            let role = s["roleName"].as_str().unwrap_or("");
            let name = s["staffName"].as_str().unwrap_or("").trim();
            if name.is_empty() {
                continue;
            }
            if role == "監督" {
                directors.push(name.to_owned());
            } else if studio.is_none()
                && matches!(role, "制作プロダクション" | "制作" | "制作著作")
            {
                studio = Some(name.to_owned());
            }
        }
    }
    SiteOutcome::Found {
        metadata: SiteMetadata {
            site: "dmm".into(),
            language: "ja".into(),
            number: String::new(),
            title: Some(title.to_owned()),
            actors: json_names(&data["casts"], "actorName")
                .into_iter()
                .map(|name| SiteActor {
                    name,
                    gender: "unknown".into(),
                })
                .collect(),
            directors,
            studio: studio.clone(),
            publisher: studio,
            series: None,
            tags: json_names(&data["genres"], "name"),
            release: data["startPublicAt"].as_str().and_then(dmm_release_date),
            runtime_min: None,
            plot: normalize_long_text(data["description"].as_str()),
            poster_urls: data["keyVisualImage"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
                .unwrap_or_default(),
            thumb_urls: data["packageImage"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
                .unwrap_or_default(),
            extrafanart: vec![],
            score: data["reviewSummary"]["averagePoint"].as_f64(),
            score_max: Some(5.0),
            source_url: Some(url.to_owned()),
            external_id: Some(url.to_owned()),
        },
    }
}

async fn scrape_mono_or_rental(client: &NetClient, url: &str) -> SiteOutcome {
    let (status, final_url, body) = match client
        .get_text(url, "dmm", &[], Some("age_check_done=1"))
        .await
    {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("DMM HTTP {status}"),
        };
    }
    let cat = parse_category(&final_url);
    let cid = RE_CID_PARAM
        .captures(&final_url)
        .map(|c| c[1].to_owned())
        .unwrap_or_default();
    let number = if cid.is_empty() {
        String::new()
    } else {
        cid_to_number(&cid, matches!(cat, Category::Mono | Category::Rental))
    };

    let doc = Html::parse_document(&body);
    let ld_json = select_text(&doc, "script[type='application/ld+json']")
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let title = select_text(&doc, "h1#title, h1.item.fn.bold, h1")
        .or_else(|| ld_json.as_ref()?.get("name")?.as_str().map(str::to_owned));
    let Some(title) = title.filter(|s| !s.is_empty()) else {
        return SiteOutcome::NoMatch;
    };

    let mut release = None;
    let mut runtime_min = None;
    let mut studio = None;
    let mut publisher = None;
    let mut series = None;
    let mut directors = Vec::new();
    let mut actors = Vec::new();
    let mut tags = Vec::new();

    if let Ok(sel) = scraper::Selector::parse("#multi-column dt, #single-column dt, dt") {
        for dt in doc.select(&sel) {
            let label = dt.text().collect::<String>();
            let Some(dd) = dt.next_siblings().find_map(scraper::ElementRef::wrap) else {
                continue;
            };
            if dd.value().name() != "dd" {
                continue;
            }
            let text = dd.text().collect::<Vec<_>>().join(" ");
            let links: Vec<String> = dd
                .select(&scraper::Selector::parse("a").unwrap())
                .map(|a| a.text().collect::<String>().trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if (label.contains("配信開始日") || label.contains("発売日")) && release.is_none() {
                release = normalize_calendar_date(Some(&text));
            } else if label.contains("収録時間") && runtime_min.is_none() {
                runtime_min = parse_first_int(&text);
            } else if label.contains("メーカー") && studio.is_none() {
                studio = links.into_iter().next();
            } else if label.contains("レーベル") && publisher.is_none() {
                publisher = links.into_iter().next();
            } else if label.contains("シリーズ") && series.is_none() {
                series = links.into_iter().next();
            } else if label.contains("監督") && directors.is_empty() {
                directors = links;
            } else if label.contains("出演者") && actors.is_empty() {
                actors = links;
            } else if label.contains("ジャンル") && tags.is_empty() {
                tags = links;
            }
        }
    }

    if let Ok(sel) = scraper::Selector::parse("tr") {
        for tr in doc.select(&sel) {
            let cells: Vec<_> = tr
                .children()
                .filter_map(scraper::ElementRef::wrap)
                .filter(|el| matches!(el.value().name(), "th" | "td"))
                .collect();
            if cells.len() < 2 {
                continue;
            }
            let label = cells[0].text().collect::<String>();
            let val_el = cells[1];
            let text = val_el.text().collect::<Vec<_>>().join(" ");
            let links: Vec<String> = val_el
                .select(&scraper::Selector::parse("a").unwrap())
                .map(|a| a.text().collect::<String>().trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if cat != Category::Rental
                && (label.contains("発売日") || label.contains("配信開始日"))
                && release.is_none()
            {
                release = normalize_calendar_date(Some(&text));
            } else if label.contains("収録時間") && runtime_min.is_none() {
                runtime_min = parse_first_int(&text);
            } else if label.contains("メーカー") && studio.is_none() {
                studio = links.into_iter().next();
            } else if label.contains("レーベル") && publisher.is_none() {
                publisher = links.into_iter().next();
            } else if label.contains("シリーズ") && series.is_none() {
                series = links.into_iter().next();
            } else if label.contains("監督") && directors.is_empty() {
                directors = links;
            } else if label.contains("出演者") && actors.is_empty() {
                actors = links;
            } else if label.contains("ジャンル") && tags.is_empty() {
                tags = links;
            }
        }
    }
    if actors.is_empty() {
        actors = select_all_texts(&doc, "#performer a, #fn-visibleActor a");
    }

    let raw_cover = ld_json
        .as_ref()
        .and_then(|v| {
            v.get("image")
                .and_then(|i| i.as_str().or_else(|| i.as_array()?.first()?.as_str()))
        })
        .map(str::to_owned)
        .or_else(|| select_attr(&doc, "meta[property='og:image']", "content"))
        .unwrap_or_default()
        .replace("ps.jpg", "pl.jpg");

    let thumb_urls = if raw_cover.is_empty() {
        vec![]
    } else {
        image_candidates(&raw_cover)
    };
    let poster_urls = if raw_cover.is_empty() {
        vec![]
    } else {
        poster_candidates(&raw_cover)
    };

    let mut sample_raw = select_all_attrs(&doc, "#sample-image-block a", "href");
    if sample_raw.is_empty() {
        sample_raw = select_all_attrs(&doc, "a[name='sample-image'] img", "data-lazy");
    }
    if sample_raw.is_empty() {
        sample_raw = select_all_attrs(
            &doc,
            "a[name='sample-image'] img, #sample-image-block img",
            "src",
        );
    }
    let extrafanart: Vec<String> = sample_raw
        .into_iter()
        .filter_map(|u| high_res_sample(&u))
        .collect();

    let plot = normalize_long_text(
        select_all_texts(&doc, ".wrapper-detailContents ~ div > p.mg-b20, .clear p")
            .join("\n")
            .as_str()
            .into(),
    );

    let score = select_text(&doc, "p.d-review__average strong")
        .and_then(|s| parse_first_float(&s.replace('点', "")))
        .or_else(|| {
            ld_json
                .as_ref()?
                .get("aggregateRating")?
                .get("ratingValue")?
                .as_f64()
        });

    SiteOutcome::Found {
        metadata: SiteMetadata {
            site: "dmm".into(),
            language: "ja".into(),
            number,
            title: Some(title),
            actors: actors
                .into_iter()
                .map(|name| SiteActor {
                    name,
                    gender: "female".into(),
                })
                .collect(),
            directors,
            studio,
            publisher,
            series,
            tags,
            release,
            runtime_min,
            plot,
            poster_urls,
            thumb_urls,
            extrafanart,
            score,
            score_max: Some(5.0),
            source_url: Some(final_url.clone()),
            external_id: Some(final_url),
        },
    }
}

fn json_names(arr: &Value, key: &str) -> Vec<String> {
    arr.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item[key].as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{cid_to_number, parse_search_results};

    #[test]
    fn parses_dmm_search_variants_including_p0_fixture() {
        let urls = parse_search_results(r#"<a href="/detail/abc00123/">ABC-123</a>"#, "abc", "123");
        assert_eq!(urls, vec!["/detail/abc00123/"]);
        assert_eq!(cid_to_number("ssis00497", false), "SSIS-497");
        assert_eq!(cid_to_number("118abf295", true), "ABF-295");
    }
}

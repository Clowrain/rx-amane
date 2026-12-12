//! 番号族、内容类型、文件相位与同目录字幕识别，参考 Amane cacfae8 的 parsing/file_info.py。
//! 私人库绝不把清理后的未知原文件名作为候选番号向外发送。

use regex::Regex;
use std::{collections::HashMap, sync::LazyLock};

const ESCAPE_MARKERS: &[&str] = &[
    "4K", "4KS", "8K", "4320P", "2160P", "1440P", "1080P", "720P", "576P", "480P", "HD", "LR",
    "VR", "DVD", "FULL", "HEVC", "H264", "H265", "X264", "X265", "AAC", "XXX", "PRT", "10BIT",
    "12BIT", "16BIT", "60FPS", "30FPS", "24FPS", "120FPS",
];

const UNCENSORED_PREFIXES: &[&str] = &[
    "BT-", "CT-", "EMP-", "CCDV-", "CWP-", "CWPBD-", "DSAM-", "DRC-", "DRG-", "DRGBD-", "GACHI-",
    "GACHIG-", "HEYDOUGA", "JAV-", "LAF-", "LAFBD-", "HEYZO-", "KTG-", "KP-", "KG-", "LLDV-",
    "MCDV-", "MKD-", "MKBD-", "MMDV-", "NIP-", "PB-", "PT-", "QE-", "RED-", "RHJ-", "S2M-",
    "SKY-", "SKYHD-", "SMD-", "SMBD-", "SMDV-", "SSDV-", "SSKP-", "TRG-", "TS-", "XXX-AV-",
    "YKB-", "BIRD", "BOUGA", "H4610-", "C0930-", "H0930-", "S2M", "MCB3D", "MXX-", "MCB-",
    "MCBD-",
];

const SUREN_LABELS: &[(&str, &str)] = &[
    ("LUXU-", "259"),
    ("ARA-", "261"),
    ("MIUM-", "300"),
    ("NTK-", "300"),
    ("MAAN-", "300"),
];

const NON_CATALOG_PREFIXES: &[&str] = &[
    "CD", "PART", "EP", "DISC", "DISK", "H", "HEVC", "AVC", "XVID", "VOL", "VIDEO", "MOVIE", "IMG",
    "CAM", "HD", "FHD", "UHD", "SD", "AAC", "DTS", "HDR", "BLURAY", "DVD", "WEB", "SAMPLE",
    "TRAILER", "COPY", "FPS", "BIT",
];

static RE_ESCAPE_MARKER: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    ESCAPE_MARKERS
        .iter()
        .map(|m| Regex::new(&format!(r"[-_ .\[]{m}[-_ .\]]")).unwrap())
        .collect()
});
static RE_CD_PREPARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-_ .]CD\d{1,2}").unwrap());
static RE_TAIL_CHAR_PREPARE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[-_ .][A-Z0-9]\.$").unwrap());
static RE_DATE_LONG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{4}[-_.]\d{1,2}[-_.]\d{1,2}").unwrap());
static RE_DATE_SHORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[-\[]\d{2}[-_.]\d{2}[-_.]\d{2}\]?").unwrap());

static RE_MYWIFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"NO\.(\d*)").unwrap());
static RE_CW3D: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"CW3D2D?BD-?\d{2,}").unwrap());
static RE_MMR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"MMR-?[A-Z]{2,}-?\d+[A-Z]*").unwrap());
static RE_MD_CHINESE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^A-Z])(MD[A-Z-]*\d{4,}(?:-\d)?)").unwrap());
static RE_WESTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([A-Z0-9][A-Z0-9._()-]{1,}?)[-_.]2?0?(\d{2}[-.]\d{2}[-.]\d{2})").unwrap()
});
static RE_XXX_AV: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"XXX-AV-\d{4,}").unwrap());
static RE_MKY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"MKY-[A-Z]+-\d{3,}").unwrap());
static RE_FC2_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"FC2-\d{5,}").unwrap());
static RE_FC2_PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"FC2\d{5,}").unwrap());
static RE_HEYZO_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"HEYZO-\d{3,}").unwrap());
static RE_HEYZO_PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"HEYZO\d{3,}").unwrap());
static RE_HEYDOUGA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"HEYDOUGA-?(\d{2,4})-(\d{1,4})").unwrap());
static RE_H4610: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:H4610|C0930|H0930)-[A-Z]+\d{3,}").unwrap());
static RE_KIN8: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"KIN8(?:TENGOKU)?-?\d{3,}").unwrap());
static RE_S2M: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"S2M[BD]*-\d{3,}").unwrap());
static RE_MCB3D: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"MCB3D[BD]*-\d{2,}").unwrap());
static RE_TMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"T(\d{2})-?(\d{3,})").unwrap());
static RE_TH101: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"TH101-\d{3,}-\d{5,}").unwrap());
static RE_DMM_CONCAT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([A-Z]{2,})00(\d{3})").unwrap());
static RE_AMATEUR_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{2,}[A-Z]{2,}-\d{2,}[A-Z]?").unwrap());
static RE_CATALOG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([A-Z]{2,})-(\d{2,}Z?)").unwrap());
static RE_SIX_DIGIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^0-9])(\d{6}[-_]\d{2,4})(?:[^0-9]|$)").unwrap());
static RE_DIGIT_PREFIX_CATALOG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Z]{1,4}\d{1,4}-\d{2,4}[A-Z]?").unwrap());
static RE_TOKYO_HOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^A-Z])([NK]\d{4})(?:[^0-9A-Z]|$)").unwrap());
static RE_H_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"H_\d{3,}([A-Z]{2,})(\d{2,})").unwrap());
static RE_GENERIC_CONCAT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([A-Z]{2,8})[-_ ]?(\d{2,6}Z?)").unwrap());

static RE_PART_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[-_. ])(?:CD|PART)[-_. ]?([0-9]{1,2})|-(A|B|[1-9])$").unwrap());
static RE_PART_DIR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:CD|PART)(\d{1,2})$").unwrap());
static RE_QUALITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[^a-z0-9])(8K|4320P|4K|2160P|1440P|1080P|720P|576P|480P|HD|SD)(?:23|24|25|29|30|48|50|59|60|100|120|144|240)?(?:[^a-z0-9]|$)",
    )
    .unwrap()
});
static RE_SUB_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-U?C(?:[^A-Z0-9]|$)|[字幕中文]").unwrap());

static RE_BRACKET_TAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\[\(【（][^\[\]\(\)【】（）]*[\]\)】）]$").unwrap());
static RE_TAG_TAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ ._-][A-Za-z][A-Za-z0-9_-]*$").unwrap());
static RE_HEAD_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\[\(【（][^\[\]\(\)【】（）]*[\]\)】）]").unwrap());

#[derive(Debug, Clone)]
pub struct Recognition {
    pub candidates: Vec<String>,
    pub kind: &'static str,
    pub part: Option<i32>,
    pub version_key: String,
    pub version_label: String,
    pub definition: Option<String>,
    pub subtitle_in_name: bool,
    pub reason: Option<&'static str>,
}

struct Prepared {
    escaped: String,
    dated: String,
    catalog: String,
}

fn remove_escape_markers(raw: &str) -> String {
    let mut upper = raw.to_ascii_uppercase();
    for re in RE_ESCAPE_MARKER.iter() {
        upper = re.replace_all(&upper, "-").into_owned();
    }
    upper.replace("--", "-").trim_matches(['-', '_', ' ', '.']).to_owned()
}

fn prepare(stem: &str) -> Prepared {
    let real_name = format!("{}.", stem.trim());
    let escaped = format!("{}.", remove_escape_markers(&real_name));
    let mut dated = escaped
        .replace("-C.", ".")
        .replace("-UC.", ".")
        .replace(".PART", "-CD")
        .replace("-PART", "-CD")
        .replace(" EP.", ".EP")
        .replace("-CD-", "");
    dated = RE_CD_PREPARE.replace_all(&dated, "").into_owned();
    dated = RE_TAIL_CHAR_PREPARE.replace_all(&dated, "").into_owned();
    dated = dated
        .replace(' ', "-")
        .trim_matches(['-', '_', '.', ' '])
        .to_owned();
    let mut catalog = RE_DATE_LONG.replace_all(&dated, "").into_owned();
    catalog = RE_DATE_SHORT.replace_all(&catalog, "").into_owned();
    catalog = catalog
        .replace("FC2-PPV", "FC2-")
        .replace("FC2PPV", "FC2-")
        .replace("--", "-")
        .replace("GACHIPPV", "GACHI");
    Prepared {
        escaped,
        dated,
        catalog,
    }
}

pub fn classify(number: &str) -> &'static str {
    if RE_SIX_DIGIT.is_match(number) {
        return "uncensored";
    }
    let upper = number.to_ascii_uppercase();
    if upper.starts_with("FC2") {
        return "fc2";
    }
    if upper.starts_with("N") && upper[1..].len() == 4 && upper[1..].bytes().all(|b| b.is_ascii_digit()) {
        return "uncensored";
    }
    if UNCENSORED_PREFIXES.iter().any(|p| upper.starts_with(p)) {
        return "uncensored";
    }
    if upper.starts_with("R18-") {
        return "censored";
    }
    if upper.contains("SIRO") || RE_AMATEUR_PREFIX.is_match(&upper) {
        return "amateur";
    }
    if SUREN_LABELS.iter().any(|(label, _)| upper.starts_with(label)) {
        return "amateur";
    }
    if (RE_MD_CHINESE.is_match(&upper) && !upper.contains("MDVR")) || RE_MKY.is_match(&upper) {
        return "chinese";
    }
    if RE_CATALOG.is_match(&upper) || RE_DIGIT_PREFIX_CATALOG.is_match(&upper) {
        return "censored";
    }
    "western"
}

fn normalize_suren_prefix(number: &str) -> String {
    let upper = number.to_ascii_uppercase();
    for (label, digits) in SUREN_LABELS {
        if upper.starts_with(label) {
            return format!("{digits}{upper}");
        }
    }
    upper
}

fn match_single(stem: &str, generic: bool) -> Option<(String, &'static str)> {
    let prep = prepare(stem);
    let c = &prep.catalog;
    let escaped = &prep.escaped;
    let dated = &prep.dated;

    if c.contains("MYWIFE") {
        if let Some(cap) = RE_MYWIFE.captures(c) {
            return Some((format!("Mywife No.{}", &cap[1]), "censored"));
        }
    }
    if let Some(m) = RE_CW3D.find(c) {
        let num = m.as_str().to_owned();
        let kind = classify(&num);
        return Some((num, kind));
    }
    if let Some(m) = RE_MMR.find(c) {
        let num = m.as_str().replace("MMR-", "MMR");
        let kind = classify(&num);
        return Some((num, kind));
    }
    if !escaped.contains("MDVR") {
        if let Some(cap) = RE_MD_CHINESE.captures(escaped) {
            return Some((cap[1].to_owned(), "chinese"));
        }
    }
    if let Some(cap) = RE_WESTERN.captures(dated) {
        let studio = cap[1].trim_matches('-').to_ascii_lowercase().replace(['-', '.'], "");
        let date = cap[2].replace('-', ".");
        if !studio.is_empty() && !NON_CATALOG_PREFIXES.contains(&studio.to_ascii_uppercase().as_str()) {
            let mut chars = studio.chars();
            let cap_studio = match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => studio,
            };
            return Some((format!("{cap_studio}.{date}"), "western"));
        }
    }
    if let Some(m) = RE_XXX_AV.find(c) {
        return Some((m.as_str().to_owned(), "uncensored"));
    }
    if let Some(m) = RE_MKY.find(c) {
        return Some((m.as_str().to_owned(), "chinese"));
    }
    if c.contains("FC2") {
        let fc2 = c.replace("PPV", "").replace('_', "-").replace("--", "-");
        if let Some(m) = RE_FC2_DASH.find(&fc2) {
            return Some((m.as_str().to_owned(), "fc2"));
        }
        if let Some(m) = RE_FC2_PLAIN.find(&fc2) {
            return Some((m.as_str().replacen("FC2", "FC2-", 1), "fc2"));
        }
    }
    if c.contains("HEYZO") {
        let hz = c.replace('_', "-").replace("--", "-");
        if let Some(m) = RE_HEYZO_DASH.find(&hz) {
            return Some((m.as_str().to_owned(), "uncensored"));
        }
        if let Some(m) = RE_HEYZO_PLAIN.find(&hz) {
            return Some((m.as_str().replacen("HEYZO", "HEYZO-", 1), "uncensored"));
        }
    }
    if c.contains("HEYDOUGA") {
        let hd: String = c
            .chars()
            .map(|ch| if matches!(ch, '_' | '.' | ' ') { '-' } else { ch })
            .collect();
        if let Some(cap) = RE_HEYDOUGA.captures(&hd) {
            return Some((format!("HEYDOUGA-{}-{}", &cap[1], &cap[2]), "uncensored"));
        }
    }
    if let Some(m) = RE_H4610.find(c) {
        return Some((m.as_str().to_owned(), "uncensored"));
    }
    if let Some(m) = RE_KIN8.find(c) {
        return Some((
            m.as_str().replace("TENGOKU", "-").replace("--", "-"),
            "western",
        ));
    }
    if let Some(m) = RE_S2M.find(c).or_else(|| RE_MCB3D.find(c)) {
        return Some((m.as_str().to_owned(), "uncensored"));
    }
    if let Some(cap) = RE_TMA.captures(c) {
        let digits = &cap[2];
        let digits = if digits.starts_with("00") && digits.len() >= 5 {
            &digits[2..]
        } else {
            digits
        };
        return Some((format!("T{}-{digits}", &cap[1]), "censored"));
    }
    if let Some(m) = RE_TH101.find(c) {
        return Some((m.as_str().to_ascii_lowercase(), "uncensored"));
    }
    if let Some(cap) = RE_DMM_CONCAT.captures(c) {
        let prefix = &cap[1];
        if !NON_CATALOG_PREFIXES.contains(&prefix) {
            let num = format!("{prefix}-{}", &cap[2]);
            let kind = classify(&num);
            return Some((num, kind));
        }
    }
    if let Some(m) = RE_AMATEUR_PREFIX.find(c) {
        return Some((m.as_str().to_owned(), "amateur"));
    }
    for cap in RE_CATALOG.captures_iter(c) {
        let prefix = &cap[1];
        if NON_CATALOG_PREFIXES.contains(&prefix) {
            continue;
        }
        let num = normalize_suren_prefix(&cap[0]);
        let kind = classify(&num);
        return Some((num, kind));
    }
    if let Some(cap) = RE_SIX_DIGIT.captures(c) {
        return Some((cap[1].to_owned(), "uncensored"));
    }
    if let Some(m) = RE_DIGIT_PREFIX_CATALOG.find(c) {
        let num = m.as_str().to_owned();
        let kind = classify(&num);
        return Some((num, kind));
    }
    if let Some(cap) = RE_TOKYO_HOT.captures(c) {
        return Some((cap[1].to_ascii_lowercase(), "uncensored"));
    }
    if let Some(cap) = RE_H_PREFIX.captures(c) {
        let num = format!("{}-{}", &cap[1], &cap[2]);
        let kind = classify(&num);
        return Some((num, kind));
    }
    if generic {
        for cap in RE_GENERIC_CONCAT.captures_iter(c) {
            let prefix = &cap[1];
            if NON_CATALOG_PREFIXES.contains(&prefix) {
                continue;
            }
            let num = normalize_suren_prefix(&format!("{prefix}-{}", &cap[2]));
            let kind = classify(&num);
            return Some((num, kind));
        }
    }
    None
}

fn collect_numbers(stem: &str, generic: bool) -> Vec<String> {
    let prep = prepare(stem);
    let mut found: Vec<String> = Vec::new();
    let mut push_unique = |num: String| {
        let key = number_key(&num);
        if !found.iter().any(|existing: &String| number_key(existing) == key) {
            found.push(num);
        }
    };

    // 先检查一次完整单匹配；若标准目录格式命中多个不同番号则标为冲突，避免把多个作品合并。
    if let Some((primary, _)) = match_single(stem, generic) {
        push_unique(primary);
    }
    for cap in RE_CATALOG.captures_iter(&prep.catalog) {
        let prefix = &cap[1];
        if NON_CATALOG_PREFIXES.contains(&prefix) {
            continue;
        }
        push_unique(normalize_suren_prefix(&cap[0]));
    }
    for cap in RE_SIX_DIGIT.captures_iter(&prep.catalog) {
        push_unique(cap[1].to_owned());
    }
    found
}

pub fn number_key(input: &str) -> String {
    let trimmed = input.trim().to_ascii_uppercase();
    if let Some(fc2) = RE_FC2_DASH.find(&trimmed.replace("PPV", "").replace('_', "-").replace("--", "-")) {
        return fc2.as_str().to_owned();
    }
    normalize_suren_prefix(&trimmed)
}

pub fn normalize(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    match_single(&upper, true).map(|(num, _)| num)
}

fn parts(stem: &str) -> Vec<i32> {
    RE_PART_FILE
        .captures_iter(stem)
        .filter_map(|c| {
            let marker = c.get(0)?;
            if stem[marker.end()..].starts_with(|ch: char| ch.is_ascii_alphanumeric()) {
                return None;
            }
            match c.get(1).or_else(|| c.get(2))?.as_str() {
                "A" => Some(1),
                "B" => Some(2),
                n => n.parse().ok(),
            }
        })
        .collect()
}

pub fn identify(root: &str, dir: &str, stem_name: &str) -> Recognition {
    let stem = stem_name.to_ascii_uppercase();
    let parents: Vec<String> = dir
        .strip_prefix(root)
        .unwrap_or_default()
        .split('/')
        .rev()
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();

    let mut candidates = collect_numbers(&stem, true);
    if candidates.is_empty() {
        for parent in &parents {
            let found = collect_numbers(parent, false);
            if !found.is_empty() {
                for n in found {
                    if !candidates.iter().any(|x| number_key(x) == number_key(&n)) {
                        candidates.push(n);
                    }
                }
                break;
            }
        }
    }

    let mut markers = parts(&stem);
    let mut group = dir;
    if let Some(parent) = parents.first().filter(|p| RE_PART_DIR.is_match(p.trim())) {
        if let Some(cap) = RE_PART_DIR.captures(parent.trim()) {
            if let Ok(n) = cap[1].parse::<i32>() {
                markers.push(n);
            }
        }
        group = dir.rsplit_once('/').map_or(dir, |(g, _)| g);
    }
    let part = markers.first().copied();
    let reason = if candidates.is_empty() {
        Some("未识别到番号")
    } else if candidates.len() > 1 {
        Some("检测到多个不同番号")
    } else if markers.iter().any(|&p| p <= 0 || Some(p) != part) {
        Some("分段标记冲突或无效")
    } else {
        None
    };

    let kind = if parents.iter().any(|p| p.starts_with("欧美")) || stem.starts_with("欧美") {
        "western"
    } else if parents
        .iter()
        .any(|p| p == "GETCHU" || p.starts_with("里番") || p.starts_with("裏番"))
        || stem.eq_ignore_ascii_case("GETCHU")
        || stem.starts_with("里番")
        || stem.starts_with("裏番")
    {
        "hentai"
    } else {
        candidates.first().map_or("unknown", |s| classify(s))
    };

    let definition = RE_QUALITY.captures(&stem).map(|c| match &c[1] {
        "2160P" => "4K".to_owned(),
        "4320P" => "8K".to_owned(),
        "1440P" => "1440p".to_owned(),
        "1080P" => "1080p".to_owned(),
        "720P" | "HD" => "720p".to_owned(),
        "480P" | "576P" | "SD" => "480p".to_owned(),
        other => other.to_owned(),
    });
    let subtitle_in_name = RE_SUB_NAME.is_match(&stem);
    let base = RE_PART_FILE.replace_all(&stem, "");
    let clean_base = base.trim_matches(['-', '_', ' ', '.']);
    let version_key = format!(
        "auto:{group}/{}:{}",
        clean_base,
        if part.is_some() { "parts" } else { "full" }
    );
    let mut label_parts = Vec::new();
    if let Some(def) = &definition {
        label_parts.push(def.clone());
    }
    if subtitle_in_name {
        label_parts.push("中字".to_owned());
    }
    if part.is_some() {
        label_parts.push("分段".to_owned());
    }
    let version_label = if label_parts.is_empty() {
        "默认".to_owned()
    } else {
        label_parts.join(" · ")
    };

    Recognition {
        candidates,
        kind,
        part,
        version_key,
        version_label,
        definition,
        subtitle_in_name,
        reason,
    }
}

pub fn subtitle_stem(name: &str) -> String {
    let mut s = name.to_owned();
    if let Some(m) = RE_HEAD_TAG.find(&s) {
        s = s[m.end()..].trim().to_owned();
    }
    if let Some(m) = RE_BRACKET_TAIL.find(&s).or_else(|| RE_TAG_TAIL.find(&s)) {
        s = s[..m.start()].trim().to_owned();
    }
    s.to_lowercase()
}

#[derive(Default)]
pub struct SubtitleIndex {
    stems: HashMap<String, Vec<i64>>,
    numbered: HashMap<(String, Option<i32>), Vec<i64>>,
}

impl SubtitleIndex {
    pub fn add(&mut self, id: i64, stem: &str, info: &Recognition) {
        let lower = stem.to_lowercase();
        self.stems.entry(lower.clone()).or_default().push(id);
        let stripped = subtitle_stem(&lower);
        if !stripped.is_empty() && stripped != lower {
            self.stems.entry(stripped).or_default().push(id);
        }
        if info.reason.is_none() {
            if let Some(num) = info.candidates.first() {
                self.numbered
                    .entry((number_key(num), info.part))
                    .or_default()
                    .push(id);
            }
        }
    }

    pub fn find(&self, root: &str, dir: &str, stem: &str, base: &str) -> Option<i64> {
        let found = if let Some(ids) = self
            .stems
            .get(stem)
            .or_else(|| self.stems.get(base))
            .or_else(|| {
                let s = subtitle_stem(stem);
                (!s.is_empty()).then(|| self.stems.get(&s)).flatten()
            }) {
            ids
        } else {
            let info = identify(root, dir, base);
            if info.reason.is_some() {
                return None;
            }
            let num = info.candidates.first()?;
            self.numbered
                .get(&(number_key(num), info.part))
                .or_else(|| {
                    // 无分段的字幕仅当视频是单部无分段时匹配，不盲配给 CD1/CD2
                    if info.part.is_none() {
                        self.numbered.get(&(number_key(num), None))
                    } else {
                        None
                    }
                })?
        };
        if let [id] = found.as_slice() {
            Some(*id)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{classify, identify, normalize, SubtitleIndex};

    #[test]
    fn normalizes_special_and_standard_numbers() {
        assert_eq!(normalize("SONE-123").as_deref(), Some("SONE-123"));
        assert_eq!(normalize("ssis00497").as_deref(), Some("SSIS-497"));
        assert_eq!(normalize("SSIS-001").as_deref(), Some("SSIS-001"));
        assert_eq!(normalize("T2800123").as_deref(), Some("T28-123"));
        assert_eq!(normalize("ARA-423").as_deref(), Some("261ARA-423"));
        assert_eq!(normalize("FC2-PPV-1234567").as_deref(), Some("FC2-1234567"));
        assert_eq!(normalize("random_movie_clip").as_deref(), None);
    }

    #[test]
    fn identifies_files_parts_quality_and_conflicts() {
        let cd1 = identify("/115/Private", "/115/Private/A", "ABC-123-CD1");
        let cd2 = identify("/115/Private", "/115/Private/A", "ABC-123-CD2");
        assert_eq!(cd1.candidates, vec!["ABC-123"]);
        assert_eq!(cd1.part, Some(1));
        assert_eq!(cd2.part, Some(2));
        assert_eq!(cd1.version_key, cd2.version_key);
        assert!(cd1.reason.is_none());

        let k4 = identify("/115/Private", "/115/Private/B", "ABC-123-4K-C");
        assert_eq!(k4.candidates, vec!["ABC-123"]);
        assert_eq!(k4.definition.as_deref(), Some("4K"));
        assert!(k4.subtitle_in_name);
        assert_ne!(k4.version_key, cd1.version_key);

        let unknown = identify("/115/Private", "/115/Private", "家庭录像_01");
        assert!(unknown.candidates.is_empty());
        assert_eq!(unknown.kind, "unknown");
        assert_eq!(unknown.reason, Some("未识别到番号"));

        let multi = identify("/115/Private", "/115/Private", "ABC-123_XYZ-456");
        assert_eq!(multi.candidates.len(), 2);
        assert_eq!(multi.reason, Some("检测到多个不同番号"));

        let clean_1080 = identify("/115/Private", "/115/Private", "120115_318-mura-1080p");
        assert_eq!(clean_1080.candidates, vec!["120115_318"]);
        assert_eq!(clean_1080.kind, "uncensored");
        assert_eq!(clean_1080.definition.as_deref(), Some("1080p"));
        assert_eq!(classify("FC2-123456"), "fc2");
    }

    #[test]
    fn matches_subtitles_by_stem_or_unambiguous_number_and_part() {
        let mut idx = SubtitleIndex::default();
        let cd1 = identify("/r", "/r/dir", "ABC-123-CD1");
        let cd2 = identify("/r", "/r/dir", "ABC-123-CD2");
        idx.add(1, "ABC-123-CD1", &cd1);
        idx.add(2, "ABC-123-CD2", &cd2);

        assert_eq!(idx.find("/r", "/r/dir", "abc-123-cd2.chs", "abc-123-cd2"), Some(2));
        assert_eq!(idx.find("/r", "/r/dir", "abc-123.chs", "abc-123"), None);
    }
}

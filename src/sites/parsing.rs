//! 站点 HTML/文本/番号比对与日期规范化公共工具，移植自 Amane crawlers/parsing.py、utils/dates.py、utils/text.py。

use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use std::sync::LazyLock;

static RE_FC2_FOLD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^fc2(?:_?ppv)?_?(\d+)$").unwrap());
static RE_WESTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+?)[._-](\d{4}|\d{2})[._-](\d{2})[._-](\d{2})$").unwrap()
});
static RE_DATE_YMD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})(?:[Tt\s].*)?$").unwrap());
static RE_DATE_SEP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})$").unwrap());
static RE_DATE_JP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d{4})\s*年\s*(\d{1,2})\s*月\s*(\d{1,2})\s*日").unwrap());
static RE_LINE_BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>").unwrap());
static RE_BLOCK_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</(?:p|div|li|h[1-6]|tr|td|section|article)\s*>").unwrap());
static RE_HTML_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?[a-zA-Z][a-zA-Z0-9-]*(?:\s[^<>]*?)?/?>").unwrap());
static RE_BLANK_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());

const SUREN_LABELS: &[(&str, &str)] = &[
    ("LUXU-", "259"),
    ("ARA-", "261"),
    ("MIUM-", "300"),
    ("NTK-", "300"),
    ("MAAN-", "300"),
];

pub fn clean_string(text: &str) -> String {
    text.trim()
        .replace(['\n', '\r'], "")
        .replace("&nbsp;", " ")
        .trim()
        .to_owned()
}

pub fn normalize_long_text(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let unescaped = raw
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let br = RE_LINE_BREAK.replace_all(&unescaped, "\n");
    let blk = RE_BLOCK_END.replace_all(&br, "\n\n");
    let stripped = RE_HTML_TAG.replace_all(&blk, "");
    let normalized = stripped
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace(['\u{00a0}', '\u{3000}'], " ");
    let lines: Vec<_> = normalized.lines().map(str::trim).collect();
    let joined = lines.join("\n");
    let collapsed = RE_BLANK_RUN.replace_all(&joined, "\n\n").trim().to_owned();
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

pub fn normalize_calendar_date(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim().trim_start_matches('+').trim();
    if raw.is_empty() {
        return None;
    }
    let caps = RE_DATE_YMD
        .captures(raw)
        .or_else(|| RE_DATE_SEP.captures(raw))
        .or_else(|| RE_DATE_JP.captures(raw))?;
    let year: i32 = caps[1].parse().ok()?;
    let month: u32 = caps[2].parse().ok()?;
    let day: u32 = caps[3].parse().ok()?;
    chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

pub fn fold_number(number: &str) -> String {
    number
        .to_ascii_lowercase()
        .replace(['-', ' '], "")
}

pub fn fc2_article_id(number: &str) -> Option<String> {
    let folded = fold_number(number);
    RE_FC2_FOLD
        .captures(&folded)
        .map(|c| c[1].to_owned())
}

fn leading_digit_prefix_len(text: &str) -> usize {
    let digits = text.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && text.as_bytes().get(digits).is_some_and(|b| b.is_ascii_alphabetic()) {
        digits
    } else {
        0
    }
}

fn split_leading_digits(number: &str) -> (&str, String) {
    let folded = fold_number(number);
    let len = leading_digit_prefix_len(&folded);
    if len > 0 {
        (&number[..len.min(number.len())], folded[len..].to_owned())
    } else {
        ("", folded)
    }
}

fn number_structure(number: &str) -> Vec<String> {
    let mut segments: Vec<String> = number.split('-').map(fold_number).collect();
    if let Some(first) = segments.first_mut() {
        let (_, rest) = split_leading_digits(first);
        *first = rest;
    }
    segments
}

fn same_dash_layout(left: &str, right: &str) -> bool {
    if !left.contains('-') || !right.contains('-') {
        return true;
    }
    number_structure(left) == number_structure(right)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberMatch {
    None,
    WithoutLeadingDigits,
    Exact,
}

fn parse_western(number: &str) -> Option<(String, String)> {
    let c = RE_WESTERN.captures(number.trim())?;
    let studio: String = c[1]
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    let y = &c[2];
    let full_y = if y.len() == 4 {
        y.to_owned()
    } else {
        format!("20{y}")
    };
    let date = normalize_calendar_date(Some(&format!("{full_y}-{}-{}", &c[3], &c[4])))?;
    Some((studio, date))
}

pub fn parse_western_number_alternate(number: &str) -> Option<String> {
    let raw = number.trim();
    let c = RE_WESTERN.captures(raw)?;
    let _ = parse_western(raw)?;
    let y = &c[2];
    let alt_y = if y.len() == 4 {
        y[2..].to_owned()
    } else {
        format!("20{y}")
    };
    let mut out = raw.to_owned();
    let m = c.get(2)?;
    out.replace_range(m.range(), &alt_y);
    Some(out)
}

pub fn number_match(found: &str, query: &str) -> NumberMatch {
    let found = found.trim();
    let query = query.trim();
    if found.is_empty() || query.is_empty() {
        return NumberMatch::None;
    }
    let same_layout = same_dash_layout(found, query);
    if same_layout && fold_number(found) == fold_number(query) {
        return NumberMatch::Exact;
    }
    if let (Some(a), Some(b)) = (fc2_article_id(found), fc2_article_id(query)) {
        if a == b {
            return NumberMatch::Exact;
        }
    }
    if let (Some(a), Some(b)) = (parse_western(found), parse_western(query)) {
        if a == b {
            return NumberMatch::Exact;
        }
    }
    let (fd, frest) = split_leading_digits(found);
    let (qd, qrest) = split_leading_digits(query);
    if same_layout && frest == qrest && (fd.is_empty() || qd.is_empty()) {
        return NumberMatch::WithoutLeadingDigits;
    }
    NumberMatch::None
}

pub fn is_same_number(left: &str, right: &str) -> bool {
    number_match(left, right) == NumberMatch::Exact
}

pub fn is_compatible_number(found: &str, query: &str) -> bool {
    matches!(
        number_match(found, query),
        NumberMatch::Exact | NumberMatch::WithoutLeadingDigits
    )
}

pub fn select_number_index(found: &[String], query: &str) -> Option<usize> {
    let mut exact = None;
    let mut loose = Vec::new();
    for (idx, item) in found.iter().enumerate() {
        match number_match(item, query) {
            NumberMatch::Exact => {
                if exact.is_none() {
                    exact = Some(idx);
                }
            }
            NumberMatch::WithoutLeadingDigits => loose.push(idx),
            NumberMatch::None => {}
        }
    }
    if exact.is_some() {
        return exact;
    }
    if loose.len() == 1 {
        Some(loose[0])
    } else {
        None
    }
}

pub fn number_variants(number: &str) -> Vec<String> {
    let mut variants = vec![number.to_owned()];
    if let Some(id) = fc2_article_id(number) {
        variants.push(format!("FC2-PPV-{id}"));
        variants.push(format!("FC2-{id}"));
    } else {
        let lead = leading_digit_prefix_len(number);
        if lead > 0 {
            variants.push(number[lead..].to_owned());
        } else {
            let upper = number.to_ascii_uppercase();
            for (label, digits) in SUREN_LABELS {
                if upper.starts_with(label) {
                    variants.push(format!("{digits}{upper}"));
                    break;
                }
            }
        }
    }
    let mut deduped = Vec::new();
    for v in variants {
        if !deduped.contains(&v) {
            deduped.push(v);
        }
    }
    deduped
}

pub fn leading_token(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or("")
}

pub fn select_text(doc: &Html, css: &str) -> Option<String> {
    let sel = Selector::parse(css).ok()?;
    let el = doc.select(&sel).next()?;
    let txt = clean_string(&el.text().collect::<Vec<_>>().join(" "));
    if txt.is_empty() {
        None
    } else {
        Some(txt)
    }
}

pub fn select_attr(doc: &Html, css: &str, attr: &str) -> Option<String> {
    let sel = Selector::parse(css).ok()?;
    let el = doc.select(&sel).next()?;
    el.value()
        .attr(attr)
        .map(clean_string)
        .filter(|s| !s.is_empty())
}

pub fn select_all_texts(doc: &Html, css: &str) -> Vec<String> {
    let Ok(sel) = Selector::parse(css) else {
        return vec![];
    };
    doc.select(&sel)
        .filter_map(|el| {
            let s = clean_string(&el.text().collect::<Vec<_>>().join(" "));
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        })
        .collect()
}

pub fn select_all_attrs(doc: &Html, css: &str, attr: &str) -> Vec<String> {
    let Ok(sel) = Selector::parse(css) else {
        return vec![];
    };
    doc.select(&sel)
        .filter_map(|el| {
            el.value()
                .attr(attr)
                .map(clean_string)
                .filter(|s| !s.is_empty())
        })
        .collect()
}

pub fn el_text(el: ElementRef<'_>) -> String {
    clean_string(&el.text().collect::<Vec<_>>().join(" "))
}

pub fn parse_first_int(text: &str) -> Option<i32> {
    let digits: String = text
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

pub fn parse_first_float(text: &str) -> Option<f64> {
    static RE_FLOAT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)").unwrap());
    RE_FLOAT
        .captures(text)
        .and_then(|c| c[1].parse::<f64>().ok())
}

#[cfg(test)]
mod tests {
    use super::{is_same_number, normalize_calendar_date, number_match, select_number_index, NumberMatch};

    #[test]
    fn matches_numbers_strictly_without_false_positives() {
        assert_eq!(number_match("ABC-123", "abc-123"), NumberMatch::Exact);
        assert_eq!(
            number_match("ARA-423", "261ARA-423"),
            NumberMatch::WithoutLeadingDigits
        );
        assert_eq!(number_match("ABF-35", "ABF-375"), NumberMatch::None);
        assert_eq!(number_match("071225-001", "0712250-01"), NumberMatch::None);
        assert_eq!(number_match("FC2-PPV-123456", "FC2-123456"), NumberMatch::Exact);
        assert!(is_same_number("SSIS-001", "ssis001"));
        assert_eq!(
            select_number_index(&["ABC-124".into(), "ABC-123".into()], "ABC-123"),
            Some(1)
        );
        assert_eq!(select_number_index(&["ABC-124".into()], "ABC-123"), None);
    }

    #[test]
    fn normalizes_dates_safely() {
        assert_eq!(
            normalize_calendar_date(Some("2025年3月5日")).as_deref(),
            Some("2025-03-05")
        );
        assert_eq!(
            normalize_calendar_date(Some("2025-03-05T12:00:00Z")).as_deref(),
            Some("2025-03-05")
        );
        assert_eq!(normalize_calendar_date(Some("2025-02-30")), None);
    }
}

//! AirAV 适配器（中文偏好下仅缺中文标题或简介时按需补查），移植自 Amane crawlers/sites/airav.py。

use crate::net::NetClient;
use crate::sites::{
    parsing::{
        el_text, fc2_article_id, is_compatible_number, leading_token, normalize_calendar_date,
        normalize_long_text, select_all_texts, select_attr, select_text,
    },
    SiteActor, SiteMetadata, SiteOutcome,
};
use scraper::{Html, Selector};
use url::Url;

const SOURCE_LABELS: &[&str] = &["caribbeancom", "1pondo", "10musume", "pacopacomama"];

fn strip_source_label(number: &str) -> String {
    let folded = number.to_ascii_lowercase();
    for label in SOURCE_LABELS {
        if !folded.starts_with(label) {
            continue;
        }
        let rest = &number[label.len()..];
        let trimmed = if rest.starts_with('_') || rest.starts_with('-') {
            &rest[1..]
        } else if rest.starts_with(|c: char| c.is_ascii_digit()) {
            rest
        } else {
            continue;
        };
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    number.to_owned()
}

pub fn parse_search(html_text: &str, base_url: &str, query_number: &str) -> Option<String> {
    let doc = Html::parse_document(html_text);
    let item_sel = Selector::parse("div.oneVideo").ok()?;
    let a_sel = Selector::parse("a").ok()?;
    let h5_sel = Selector::parse("h5").ok()?;

    for item in doc.select(&item_sel) {
        let Some(href) = item.select(&a_sel).next().and_then(|a| a.value().attr("href")) else {
            continue;
        };
        let heading = item.select(&h5_sel).next().map(el_text).unwrap_or_default();
        let token = strip_source_label(leading_token(&heading));
        if is_compatible_number(&token, query_number) {
            return Url::parse(base_url).ok()?.join(href).ok().map(|u| u.to_string());
        }
    }
    None
}

pub fn parse_detail(html_text: &str, base_url: &str, url: &str) -> Option<SiteMetadata> {
    let doc = Html::parse_document(html_text);
    let mut number = None;
    if let Ok(li_sel) = Selector::parse("li") {
        let span_sel = Selector::parse("span").unwrap();
        for li in doc.select(&li_sel) {
            if el_text(li).contains("番") {
                if let Some(s) = li.select(&span_sel).next().map(el_text) {
                    let stripped = strip_source_label(&s);
                    if !stripped.is_empty() {
                        number = Some(stripped);
                        break;
                    }
                }
            }
        }
    }
    let number = number?;
    let heading = select_text(&doc, "div.video-title h1")?;
    let token = leading_token(&heading);
    let title = if is_compatible_number(&strip_source_label(token), &number) {
        heading[token.len()..].trim().to_owned()
    } else {
        heading
    };

    let cover = select_attr(&doc, "meta[property='og:image']", "content").and_then(|c| {
        if c.starts_with("http") {
            Some(c)
        } else {
            Url::parse(base_url).ok()?.join(&c).ok().map(|u| u.to_string())
        }
    });
    let actors = select_all_texts(&doc, "a[href*='actor?id=']")
        .into_iter()
        .map(|name| SiteActor {
            name,
            gender: "female".into(),
        })
        .collect();
    let studio = select_text(&doc, "a[href*='tag?fid=']");
    let release = doc
        .select(&Selector::parse("div.video-item i.fa-clock").unwrap())
        .next()
        .and_then(|i| i.parent().and_then(scraper::ElementRef::wrap))
        .map(el_text)
        .and_then(|s| normalize_calendar_date(Some(&s)));
    let tags = select_all_texts(&doc, "a[href*='tag?tid=']");
    let plot = normalize_long_text(select_text(&doc, "div.video-info p").as_deref());

    Some(SiteMetadata {
        site: "airav".into(),
        language: "zh-TW".into(),
        number,
        title: (!title.is_empty()).then_some(title),
        actors,
        directors: vec![],
        studio,
        publisher: None,
        series: None,
        tags,
        release,
        runtime_min: None,
        plot,
        poster_urls: vec![],
        thumb_urls: cover.into_iter().collect(),
        extrafanart: vec![],
        score: None,
        score_max: None,
        source_url: Some(url.to_owned()),
        external_id: Some(url.to_owned()),
    })
}

pub async fn fetch(client: &NetClient, number: &str) -> SiteOutcome {
    let base = client
        .config
        .site("airav")
        .base_url
        .unwrap_or_else(|| "https://airav.io".into());
    let mut terms = vec![number.to_owned()];
    if let Some(id) = fc2_article_id(number) {
        let ppv = format!("FC2-PPV-{id}");
        if !terms.contains(&ppv) {
            terms.insert(0, ppv);
        }
    }

    let mut detail_url = None;
    for term in terms {
        let encoded: String = url::form_urlencoded::byte_serialize(term.as_bytes()).collect();
        let search_url = format!("{base}/search_result?kw={encoded}");
        let (status, _, body) = match client.get_text(&search_url, "airav", &[], None).await {
            Ok(r) => r,
            Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
        };
        if status >= 400 {
            return SiteOutcome::NetworkError {
                detail: format!("AirAV HTTP {status}"),
            };
        }
        if let Some(found) = parse_search(&body, &base, number) {
            detail_url = Some(found);
            break;
        }
    }
    let Some(url) = detail_url else {
        return SiteOutcome::NoMatch;
    };
    let (status, final_url, body) = match client.get_text(&url, "airav", &[], None).await {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("AirAV detail HTTP {status}"),
        };
    }
    let Some(meta) = parse_detail(&body, &base, &final_url) else {
        return SiteOutcome::NoMatch;
    };
    if !is_compatible_number(&meta.number, number) {
        return SiteOutcome::NoMatch;
    }
    SiteOutcome::Found { metadata: meta }
}

#[cfg(test)]
mod tests {
    use super::{parse_detail, parse_search};

    #[test]
    fn matches_airav_heading_number_and_strips_prefix() {
        let search = r#"<div class="oneVideo"><a href="/video?id=1"><h5>ABC-123 中文标题</h5></a></div>"#;
        assert_eq!(
            parse_search(search, "https://airav.io", "ABC-123").as_deref(),
            Some("https://airav.io/video?id=1")
        );
        let detail = r#"
        <li>番號: <span>ABC-123</span></li>
        <div class="video-title"><h1>ABC-123 中文标题</h1></div>
        <div class="video-info"><p>中文简介</p></div>"#;
        let meta = parse_detail(detail, "https://airav.io", "https://airav.io/video?id=1").unwrap();
        assert_eq!(meta.title.as_deref(), Some("中文标题"));
        assert_eq!(meta.plot.as_deref(), Some("中文简介"));
    }
}

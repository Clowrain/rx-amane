//! JavDB 适配器，移植自 Amane crawlers/sites/javdb.py。

use crate::net::NetClient;
use crate::sites::{
    parsing::{
        clean_string, el_text, is_compatible_number, normalize_calendar_date, parse_first_float,
        parse_first_int, parse_western_number_alternate, select_all_attrs, select_attr,
        select_number_index, select_text,
    },
    SiteActor, SiteMetadata, SiteOutcome,
};
use scraper::{Html, Selector};
use url::Url;

pub fn is_login_page(html_text: &str) -> bool {
    let doc = Html::parse_document(html_text);
    let Ok(form_sel) = Selector::parse("form.auth-view") else {
        return false;
    };
    let Ok(pw_sel) = Selector::parse("input[type='password']") else {
        return false;
    };
    for form in doc.select(&form_sel) {
        if form.select(&pw_sel).next().is_none() {
            continue;
        }
        let in_modal = form
            .ancestors()
            .filter_map(scraper::ElementRef::wrap)
            .any(|el| {
                el.value()
                    .attr("class")
                    .is_some_and(|c| c.split_whitespace().any(|w| w == "modal"))
            });
        if !in_modal {
            return true;
        }
    }
    false
}

pub fn parse_search(html_text: &str, base_url: &str, query_number: &str) -> Option<String> {
    let doc = Html::parse_document(html_text);
    let box_sel = Selector::parse("a.box").ok()?;
    let title_sel = Selector::parse("div.video-title strong").ok()?;
    let mut candidates = Vec::new();
    let mut numbers = Vec::new();
    for item in doc.select(&box_sel) {
        let Some(href) = item.value().attr("href") else {
            continue;
        };
        let Some(title_el) = item.select(&title_sel).next() else {
            continue;
        };
        let found = el_text(title_el);
        if found.is_empty() {
            continue;
        }
        candidates.push(href.to_owned());
        numbers.push(found);
    }
    let idx = select_number_index(&numbers, query_number)?;
    Url::parse(base_url).ok()?.join(&candidates[idx]).ok().map(|u| u.to_string())
}

pub fn parse_detail(html_text: &str, url: &str) -> Option<SiteMetadata> {
    let doc = Html::parse_document(html_text);
    let number = select_attr(
        &doc,
        "a.copy-to-clipboard[data-clipboard-text]",
        "data-clipboard-text",
    )?;
    let title = select_text(&doc, "h2.title.is-4 strong.current-title");

    let mut studio = None;
    let mut publisher = None;
    let mut runtime_min = None;
    let mut release = None;
    let mut series = None;
    let mut directors = Vec::new();
    let mut tags = Vec::new();
    let mut actors = Vec::new();
    let mut score = None;

    if let Ok(panel_sel) = Selector::parse("div.panel-block") {
        let strong_sel = Selector::parse("strong").unwrap();
        let val_sel = Selector::parse("span.value").unwrap();
        let a_sel = Selector::parse("a").unwrap();
        for block in doc.select(&panel_sel) {
            let label = block
                .select(&strong_sel)
                .next()
                .map(el_text)
                .unwrap_or_default();
            let Some(val) = block.select(&val_sel).next() else {
                continue;
            };
            let links: Vec<String> = val
                .select(&a_sel)
                .map(el_text)
                .filter(|s| !s.is_empty())
                .collect();
            let raw_text = el_text(val);

            if label.contains("片商") {
                studio = links.into_iter().next();
            } else if label.contains("發行") {
                publisher = links.into_iter().next();
            } else if label.contains("時長") {
                runtime_min = parse_first_int(&raw_text);
            } else if label.contains("日期") {
                release = normalize_calendar_date(Some(&raw_text));
            } else if label.contains("系列") {
                series = links.into_iter().next();
            } else if label.contains("導演") {
                directors = links;
            } else if label.contains("類別") {
                tags = links;
            } else if label.contains("演員") {
                for a in val.select(&a_sel) {
                    let name = el_text(a);
                    if name.is_empty() {
                        continue;
                    }
                    let is_female = a
                        .value()
                        .attr("class")
                        .is_some_and(|c| c.split_whitespace().any(|w| w == "actor-female"));
                    actors.push(SiteActor {
                        name,
                        gender: if is_female { "female" } else { "male" }.into(),
                    });
                }
            } else if label.contains("評分") {
                score = parse_first_float(&raw_text);
            }
        }
    }

    let thumb = select_attr(&doc, "img.video-cover", "src");
    let extrafanart = select_all_attrs(&doc, "div.tile-images.preview-images a.tile-item", "href");

    Some(SiteMetadata {
        site: "javdb".into(),
        language: "zh-TW".into(),
        number,
        title: title.map(|s| clean_string(&s)),
        actors,
        directors,
        studio,
        publisher,
        series,
        tags,
        release,
        runtime_min,
        plot: None,
        poster_urls: vec![],
        thumb_urls: thumb.into_iter().collect(),
        extrafanart,
        score,
        score_max: Some(5.0),
        source_url: Some(url.to_owned()),
        external_id: Some(url.to_owned()),
    })
}

pub async fn fetch(client: &NetClient, number: &str) -> SiteOutcome {
    let base = client
        .config
        .site("javdb")
        .base_url
        .unwrap_or_else(|| "https://javdb.com".into());
    let mut terms = vec![number.to_owned()];
    if let Some(alt) = parse_western_number_alternate(number) {
        if alt != number {
            terms.push(alt);
        }
    }

    let mut detail_url = None;
    for term in terms {
        let encoded: String = url::form_urlencoded::byte_serialize(term.as_bytes()).collect();
        let search_url = format!("{base}/search?q={encoded}&locale=zh");
        let (status, _final, body) = match client.get_text(&search_url, "javdb", &[], None).await {
            Ok(r) => r,
            Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
        };
        if is_login_page(&body) {
            return SiteOutcome::LoginRequired {
                detail: "javdb.cookie".into(),
            };
        }
        if status >= 400 {
            return SiteOutcome::NetworkError {
                detail: format!("JavDB HTTP {status}"),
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
    let (status, final_url, body) = match client.get_text(&url, "javdb", &[], None).await {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if is_login_page(&body) {
        return SiteOutcome::LoginRequired {
            detail: "javdb.cookie".into(),
        };
    }
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("JavDB detail HTTP {status}"),
        };
    }
    let Some(meta) = parse_detail(&body, &final_url) else {
        return SiteOutcome::ParseError {
            detail: "JavDB 详情解析失败".into(),
        };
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
    fn verifies_p0_javdb_search_and_detail_mismatch_samples() {
        let search_html = r#"<a class="box" href="/v/one"><div class="video-title"><strong>ABC-123</strong></div></a>"#;
        assert_eq!(
            parse_search(search_html, "https://javdb.com", "ABC-123").as_deref(),
            Some("https://javdb.com/v/one")
        );

        let detail_html = r#"<a class="button is-white copy-to-clipboard" data-clipboard-text="ABC-124"></a>"#;
        let parsed = parse_detail(detail_html, "https://javdb.com/v/one").unwrap();
        assert_eq!(parsed.number, "ABC-124");
    }
}

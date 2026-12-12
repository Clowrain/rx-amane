//! Jav321 适配器（缺原题/简介/竖版图时按需补查），移植自 Amane crawlers/sites/jav321.py。

use crate::net::NetClient;
use crate::sites::{
    parsing::{
        clean_string, el_text, is_compatible_number, normalize_calendar_date, normalize_long_text,
        parse_first_int, select_all_attrs, select_attr, select_text,
    },
    SiteActor, SiteMetadata, SiteOutcome,
};
use scraper::{ElementRef, Html, Node, Selector};
use url::Url;

fn clean_image_url(raw: &str) -> String {
    let Some((scheme, rest)) = raw.split_once("://") else {
        return raw.to_owned();
    };
    let Some((host, path)) = rest.split_once('/') else {
        return raw.to_owned();
    };
    format!("{scheme}://{host}/{}", path.trim_start_matches('/'))
}

fn extract_info_fields(doc: &Html) -> (Option<String>, Vec<String>, Vec<String>, Option<String>, Option<i32>, Vec<String>, Vec<String>) {
    let mut number = None;
    let mut studio = Vec::new();
    let mut series = Vec::new();
    let mut release = None;
    let mut runtime_min = None;
    let mut actors = Vec::new();
    let mut tags = Vec::new();

    let Ok(panel_sel) = Selector::parse("div.panel-body") else {
        return (number, studio, series, release, runtime_min, actors, tags);
    };
    for panel in doc.select(&panel_sel) {
        let mut current_label = String::new();
        for node in panel.descendants() {
            if let Some(el) = ElementRef::wrap(node) {
                let tag = el.value().name();
                if tag == "b" {
                    current_label = el_text(el);
                } else if tag == "a" && !current_label.is_empty() {
                    let val = el_text(el);
                    if val.is_empty() {
                        continue;
                    }
                    if current_label.contains("メーカー") {
                        studio.push(val);
                    } else if current_label.contains("シリーズ") {
                        series.push(val);
                    } else if current_label.contains("出演者") {
                        actors.push(val);
                    } else if current_label.contains("ジャンル") {
                        tags.push(val);
                    }
                }
            } else if let Node::Text(txt) = node.value() {
                if current_label.is_empty() {
                    continue;
                }
                if node
                    .parent()
                    .and_then(ElementRef::wrap)
                    .is_some_and(|p| matches!(p.value().name(), "b" | "a"))
                {
                    continue;
                }
                let cleaned = clean_string(txt).trim_start_matches([':', '：', ' ']).trim().to_owned();
                if cleaned.is_empty() {
                    continue;
                }
                if current_label.contains("品番") && number.is_none() {
                    number = Some(cleaned);
                } else if current_label.contains("配信開始日") && release.is_none() {
                    release = normalize_calendar_date(Some(&cleaned));
                } else if current_label.contains("収録時間") && runtime_min.is_none() {
                    runtime_min = parse_first_int(&cleaned);
                }
            }
        }
    }

    (number, studio, series, release, runtime_min, actors, tags)
}

pub fn parse_detail(html_text: &str, url: &str) -> Option<SiteMetadata> {
    let doc = Html::parse_document(html_text);
    let title = select_text(&doc, "div.panel-heading h3")?;
    let (number, studio, series, release, runtime_min, actors, tags) = extract_info_fields(&doc);
    let number = number?;

    let panel_image = select_attr(&doc, "div.panel-body img", "src").map(|u| clean_image_url(&u));
    let samples: Vec<String> = select_all_attrs(&doc, "a[href^='/snapshot/'] img", "src")
        .into_iter()
        .map(|u| clean_image_url(&u))
        .collect();
    let cover = samples.first().cloned().or_else(|| panel_image.clone());
    let extrafanart = if samples.len() > 1 {
        samples[1..].to_vec()
    } else {
        vec![]
    };
    let plot = normalize_long_text(select_text(&doc, "div.panel-body div.row div.col-md-12").as_deref());

    Some(SiteMetadata {
        site: "jav321".into(),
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
        directors: vec![],
        studio: studio.into_iter().next(),
        publisher: None,
        series: series.into_iter().next(),
        tags,
        release,
        runtime_min,
        plot,
        poster_urls: panel_image.into_iter().collect(),
        thumb_urls: cover.into_iter().collect(),
        extrafanart,
        score: None,
        score_max: None,
        source_url: Some(url.to_owned()),
        external_id: Some(url.to_owned()),
    })
}

pub async fn fetch(client: &NetClient, number: &str) -> SiteOutcome {
    let base = client
        .config
        .site("jav321")
        .base_url
        .unwrap_or_else(|| "https://www.jav321.com".into());
    let search_url = format!("{base}/search");
    let referer = format!("{base}/");
    let (status, final_url, body) = match client
        .post_form_text(
            &search_url,
            "jav321",
            &[("Referer", &referer)],
            &[("sn".into(), number.to_owned())],
        )
        .await
    {
        Ok(r) => r,
        Err(e) => return SiteOutcome::NetworkError { detail: e.to_string() },
    };
    if status >= 400 {
        return SiteOutcome::NetworkError {
            detail: format!("Jav321 HTTP {status}"),
        };
    }

    let detail_href = {
        let doc = Html::parse_document(&body);
        let (found_num, _, _, _, _, _, _) = extract_info_fields(&doc);
        let Some(found_num) = found_num else {
            return SiteOutcome::NoMatch;
        };
        if !is_compatible_number(&found_num, number) {
            return SiteOutcome::NoMatch;
        }
        select_attr(&doc, "ul.dropdown-menu a[href*='/video/']", "href")
    };
    if let Some(href) = detail_href {
        if let Ok(abs) = Url::parse(&base).and_then(|u| u.join(&href)) {
            let abs_str = abs.to_string();
            if let Ok((d_status, d_final, d_body)) = client.get_text(&abs_str, "jav321", &[], None).await {
                if d_status < 400 {
                    if let Some(meta) = parse_detail(&d_body, &d_final) {
                        if is_compatible_number(&meta.number, number) {
                            return SiteOutcome::Found { metadata: meta };
                        }
                        return SiteOutcome::NoMatch;
                    }
                }
            }
        }
    }

    match parse_detail(&body, &final_url) {
        Some(meta) if is_compatible_number(&meta.number, number) => {
            SiteOutcome::Found { metadata: meta }
        }
        _ => SiteOutcome::NoMatch,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_detail;
    use crate::sites::parsing::is_compatible_number;

    #[test]
    fn rejects_mismatched_redirect_number_on_jav321() {
        let html = r#"
        <div class="panel-heading"><h3>Wrong Title</h3></div>
        <div class="panel-body">
          <b>品番</b>: ABC-124<br>
          <b>メーカー</b>: <a href="/maker/1">S1</a><br>
          <img src="https://pics.dmm.co.jp/mono/movie/adult/abc124/abc124ps.jpg">
        </div>"#;
        let meta = parse_detail(html, "https://www.jav321.com/video/abc00124").unwrap();
        assert!(!is_compatible_number(&meta.number, "ABC-123"));
        assert!(is_compatible_number(&meta.number, "ABC-124"));
    }
}

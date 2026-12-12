//! JavBus 适配器，移植自 Amane crawlers/sites/javbus.py。

use crate::net::NetClient;
use crate::sites::{
    parsing::{
        el_text, is_compatible_number, normalize_calendar_date, number_variants, parse_first_int,
        select_all_attrs, select_all_texts, select_attr, select_number_index, select_text,
    },
    SiteActor, SiteMetadata, SiteOutcome,
};
use regex::Regex;
use scraper::{Html, Selector};
use std::sync::LazyLock;
use url::Url;

static RE_COVER_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/(pics|imgs)/cover/([^/]+?)(?:_b)?\.jpg$").unwrap());

pub fn poster_url_for(base_url: &str, cover: Option<&str>) -> Option<String> {
    let path = cover?.split('?').next()?;
    let cap = RE_COVER_PATH.captures(path)?;
    let prefix = match &cap[1] {
        "pics" => "/pics/thumb/",
        "imgs" => "/imgs/thumbs/",
        _ => return None,
    };
    Url::parse(base_url)
        .ok()?
        .join(&format!("{prefix}{}.jpg", &cap[2]))
        .ok()
        .map(|u| u.to_string())
}

pub fn parse_search(html_text: &str, base_url: &str, query_number: &str) -> Option<String> {
    let doc = Html::parse_document(html_text);
    let box_sel = Selector::parse("a.movie-box").ok()?;
    let date_sel = Selector::parse("date").ok()?;
    let mut hrefs = Vec::new();
    let mut numbers = Vec::new();
    for item in doc.select(&box_sel) {
        let Some(href) = item.value().attr("href") else {
            continue;
        };
        let Some(date_el) = item.select(&date_sel).next() else {
            continue;
        };
        let num = el_text(date_el);
        if num.is_empty() {
            continue;
        }
        hrefs.push(href.to_owned());
        numbers.push(num);
    }
    let idx = select_number_index(&numbers, query_number)?;
    Url::parse(base_url).ok()?.join(&hrefs[idx]).ok().map(|u| u.to_string())
}

pub fn parse_detail(html_text: &str, base_url: &str, url: &str) -> Option<SiteMetadata> {
    let doc = Html::parse_document(html_text);
    let title = select_text(&doc, "h3")?;

    let mut number = None;
    let mut release = None;
    let mut runtime_min = None;
    let mut studio = None;
    let mut publisher = None;
    let mut series = None;
    let mut directors = Vec::new();

    if let Ok(p_sel) = Selector::parse("div.info p") {
        let span_sel = Selector::parse("span.header").unwrap();
        let a_sel = Selector::parse("a").unwrap();
        for p in doc.select(&p_sel) {
            let header = p.select(&span_sel).next().map(el_text).unwrap_or_default();
            let all_text = el_text(p);
            let value_text = all_text
                .strip_prefix(&header)
                .unwrap_or(&all_text)
                .trim()
                .to_owned();
            if header.contains("識別碼") {
                number = p
                    .select(&Selector::parse("span:not(.header)").unwrap())
                    .next()
                    .map(el_text)
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!value_text.is_empty()).then_some(value_text.clone()));
            } else if header.contains("發行日期") {
                release = normalize_calendar_date(Some(&value_text));
            } else if header.contains("長度") {
                runtime_min = parse_first_int(&value_text);
            }
            for a in p.select(&a_sel) {
                let href = a.value().attr("href").unwrap_or("");
                let name = el_text(a);
                if name.is_empty() {
                    continue;
                }
                if href.contains("/studio/") && studio.is_none() {
                    studio = Some(name);
                } else if href.contains("/label/") && publisher.is_none() {
                    publisher = Some(name);
                } else if href.contains("/director/") {
                    directors.push(name);
                } else if href.contains("/series/") && series.is_none() {
                    series = Some(name);
                }
            }
        }
    }

    let number = number?;
    let actors = select_all_texts(&doc, "div.star-name a")
        .into_iter()
        .map(|name| SiteActor {
            name,
            gender: "female".into(),
        })
        .collect();
    let tags = select_all_texts(&doc, "span.genre label a[href*='/genre/']");
    let cover_rel = select_attr(&doc, "a.bigImage", "href");
    let thumb_url = cover_rel
        .as_deref()
        .and_then(|c| Url::parse(url).ok()?.join(c).ok())
        .map(|u| u.to_string());
    let poster_url = poster_url_for(base_url, cover_rel.as_deref());
    let extrafanart: Vec<String> = select_all_attrs(&doc, "#sample-waterfall a", "href")
        .into_iter()
        .filter_map(|u| Url::parse(url).ok()?.join(&u).ok().map(|x| x.to_string()))
        .collect();

    Some(SiteMetadata {
        site: "javbus".into(),
        language: "ja".into(),
        number,
        title: Some(title),
        actors,
        directors,
        studio,
        publisher,
        series,
        tags,
        release,
        runtime_min,
        plot: None,
        poster_urls: poster_url.into_iter().collect(),
        thumb_urls: thumb_url.into_iter().collect(),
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
        .site("javbus")
        .base_url
        .unwrap_or_else(|| "https://www.javbus.com".into());
    let headers = [("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")];

    for variant in number_variants(number) {
        let direct_url = format!("{base}/{variant}");
        if let Ok((status, final_url, body)) = client
            .get_text(&direct_url, "javbus", &headers, Some("dv=1"))
            .await
        {
            if status < 400 && body.contains("movie-box") {
                if let Some(meta) = parse_detail(&body, &base, &final_url) {
                    if is_compatible_number(&meta.number, number) {
                        return SiteOutcome::Found { metadata: meta };
                    }
                }
            }
        }

        let search_url = format!("{base}/search/{variant}&type=&parent=ce");
        match client
            .get_text(&search_url, "javbus", &headers, Some("dv=1"))
            .await
        {
            Ok((404, _, _)) => continue,
            Ok((status, _, _)) if status >= 400 => {
                return SiteOutcome::NetworkError {
                    detail: format!("JavBus search HTTP {status}"),
                };
            }
            Ok((_, _, body)) => {
                if let Some(detail_url) = parse_search(&body, &base, number) {
                    match client
                        .get_text(&detail_url, "javbus", &headers, Some("dv=1"))
                        .await
                    {
                        Ok((status, final_url, detail_body)) if status < 400 => {
                            if let Some(meta) = parse_detail(&detail_body, &base, &final_url) {
                                if is_compatible_number(&meta.number, number) {
                                    return SiteOutcome::Found { metadata: meta };
                                }
                            }
                            return SiteOutcome::NoMatch;
                        }
                        Ok((status, _, _)) => {
                            return SiteOutcome::NetworkError {
                                detail: format!("JavBus detail HTTP {status}"),
                            };
                        }
                        Err(e) => {
                            return SiteOutcome::NetworkError {
                                detail: e.to_string(),
                            };
                        }
                    }
                }
            }
            Err(e) => {
                return SiteOutcome::NetworkError {
                    detail: e.to_string(),
                };
            }
        }
    }
    SiteOutcome::NoMatch
}

#[cfg(test)]
mod tests {
    use super::{parse_search, poster_url_for};

    #[test]
    fn parses_p0_javbus_search_and_poster_roots() {
        let html = r#"<a class="movie-box" href="/ABC-123"><date>ABC-123</date></a>"#;
        assert_eq!(
            parse_search(html, "https://www.javbus.com", "ABC-123").as_deref(),
            Some("https://www.javbus.com/ABC-123")
        );
        assert_eq!(
            poster_url_for("https://www.javbus.com", Some("/pics/cover/abcd_b.jpg")).as_deref(),
            Some("https://www.javbus.com/pics/thumb/abcd.jpg")
        );
        assert_eq!(
            poster_url_for("https://www.javbus.com", Some("/imgs/cover/1234_b.jpg")).as_deref(),
            Some("https://www.javbus.com/imgs/thumbs/1234.jpg")
        );
        assert_eq!(
            poster_url_for("https://www.javbus.com", Some("/other/cover/1234.jpg")),
            None
        );
    }
}

use crate::{
    auth::Owner,
    library::resolve_source,
    net::{self, NetClient},
    recognizer,
    sites::parsing::{el_text, is_compatible_number},
    App, BAD, MISSING, UPSTREAM,
};
use axum::{
    extract::{Path, State},
    http::{header, Method, StatusCode},
    response::Response,
    routing::get,
    Extension, Router,
};
use ring::digest::{digest, SHA256};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf, sync::OnceLock};
use url::Url;

pub fn routes() -> Router<App> {
    let mut router = Router::new();
    for prefix in ["Videos", "Items"] {
        for tail in [":file", ":ticks/:file"] {
            router = router.route(
                &format!("/{prefix}/:item/:source/Subtitles/:index/{tail}"),
                get(stream).head(stream),
            );
        }
    }
    router
}

async fn stream(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(params): Path<HashMap<String, String>>,
    method: Method,
) -> crate::Result<Response> {
    let file = resolve_source(&app, owner.id, &params["item"], Some(&params["source"])).await?;
    let index = params["index"].parse::<i32>().map_err(|_| BAD)?;
    let sub = file
        .subtitles
        .iter()
        .find(|s| s.index == index)
        .ok_or(MISSING)?;
    let requested = resolve_subtitle_format(&params["file"], &sub.format).ok_or(MISSING)?;
    if matches!(sub.source.as_deref(), Some("xunlei" | "subtitlecat")) {
        let key = sub.cache_key.as_deref().ok_or(MISSING)?;
        let path = safe_subtitle_cache_path(key).ok_or(MISSING)?;
        let body = tokio::fs::read(&path).await.map_err(|_| MISSING)?;
        let len = body.len();
        return build_subtitle_response(
            requested,
            &sub.format,
            method == Method::HEAD,
            Some(len as u64),
            body,
        )
        .map_err(|(status, _)| crate::Error(status));
    }
    let sub_path = sub.path.as_deref().ok_or(MISSING)?;
    let url = app
        .alist
        .resolve(sub_path, &owner.ua)
        .await
        .map_err(|_| UPSTREAM)?;
    proxy_subtitle(
        subtitle_http_client().map_err(|_| UPSTREAM)?,
        &url,
        &owner.ua,
        requested,
        &sub.format,
        method == Method::HEAD,
    )
    .await
    .map_err(|(status, _)| crate::Error(status))
}
const MAX_SUBTITLE_BYTES: usize = 16 * 1024 * 1024;
static SUBTITLE_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn subtitle_http_client() -> Result<&'static reqwest::Client, (StatusCode, String)> {
    if let Some(client) = SUBTITLE_HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
    let _ = SUBTITLE_HTTP_CLIENT.set(client);
    SUBTITLE_HTTP_CLIENT
        .get()
        .ok_or_else(|| (StatusCode::BAD_GATEWAY, "字幕 HTTP 客户端初始化失败".into()))
}
fn resolve_subtitle_format<'a>(stream_file: &str, source_extension: &'a str) -> Option<&'a str> {
    let requested = stream_file.strip_prefix("Stream.")?;
    let requested = requested.to_ascii_lowercase();
    match requested.as_str() {
        "vtt" if matches!(source_extension, "srt" | "ass" | "ssa") => Some("vtt"),
        ext if ext == source_extension => Some(source_extension),
        _ => None,
    }
}

fn ass_timestamp(value: &str) -> Option<String> {
    let (h, rest) = value.trim().split_once(':')?;
    let (m, rest) = rest.split_once(':')?;
    let (s, cs) = rest.split_once('.')?;
    let hours = h.parse::<u32>().ok()?;
    let minutes = m.parse::<u8>().ok()?;
    let seconds = s.parse::<u8>().ok()?;
    let centiseconds = cs.parse::<u8>().ok()?;
    if minutes >= 60 || seconds >= 60 || cs.len() != 2 || centiseconds >= 100 {
        return None;
    }
    Some(format!(
        "{hours:02}:{minutes:02}:{seconds:02}.{centiseconds:02}0"
    ))
}

fn ass_dialogue(mut text: &str) -> String {
    let mut plain = String::new();
    let mut drawing = false;
    while let Some((before, rest)) = text.split_once('{') {
        let Some((tags, after)) = rest.split_once('}') else {
            break;
        };
        if !drawing {
            plain.push_str(before);
        }
        // \pN 到 \p0 之间是绘图坐标，不能作为对白显示。
        for tag in tags.split('\\') {
            if let Some(mode) = tag
                .strip_prefix('p')
                .and_then(|s| s.trim().parse::<u8>().ok())
            {
                drawing = mode != 0;
            }
        }
        text = after;
    }
    if !drawing {
        plain.push_str(text);
    }
    plain
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("\\h", "\u{a0}")
        .replace("\\n", "\n")
        .replace("\\N", "\n")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn convert_ass_to_vtt(bytes: &[u8]) -> Result<Vec<u8>, (StatusCode, String)> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "ASS/SSA 字幕不是有效 UTF-8".into()))?;
    let mut output = String::from("WEBVTT\n\n");
    let mut events = false;
    let mut columns = None;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with('[') {
            events = line.eq_ignore_ascii_case("[Events]");
            columns = None;
            continue;
        }
        if !events {
            continue;
        }
        let Some((kind, value)) = line.split_once(':') else {
            continue;
        };
        if kind.eq_ignore_ascii_case("Format") {
            let fields: Vec<_> = value.split(',').map(str::trim).collect();
            let index = |name| fields.iter().position(|f| f.eq_ignore_ascii_case(name));
            columns = match (index("Start"), index("End"), index("Text")) {
                (Some(start), Some(end), Some(body)) if body + 1 == fields.len() => {
                    Some((start, end, body))
                }
                _ => None,
            };
        } else if kind.eq_ignore_ascii_case("Dialogue") {
            let Some((start, end, body)) = columns else {
                continue;
            };
            // 最后一列是正文，逗号属于字幕内容。
            let fields: Vec<_> = value.splitn(body + 1, ',').collect();
            if fields.len() != body + 1 {
                continue;
            }
            let (Some(from), Some(to)) = (ass_timestamp(fields[start]), ass_timestamp(fields[end]))
            else {
                continue;
            };
            let dialogue = ass_dialogue(fields[body]);
            if !dialogue.is_empty() {
                output.push_str(&format!("{from} --> {to}\n{dialogue}\n\n"));
            }
        }
    }
    Ok(output.into_bytes())
}

fn convert_srt_to_vtt(bytes: &[u8]) -> Result<Vec<u8>, (StatusCode, String)> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "SRT 字幕不是有效 UTF-8".into()))?;
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let mut output = String::with_capacity(text.len() + 9);
    output.push_str("WEBVTT\n\n");
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.contains(" --> ") {
            output.push_str(&line.replace(',', "."));
        } else {
            output.push_str(line);
        }
        output.push('\n');
    }
    Ok(output.into_bytes())
}

fn validated_subtitle_redirect(
    base: &reqwest::Url,
    location: &str,
) -> Result<reqwest::Url, (StatusCode, String)> {
    let target = base
        .join(location)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "字幕重定向地址无效".to_string()))?;
    if !matches!(target.scheme(), "http" | "https") || target.host_str().is_none() {
        return Err((StatusCode::BAD_GATEWAY, "字幕重定向地址无效".to_string()));
    }
    Ok(target)
}

async fn send_subtitle_request(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
    head: bool,
    range_probe: bool,
) -> Result<reqwest::Response, (StatusCode, String)> {
    let mut target = reqwest::Url::parse(url)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "字幕源地址无效".to_string()))?;
    for redirects in 0..=2 {
        if !matches!(target.scheme(), "http" | "https") || target.host_str().is_none() {
            return Err((StatusCode::BAD_GATEWAY, "字幕源地址无效".to_string()));
        }
        let mut request = if head {
            client.head(target.clone())
        } else {
            client.get(target.clone())
        }
        .header(header::USER_AGENT, user_agent);
        if range_probe {
            request = request.header(header::RANGE, "bytes=0-0");
        }
        let response = request
            .send()
            .await
            .map_err(|error| (StatusCode::BAD_GATEWAY, format!("读取字幕失败: {error}")))?;
        if matches!(
            response.status(),
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        ) {
            if redirects == 2 {
                return Err((StatusCode::BAD_GATEWAY, "字幕重定向次数超限".into()));
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or((StatusCode::BAD_GATEWAY, "字幕重定向缺少 Location".into()))?;
            target = validated_subtitle_redirect(&target, location)?;
            continue;
        }
        return Ok(response);
    }
    Err((StatusCode::BAD_GATEWAY, "字幕重定向次数超限".into()))
}

async fn proxy_subtitle(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
    extension: &str,
    source_extension: &str,
    head: bool,
) -> Result<Response, (StatusCode, String)> {
    let mut upstream = send_subtitle_request(client, url, user_agent, head, false).await?;
    if head && upstream.status() == StatusCode::METHOD_NOT_ALLOWED {
        upstream = send_subtitle_request(client, url, user_agent, false, true).await?;
    }
    if !upstream.status().is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("读取字幕失败: upstream returned {}", upstream.status()),
        ));
    }
    let upstream_len = if head && upstream.status() == StatusCode::PARTIAL_CONTENT {
        upstream
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("bytes "))
            .and_then(|value| value.split_once('/')?.1.parse::<u64>().ok())
            .or_else(|| {
                upstream
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .or_else(|| upstream.content_length())
            })
    } else {
        upstream
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .or_else(|| upstream.content_length())
    };
    if upstream_len.is_some_and(|len| len > MAX_SUBTITLE_BYTES as u64) {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "字幕文件超过 16 MiB 限制".into(),
        ));
    }
    let mut body =
        Vec::with_capacity(upstream_len.unwrap_or(0).min(MAX_SUBTITLE_BYTES as u64) as usize);
    if !head {
        while let Some(chunk) = upstream
            .chunk()
            .await
            .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?
        {
            if body.len().saturating_add(chunk.len()) > MAX_SUBTITLE_BYTES {
                return Err((
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "字幕文件超过 16 MiB 限制".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
    }
    let bytes = match (head, extension, source_extension) {
        (false, "vtt", "srt") => convert_srt_to_vtt(&body)?,
        (false, "vtt", "ass" | "ssa") => convert_ass_to_vtt(&body)?,
        _ => body,
    };
    build_subtitle_response(extension, source_extension, head, upstream_len, bytes)
}

fn build_subtitle_response(
    extension: &str,
    source_extension: &str,
    head: bool,
    raw_len: Option<u64>,
    raw_or_converted: Vec<u8>,
) -> Result<Response, (StatusCode, String)> {
    let bytes = match (head, extension, source_extension) {
        (false, "vtt", "srt") if !raw_or_converted.starts_with(b"WEBVTT") => {
            convert_srt_to_vtt(&raw_or_converted)?
        }
        (false, "vtt", "ass" | "ssa") if !raw_or_converted.starts_with(b"WEBVTT") => {
            convert_ass_to_vtt(&raw_or_converted)?
        }
        _ => raw_or_converted,
    };
    let content_type = match extension {
        "vtt" => "text/vtt; charset=utf-8",
        "ass" => "text/x-ass; charset=utf-8",
        "ssa" => "text/x-ssa; charset=utf-8",
        _ => "application/x-subrip; charset=utf-8",
    };
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type);
    let response = if head {
        if extension == source_extension {
            if let Some(len) = raw_len.filter(|&len| len > 0) {
                response.header(header::CONTENT_LENGTH, len)
            } else {
                response
            }
        } else {
            response
        }
    } else {
        response.header(header::CONTENT_LENGTH, bytes.len())
    };
    response
        .body(if head {
            axum::body::Body::empty()
        } else {
            axum::body::Body::from(bytes)
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) const SUBTITLE_CACHE_DIR: &str = "data/subtitles";

pub fn safe_subtitle_cache_path(cache_key: &str) -> Option<PathBuf> {
    if cache_key.is_empty()
        || cache_key.starts_with('/')
        || cache_key.contains("..")
        || cache_key.contains('\\')
        || !cache_key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return None;
    }
    Some(PathBuf::from(SUBTITLE_CACHE_DIR).join(cache_key))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineSubtitleCandidate {
    pub id: String,
    pub source: String,
    pub title: String,
    pub language: String,
    pub format: String,
    pub part: Option<i32>,
    pub duration_sec: Option<i64>,
    pub duration_diff_sec: Option<i64>,
    #[serde(skip_serializing)]
    pub download_url: String,
}

fn detect_zh_variant(label: &str) -> &'static str {
    let lower = label.to_ascii_lowercase();
    if lower.contains("zh-tw")
        || lower.contains("zh-hant")
        || lower.contains("cht")
        || lower.contains("繁")
        || lower.contains("traditional")
    {
        "zh-Hant"
    } else if lower.contains("zh-cn")
        || lower.contains("zh-hans")
        || lower.contains("chs")
        || lower.contains("简")
        || lower.contains("simplified")
    {
        "zh-Hans"
    } else {
        "zh"
    }
}

fn candidate_part(title: &str) -> Option<i32> {
    recognizer::identify("/r", "/r", title).part
}

fn candidate_conflicts(title: &str, work_number: &str, file_part: Option<i32>) -> bool {
    let info = recognizer::identify("/r", "/r", title);
    if !info.candidates.is_empty()
        && !info
            .candidates
            .iter()
            .any(|c| is_compatible_number(c, work_number))
    {
        return true;
    }
    if let (Some(cand_part), Some(fp)) = (info.part, file_part) {
        if cand_part != fp {
            return true;
        }
    }
    false
}

pub fn parse_xunlei_candidates(
    json: &Value,
    work_number: &str,
    file_part: Option<i32>,
    file_runtime_sec: Option<i64>,
) -> Vec<OnlineSubtitleCandidate> {
    let Some(items) = json["data"].as_array() else {
        return vec![];
    };
    let mut out = Vec::new();
    for item in items {
        let Some(url) = item["url"].as_str().filter(|s| s.starts_with("http")) else {
            continue;
        };
        let name = item["name"].as_str().unwrap_or(work_number).trim();
        let ext = item["ext"]
            .as_str()
            .unwrap_or("srt")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "srt" | "vtt" | "ass" | "ssa") {
            continue;
        }
        if candidate_conflicts(name, work_number, file_part) {
            continue;
        }
        let langs = item["languages"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let language = detect_zh_variant(&format!("{name} {langs}")).to_owned();
        let duration_sec = item["duration"].as_i64().filter(|d| *d > 0).map(|ms| ms / 1000);
        let duration_diff_sec = match (duration_sec, file_runtime_sec) {
            (Some(d), Some(f)) => Some((d - f).abs()),
            _ => None,
        };
        let part = candidate_part(name);
        let id = data_encoding::HEXLOWER.encode(&digest(&SHA256, url.as_bytes()).as_ref()[..12]);
        out.push(OnlineSubtitleCandidate {
            id: format!("xl_{id}"),
            source: "xunlei".into(),
            title: name.to_owned(),
            language,
            format: ext,
            part,
            duration_sec,
            duration_diff_sec,
            download_url: url.to_owned(),
        });
    }
    out
}

pub fn parse_subtitlecat_search(html_text: &str, base_url: &str, work_number: &str) -> Vec<(String, String)> {
    let doc = Html::parse_document(html_text);
    let Ok(sel) = Selector::parse("a[href*='/subs/']") else {
        return vec![];
    };
    let mut out = Vec::new();
    for a in doc.select(&sel) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let title = el_text(a);
        let info = recognizer::identify("/r", "/r", &title);
        if !info.candidates.is_empty()
            && !info
                .candidates
                .iter()
                .any(|c| is_compatible_number(c, work_number))
        {
            continue;
        }
        if let Ok(abs) = Url::parse(base_url).and_then(|u| u.join(href)) {
            out.push((title, abs.to_string()));
        }
        if out.len() >= 5 {
            break;
        }
    }
    out
}

pub fn parse_subtitlecat_detail(
    html_text: &str,
    base_url: &str,
    page_title: &str,
    work_number: &str,
    file_part: Option<i32>,
) -> Vec<OnlineSubtitleCandidate> {
    if candidate_conflicts(page_title, work_number, file_part) {
        return vec![];
    }
    let doc = Html::parse_document(html_text);
    let mut out = Vec::new();
    let Ok(sel) = Selector::parse("a[href]") else {
        return vec![];
    };
    for a in doc.select(&sel) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let lower = href.to_ascii_lowercase();
        let ext = if lower.ends_with(".srt") {
            "srt"
        } else if lower.ends_with(".vtt") {
            "vtt"
        } else if lower.ends_with(".ass") {
            "ass"
        } else if lower.ends_with(".ssa") {
            "ssa"
        } else {
            continue;
        };
        let id_attr = a.value().attr("id").unwrap_or("");
        let label = format!("{id_attr} {href} {}", el_text(a));
        let lower_label = label.to_ascii_lowercase();
        if !(lower_label.contains("zh")
            || lower_label.contains("chinese")
            || lower_label.contains("简")
            || lower_label.contains("繁")
            || lower_label.contains("中文"))
        {
            continue;
        }
        let Ok(abs) = Url::parse(base_url).and_then(|u| u.join(href)) else {
            continue;
        };
        let dl_url = abs.to_string();
        let id = data_encoding::HEXLOWER.encode(&digest(&SHA256, dl_url.as_bytes()).as_ref()[..12]);
        out.push(OnlineSubtitleCandidate {
            id: format!("sc_{id}"),
            source: "subtitlecat".into(),
            title: page_title.to_owned(),
            language: detect_zh_variant(&label).to_owned(),
            format: ext.to_owned(),
            part: candidate_part(page_title),
            duration_sec: None,
            duration_diff_sec: None,
            download_url: dl_url,
        });
    }
    out
}

pub async fn search_online(
    app: &App,
    work_number: &str,
    file_part: Option<i32>,
    file_runtime_sec: Option<i64>,
) -> Vec<OnlineSubtitleCandidate> {
    let cfg = net::load_config(&app.db).await.unwrap_or_default();
    let client = NetClient::new(cfg.clone());
    let mut results = Vec::new();
    let encoded: String = url::form_urlencoded::byte_serialize(work_number.as_bytes()).collect();

    if cfg.site("xunlei").enabled {
        let base = cfg
            .site("xunlei")
            .base_url
            .unwrap_or_else(|| "https://api-shoulei-ssl.xunlei.com".into());
        let url = format!("{base}/oracle/subtitle?name={encoded}");
        if let Ok((status, _, body)) = client.get_text(&url, "xunlei", &[], None).await {
            if status < 400 {
                if let Ok(val) = serde_json::from_str::<Value>(&body) {
                    results.extend(parse_xunlei_candidates(
                        &val,
                        work_number,
                        file_part,
                        file_runtime_sec,
                    ));
                }
            }
        }
    }

    if cfg.site("subtitlecat").enabled {
        let base = cfg
            .site("subtitlecat")
            .base_url
            .unwrap_or_else(|| "https://www.subtitlecat.com".into());
        let search_url = format!("{base}/index.php?search={encoded}");
        if let Ok((status, _, body)) = client.get_text(&search_url, "subtitlecat", &[], None).await {
            if status < 400 {
                for (title, detail_url) in parse_subtitlecat_search(&body, &base, work_number) {
                    if let Ok((d_status, _, d_body)) =
                        client.get_text(&detail_url, "subtitlecat", &[], None).await
                    {
                        if d_status < 400 {
                            results.extend(parse_subtitlecat_detail(
                                &d_body,
                                &base,
                                &title,
                                work_number,
                                file_part,
                            ));
                        }
                    }
                }
            }
        }
    }

    results.sort_by_key(|c| {
        (
            c.part != file_part,
            c.duration_diff_sec.unwrap_or(i64::MAX),
            c.source.clone(),
        )
    });

    for cand in &results {
        app.subtitle_candidates
            .insert(cand.id.clone(), cand.clone())
            .await;
    }
    results
}

pub async fn bind_online(
    app: &App,
    file_id: i64,
    candidate_id: &str,
) -> std::result::Result<(), (StatusCode, String)> {
    let Some(cand) = app.subtitle_candidates.get(candidate_id).await else {
        return Err((StatusCode::NOT_FOUND, "字幕候选已过期，请重新搜索".into()));
    };
    let file_row: Option<(Option<i32>, Option<String>)> = sqlx::query_as(
        "SELECT f.part_no, w.number
         FROM active_files f
         LEFT JOIN media_versions v ON v.id = f.version_id
         LEFT JOIN media_works w ON w.id = v.work_id
         WHERE f.id=$1",
    )
    .bind(file_id)
    .fetch_optional(&app.db)
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let Some((file_part, work_number)) = file_row else {
        return Err((StatusCode::NOT_FOUND, "片源不存在或不可用".into()));
    };
    if let Some(num) = work_number.as_deref() {
        if candidate_conflicts(&cand.title, num, file_part) {
            return Err((StatusCode::BAD_REQUEST, "字幕候选与当前番号或分段冲突".into()));
        }
    }

    let cfg = net::load_config(&app.db).await.unwrap_or_default();
    let client = NetClient::new(cfg);
    let resp = client
        .get_bytes(&cand.download_url, Some(&cand.source))
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("下载字幕失败: {e}")))?;
    if resp.status < 200 || resp.status >= 300 || resp.body.is_empty() || resp.body.len() > MAX_SUBTITLE_BYTES {
        return Err((StatusCode::BAD_GATEWAY, "字幕响应无效或超出大小限制".into()));
    }
    std::str::from_utf8(&resp.body)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "字幕不是有效的 UTF-8 文本".into()))?;

    let hash = data_encoding::HEXLOWER.encode(&digest(&SHA256, &resp.body).as_ref()[..16]);
    let cache_key = format!("{}_{hash}.{}", cand.source, cand.format);
    let path = safe_subtitle_cache_path(&cache_key)
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "字幕缓存路径无效".into()))?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    let tmp = path.with_extension(format!("{}.tmp", cand.format));
    tokio::fs::write(&tmp, &resp.body)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    tokio::fs::rename(&tmp, &path)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut tx = app
        .db
        .begin()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let next_order: i32 = sqlx::query_scalar(
        "SELECT coalesce(max(track_order) + 1, 0) FROM media_subtitles WHERE file_id=$1",
    )
    .bind(file_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    sqlx::query(
        "INSERT INTO media_subtitles(file_id, source, cache_key, language, format, track_order)
         VALUES($1, $2, $3, $4, $5, $6)
         ON CONFLICT(file_id, cache_key) DO NOTHING",
    )
    .bind(file_id)
    .bind(&cand.source)
    .bind(&cache_key)
    .bind(&cand.language)
    .bind(&cand.format)
    .bind(next_order)
    .execute(&mut *tx)
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        convert_ass_to_vtt, convert_srt_to_vtt, parse_subtitlecat_detail, parse_subtitlecat_search,
        parse_xunlei_candidates, resolve_subtitle_format,
    };
    use serde_json::json;

    #[test]
    fn resolves_and_converts_srt_and_ass_to_vtt() {
        assert_eq!(resolve_subtitle_format("Stream.vtt", "srt"), Some("vtt"));
        assert_eq!(resolve_subtitle_format("Stream.srt", "srt"), Some("srt"));
        assert_eq!(resolve_subtitle_format("Stream.ass", "srt"), None);

        let srt = b"1\r\n00:00:01,000 --> 00:00:02,500\r\nhello\r\n";
        let vtt = String::from_utf8(convert_srt_to_vtt(srt).unwrap()).unwrap();
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert!(vtt.contains("00:00:01.000 --> 00:00:02.500"));

        let ass = b"[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,{\\pos(1,2)}Hi\\NWorld\n";
        let vtt = String::from_utf8(convert_ass_to_vtt(ass).unwrap()).unwrap();
        assert!(vtt.contains("00:00:01.000 --> 00:00:03.500\nHi\nWorld"));
    }

    #[test]
    fn parses_xunlei_and_subtitlecat_and_filters_conflicts() {
        let xl = json!({
            "code": 0,
            "data": [
                {
                    "url": "https://subtitle.v.geilijiasu.com/a.srt",
                    "ext": "srt",
                    "name": "ABC-123-CD1.chs.srt",
                    "duration": 3600000,
                    "languages": ["简体"]
                },
                {
                    "url": "https://subtitle.v.geilijiasu.com/b.srt",
                    "ext": "srt",
                    "name": "ABC-123-CD2.cht.srt",
                    "duration": 3600000,
                    "languages": ["繁體"]
                }
            ]
        });
        let cands = parse_xunlei_candidates(&xl, "ABC-123", Some(1), Some(3595));
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].language, "zh-Hans");
        assert_eq!(cands[0].duration_diff_sec, Some(5));

        let sc_search = r#"<a href="/subs/123/ABC-123.html">ABC-123.mp4</a><a href="/subs/456/XYZ-999.html">XYZ-999.mp4</a>"#;
        let links = parse_subtitlecat_search(sc_search, "https://www.subtitlecat.com", "ABC-123");
        assert_eq!(links.len(), 1);

        let sc_detail = r#"
            <a id="download_zh-CN" href="/subs/123/ABC-123-zh-CN.srt">Download zh-CN</a>
            <a id="download_zh-TW" href="/subs/123/ABC-123-zh-TW.srt">Download zh-TW</a>
            <a id="download_en" href="/subs/123/ABC-123-en.srt">Download en</a>"#;
        let sc_cands = parse_subtitlecat_detail(
            sc_detail,
            "https://www.subtitlecat.com",
            "ABC-123.mp4",
            "ABC-123",
            None,
        );
        assert_eq!(sc_cands.len(), 2);
        assert_eq!(sc_cands[0].language, "zh-Hans");
        assert_eq!(sc_cands[1].language, "zh-Hant");
    }
}

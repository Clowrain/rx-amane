//! 私人图片本地缓存与鉴权输出（海报、横版封面、剧照），拒绝上游占位图重定向。

use crate::{auth::Owner, net::NetClient, App, Result, BAD, MISSING};
use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::Response,
    routing::get,
    Extension, Router,
};
use ring::digest::{digest, SHA256};
use std::{collections::HashMap, path::PathBuf};

const IMAGE_CACHE_DIR: &str = "data/images";
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const PLACEHOLDER_MARKERS: &[&str] = &["/now_printing/", "/noimage."];

pub fn routes() -> Router<App> {
    Router::new()
        .route("/Items/:item/Images/:image_type", get(item_image).head(item_image))
        .route(
            "/Items/:item/Images/:image_type/:index",
            get(item_image).head(item_image),
        )
        .route(
            "/Users/:user/Items/:item/Images/:image_type",
            get(item_image).head(item_image),
        )
}

#[derive(Debug, Clone)]
pub struct CachedImage {
    pub source_site: String,
    pub source_url: String,
    pub cache_key: String,
    pub content_type: String,
}

fn is_placeholder_url(url: &str) -> bool {
    let lower = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    PLACEHOLDER_MARKERS.iter().any(|m| lower.contains(m))
}

fn detect_image_format(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(("png", "image/png"))
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else {
        None
    }
}

pub fn safe_cache_path(cache_key: &str) -> Option<PathBuf> {
    if cache_key.is_empty()
        || cache_key.starts_with('/')
        || cache_key.contains("..")
        || cache_key.contains('\\')
        || !cache_key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.'))
    {
        return None;
    }
    Some(PathBuf::from(IMAGE_CACHE_DIR).join(cache_key))
}

pub async fn store_cached_bytes(
    bytes: &[u8],
    kind: &str,
    ext: &str,
    content_type: &str,
) -> Option<CachedImage> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let hash = data_encoding::HEXLOWER.encode(&digest(&SHA256, bytes).as_ref()[..16]);
    let cache_key = format!("{kind}/{hash}.{ext}");
    let target = safe_cache_path(&cache_key)?;
    if let Some(parent) = target.parent() {
        if tokio::fs::create_dir_all(parent).await.is_err() {
            return None;
        }
    }
    let tmp = target.with_extension(format!("{ext}.tmp"));
    if tokio::fs::write(&tmp, bytes).await.is_err() {
        return None;
    }
    if tokio::fs::rename(&tmp, &target).await.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
        return None;
    }
    Some(CachedImage {
        source_site: "local".to_owned(),
        source_url: String::new(),
        cache_key,
        content_type: content_type.to_owned(),
    })
}

pub async fn download_first(
    client: &NetClient,
    urls: &[String],
    site_hint: Option<&str>,
    kind: &str,
) -> Option<CachedImage> {
    for raw_url in urls {
        if is_placeholder_url(raw_url) {
            continue;
        }
        let Ok(resp) = client.get_bytes(raw_url, site_hint).await else {
            continue;
        };
        if resp.status < 200
            || resp.status >= 300
            || resp.body.is_empty()
            || resp.body.len() > MAX_IMAGE_BYTES
            || is_placeholder_url(&resp.final_url)
        {
            continue;
        }
        let Some((ext, content_type)) = detect_image_format(&resp.body) else {
            continue;
        };
        let Some(mut img) = store_cached_bytes(&resp.body, kind, ext, content_type).await else {
            continue;
        };
        img.source_site = site_hint.unwrap_or("unknown").to_owned();
        img.source_url = raw_url.clone();
        return Some(img);
    }
    None
}

pub fn client_allows_gif(
    format_param: Option<&str>,
    accept_header: Option<&str>,
    user_agent: Option<&str>,
) -> bool {
    if let Some(fmt) = format_param.map(|s| s.trim().to_ascii_lowercase()) {
        if !fmt.is_empty() {
            return fmt == "gif";
        }
    }
    if let Some(accept) = accept_header.map(|s| s.to_ascii_lowercase()) {
        let trimmed = accept.trim();
        if !trimmed.is_empty() && !trimmed.contains("*/*") && !trimmed.contains("image/*") {
            return trimmed.contains("image/gif");
        }
    }
    if let Some(ua) = user_agent.map(|s| s.to_ascii_lowercase()) {
        const UNSUPPORTED_NATIVE_UA: &[&str] = &[
            "infuse",
            "vidhub",
            "senplayer",
            "fileball",
            "emby",
            "jellyfin",
            "kodi",
            "vlc",
            "mpv",
            "lavf",
            "cfnetwork",
            "applecoremedia",
            "okhttp",
            "exoplayer",
            "dalvik",
        ];
        if UNSUPPORTED_NATIVE_UA.iter().any(|marker| ua.contains(marker)) {
            return false;
        }
    }
    true
}

async fn find_ready_image(
    app: &App,
    work_id: i64,
    candidates: &[(&str, i32)],
) -> Result<Option<(String, String)>> {
    for &(kind, pos) in candidates {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT mi.cache_key, mi.content_type
             FROM media_images mi
             JOIN media_works w ON w.id = mi.work_id
             WHERE mi.work_id=$1 AND mi.kind=$2 AND mi.position=$3 AND mi.status='ready'
               AND w.publication_state IN ('published', 'draft')
             LIMIT 1",
        )
        .bind(work_id)
        .bind(kind)
        .bind(pos)
        .fetch_optional(&app.db)
        .await?;
        if row.is_some() {
            return Ok(row);
        }
    }
    Ok(None)
}

async fn item_image(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(params): Path<HashMap<String, String>>,
    headers: HeaderMap,
    method: Method,
) -> Result<Response> {
    let raw_item = params.get("item").ok_or(BAD)?;
    let work_id: i64 = raw_item
        .strip_prefix("work_")
        .unwrap_or(raw_item)
        .parse()
        .map_err(|_| BAD)?;
    let image_type = params
        .get("image_type")
        .map(|s| s.to_ascii_lowercase())
        .ok_or(BAD)?;
    let index: i32 = params
        .get("index")
        .map(|s| s.parse::<i32>().map_err(|_| BAD))
        .transpose()?
        .unwrap_or(0);

    let format_param = owner.query.get("format");
    let accept_header = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok());
    let ua_header = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            if owner.ua.is_empty() {
                None
            } else {
                Some(owner.ua.as_str())
            }
        });
    let allows_gif = client_allows_gif(format_param, accept_header, ua_header);
    let explicit_gif = format_param.is_some_and(|f| f.trim().eq_ignore_ascii_case("gif"));

    let candidates: Vec<(&'static str, i32)> = match image_type.as_str() {
        "preview" => {
            if allows_gif {
                vec![("preview", 0), ("preview_still", 0), ("thumb", 0), ("poster", 0)]
            } else {
                vec![("preview_still", 0), ("thumb", 0), ("poster", 0)]
            }
        }
        "primary" => {
            if explicit_gif && allows_gif {
                vec![("preview", 0), ("poster", 0), ("thumb", 0), ("preview_still", 0)]
            } else {
                vec![("poster", 0), ("thumb", 0), ("preview_still", 0)]
            }
        }
        "backdrop" => {
            if index > 0 {
                vec![("extrafanart", index - 1)]
            } else if explicit_gif && allows_gif {
                vec![("preview", 0), ("thumb", 0), ("extrafanart", 0), ("preview_still", 0)]
            } else {
                vec![("thumb", 0), ("extrafanart", 0), ("preview_still", 0)]
            }
        }
        "thumb" => vec![("thumb", 0), ("preview_still", 0), ("poster", 0)],
        _ => return Err(MISSING),
    };

    let Some((cache_key, content_type)) = find_ready_image(&app, work_id, &candidates).await? else {
        return Err(MISSING);
    };
    let path = safe_cache_path(&cache_key).ok_or(MISSING)?;
    let bytes = tokio::fs::read(&path).await.map_err(|_| MISSING)?;
    let len = bytes.len();
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, len)
        .header(header::VARY, "Accept, User-Agent")
        .body(body)
        .map_err(|_| crate::UPSTREAM)
}

#[cfg(test)]
mod tests {
    use super::{client_allows_gif, detect_image_format, is_placeholder_url, safe_cache_path};

    #[test]
    fn rejects_placeholders_and_traversal_keys() {
        assert!(is_placeholder_url("https://pics.dmm.co.jp/mono/movie/now_printing/now_printing.jpg"));
        assert!(is_placeholder_url("https://example.com/img/noimage.gif"));
        assert!(!is_placeholder_url("https://pics.dmm.co.jp/mono/movie/adult/abc123/abc123pl.jpg"));
        assert!(safe_cache_path("../etc/passwd").is_none());
        assert!(safe_cache_path("poster/0123abcd.jpg").is_some());
        assert_eq!(detect_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(("jpg", "image/jpeg")));
    }

    #[test]
    fn negotiates_gif_vs_static_image_by_client_capability() {
        assert!(client_allows_gif(
            None,
            Some("image/avif,image/webp,image/apng,image/*,*/*;q=0.8"),
            Some("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)")
        ));
        assert!(!client_allows_gif(Some("jpg"), Some("*/*"), Some("Mozilla/5.0")));
        assert!(client_allows_gif(Some("gif"), Some("image/jpeg"), Some("Infuse/8.0")));
        assert!(!client_allows_gif(
            None,
            Some("image/jpeg, image/png"),
            Some("Mozilla/5.0")
        ));
        assert!(!client_allows_gif(
            None,
            Some("*/*"),
            Some("Infuse/8.0.1 CFNetwork/1496 Darwin/23.5.0")
        ));
    }
}

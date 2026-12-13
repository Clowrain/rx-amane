//! 私人图片本地缓存与鉴权输出（海报、横版封面、剧照），拒绝上游占位图重定向。

use crate::{auth::Owner, net::NetClient, App, Result, BAD, MISSING};
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::Response,
    routing::get,
    Extension, Router,
};
use futures_util::stream;
use ring::digest::{digest, SHA256};
use serde::Serialize;
use sqlx::PgPool;
use std::{
    collections::{HashMap, HashSet},
    path::{Path as StdPath, PathBuf},
    sync::{atomic::Ordering, OnceLock},
    time::{Duration, SystemTime},
};
use tokio::io::AsyncReadExt;

const IMAGE_CACHE_DIR: &str = "data/images";
const IMAGE_STREAM_CHUNK_BYTES: usize = 64 * 1024;
const ORPHAN_GRACE_PERIOD: Duration = Duration::from_secs(600);
const STALE_TMP_PERIOD: Duration = Duration::from_secs(3600);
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
        .route(
            "/Users/:user/Items/:item/Images/:image_type/:index",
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

async fn resolve_library_cover_work_id(app: &App, item_id: &str) -> Result<Option<i64>> {
    if matches!(item_id, "movies" | "root") {
        return Ok(sqlx::query_scalar(
            "SELECT w.id
             FROM media_works w
             WHERE w.publication_state = 'published'
               AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)
               AND EXISTS (
                   SELECT 1 FROM media_images mi
                   WHERE mi.work_id = w.id AND mi.status = 'ready'
                     AND mi.kind IN ('poster', 'thumb', 'preview_still')
               )
             ORDER BY w.updated_at DESC, w.id DESC
             LIMIT 1",
        )
        .fetch_optional(&app.db)
        .await?);
    }
    let Some(lib) = crate::library::find_sublibrary_by_id(&app.db, item_id, true).await? else {
        return Ok(None);
    };
    let sql = format!(
        "SELECT w.id
         FROM media_works w
         WHERE w.publication_state = 'published'
           AND EXISTS (
               SELECT 1 FROM playable_files pf
               WHERE pf.work_id = w.id AND pf.part_no = 1
                 AND {} = $1
           )
           AND EXISTS (
               SELECT 1 FROM media_images mi
               WHERE mi.work_id = w.id AND mi.status = 'ready'
                 AND mi.kind IN ('poster', 'thumb', 'preview_still')
           )
         ORDER BY w.updated_at DESC, w.id DESC
         LIMIT 1",
        crate::library::SUBLIB_SQL_FROM_FILES
    );
    Ok(sqlx::query_scalar(&sql)
        .bind(lib.raw_name)
        .fetch_optional(&app.db)
        .await?)
}

async fn item_image(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(params): Path<HashMap<String, String>>,
    headers: HeaderMap,
    method: Method,
) -> Result<Response> {
    let raw_item = params.get("item").ok_or(BAD)?;
    let work_id: i64 = if matches!(raw_item.as_str(), "movies" | "root")
        || crate::library::is_sublibrary_id(raw_item)
    {
        resolve_library_cover_work_id(&app, raw_item)
            .await?
            .ok_or(MISSING)?
    } else {
        raw_item
            .strip_prefix("work_")
            .unwrap_or(raw_item)
            .parse()
            .map_err(|_| BAD)?
    };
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
    let allow_client_cache = app.image_client_cache_enabled.load(Ordering::Relaxed);
    let cache_control = if allow_client_cache {
        "private, max-age=604800, must-revalidate"
    } else {
        "private, no-store"
    };
    let etag = format!("\"{cache_key}\"");

    if allow_client_cache && etag_matches(&headers, &etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, &etag)
            .header(header::CACHE_CONTROL, cache_control)
            .header(header::VARY, "Accept, User-Agent")
            .body(Body::empty())
            .map_err(|_| crate::UPSTREAM);
    }

    let file = tokio::fs::File::open(&path).await.map_err(|_| MISSING)?;
    let meta = file.metadata().await.map_err(|_| MISSING)?;
    if !meta.is_file() {
        return Err(MISSING);
    }
    let len = meta.len();
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(file_chunk_stream(file))
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, len)
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::VARY, "Accept, User-Agent")
        .body(body)
        .map_err(|_| crate::UPSTREAM)
}

pub(crate) fn etag_matches(headers: &HeaderMap, expected_etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let expected = expected_etag.trim();
    raw.split(',').any(|candidate| {
        let trimmed = candidate.trim();
        let normalized = trimmed.strip_prefix("W/").unwrap_or(trimmed).trim();
        normalized == "*" || normalized == expected
    })
}

fn file_chunk_stream(
    file: tokio::fs::File,
) -> impl futures_util::Stream<Item = std::result::Result<Bytes, std::io::Error>> + Send + 'static
{
    stream::try_unfold(file, |mut file| async move {
        let mut buf = vec![0u8; IMAGE_STREAM_CHUNK_BYTES];
        let n = file.read(&mut buf).await?;
        if n == 0 {
            Ok(None)
        } else {
            buf.truncate(n);
            Ok(Some((Bytes::from(buf), file)))
        }
    })
}

#[derive(Debug, Clone)]
struct DiskCacheEntry {
    rel_key: String,
    abs_path: PathBuf,
    size_bytes: u64,
    age: Duration,
    is_tmp: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct KindCacheBreakdown {
    pub kind: String,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CacheStats {
    pub image_client_cache_enabled: bool,
    pub image_files: u64,
    pub image_used_bytes: u64,
    pub image_max_mb: u64,
    pub image_usage_percent: f64,
    pub high_watermark: u8,
    pub low_watermark: u8,
    pub orphan_image_files: u64,
    pub orphan_image_bytes: u64,
    pub subtitle_files: u64,
    pub subtitle_used_bytes: u64,
    pub orphan_subtitle_files: u64,
    pub orphan_subtitle_bytes: u64,
    pub image_kinds: Vec<KindCacheBreakdown>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CacheCleanupReport {
    pub mode: String,
    pub orphan_images_removed: u64,
    pub orphan_subtitles_removed: u64,
    pub evicted_images: u64,
    pub freed_bytes: u64,
    pub remaining_image_bytes: u64,
}

fn cache_maintenance_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn scan_cache_dir(root: &StdPath) -> Vec<DiskCacheEntry> {
    let mut entries = Vec::new();
    if !tokio::fs::try_exists(root).await.unwrap_or(false) {
        return entries;
    }
    let now = SystemTime::now();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let Ok(ft) = entry.file_type().await else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_key = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if rel_key.is_empty() {
                continue;
            }
            let age = meta
                .modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .unwrap_or_default();
            let is_tmp = rel_key.ends_with(".tmp");
            entries.push(DiskCacheEntry {
                rel_key,
                abs_path: path,
                size_bytes: meta.len(),
                age,
                is_tmp,
            });
        }
    }
    entries
}

fn select_orphan_entries<'a>(
    entries: &'a [DiskCacheEntry],
    active_keys: &HashSet<String>,
    orphan_grace: Duration,
    tmp_grace: Duration,
) -> Vec<&'a DiskCacheEntry> {
    entries
        .iter()
        .filter(|entry| {
            if entry.is_tmp {
                entry.age >= tmp_grace
            } else {
                !active_keys.contains(&entry.rel_key) && entry.age >= orphan_grace
            }
        })
        .collect()
}

async fn load_active_cache_sets(
    db: &PgPool,
) -> anyhow::Result<(HashSet<String>, HashSet<String>)> {
    let image_keys: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT cache_key FROM media_images WHERE cache_key <> ''",
    )
    .fetch_all(db)
    .await?;
    let subtitle_keys: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT cache_key FROM media_subtitles WHERE cache_key IS NOT NULL AND cache_key <> ''",
    )
    .fetch_all(db)
    .await?;
    Ok((
        image_keys.into_iter().collect(),
        subtitle_keys.into_iter().collect(),
    ))
}

pub async fn collect_cache_stats(
    db: &PgPool,
    cfg: &crate::net::ScrapingNetworkConfig,
) -> anyhow::Result<CacheStats> {
    let (active_images, active_subtitles) = load_active_cache_sets(db).await?;
    let image_entries = scan_cache_dir(StdPath::new(IMAGE_CACHE_DIR)).await;
    let subtitle_entries = scan_cache_dir(StdPath::new(crate::subtitles::SUBTITLE_CACHE_DIR)).await;

    let mut image_files = 0u64;
    let mut image_used_bytes = 0u64;
    let mut orphan_image_files = 0u64;
    let mut orphan_image_bytes = 0u64;
    let mut kind_map: HashMap<String, (u64, u64)> = HashMap::new();

    for entry in &image_entries {
        image_files += 1;
        image_used_bytes += entry.size_bytes;
        if !entry.is_tmp {
            let kind = entry
                .rel_key
                .split('/')
                .next()
                .unwrap_or("other")
                .to_owned();
            let slot = kind_map.entry(kind).or_default();
            slot.0 += 1;
            slot.1 += entry.size_bytes;
        }
        if entry.is_tmp || !active_images.contains(&entry.rel_key) {
            orphan_image_files += 1;
            orphan_image_bytes += entry.size_bytes;
        }
    }

    let mut subtitle_files = 0u64;
    let mut subtitle_used_bytes = 0u64;
    let mut orphan_subtitle_files = 0u64;
    let mut orphan_subtitle_bytes = 0u64;
    for entry in &subtitle_entries {
        subtitle_files += 1;
        subtitle_used_bytes += entry.size_bytes;
        if entry.is_tmp || !active_subtitles.contains(&entry.rel_key) {
            orphan_subtitle_files += 1;
            orphan_subtitle_bytes += entry.size_bytes;
        }
    }

    let mut image_kinds: Vec<KindCacheBreakdown> = kind_map
        .into_iter()
        .map(|(kind, (files, bytes))| KindCacheBreakdown { kind, files, bytes })
        .collect();
    image_kinds.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.kind.cmp(&b.kind)));

    let max_bytes = cfg.image_cache_max_mb.saturating_mul(1024 * 1024);
    let image_usage_percent = if max_bytes > 0 {
        ((image_used_bytes as f64 / max_bytes as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    Ok(CacheStats {
        image_client_cache_enabled: cfg.image_client_cache_enabled,
        image_files,
        image_used_bytes,
        image_max_mb: cfg.image_cache_max_mb,
        image_usage_percent,
        high_watermark: cfg.image_evict_high_watermark,
        low_watermark: cfg.image_evict_low_watermark,
        orphan_image_files,
        orphan_image_bytes,
        subtitle_files,
        subtitle_used_bytes,
        orphan_subtitle_files,
        orphan_subtitle_bytes,
        image_kinds,
    })
}

async fn cleanup_orphans_inner(
    db: &PgPool,
    orphan_grace: Duration,
) -> anyhow::Result<CacheCleanupReport> {
    let (active_images, active_subtitles) = load_active_cache_sets(db).await?;
    let image_entries = scan_cache_dir(StdPath::new(IMAGE_CACHE_DIR)).await;
    let subtitle_entries = scan_cache_dir(StdPath::new(crate::subtitles::SUBTITLE_CACHE_DIR)).await;

    let mut report = CacheCleanupReport {
        mode: "orphans".to_owned(),
        ..Default::default()
    };
    let mut total_image_bytes: u64 = image_entries.iter().map(|e| e.size_bytes).sum();

    for entry in select_orphan_entries(&image_entries, &active_images, orphan_grace, STALE_TMP_PERIOD)
    {
        if tokio::fs::remove_file(&entry.abs_path).await.is_ok() {
            report.orphan_images_removed += 1;
            report.freed_bytes += entry.size_bytes;
            total_image_bytes = total_image_bytes.saturating_sub(entry.size_bytes);
        }
    }

    for entry in
        select_orphan_entries(&subtitle_entries, &active_subtitles, orphan_grace, STALE_TMP_PERIOD)
    {
        if tokio::fs::remove_file(&entry.abs_path).await.is_ok() {
            report.orphan_subtitles_removed += 1;
            report.freed_bytes += entry.size_bytes;
        }
    }

    report.remaining_image_bytes = total_image_bytes;
    Ok(report)
}

pub async fn cleanup_cache(
    db: &PgPool,
    cfg: &crate::net::ScrapingNetworkConfig,
    evict_quota: bool,
) -> anyhow::Result<CacheCleanupReport> {
    let _guard = cache_maintenance_lock().lock().await;
    let mut report = cleanup_orphans_inner(db, ORPHAN_GRACE_PERIOD).await?;
    if !evict_quota {
        return Ok(report);
    }
    report.mode = "evict".to_owned();
    if cfg.image_cache_max_mb == 0 {
        return Ok(report);
    }

    let max_bytes = cfg.image_cache_max_mb.saturating_mul(1024 * 1024);
    let high_bytes = max_bytes.saturating_mul(u64::from(cfg.image_evict_high_watermark)) / 100;
    let low_bytes = max_bytes.saturating_mul(u64::from(cfg.image_evict_low_watermark)) / 100;
    let mut remaining = report.remaining_image_bytes;
    if remaining <= high_bytes {
        return Ok(report);
    }

    let mut size_map: HashMap<String, u64> = scan_cache_dir(StdPath::new(IMAGE_CACHE_DIR))
        .await
        .into_iter()
        .map(|e| (e.rel_key, e.size_bytes))
        .collect();

    for _round in 0..50 {
        if remaining <= low_bytes {
            break;
        }
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT mi.id, mi.cache_key
             FROM media_images mi
             LEFT JOIN media_works w ON w.id = mi.work_id
             ORDER BY CASE mi.kind
                 WHEN 'extrafanart' THEN 0
                 WHEN 'preview' THEN 1
                 WHEN 'preview_still' THEN 2
                 WHEN 'thumb' THEN 3
                 ELSE 4
             END ASC,
             COALESCE(w.updated_at, to_timestamp(0)) ASC,
             mi.id ASC
             LIMIT 200",
        )
        .fetch_all(db)
        .await?;
        if rows.is_empty() {
            break;
        }

        let mut delete_ids = Vec::new();
        let mut candidate_keys = HashSet::new();
        let mut planned_keys = HashSet::new();
        let mut projected = remaining;
        for (id, cache_key) in &rows {
            delete_ids.push(*id);
            candidate_keys.insert(cache_key.clone());
            if planned_keys.insert(cache_key.clone()) {
                if let Some(&bytes) = size_map.get(cache_key) {
                    projected = projected.saturating_sub(bytes);
                }
            }
            if projected <= low_bytes {
                break;
            }
        }

        sqlx::query("DELETE FROM media_images WHERE id = ANY($1)")
            .bind(&delete_ids)
            .execute(db)
            .await?;

        for key in candidate_keys {
            let still_used: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM media_images WHERE cache_key = $1)",
            )
            .bind(&key)
            .fetch_one(db)
            .await?;
            if still_used {
                continue;
            }
            let Some(path) = safe_cache_path(&key) else {
                continue;
            };
            let size = tokio::fs::metadata(&path)
                .await
                .map(|m| m.len())
                .or_else(|_| size_map.get(&key).copied().ok_or(()))
                .unwrap_or(0);
            if tokio::fs::remove_file(&path).await.is_ok() {
                size_map.remove(&key);
                report.evicted_images += 1;
                report.freed_bytes += size;
                remaining = remaining.saturating_sub(size);
            }
        }
    }

    report.remaining_image_bytes = remaining;
    Ok(report)
}

pub async fn run_scheduled_cache_maintenance(app: &crate::Service) {
    let cfg = crate::net::load_config(&app.db).await.unwrap_or_default();
    match cleanup_cache(&app.db, &cfg, cfg.image_cache_max_mb > 0).await {
        Ok(report)
            if report.orphan_images_removed > 0
                || report.orphan_subtitles_removed > 0
                || report.evicted_images > 0 =>
        {
            eprintln!(
                "cache maintenance: orphans_img={}, orphans_sub={}, evicted={}, freed_mb={:.1}",
                report.orphan_images_removed,
                report.orphan_subtitles_removed,
                report.evicted_images,
                report.freed_bytes as f64 / (1024.0 * 1024.0),
            );
        }
        Err(err) => {
            eprintln!("cache maintenance failed: {err:#}");
        }
        _ => {}
    }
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

    #[test]
    fn matches_strong_and_weak_etags() {
        use axum::http::{header, HeaderMap, HeaderValue};
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"poster/abc.jpg\""));
        assert!(super::etag_matches(&h, "\"poster/abc.jpg\""));
        assert!(!super::etag_matches(&h, "\"poster/def.jpg\""));

        h.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("W/\"poster/old.jpg\", \"poster/abc.jpg\""),
        );
        assert!(super::etag_matches(&h, "\"poster/abc.jpg\""));
        assert!(super::etag_matches(&h, "\"poster/old.jpg\""));

        h.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(super::etag_matches(&h, "\"anything\""));
    }

    #[test]
    fn selects_only_aged_orphans_and_stale_temp_files() {
        use std::{collections::HashSet, path::PathBuf, time::Duration};
        let active = HashSet::from(["poster/keep.jpg".to_owned()]);
        let entries = vec![
            super::DiskCacheEntry {
                rel_key: "poster/keep.jpg".into(),
                abs_path: PathBuf::from("poster/keep.jpg"),
                size_bytes: 100,
                age: Duration::from_secs(7200),
                is_tmp: false,
            },
            super::DiskCacheEntry {
                rel_key: "poster/orphan_old.jpg".into(),
                abs_path: PathBuf::from("poster/orphan_old.jpg"),
                size_bytes: 200,
                age: Duration::from_secs(700),
                is_tmp: false,
            },
            super::DiskCacheEntry {
                rel_key: "poster/orphan_fresh.jpg".into(),
                abs_path: PathBuf::from("poster/orphan_fresh.jpg"),
                size_bytes: 300,
                age: Duration::from_secs(60),
                is_tmp: false,
            },
            super::DiskCacheEntry {
                rel_key: "poster/a.tmp".into(),
                abs_path: PathBuf::from("poster/a.tmp"),
                size_bytes: 50,
                age: Duration::from_secs(4000),
                is_tmp: true,
            },
            super::DiskCacheEntry {
                rel_key: "poster/b.tmp".into(),
                abs_path: PathBuf::from("poster/b.tmp"),
                size_bytes: 60,
                age: Duration::from_secs(30),
                is_tmp: true,
            },
        ];
        let picked = super::select_orphan_entries(
            &entries,
            &active,
            Duration::from_secs(600),
            Duration::from_secs(3600),
        );
        let keys: Vec<&str> = picked.iter().map(|e| e.rel_key.as_str()).collect();
        assert_eq!(keys, vec!["poster/orphan_old.jpg", "poster/a.tmp"]);
    }
}

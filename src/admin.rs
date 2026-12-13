//! P2 管理端 API：作品详情与刮削控制、字段锁与改号合并、任务队列、在线字幕候选与分站网络设置。

use crate::{
    auth::Owner,
    images, library,
    net::{self, NetClient, ScrapingNetworkConfig, SITE_ORDER},
    recognizer, scanner,
    sites,
    subtitles,
    App, Error, Result, BAD, MISSING,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/works", get(list_works))
        .route("/works/batch", post(batch_update_works))
        .route("/works/:id", get(work_detail))
        .route("/works/:id/favorite", post(toggle_favorite))
        .route("/works/:id/custom-tags", post(update_custom_tags))
        .route("/works/:id/scrape", post(trigger_scrape))
        .route("/works/:id/fields", post(update_field_lock))
        .route("/works/:id/renumber", post(renumber_work))
        .route("/tags", get(list_custom_tags))
        .route("/tasks", get(list_tasks))
        .route("/tasks/rescrape-all", post(rescrape_all))
        .route("/tasks/:id/retry", post(retry_task))
        .route("/files/:id/subtitles/search", get(search_subtitles))
        .route("/files/:id/subtitles/bind", post(bind_subtitle))
        .route(
            "/settings/scraping",
            get(get_scraping_settings).post(save_scraping_settings),
        )
        .route(
            "/settings/sync",
            get(get_sync_settings).post(save_sync_settings),
        )
        .route("/settings/scraping/test", post(test_scraping_settings))
        .route("/cache/stats", get(get_cache_stats))
        .route("/cache/cleanup", post(run_cache_cleanup))
}

fn parse_work_id(raw: &str) -> Result<i64> {
    raw.strip_prefix("work_")
        .unwrap_or(raw)
        .parse::<i64>()
        .map_err(|_| BAD)
}

async fn list_works(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    let q = &owner.query;
    let start = q
        .get("StartIndex")
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| BAD)?;
    let limit = q
        .get("Limit")
        .unwrap_or("100")
        .parse::<u32>()
        .map_err(|_| BAD)?;
    let term = q.get("SearchTerm").unwrap_or("");
    let state = q.get("State").unwrap_or("all");
    let favorite_only = matches!(q.get("Favorite"), Some("true" | "1"));
    let tag_filter = q.get("Tag").map(str::trim).unwrap_or("");
    let quick_filter = q.get("Filter").unwrap_or("");
    let sort_mode = q.get("Sort").unwrap_or("recent");
    let seed = q.get("Seed").unwrap_or("0");
    let sublib_raw: Option<String> = match q.get("Library").map(str::trim).filter(|s| !s.is_empty()) {
        Some(lib_id) if library::is_sublibrary_id(lib_id) => {
            match library::find_sublibrary_by_id(&app.db, lib_id, false).await? {
                Some(lib) => Some(lib.raw_name),
                None => {
                    return Ok(Json(json!({
                        "Items": [],
                        "StartIndex": start,
                        "TotalRecordCount": 0
                    })));
                }
            }
        }
        Some("movies") | Some("root") | None => None,
        Some(_) => {
            return Ok(Json(json!({
                "Items": [],
                "StartIndex": start,
                "TotalRecordCount": 0
            })));
        }
    };

    let total_sql = format!(
        "SELECT count(*) FROM media_works w
         WHERE ($1 = 'all' OR w.publication_state = $1)
           AND (NOT $3 OR w.is_favorite)
           AND ($4 = '' OR EXISTS (
               SELECT 1 FROM work_custom_tags wct
               JOIN custom_tags ct ON ct.id = wct.tag_id
               WHERE wct.work_id = w.id AND (ct.norm_key = lower($4) OR ct.name = $4)
           ))
           AND (
               $5 = ''
               OR ($5 = 'unidentified' AND w.content_type = 'unidentified')
               OR ($5 = 'preview' AND EXISTS (
                   SELECT 1 FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='preview' AND mi.status='ready'
               ))
               OR ($5 = 'unplayed' AND NOT EXISTS (
                   SELECT 1 FROM media_versions v
                   JOIN play_histories h ON h.version_id=v.id
                   WHERE v.work_id=w.id AND h.user_id=$6 AND h.is_played
               ))
           )
           AND ($7::text IS NULL OR EXISTS (
               SELECT 1 FROM media_versions v
               JOIN active_files pf ON pf.version_id = v.id
               WHERE v.work_id = w.id AND pf.part_no = 1
                 AND {} = $7
           ))
           AND EXISTS (
               SELECT 1 FROM media_versions v
               JOIN active_files f ON f.version_id = v.id
               WHERE v.work_id = w.id
           )
           AND (
               strpos(lower(w.number), lower($2)) > 0
               OR strpos(lower(w.title), lower($2)) > 0
               OR strpos(lower(coalesce(w.original_title, '')), lower($2)) > 0
               OR EXISTS (
                   SELECT 1 FROM work_actors wa
                   JOIN actor_aliases aa ON aa.actor_id = wa.actor_id
                   WHERE wa.work_id = w.id AND strpos(lower(aa.alias), lower($2)) > 0
               )
               OR EXISTS (
                   SELECT 1 FROM work_custom_tags wct
                   JOIN custom_tags ct ON ct.id = wct.tag_id
                   WHERE wct.work_id = w.id AND strpos(lower(ct.name), lower($2)) > 0
               )
           )",
        library::SUBLIB_SQL_FROM_FILES
    );
    let total: i64 = sqlx::query_scalar(&total_sql)
        .bind(state)
        .bind(term)
        .bind(favorite_only)
        .bind(tag_filter)
        .bind(quick_filter)
        .bind(owner.id)
        .bind(sublib_raw.as_deref())
        .fetch_one(&app.db)
        .await?;

    let rows_sql = format!(
        "SELECT jsonb_build_object(
            'Id', 'work_' || w.id,
            'WorkId', w.id,
            'Number', w.number,
            'Name', w.title,
            'OriginalTitle', w.original_title,
            'ContentType', w.content_type,
            'PublicationState', w.publication_state,
            'ReleaseDate', w.release_date,
            'Studio', st.name,
            'IsFavorite', w.is_favorite,
            'CustomTags', coalesce((
                SELECT jsonb_agg(ct.name ORDER BY wct.created_at, ct.id)
                FROM work_custom_tags wct
                JOIN custom_tags ct ON ct.id = wct.tag_id
                WHERE wct.work_id = w.id
            ), '[]'::jsonb),
            'HasPoster', EXISTS (SELECT 1 FROM media_images mi WHERE mi.work_id=w.id AND mi.kind IN ('poster','thumb','preview_still') AND mi.status='ready'),
            'PosterRevision', (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind IN ('poster','thumb','preview_still') AND mi.status='ready' ORDER BY CASE mi.kind WHEN 'poster' THEN 0 WHEN 'thumb' THEN 1 ELSE 2 END, mi.position ASC LIMIT 1),
            'HasPreview', EXISTS (SELECT 1 FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='preview' AND mi.status='ready'),
            'PreviewRevision', (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='preview' AND mi.status='ready' LIMIT 1),
            'MediaSourceCount', (SELECT count(DISTINCT v.id) FROM media_versions v JOIN active_files f ON f.version_id=v.id WHERE v.work_id=w.id AND f.part_no=1),
            'MediaSources', coalesce((
                SELECT jsonb_agg(jsonb_build_object('Id', 'src_' || f.id, 'Version', v.label, 'PartNumber', f.part_no) ORDER BY v.priority DESC, v.id)
                FROM media_versions v
                JOIN active_files f ON f.version_id=v.id AND f.part_no=1
                WHERE v.work_id=w.id
            ), '[]'::jsonb),
            'ScrapeStatus', (SELECT status FROM scrape_tasks t WHERE t.work_id=w.id ORDER BY t.id DESC LIMIT 1),
            'ScrapeError', (SELECT error_kind FROM scrape_tasks t WHERE t.work_id=w.id ORDER BY t.id DESC LIMIT 1),
            'UserData', jsonb_build_object(
                'Played', EXISTS (
                    SELECT 1 FROM media_versions v
                    JOIN play_histories h ON h.version_id=v.id
                    WHERE v.work_id=w.id AND h.user_id=$5 AND h.is_played
                ),
                'IsFavorite', w.is_favorite,
                'PlaybackPositionTicks', coalesce((
                    SELECT h.position_ticks FROM play_histories h
                    JOIN media_versions v ON v.id=h.version_id
                    WHERE v.work_id=w.id AND h.user_id=$5
                    ORDER BY h.last_played_at DESC LIMIT 1
                ), 0)
            )
         )
         FROM media_works w
         LEFT JOIN studios st ON st.id = w.studio_id
         WHERE ($1 = 'all' OR w.publication_state = $1)
           AND (NOT $6 OR w.is_favorite)
           AND ($7 = '' OR EXISTS (
               SELECT 1 FROM work_custom_tags wct
               JOIN custom_tags ct ON ct.id = wct.tag_id
               WHERE wct.work_id = w.id AND (ct.norm_key = lower($7) OR ct.name = $7)
           ))
           AND (
               $8 = ''
               OR ($8 = 'unidentified' AND w.content_type = 'unidentified')
               OR ($8 = 'preview' AND EXISTS (
                   SELECT 1 FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='preview' AND mi.status='ready'
               ))
               OR ($8 = 'unplayed' AND NOT EXISTS (
                   SELECT 1 FROM media_versions v
                   JOIN play_histories h ON h.version_id=v.id
                   WHERE v.work_id=w.id AND h.user_id=$5 AND h.is_played
               ))
           )
           AND ($11::text IS NULL OR EXISTS (
               SELECT 1 FROM media_versions v
               JOIN active_files pf ON pf.version_id = v.id
               WHERE v.work_id = w.id AND pf.part_no = 1
                 AND {} = $11
           ))
           AND EXISTS (
               SELECT 1 FROM media_versions v
               JOIN active_files f ON f.version_id = v.id
               WHERE v.work_id = w.id
           )
           AND (
               strpos(lower(w.number), lower($2)) > 0
               OR strpos(lower(w.title), lower($2)) > 0
               OR strpos(lower(coalesce(w.original_title, '')), lower($2)) > 0
               OR EXISTS (
                   SELECT 1 FROM work_actors wa
                   JOIN actor_aliases aa ON aa.actor_id = wa.actor_id
                   WHERE wa.work_id = w.id AND strpos(lower(aa.alias), lower($2)) > 0
               )
               OR EXISTS (
                   SELECT 1 FROM work_custom_tags wct
                   JOIN custom_tags ct ON ct.id = wct.tag_id
                   WHERE wct.work_id = w.id AND strpos(lower(ct.name), lower($2)) > 0
               )
           )
         ORDER BY
           CASE WHEN $9 = 'favorite' THEN (CASE WHEN w.is_favorite THEN 0 ELSE 1 END) ELSE 0 END ASC,
           CASE WHEN $9 = 'favorite' THEN w.favorited_at ELSE NULL END DESC NULLS LAST,
           CASE WHEN $9 = 'played' THEN (
               SELECT max(h.last_played_at) FROM media_versions v
               JOIN play_histories h ON h.version_id=v.id
               WHERE v.work_id=w.id AND h.user_id=$5
           ) ELSE NULL END DESC NULLS LAST,
           CASE WHEN $9 = 'random' THEN md5(w.id::text || ':' || $10) ELSE '' END ASC,
           w.updated_at DESC, w.id DESC
         OFFSET $3 LIMIT $4",
        library::SUBLIB_SQL_FROM_FILES
    );
    let rows: Vec<Value> = sqlx::query_scalar(&rows_sql)
        .bind(state)
        .bind(term)
        .bind(i64::from(start))
        .bind(i64::from(limit))
        .bind(owner.id)
        .bind(favorite_only)
        .bind(tag_filter)
        .bind(quick_filter)
        .bind(sort_mode)
        .bind(seed)
        .bind(sublib_raw.as_deref())
        .fetch_all(&app.db)
        .await?;

    Ok(Json(json!({
        "Items": rows,
        "StartIndex": start,
        "TotalRecordCount": total
    })))
}

async fn work_detail(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(raw_id): Path<String>,
) -> Result<Json<Value>> {
    let work_id = parse_work_id(&raw_id)?;
    let base: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'Id', 'work_' || w.id,
            'WorkId', w.id,
            'Number', w.number,
            'Name', w.title,
            'OriginalTitle', w.original_title,
            'Overview', w.plot,
            'ContentType', w.content_type,
            'PublicationState', w.publication_state,
            'ReleaseDate', w.release_date,
            'RuntimeMinutes', CASE WHEN w.runtime_sec IS NOT NULL THEN w.runtime_sec / 60 ELSE NULL END,
            'Studio', st.name,
            'Publisher', pub.name,
            'Series', se.name,
            'Directors', w.directors,
            'Scores', w.scores,
            'ExternalIds', w.external_ids,
            'SourceUrls', w.source_urls,
            'MetadataRevision', w.metadata_revision,
            'IsFavorite', w.is_favorite,
            'CustomTags', coalesce((SELECT jsonb_agg(ct.name ORDER BY wct.created_at, ct.id)
                                      FROM work_custom_tags wct JOIN custom_tags ct ON ct.id=wct.tag_id WHERE wct.work_id=w.id), '[]'::jsonb),
            'Actors', coalesce((SELECT jsonb_agg(jsonb_build_object('name', a.name, 'gender', wa.gender) ORDER BY wa.position)
                                FROM work_actors wa JOIN actors a ON a.id=wa.actor_id WHERE wa.work_id=w.id), '[]'::jsonb),
            'Tags', coalesce((SELECT jsonb_agg(t.name ORDER BY t.id)
                              FROM work_tags wt JOIN tags t ON t.id=wt.tag_id WHERE wt.work_id=w.id), '[]'::jsonb),
            'Images', coalesce((SELECT jsonb_agg(jsonb_build_object('kind', mi.kind, 'position', mi.position, 'site', mi.source_site, 'revision', mi.revision) ORDER BY mi.kind, mi.position)
                                FROM media_images mi WHERE mi.work_id=w.id AND mi.status='ready'), '[]'::jsonb),
            'Fields', coalesce((SELECT jsonb_agg(jsonb_build_object('field', wf.field, 'sources', wf.sources, 'locked', wf.locked, 'locked_value', wf.locked_value) ORDER BY wf.field)
                                FROM work_fields wf WHERE wf.work_id=w.id), '[]'::jsonb),
            'Snapshots', coalesce((SELECT jsonb_agg(jsonb_build_object('site', ss.site, 'language', ss.language, 'fetched_at', ss.fetched_at) ORDER BY ss.site)
                                   FROM scrape_snapshots ss WHERE ss.work_id=w.id), '[]'::jsonb),
            'ScrapeTask', (SELECT jsonb_build_object('id', t.id, 'kind', t.kind, 'status', t.status, 'attempts', t.attempts, 'error_kind', t.error_kind, 'results', t.results, 'updated_at', t.updated_at)
                           FROM scrape_tasks t WHERE t.work_id=w.id ORDER BY t.id DESC LIMIT 1)
         )
         FROM media_works w
         LEFT JOIN studios st ON st.id=w.studio_id
         LEFT JOIN studios pub ON pub.id=w.publisher_id
         LEFT JOIN series se ON se.id=w.series_id
         WHERE w.id=$1",
    )
    .bind(work_id)
    .fetch_optional(&app.db)
    .await?;

    let Some(mut data) = base else {
        return Err(MISSING);
    };

    let parts: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'Id', 'src_' || f.id,
            'FileId', f.id,
            'Name', CASE WHEN greatest(v.expected_parts, (SELECT max(part_no) FROM media_files mf WHERE mf.version_id=v.id)) > 1
                         THEN v.label || ' · 第 ' || f.part_no || ' / ' || greatest(v.expected_parts, (SELECT max(part_no) FROM media_files mf WHERE mf.version_id=v.id)) || ' 段'
                         ELSE v.label END,
            'Version', v.label,
            'PartNumber', f.part_no,
            'Container', f.container,
            'Size', f.size_bytes,
            'Definition', f.definition,
            'SubtitleInName', f.subtitle_in_name,
            'Path', f.logical_path,
            'Subtitles', coalesce((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', s.id,
                    'source', s.source,
                    'language', s.language,
                    'format', s.format,
                    'index', s.track_order + 2,
                    'title', coalesce(s.logical_path, s.source || ' (' || s.language || ')')
                ) ORDER BY s.track_order)
                FROM media_subtitles s WHERE s.file_id=f.id
            ), '[]'::jsonb),
            'UserData', jsonb_build_object(
                'PlaybackPositionTicks', coalesce(h.position_ticks, 0),
                'Played', coalesce(h.is_played, false)
            )
         )
         FROM media_versions v
         JOIN active_files af ON af.version_id=v.id
         JOIN media_files f ON f.id=af.id
         LEFT JOIN play_histories h ON h.version_id=v.id AND h.part_no=f.part_no AND h.user_id=$2
         WHERE v.work_id=$1
         ORDER BY v.priority DESC, v.id ASC, f.part_no ASC",
    )
    .bind(work_id)
    .bind(owner.id)
    .fetch_all(&app.db)
    .await?;

    data["Parts"] = Value::Array(parts);
    Ok(Json(data))
}

#[derive(Deserialize)]
struct ScrapeRequest {
    #[serde(default = "default_scrape_kind")]
    kind: String,
}
fn default_scrape_kind() -> String {
    "scrape".into()
}

async fn enqueue_task(app: &App, work_id: i64, kind: &str) -> Result<i64> {
    if !matches!(kind, "scrape" | "force" | "aggregate") {
        return Err(BAD);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO scrape_tasks(work_id, kind, status, next_run_at, updated_at)
         VALUES($1, $2, 'queued', now(), now())
         ON CONFLICT(work_id, kind) WHERE work_id IS NOT NULL AND status IN ('queued','running','retry_wait')
         DO UPDATE SET next_run_at=now(), updated_at=now()
         RETURNING id",
    )
    .bind(work_id)
    .bind(kind)
    .fetch_one(&app.db)
    .await?;
    app.scrape_notify.notify_one();
    Ok(id)
}

async fn trigger_scrape(
    State(app): State<App>,
    Path(raw_id): Path<String>,
    Json(req): Json<ScrapeRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    let work_id = parse_work_id(&raw_id)?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM media_works WHERE id=$1)")
        .bind(work_id)
        .fetch_one(&app.db)
        .await?;
    if !exists {
        return Err(MISSING);
    }
    let task_id = enqueue_task(&app, work_id, &req.kind).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"task_id": task_id, "kind": req.kind}))))
}

#[derive(Deserialize)]
struct FieldLockRequest {
    field: String,
    locked: bool,
    #[serde(default)]
    value: Option<Value>,
}

async fn update_field_lock(
    State(app): State<App>,
    Path(raw_id): Path<String>,
    Json(req): Json<FieldLockRequest>,
) -> Result<Json<Value>> {
    let work_id = parse_work_id(&raw_id)?;
    if !matches!(
        req.field.as_str(),
        "title"
            | "original_title"
            | "plot"
            | "release"
            | "studio"
            | "publisher"
            | "series"
            | "runtime"
            | "actors"
            | "tags"
            | "directors"
    ) {
        return Err(BAD);
    }
    sqlx::query(
        "INSERT INTO work_fields(work_id, field, sources, locked, locked_value, updated_at)
         VALUES($1, $2, '[]'::jsonb, $3, $4, now())
         ON CONFLICT(work_id, field) DO UPDATE SET
           locked = $3,
           locked_value = CASE WHEN $3 THEN coalesce($4, work_fields.locked_value) ELSE NULL END,
           updated_at = now()",
    )
    .bind(work_id)
    .bind(&req.field)
    .bind(req.locked)
    .bind(&req.value)
    .execute(&app.db)
    .await?;

    let task_id = enqueue_task(&app, work_id, "aggregate").await?;
    Ok(Json(json!({"ok": true, "task_id": task_id})))
}

#[derive(Deserialize)]
struct RenumberRequest {
    number: String,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    merge: bool,
}

async fn renumber_work(
    State(app): State<App>,
    Path(raw_id): Path<String>,
    Json(req): Json<RenumberRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    let work_id = parse_work_id(&raw_id)?;
    let number = recognizer::normalize(&req.number)
        .unwrap_or_else(|| req.number.trim().to_ascii_uppercase());
    if number.is_empty() {
        return Err(BAD);
    }
    let key = recognizer::number_key(&number);
    let kind = req
        .content_type
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| recognizer::classify(&number))
        .to_owned();

    let mut tx = app.db.begin().await?;
    let existing: Option<i64> =
        sqlx::query_scalar("SELECT id FROM media_works WHERE number_key=$1 AND id<>$2")
            .bind(&key)
            .bind(work_id)
            .fetch_optional(&mut *tx)
            .await?;

    if let Some(target_id) = existing {
        if !req.merge {
            return Ok((
                StatusCode::CONFLICT,
                Json(json!({
                    "conflict_work_id": target_id,
                    "number": number,
                    "message": "目标番号已存在，确认合并后将迁移当前作品的全部版本"
                })),
            ));
        }
        sqlx::query(
            "UPDATE media_versions SET work_id=$2, version_key=version_key || '_m' || $1
             WHERE work_id=$1",
        )
        .bind(work_id)
        .bind(target_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO work_custom_tags(work_id, tag_id)
             SELECT $2, tag_id FROM work_custom_tags WHERE work_id=$1
             ON CONFLICT DO NOTHING",
        )
        .bind(work_id)
        .bind(target_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO user_favorites(user_id, work_id, created_at)
             SELECT user_id, $2, created_at FROM user_favorites WHERE work_id = $1
             ON CONFLICT DO NOTHING",
        )
        .bind(work_id)
        .bind(target_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE media_works SET is_favorite = is_favorite OR coalesce((SELECT is_favorite FROM media_works WHERE id=$1), false) WHERE id=$2",
        )
        .bind(work_id)
        .bind(target_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM media_works WHERE id=$1")
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let task_id = enqueue_task(&app, target_id, "scrape").await?;
        return Ok((
            StatusCode::OK,
            Json(json!({"work_id": target_id, "merged": true, "task_id": task_id})),
        ));
    }

    let updated = sqlx::query(
        "UPDATE media_works SET number=$2, number_key=$3, content_type=$4, updated_at=now() WHERE id=$1",
    )
    .bind(work_id)
    .bind(&number)
    .bind(&key)
    .bind(&kind)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(MISSING);
    }
    sqlx::query("DELETE FROM scrape_snapshots WHERE work_id=$1")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let task_id = enqueue_task(&app, work_id, "force").await?;
    Ok((
        StatusCode::OK,
        Json(json!({"work_id": work_id, "number": number, "task_id": task_id})),
    ))
}

async fn list_tasks(State(app): State<App>) -> Result<Json<Vec<Value>>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id', t.id,
            'work_id', t.work_id,
            'number', w.number,
            'title', w.title,
            'content_type', w.content_type,
            'publication_state', w.publication_state,
            'kind', t.kind,
            'status', t.status,
            'attempts', t.attempts,
            'error_kind', t.error_kind,
            'results', t.results,
            'next_run_at', t.next_run_at,
            'updated_at', t.updated_at
         )
         FROM scrape_tasks t
         JOIN media_works w ON w.id=t.work_id
         ORDER BY CASE WHEN t.status IN ('running','queued','retry_wait') THEN 0 ELSE 1 END, t.updated_at DESC, t.id DESC
         LIMIT 100",
    )
    .fetch_all(&app.db)
    .await?;
    Ok(Json(rows))
}

async fn retry_task(State(app): State<App>, Path(task_id): Path<i64>) -> Result<Json<Value>> {
    let res = sqlx::query(
        "UPDATE scrape_tasks
         SET status='queued', attempts=0, error_kind=NULL, next_run_at=now(), lease_until=NULL, updated_at=now()
         WHERE id=$1 AND status IN ('failed', 'retry_wait', 'succeeded')",
    )
    .bind(task_id)
    .execute(&app.db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(MISSING);
    }
    app.scrape_notify.notify_one();
    Ok(Json(json!({"ok": true})))
}

async fn rescrape_all(State(app): State<App>) -> Result<Json<Value>> {
    let inserted = sqlx::query(
        "INSERT INTO scrape_tasks(work_id, kind, status)
         SELECT w.id, 'force', 'queued'
         FROM media_works w
         WHERE coalesce(w.content_type, '') <> 'unidentified'
           AND EXISTS (
               SELECT 1 FROM media_versions v
               JOIN active_files f ON f.version_id = v.id
               WHERE v.work_id = w.id
           )
         ON CONFLICT DO NOTHING",
    )
    .execute(&app.db)
    .await?;
    app.scrape_notify.notify_one();
    Ok(Json(json!({"queued": inserted.rows_affected()})))
}

async fn search_subtitles(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(file_id): Path<i64>,
) -> Result<Json<Value>> {
    let row: Option<(String, Option<i32>, Option<i64>)> = sqlx::query_as(
        "SELECT w.number, f.part_no, h.runtime_ticks
         FROM active_files f
         JOIN media_versions v ON v.id=f.version_id
         JOIN media_works w ON w.id=v.work_id
         LEFT JOIN play_histories h ON h.version_id=f.version_id AND h.part_no=f.part_no AND h.user_id=$2
         WHERE f.id=$1",
    )
    .bind(file_id)
    .bind(owner.id)
    .fetch_optional(&app.db)
    .await?;
    let Some((number, part_no, runtime_ticks)) = row else {
        return Err(MISSING);
    };
    let runtime_sec = runtime_ticks.filter(|t| *t > 0).map(|t| t / 10_000_000);
    let candidates = subtitles::search_online(&app, &number, part_no, runtime_sec).await;
    Ok(Json(json!({
        "number": number,
        "part_no": part_no,
        "file_runtime_sec": runtime_sec,
        "candidates": candidates
    })))
}

#[derive(Deserialize)]
struct BindSubtitleRequest {
    candidate_id: String,
}

async fn bind_subtitle(
    State(app): State<App>,
    Path(file_id): Path<i64>,
    Json(req): Json<BindSubtitleRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    subtitles::bind_online(&app, file_id, &req.candidate_id).await?;
    Ok(Json(json!({"ok": true})))
}

async fn get_scraping_settings(State(app): State<App>) -> Result<Json<Value>> {
    let cfg = net::load_config(&app.db)
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR))?;
    Ok(Json(cfg.redacted_view()))
}

async fn save_scraping_settings(
    State(app): State<App>,
    Json(cfg): Json<ScrapingNetworkConfig>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let saved = net::save_config(&app.db, cfg)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    app.image_client_cache_enabled.store(
        saved.image_client_cache_enabled,
        std::sync::atomic::Ordering::Relaxed,
    );
    Ok(Json(saved.redacted_view()))
}

async fn sync_settings_response(
    app: &App,
    cfg: scanner::SyncScheduleConfig,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let last_started_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT max(sr.started_at)
         FROM scan_runs sr
         JOIN scan_roots r ON r.id = sr.root_id
         WHERE r.enabled",
    )
    .fetch_optional(&app.db)
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .flatten();
    Ok(Json(json!({
        "enabled": cfg.enabled,
        "interval_minutes": cfg.interval_minutes,
        "last_started_at": last_started_at
    })))
}

async fn get_sync_settings(
    State(app): State<App>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let cfg = scanner::load_sync_schedule(&app.db)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    sync_settings_response(&app, cfg).await
}

async fn save_sync_settings(
    State(app): State<App>,
    Json(cfg): Json<scanner::SyncScheduleConfig>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let saved = scanner::save_sync_schedule(&app.db, cfg)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    app.sync_notify.notify_one();
    sync_settings_response(&app, saved).await
}

async fn get_cache_stats(
    State(app): State<App>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let cfg = net::load_config(&app.db)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let stats = images::collect_cache_stats(&app.db, &cfg)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(stats)))
}

#[derive(Deserialize, Default)]
struct CacheCleanupRequest {
    #[serde(default)]
    mode: String,
}

async fn run_cache_cleanup(
    State(app): State<App>,
    Json(req): Json<CacheCleanupRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let cfg = net::load_config(&app.db)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let evict_quota = req.mode.trim().eq_ignore_ascii_case("evict");
    let report = images::cleanup_cache(&app.db, &cfg, evict_quota)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(report)))
}

#[derive(Deserialize, Default)]
struct TestNetworkRequest {
    #[serde(default)]
    site: Option<String>,
}

async fn test_scraping_settings(
    State(app): State<App>,
    Json(req): Json<TestNetworkRequest>,
) -> Result<Json<Value>> {
    let cfg = net::load_config(&app.db)
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR))?;
    let client = NetClient::new(cfg);
    let targets: Vec<&str> = match req.site.as_deref() {
        Some(s) if SITE_ORDER.contains(&s) => vec![SITE_ORDER.iter().copied().find(|x| *x == s).unwrap()],
        _ => SITE_ORDER.to_vec(),
    };
    let futs = targets
        .into_iter()
        .map(|s| sites::check_connectivity(&client, s));
    let results = futures_util::future::join_all(futs).await;
    Ok(Json(json!({"results": results})))
}

#[derive(Deserialize, Default)]
struct FavoriteRequest {
    #[serde(default)]
    favorite: Option<bool>,
}

async fn toggle_favorite(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(raw_id): Path<String>,
    Json(req): Json<FavoriteRequest>,
) -> Result<Json<Value>> {
    let work_id = parse_work_id(&raw_id)?;
    let mut tx = app.db.begin().await?;
    let next: Option<bool> = sqlx::query_scalar(
        "UPDATE media_works
         SET is_favorite = coalesce($2, NOT is_favorite),
             favorited_at = CASE WHEN coalesce($2, NOT is_favorite) THEN coalesce(favorited_at, now()) ELSE NULL END
         WHERE id = $1
         RETURNING is_favorite",
    )
    .bind(work_id)
    .bind(req.favorite)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(is_favorite) = next else {
        return Err(MISSING);
    };
    if is_favorite {
        sqlx::query("INSERT INTO user_favorites(user_id, work_id) VALUES($1, $2) ON CONFLICT DO NOTHING")
            .bind(owner.id)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("DELETE FROM user_favorites WHERE user_id = $1 AND work_id = $2")
            .bind(owner.id)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "work_id": work_id, "is_favorite": is_favorite })))
}

#[derive(Deserialize, Default)]
struct CustomTagsRequest {
    #[serde(default)]
    add: Option<String>,
    #[serde(default)]
    remove: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
}

async fn insert_custom_tag(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    work_id: i64,
    raw_name: &str,
) -> sqlx::Result<()> {
    let name = raw_name.trim();
    if name.is_empty() {
        return Ok(());
    }
    let norm = name.to_lowercase();
    let tag_id: i64 = sqlx::query_scalar(
        "INSERT INTO custom_tags(name, norm_key) VALUES($1, $2)
         ON CONFLICT(norm_key) DO UPDATE SET name = custom_tags.name
         RETURNING id",
    )
    .bind(name)
    .bind(&norm)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query("INSERT INTO work_custom_tags(work_id, tag_id) VALUES($1, $2) ON CONFLICT DO NOTHING")
        .bind(work_id)
        .bind(tag_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn update_custom_tags(
    State(app): State<App>,
    Path(raw_id): Path<String>,
    Json(req): Json<CustomTagsRequest>,
) -> Result<Json<Value>> {
    let work_id = parse_work_id(&raw_id)?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM media_works WHERE id=$1)")
        .bind(work_id)
        .fetch_one(&app.db)
        .await?;
    if !exists {
        return Err(MISSING);
    }

    let mut tx = app.db.begin().await?;
    if let Some(full) = &req.tags {
        sqlx::query("DELETE FROM work_custom_tags WHERE work_id=$1")
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        for name in full {
            insert_custom_tag(&mut tx, work_id, name).await?;
        }
    }
    if let Some(add_name) = &req.add {
        insert_custom_tag(&mut tx, work_id, add_name).await?;
    }
    if let Some(rem_name) = &req.remove {
        let trimmed = rem_name.trim();
        if !trimmed.is_empty() {
            sqlx::query(
                "DELETE FROM work_custom_tags wct
                 USING custom_tags ct
                 WHERE wct.tag_id = ct.id AND wct.work_id = $1 AND (ct.norm_key = lower($2) OR ct.name = $2)",
            )
            .bind(work_id)
            .bind(trimmed)
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query(
        "DELETE FROM custom_tags ct WHERE NOT EXISTS (SELECT 1 FROM work_custom_tags wct WHERE wct.tag_id = ct.id)",
    )
    .execute(&mut *tx)
    .await?;
    let tags: Vec<String> = sqlx::query_scalar(
        "SELECT ct.name FROM work_custom_tags wct
         JOIN custom_tags ct ON ct.id = wct.tag_id
         WHERE wct.work_id = $1
         ORDER BY wct.created_at, ct.id",
    )
    .bind(work_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "work_id": work_id, "tags": tags })))
}

async fn list_custom_tags(State(app): State<App>) -> Result<Json<Value>> {
    let favorite_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM media_works w
         WHERE w.is_favorite
           AND EXISTS (SELECT 1 FROM media_versions v JOIN active_files f ON f.version_id = v.id WHERE v.work_id = w.id)",
    )
    .fetch_one(&app.db)
    .await?;
    let tags: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', ct.id, 'name', ct.name, 'count', count(wct.work_id))
         FROM custom_tags ct
         JOIN work_custom_tags wct ON wct.tag_id = ct.id
         JOIN media_works w ON w.id = wct.work_id
         WHERE EXISTS (SELECT 1 FROM media_versions v JOIN active_files f ON f.version_id = v.id WHERE v.work_id = w.id)
         GROUP BY ct.id
         ORDER BY count(wct.work_id) DESC, ct.name ASC",
    )
    .fetch_all(&app.db)
    .await?;
    let libraries: Vec<Value> = library::list_sublibraries(&app.db, false)
        .await?
        .into_iter()
        .map(|lib| json!({ "id": lib.id, "name": lib.name, "count": lib.count }))
        .collect();
    Ok(Json(json!({ "favorite_count": favorite_count, "tags": tags, "libraries": libraries })))
}

#[derive(Deserialize)]
struct BatchWorksRequest {
    work_ids: Vec<String>,
    #[serde(default)]
    favorite: Option<bool>,
    #[serde(default)]
    add_tag: Option<String>,
    #[serde(default)]
    remove_tag: Option<String>,
}

async fn batch_update_works(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Json(req): Json<BatchWorksRequest>,
) -> Result<Json<Value>> {
    let ids: Vec<i64> = req
        .work_ids
        .iter()
        .map(|s| parse_work_id(s))
        .collect::<Result<Vec<_>>>()?;
    if ids.is_empty() {
        return Ok(Json(json!({ "updated": 0 })));
    }
    let mut tx = app.db.begin().await?;
    if let Some(fav) = req.favorite {
        sqlx::query(
            "UPDATE media_works
             SET is_favorite = $2,
                 favorited_at = CASE WHEN $2 THEN coalesce(favorited_at, now()) ELSE NULL END
             WHERE id = ANY($1)",
        )
        .bind(&ids)
        .bind(fav)
        .execute(&mut *tx)
        .await?;
        if fav {
            sqlx::query(
                "INSERT INTO user_favorites(user_id, work_id)
                 SELECT $1, unnest($2::bigint[])
                 ON CONFLICT DO NOTHING",
            )
            .bind(owner.id)
            .bind(&ids)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("DELETE FROM user_favorites WHERE user_id = $1 AND work_id = ANY($2)")
                .bind(owner.id)
                .bind(&ids)
                .execute(&mut *tx)
                .await?;
        }
    }
    if let Some(add_name) = req.add_tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        for &wid in &ids {
            insert_custom_tag(&mut tx, wid, add_name).await?;
        }
    }
    if let Some(rem_name) = req.remove_tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(
            "DELETE FROM work_custom_tags wct
             USING custom_tags ct
             WHERE wct.tag_id = ct.id AND wct.work_id = ANY($1) AND (ct.norm_key = lower($2) OR ct.name = $2)",
        )
        .bind(&ids)
        .bind(rem_name)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM custom_tags ct WHERE NOT EXISTS (SELECT 1 FROM work_custom_tags wct WHERE wct.tag_id = ct.id)",
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "updated": ids.len() })))
}

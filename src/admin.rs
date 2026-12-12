//! P2 管理端 API：作品详情与刮削控制、字段锁与改号合并、任务队列、在线字幕候选与分站网络设置。

use crate::{
    auth::Owner,
    net::{self, NetClient, ScrapingNetworkConfig, SITE_ORDER},
    recognizer,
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
        .route("/works/:id", get(work_detail))
        .route("/works/:id/scrape", post(trigger_scrape))
        .route("/works/:id/fields", post(update_field_lock))
        .route("/works/:id/renumber", post(renumber_work))
        .route("/tasks", get(list_tasks))
        .route("/tasks/rescrape-all", post(rescrape_all))
        .route("/tasks/:id/retry", post(retry_task))
        .route("/files/:id/subtitles/search", get(search_subtitles))
        .route("/files/:id/subtitles/bind", post(bind_subtitle))
        .route(
            "/settings/scraping",
            get(get_scraping_settings).post(save_scraping_settings),
        )
        .route("/settings/scraping/test", post(test_scraping_settings))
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

    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM media_works w
         WHERE ($1 = 'all' OR w.publication_state = $1)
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
           )",
    )
    .bind(state)
    .bind(term)
    .fetch_one(&app.db)
    .await?;

    let rows: Vec<Value> = sqlx::query_scalar(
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
                'Played', false,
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
           )
         ORDER BY w.updated_at DESC, w.id DESC
         OFFSET $3 LIMIT $4",
    )
    .bind(state)
    .bind(term)
    .bind(i64::from(start))
    .bind(i64::from(limit))
    .bind(owner.id)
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
    Ok(Json(saved.redacted_view()))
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

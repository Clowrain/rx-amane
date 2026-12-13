use crate::{
    alist::Entry,
    path_hash,
    recognizer::{self, Recognition, SubtitleIndex},
    valid_name, App, Error, Result, BAD, MISSING,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

pub const SYNC_CONFIG_KEY: &str = "sync_schedule";

fn default_true() -> bool {
    true
}

fn default_sync_interval_minutes() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncScheduleConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_sync_interval_minutes")]
    pub interval_minutes: u32,
}

impl Default for SyncScheduleConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_minutes: default_sync_interval_minutes(),
        }
    }
}

impl SyncScheduleConfig {
    pub fn validate(&mut self) {
        self.interval_minutes = self.interval_minutes.clamp(5, 1440);
    }
}

pub async fn load_sync_schedule(db: &PgPool) -> anyhow::Result<SyncScheduleConfig> {
    let row: Option<sqlx::types::Json<SyncScheduleConfig>> =
        sqlx::query_scalar("SELECT value FROM system_configs WHERE key=$1")
            .bind(SYNC_CONFIG_KEY)
            .fetch_optional(db)
            .await?;
    let mut cfg = row.map(|j| j.0).unwrap_or_default();
    cfg.validate();
    Ok(cfg)
}

pub async fn save_sync_schedule(
    db: &PgPool,
    mut cfg: SyncScheduleConfig,
) -> anyhow::Result<SyncScheduleConfig> {
    cfg.validate();
    sqlx::query(
        "INSERT INTO system_configs(key,value,updated_at) VALUES($1,$2,now())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=now()",
    )
    .bind(SYNC_CONFIG_KEY)
    .bind(sqlx::types::Json(&cfg))
    .execute(db)
    .await?;
    Ok(cfg)
}

fn compute_next_auto_sync_delay(
    last_started: Option<DateTime<Utc>>,
    interval_minutes: u32,
    now: DateTime<Utc>,
) -> Duration {
    let interval = ChronoDuration::minutes(i64::from(interval_minutes.clamp(5, 1440)));
    match last_started {
        None => Duration::from_secs(15),
        Some(prev) => {
            let due = prev + interval;
            if due <= now {
                Duration::from_secs(5)
            } else {
                (due - now).to_std().unwrap_or_else(|_| Duration::from_secs(60))
            }
        }
    }
}

pub fn spawn_auto_sync(app: App) {
    tokio::spawn(async move {
        // 服务刚启动时等待数据库与小雅 AList 就绪后再进入定时循环。
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            let cfg = load_sync_schedule(&app.db).await.unwrap_or_default();
            if !cfg.enabled {
                app.sync_notify.notified().await;
                continue;
            }
            let last_started: Option<DateTime<Utc>> = sqlx::query_scalar(
                "SELECT max(sr.started_at)
                 FROM scan_runs sr
                 JOIN scan_roots r ON r.id = sr.root_id
                 WHERE r.enabled",
            )
            .fetch_optional(&app.db)
            .await
            .ok()
            .flatten();

            let delay = compute_next_auto_sync_delay(last_started, cfg.interval_minutes, Utc::now());
            tokio::select! {
                _ = tokio::time::sleep(delay) => {
                    match trigger_all_enabled_scans(&app).await {
                        Ok(started) if started > 0 => {
                            println!("[AUTO SYNC] 已按 {} 分钟周期自动触发 {started} 个根目录增量同步", cfg.interval_minutes);
                        }
                        Ok(_) => {}
                        Err(err) => {
                            eprintln!("[AUTO SYNC] 定时增量同步触发失败: {}", err.0);
                        }
                    }
                }
                _ = app.sync_notify.notified() => {}
            }
        }
    });
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/roots", get(roots))
        .route("/roots/scan-all", post(scan_all))
        .route("/roots/:id/scan", post(scan))
        .route("/pending", get(pending))
        .route("/files/:id/bind", post(bind))
}

async fn roots(State(app): State<App>) -> Result<Json<Vec<Value>>> {
    Ok(Json(sqlx::query_scalar("SELECT jsonb_build_object('id',r.id,'path',r.logical_path,'run',to_jsonb(s))
        FROM scan_roots r LEFT JOIN LATERAL (SELECT * FROM scan_runs WHERE root_id=r.id ORDER BY id DESC LIMIT 1) s ON true
        WHERE r.enabled ORDER BY r.id").fetch_all(&app.db).await?))
}

async fn pending(State(app): State<App>) -> Result<Json<Vec<Value>>> {
    Ok(Json(sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id',f.id,'path',f.logical_path,'size',f.size_bytes,'state',f.match_state,
            'candidates',f.candidates,'reason',f.match_reason,'detected_part',f.detected_part,
            'definition',f.definition,'subtitle_in_name',f.subtitle_in_name
        ) FROM active_files af JOIN media_files f ON f.id=af.id WHERE f.version_id IS NULL ORDER BY f.logical_path",
    ).fetch_all(&app.db).await?))
}

#[derive(Deserialize)]
struct Binding {
    number: String,
    version: String,
    part: i32,
    expected_parts: Option<i32>,
}

async fn bind(
    State(app): State<App>,
    Path(id): Path<i64>,
    Json(b): Json<Binding>,
) -> Result<Json<Value>> {
    let number = recognizer::normalize(&b.number).unwrap_or_else(|| b.number.trim().to_uppercase());
    let number_key = recognizer::number_key(&number);
    let label = b.version.trim();
    if number.is_empty()
        || label.is_empty()
        || b.part < 1
        || b.expected_parts.is_some_and(|p| p < b.part)
    {
        return Err(BAD);
    }
    let mut tx = app.db.begin().await?;
    let work:i64=sqlx::query_scalar("INSERT INTO media_works(number,number_key,title,content_type,publication_state) VALUES($1,$2,$1,$3,'published')
        ON CONFLICT(number_key) DO UPDATE SET publication_state='published',updated_at=now() RETURNING id")
        .bind(&number).bind(&number_key).bind(recognizer::classify(&number)).fetch_one(&mut *tx).await?;
    let version:i64=sqlx::query_scalar("INSERT INTO media_versions(work_id,version_key,label,expected_parts) VALUES($1,$2,$2,$3)
        ON CONFLICT(work_id,version_key) DO UPDATE SET expected_parts=greatest(media_versions.expected_parts,excluded.expected_parts)
        RETURNING id").bind(work).bind(label).bind(b.expected_parts).fetch_one(&mut *tx).await?;
    let changed = sqlx::query(
        "UPDATE media_files SET version_id=$1,part_no=$2,match_state='bound',binding_locked=true,match_reason=NULL
        WHERE id=$3 AND version_id IS NULL AND id IN (SELECT id FROM active_files)",
    )
    .bind(version)
    .bind(b.part)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if e.as_database_error()
            .is_some_and(|d| d.is_unique_violation())
        {
            Error(StatusCode::CONFLICT)
        } else {
            e.into()
        }
    })?;
    if changed.rows_affected() != 1 {
        return Err(MISSING);
    }
    tx.commit().await?;
    Ok(Json(
        json!({"ItemId":format!("work_{work}"),"MediaSourceId":format!("src_{id}")}),
    ))
}

pub(crate) async fn trigger_root_scan(app: &App, root: i64) -> Result<Option<i64>> {
    let Some((run, dir)) = sqlx::query_as::<_, (i64, String)>(
        "WITH started AS (
        INSERT INTO scan_runs(root_id,source_revision,status)
        SELECT id,source_revision,'running' FROM scan_roots WHERE id=$1 AND enabled
        ON CONFLICT DO NOTHING RETURNING id,root_id)
        SELECT s.id,r.logical_path FROM started s JOIN scan_roots r ON r.id=s.root_id",
    )
    .bind(root)
    .fetch_optional(&app.db)
    .await?
    else {
        return Ok(None);
    };
    let app_bg = app.clone();
    tokio::spawn(async move {
        if let Err(kind) = traverse(&app_bg, root, run, dir).await {
            let _=sqlx::query("UPDATE scan_runs SET status=CASE WHEN scanned_count>0 THEN 'partial' ELSE 'failed' END,
                failure_kind=$2,finished_at=now() WHERE id=$1 AND status='running'")
                .bind(run).bind(kind).execute(&app_bg.db).await;
        }
    });
    Ok(Some(run))
}

pub(crate) async fn trigger_all_enabled_scans(app: &App) -> Result<usize> {
    let root_ids: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM scan_roots WHERE enabled ORDER BY id")
            .fetch_all(&app.db)
            .await?;
    let mut started = 0usize;
    for root in root_ids {
        if trigger_root_scan(app, root).await?.is_some() {
            started += 1;
        }
    }
    Ok(started)
}

async fn scan(State(app): State<App>, Path(root): Path<i64>) -> Result<(StatusCode, Json<Value>)> {
    let run = trigger_root_scan(&app, root)
        .await?
        .ok_or(Error(StatusCode::CONFLICT))?;
    Ok((StatusCode::ACCEPTED, Json(json!({"run":run}))))
}

async fn scan_all(State(app): State<App>) -> Result<Json<Value>> {
    let started = trigger_all_enabled_scans(&app).await?;
    Ok(Json(json!({ "started": started })))
}

type ScanResult<T> = std::result::Result<T, &'static str>;

async fn traverse(app: &App, root: i64, run: i64, root_dir: String) -> ScanResult<()> {
    let mut dirs = vec![root_dir.clone()];
    let mut tracks = Vec::new();
    let mut recognized: Vec<(i64, Recognition)> = Vec::new();
    while let Some(dir) = dirs.pop() {
        let mut names = HashSet::new();
        let mut sub_index = SubtitleIndex::default();
        let mut subs = Vec::new();
        let mut total = None;
        for page in 1..=i32::MAX {
            let data = app
                .alist
                .list(&dir, page, app.alist.page_size)
                .await
                .map_err(|_| "list")?;
            if total.replace(data.total).is_some_and(|n| n != data.total) {
                return Err("total_changed");
            }
            let entries = match data.content {
                Some(entries) => entries,
                None if page == 1
                    && data.total == 0
                    && data.provider.as_deref() == Some("Local") =>
                {
                    vec![]
                }
                None => return Err("missing_content"),
            };
            if entries.is_empty() && data.total != 0
                || names.len() + entries.len() > data.total
                || entries.len() > app.alist.page_size as usize
            {
                return Err("page_size");
            }
            let mut tx = app.db.begin().await.map_err(|_| "database")?;
            let mut count = 0;
            for entry in entries {
                if !valid_name(&entry.name) || !names.insert(entry.name.clone()) {
                    return Err("invalid_entry");
                }
                let path = format!("{dir}/{}", entry.name);
                if entry.is_dir {
                    dirs.push(path);
                    continue;
                }
                let Some((stem, ext)) = entry.name.rsplit_once('.') else {
                    continue;
                };
                let ext = ext.to_ascii_lowercase();
                match ext.as_str() {
                    "mp4" | "mkv" | "avi" | "mov" | "m4v" | "webm" | "ts" | "m2ts" | "wmv"
                    | "flv" | "mpg" | "mpeg" | "iso" => {
                        let info = recognizer::identify(&root_dir, &dir, stem);
                        let id = record(&mut tx, root, run, &path, &ext, &entry, &info)
                            .await
                            .map_err(|_| "database")?;
                        sub_index.add(id, stem, &info);
                        recognized.push((id, info));
                        count += 1;
                    }
                    "srt" | "vtt" | "ass" | "ssa" => subs.push((stem.to_lowercase(), path, ext)),
                    _ => (),
                }
            }
            sqlx::query("UPDATE scan_runs SET scanned_count=scanned_count+$2 WHERE id=$1")
                .bind(run)
                .bind(count as i64)
                .execute(&mut *tx)
                .await
                .map_err(|_| "database")?;
            tx.commit().await.map_err(|_| "database")?;
            if names.len() == data.total {
                break;
            }
            if page == i32::MAX {
                return Err("page_limit");
            }
        }
        // 必须看完整个目录，跨页同名视频不能按返回顺序抢占字幕。
        subs.sort();
        let mut order = HashMap::new();
        for (stem, path, ext) in subs {
            let (base, lang) = subtitle_stem(&stem);
            let Some(id) = sub_index.find(&root_dir, &dir, &stem, base) else {
                continue;
            };
            let index = order.entry(id).or_insert(0i32);
            tracks.push(json!({"file_id":id,"path":path,"hash":path_hash(&path),"lang":lang,"ext":ext,"idx":*index}));
            *index += 1;
        }
    }
    finish(app, root, run, tracks, recognized)
        .await
        .map_err(|_| "reconciliation")
}

fn subtitle_stem(name: &str) -> (&str, &str) {
    let Some((base, tag)) = name.rsplit_once(['.', '-', '_', ' ']) else {
        return (name, "und");
    };
    let language = match tag {
        "zh" | "zho" | "chi" | "中文" | "中字" => "zh",
        "chs" | "sc" | "简体" | "简中" => "zh-Hans",
        "cht" | "tc" | "繁体" | "繁中" => "zh-Hant",
        "en" | "eng" => "eng",
        "ja" | "jpn" => "jpn",
        "ko" | "kor" => "kor",
        "fr" | "fra" | "fre" => "fre",
        "de" | "deu" | "ger" => "ger",
        "es" | "spa" => "spa",
        _ => return (name, "und"),
    };
    (base, language)
}

async fn record(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    root: i64,
    run: i64,
    path: &str,
    ext: &str,
    entry: &Entry,
    info: &Recognition,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "INSERT INTO media_files(
            root_id,last_seen_run_id,logical_path,path_hash,container,size_bytes,modified_at,remote_id,
            candidates,match_reason,detected_part,definition,subtitle_in_name
        )
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
        ON CONFLICT(root_id,logical_path) DO UPDATE SET last_seen_run_id=$2,
          size_bytes=coalesce($6,media_files.size_bytes),modified_at=coalesce($7,media_files.modified_at),
          remote_id=coalesce($8,media_files.remote_id),
          candidates=$9,match_reason=CASE WHEN media_files.binding_locked THEN media_files.match_reason ELSE $10 END,
          detected_part=$11,definition=$12,subtitle_in_name=$13
        RETURNING id",
    )
    .bind(root)
    .bind(run)
    .bind(path)
    .bind(path_hash(path))
    .bind(ext)
    .bind(entry.size.filter(|s| *s > 0))
    .bind(entry.modified)
    .bind(
        entry
            .id
            .as_ref()
            .map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
    )
    .bind(&info.candidates)
    .bind(info.reason)
    .bind(info.part)
    .bind(&info.definition)
    .bind(info.subtitle_in_name)
    .fetch_one(&mut **tx)
    .await
}

fn title_from_path(logical_path: &str) -> String {
    let filename = logical_path.rsplit('/').next().unwrap_or(logical_path);
    let stem = filename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(filename)
        .trim();
    if stem.is_empty() {
        "未命名视频".to_owned()
    } else {
        stem.to_owned()
    }
}

/// 无法提取唯一番号或存在版本冲突时，不再拦截在待确认列表，而是以路径哈希直通入库上墙，
/// 不加入外网番号刮削队列；后续仍可在详情抽屉手动改号合并。
async fn bind_unidentified(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    file_id: i64,
    definition: Option<&str>,
) -> sqlx::Result<()> {
    let (logical_path, hash): (String, i64) =
        sqlx::query_as("SELECT logical_path, path_hash FROM media_files WHERE id=$1")
            .bind(file_id)
            .fetch_one(&mut **tx)
            .await?;
    let title = title_from_path(&logical_path);
    let number_key = format!("RAW_{:016X}", hash as u64);
    let label = definition.filter(|s| !s.is_empty()).unwrap_or("原盘");
    let work_id: i64 = sqlx::query_scalar(
        "INSERT INTO media_works(number,number_key,title,content_type,publication_state)
         VALUES('本地视频',$1,$2,'unidentified','published')
         ON CONFLICT(number_key) DO UPDATE SET updated_at=media_works.updated_at
         RETURNING id",
    )
    .bind(&number_key)
    .bind(&title)
    .fetch_one(&mut **tx)
    .await?;
    let version_id: i64 = sqlx::query_scalar(
        "INSERT INTO media_versions(work_id,version_key,label) VALUES($1,$2,$3)
         ON CONFLICT(work_id,version_key) DO UPDATE SET label=media_versions.label
         RETURNING id",
    )
    .bind(work_id)
    .bind(&number_key)
    .bind(label)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE media_files SET version_id=$2,part_no=1,match_state='bound',match_reason=NULL WHERE id=$1",
    )
    .bind(file_id)
    .bind(version_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn finish(
    app: &App,
    root: i64,
    run: i64,
    tracks: Vec<Value>,
    recognized: Vec<(i64, Recognition)>,
) -> sqlx::Result<()> {
    let mut tx = app.db.begin().await?;
    sqlx::query("SELECT s.id FROM scan_runs s JOIN scan_roots r ON r.id=s.root_id
        WHERE s.id=$1 AND r.id=$2 AND r.enabled AND s.status='running' AND s.source_revision=r.source_revision FOR UPDATE")
        .bind(run).bind(root).fetch_one(&mut *tx).await?;
    let mut expired: Vec<String> = sqlx::query_scalar(
        "UPDATE media_files SET availability='missing'
        WHERE root_id=$1 AND last_seen_run_id<>$2 AND availability='active' RETURNING logical_path",
    )
    .bind(root)
    .bind(run)
    .fetch_all(&mut *tx)
    .await?;
    // 旧路径重新出现时，人工补绑的有效文件仍优先占用原段位。
    sqlx::query("UPDATE media_files f SET version_id=NULL,part_no=NULL,match_state='review',binding_locked=false
        WHERE f.root_id=$1 AND f.last_seen_run_id=$2 AND f.availability='missing' AND EXISTS (
        SELECT 1 FROM media_files other WHERE other.version_id=f.version_id AND other.part_no=f.part_no
        AND (other.availability='active' OR (other.last_seen_run_id=$2 AND other.id<f.id)))")
        .bind(root).bind(run).execute(&mut *tx).await?;
    sqlx::query("UPDATE media_files SET availability='active' WHERE root_id=$1 AND last_seen_run_id=$2 AND availability='missing'")
        .bind(root).bind(run).execute(&mut *tx).await?;

    // 在新绑定前，先识别同一根目录下跨子目录移动的文件（如 从 待看 挪到 收藏），保留原作品映射、播放记录与在线字幕。
    let moved_expired = reconcile_moved_files(&mut tx, root, &recognized).await?;
    expired.extend(moved_expired);

    // 对未锁定且尚未绑定的有效文件执行自动归组与刮削入队。
    let mut works_to_scrape = Vec::<i64>::new();
    for (file_id, info) in recognized {
        let state: Option<(bool, Option<i64>)> = sqlx::query_as(
            "SELECT binding_locked, version_id FROM media_files WHERE id=$1 AND availability='active'",
        )
        .bind(file_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((locked, existing_version)) = state else {
            continue;
        };
        if locked || existing_version.is_some() {
            continue;
        }
        if info.reason.is_some() || info.candidates.len() != 1 {
            bind_unidentified(&mut tx, file_id, info.definition.as_deref()).await?;
            continue;
        }
        let number = &info.candidates[0];
        let key = recognizer::number_key(number);
        let work_id: i64 = sqlx::query_scalar(
            "INSERT INTO media_works(number,number_key,title,content_type,publication_state)
             VALUES($1,$2,$1,$3,'draft')
             ON CONFLICT(number_key) DO UPDATE SET updated_at=media_works.updated_at
             RETURNING id",
        )
        .bind(number)
        .bind(&key)
        .bind(info.kind)
        .fetch_one(&mut *tx)
        .await?;
        let version_id: i64 = sqlx::query_scalar(
            "INSERT INTO media_versions(work_id,version_key,label) VALUES($1,$2,$3)
             ON CONFLICT(work_id,version_key) DO UPDATE SET label=media_versions.label
             RETURNING id",
        )
        .bind(work_id)
        .bind(&info.version_key)
        .bind(&info.version_label)
        .fetch_one(&mut *tx)
        .await?;
        let part_no = info.part.unwrap_or(1);
        let conflict: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM media_files WHERE version_id=$1 AND part_no=$2 AND availability='active' AND id<>$3)",
        )
        .bind(version_id)
        .bind(part_no)
        .bind(file_id)
        .fetch_one(&mut *tx)
        .await?;
        if conflict {
            bind_unidentified(&mut tx, file_id, info.definition.as_deref()).await?;
            continue;
        }
        sqlx::query(
            "UPDATE media_files SET version_id=$2,part_no=$3,match_state='bound',match_reason=NULL WHERE id=$1",
        )
        .bind(file_id)
        .bind(version_id)
        .bind(part_no)
        .execute(&mut *tx)
        .await?;
        works_to_scrape.push(work_id);
    }
    for work_id in works_to_scrape {
        let has_metadata: bool = sqlx::query_scalar(
            "SELECT publication_state='published' AND metadata_revision>0 FROM media_works WHERE id=$1",
        )
        .bind(work_id)
        .fetch_one(&mut *tx)
        .await?;
        if !has_metadata {
            sqlx::query(
                "INSERT INTO scrape_tasks(work_id,kind,status) VALUES($1,'scrape','queued')
                 ON CONFLICT DO NOTHING",
            )
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    let removed:Vec<String>=sqlx::query_scalar("DELETE FROM media_subtitles s USING media_files f
        WHERE s.file_id=f.id AND f.root_id=$1 AND s.source='alist' AND NOT EXISTS (
        SELECT 1 FROM jsonb_to_recordset($2) t(file_id bigint,path text,idx int)
        WHERE t.file_id=s.file_id AND t.path=s.logical_path AND t.idx=s.track_order) RETURNING s.logical_path")
        .bind(root).bind(sqlx::types::Json(&tracks)).fetch_all(&mut *tx).await?;
    expired.extend(removed);
    // 暂时平移非网盘字幕的顺序，确保新增网盘外挂与保留的在线字幕永不冲突。
    sqlx::query("UPDATE media_subtitles s SET track_order=s.track_order+100000
        FROM media_files f WHERE s.file_id=f.id AND f.root_id=$1 AND s.source<>'alist' AND s.track_order<100000")
        .bind(root).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO media_subtitles(file_id,source,logical_path,path_hash,language,format,track_order)
        SELECT file_id,'alist',path,hash,lang,ext,idx FROM jsonb_to_recordset($1)
        t(file_id bigint,path text,hash bigint,lang text,ext text,idx int) ON CONFLICT(file_id,logical_path) DO NOTHING")
        .bind(sqlx::types::Json(&tracks)).execute(&mut *tx).await?;
    sqlx::query(
        "WITH ranked AS (
            SELECT s.id,
                   coalesce((SELECT max(a.track_order)+1 FROM media_subtitles a WHERE a.file_id=s.file_id AND a.source='alist'), 0)
                   + row_number() OVER (PARTITION BY s.file_id ORDER BY s.track_order, s.id) - 1 AS new_order
            FROM media_subtitles s
            JOIN media_files f ON f.id=s.file_id
            WHERE f.root_id=$1 AND s.source<>'alist'
        )
        UPDATE media_subtitles s SET track_order=ranked.new_order FROM ranked WHERE s.id=ranked.id",
    )
    .bind(root)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE scan_runs SET status='completed',finished_at=now() WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    app.scrape_notify.notify_one();
    for path in expired {
        app.alist.invalidate(path).await
    }
    Ok(())
}

async fn find_unique_missing_move_candidate(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    root: i64,
    remote_id: Option<&str>,
    size_bytes: Option<i64>,
    container: &str,
    file_name: &str,
) -> sqlx::Result<Option<(i64, String, i64, i32, bool)>> {
    if let Some(rid) = remote_id.map(str::trim).filter(|s| !s.is_empty()) {
        let by_remote: Vec<(i64, String, i64, i32, bool)> = sqlx::query_as(
            "SELECT id, logical_path, version_id, part_no, binding_locked
             FROM media_files
             WHERE root_id = $1
               AND availability = 'missing'
               AND version_id IS NOT NULL
               AND remote_id = $2
             LIMIT 2",
        )
        .bind(root)
        .bind(rid)
        .fetch_all(&mut **tx)
        .await?;
        if by_remote.len() == 1 {
            return Ok(by_remote.into_iter().next());
        }
    }
    if let Some(size) = size_bytes.filter(|s| *s > 0) {
        let by_feature: Vec<(i64, String, i64, i32, bool)> = sqlx::query_as(
            "SELECT id, logical_path, version_id, part_no, binding_locked
             FROM media_files
             WHERE root_id = $1
               AND availability = 'missing'
               AND version_id IS NOT NULL
               AND container = $2
               AND size_bytes = $3
               AND regexp_replace(logical_path, '^.*/', '') = $4
             LIMIT 2",
        )
        .bind(root)
        .bind(container)
        .bind(size)
        .bind(file_name)
        .fetch_all(&mut **tx)
        .await?;
        if by_feature.len() == 1 {
            return Ok(by_feature.into_iter().next());
        }
    }
    Ok(None)
}

async fn reconcile_moved_files(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    root: i64,
    recognized: &[(i64, Recognition)],
) -> sqlx::Result<Vec<String>> {
    let mut expired_paths = Vec::new();
    for &(new_file_id, _) in recognized {
        let row: Option<(String, Option<String>, Option<i64>, String, bool, Option<i64>)> =
            sqlx::query_as(
                "SELECT logical_path, remote_id, size_bytes, container, binding_locked, version_id
                 FROM media_files
                 WHERE id = $1 AND availability = 'active'",
            )
            .bind(new_file_id)
            .fetch_optional(&mut **tx)
            .await?;
        let Some((new_path, remote_id, size_bytes, container, binding_locked, version_id)) = row
        else {
            continue;
        };
        if binding_locked || version_id.is_some() {
            continue;
        }
        let file_name = new_path.rsplit('/').next().unwrap_or(&new_path);
        let Some((old_file_id, old_path, old_version_id, old_part_no, old_locked)) =
            find_unique_missing_move_candidate(
                tx,
                root,
                remote_id.as_deref(),
                size_bytes,
                &container,
                file_name,
            )
            .await?
        else {
            continue;
        };

        let slot_occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM media_files
                WHERE version_id = $1 AND part_no = $2 AND availability = 'active' AND id <> $3
            )",
        )
        .bind(old_version_id)
        .bind(old_part_no)
        .bind(new_file_id)
        .fetch_one(&mut **tx)
        .await?;
        if slot_occupied {
            continue;
        }

        // 迁移原文件关联的在线下载字幕（网盘本地字幕将在后续 tracks 对账中按新路径写入）。
        sqlx::query("UPDATE media_subtitles SET file_id = $1 WHERE file_id = $2 AND source <> 'alist'")
            .bind(new_file_id)
            .bind(old_file_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM media_subtitles WHERE file_id = $1")
            .bind(old_file_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE play_histories SET file_id = $1 WHERE file_id = $2")
            .bind(new_file_id)
            .bind(old_file_id)
            .execute(&mut **tx)
            .await?;

        sqlx::query(
            "UPDATE media_files
             SET version_id = $2, part_no = $3, match_state = 'bound', binding_locked = $4, match_reason = NULL
             WHERE id = $1",
        )
        .bind(new_file_id)
        .bind(old_version_id)
        .bind(old_part_no)
        .bind(old_locked)
        .execute(&mut **tx)
        .await?;

        sqlx::query("DELETE FROM media_files WHERE id = $1")
            .bind(old_file_id)
            .execute(&mut **tx)
            .await?;

        sqlx::query(
            "UPDATE media_works w
             SET updated_at = now()
             FROM media_versions v
             WHERE v.id = $1 AND w.id = v.work_id",
        )
        .bind(old_version_id)
        .execute(&mut **tx)
        .await?;

        expired_paths.push(old_path);
    }
    Ok(expired_paths)
}

#[cfg(test)]
mod tests {
    use super::{compute_next_auto_sync_delay, SyncScheduleConfig};
    use chrono::{Duration as ChronoDuration, Utc};
    use std::time::Duration;

    #[test]
    fn sync_schedule_config_clamps_bounds() {
        let mut low = SyncScheduleConfig {
            enabled: true,
            interval_minutes: 1,
        };
        low.validate();
        assert_eq!(low.interval_minutes, 5);

        let mut high = SyncScheduleConfig {
            enabled: false,
            interval_minutes: 9999,
        };
        high.validate();
        assert_eq!(high.interval_minutes, 1440);
    }

    #[test]
    fn computes_auto_sync_delay_from_last_scan() {
        let now = Utc::now();
        assert_eq!(
            compute_next_auto_sync_delay(None, 30, now),
            Duration::from_secs(15)
        );
        assert_eq!(
            compute_next_auto_sync_delay(Some(now - ChronoDuration::minutes(35)), 30, now),
            Duration::from_secs(5)
        );
        let remaining =
            compute_next_auto_sync_delay(Some(now - ChronoDuration::minutes(10)), 30, now);
        assert!(remaining >= Duration::from_secs(1195) && remaining <= Duration::from_secs(1205));
    }
}

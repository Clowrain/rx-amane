//! 刮削后台调度与任务执行器：FOR UPDATE SKIP LOCKED 租约领取、三段站点请求、快照持久化与安全重算。

use crate::{
    aggregate::{self, FieldLock},
    images::{self, CachedImage},
    net::{self, NetClient},
    sites::{self, SiteMetadata, SiteOutcome},
    App,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc, time::Duration};

pub fn spawn_worker(app: App) {
    tokio::spawn(async move {
        loop {
            match run_one(&app).await {
                Ok(true) => {
                    tokio::time::sleep(Duration::from_millis(1200)).await;
                }
                Ok(false) => {
                    tokio::select! {
                        _ = app.scrape_notify.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    }
                }
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            }
        }
    });
}

#[derive(sqlx::FromRow)]
struct ClaimedTask {
    id: i64,
    work_id: i64,
    kind: String,
    attempts: i32,
    generation: i64,
    number: String,
    number_key: String,
    content_type: String,
}

async fn claim_next(db: &PgPool) -> sqlx::Result<Option<ClaimedTask>> {
    let mut tx = db.begin().await?;
    let row: Option<(i64, i64, String, i32, i64, String, String, String)> = sqlx::query_as(
        "SELECT t.id, t.work_id, t.kind, t.attempts, t.generation + 1,
                w.number, w.number_key, coalesce(w.content_type, 'censored')
         FROM scrape_tasks t
         JOIN media_works w ON w.id = t.work_id
         WHERE t.work_id IS NOT NULL
           AND ((t.status IN ('queued', 'retry_wait') AND t.next_run_at <= now())
                OR (t.status = 'running' AND t.lease_until < now()))
         ORDER BY t.next_run_at ASC, t.id ASC
         FOR UPDATE OF t SKIP LOCKED
         LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some((id, work_id, kind, attempts, generation, number, number_key, content_type)) = row
    else {
        tx.commit().await?;
        return Ok(None);
    };

    sqlx::query(
        "UPDATE scrape_tasks
         SET status='running', generation=$2, attempts=attempts+1,
             lease_until=now() + interval '120 seconds', updated_at=now()
         WHERE id=$1",
    )
    .bind(id)
    .bind(generation)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Some(ClaimedTask {
        id,
        work_id,
        kind,
        attempts: attempts + 1,
        generation,
        number,
        number_key,
        content_type,
    }))
}

async fn load_snapshots(db: &PgPool, work_id: i64) -> sqlx::Result<HashMap<String, SiteMetadata>> {
    let rows: Vec<(String, sqlx::types::Json<SiteMetadata>)> = sqlx::query_as(
        "SELECT site, payload FROM scrape_snapshots WHERE work_id=$1 ORDER BY fetched_at DESC",
    )
    .bind(work_id)
    .fetch_all(db)
    .await?;
    let mut map = HashMap::new();
    for (site, payload) in rows {
        map.entry(site).or_insert(payload.0);
    }
    Ok(map)
}

async fn load_locks(db: &PgPool, work_id: i64) -> sqlx::Result<HashMap<String, FieldLock>> {
    let rows: Vec<(String, bool, Option<Value>)> = sqlx::query_as(
        "SELECT field, locked, locked_value FROM work_fields WHERE work_id=$1",
    )
    .bind(work_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(f, locked, value)| (f, FieldLock { locked, value }))
        .collect())
}

async fn run_one(app: &App) -> anyhow::Result<bool> {
    let Some(task) = claim_next(&app.db).await? else {
        return Ok(false);
    };

    let cfg = net::load_config(&app.db).await.unwrap_or_default();
    let client = Arc::new(NetClient::new(cfg.clone()));
    let existing_snaps = load_snapshots(&app.db, task.work_id).await?;
    let locks = load_locks(&app.db, task.work_id).await?;

    let mut all_snaps = existing_snaps.clone();
    let mut new_snaps: HashMap<String, SiteMetadata> = HashMap::new();
    let mut outcomes: serde_json::Map<String, Value> = serde_json::Map::new();

    if task.kind != "aggregate" {
        let route = aggregate::eligible_sites(&task.content_type);
        if route.is_empty() {
            finish_failure(
                &app.db,
                &task,
                "no_eligible_sources",
                json!({"reason": "未知或不支持的内容类型，未向外发请求"}),
                false,
            )
            .await?;
            return Ok(true);
        }

        let force = task.kind == "force";
        let fetch_site_or_cached = |site: &'static str, partial: Option<String>| {
            let client = client.clone();
            let cached = if force { None } else { existing_snaps.get(site).cloned() };
            let num = task.number.clone();
            async move {
                if let Some(m) = cached {
                    return (site, None, SiteOutcome::Found { metadata: m }, true);
                }
                let out = sites::fetch_site(&client, site, &num, partial.as_deref()).await;
                let meta = match &out {
                    SiteOutcome::Found { metadata } => Some(metadata.clone()),
                    _ => None,
                };
                (site, meta, out, false)
            }
        };

        // 第一段：并发请求基础有码来源（仅路由内启用的站点）
        let mut p1_futs = Vec::new();
        for &s in &["dmm", "javdb", "javbus"] {
            if route.contains(&s) && cfg.site(s).enabled {
                p1_futs.push(fetch_site_or_cached(s, None));
            }
        }
        for (site, meta, out, from_cache) in futures_util::future::join_all(p1_futs).await {
            record_outcome(&mut outcomes, site, &out, from_cache);
            if let Some(m) = meta {
                all_snaps.insert(site.to_owned(), m.clone());
                if !from_cache {
                    new_snaps.insert(site.to_owned(), m);
                }
            }
        }

        // 第二段：仅当路由包含 official 且能确定厂牌时请求对应官网
        if route.contains(&"official") && cfg.site("official").enabled {
            let partial_studio = ["dmm", "javdb", "javbus"]
                .iter()
                .find_map(|s| all_snaps.get(*s).and_then(|m| m.studio.clone()));
            let (site, meta, out, from_cache) =
                fetch_site_or_cached("official", partial_studio).await;
            record_outcome(&mut outcomes, site, &out, from_cache);
            if let Some(m) = meta {
                all_snaps.insert(site.to_owned(), m.clone());
                if !from_cache {
                    new_snaps.insert(site.to_owned(), m);
                }
            }
        }

        // 第三段：censored 路由按需触发 Jav321 与 AirAV 补查
        if task.content_type == "censored" {
            let agg_mid = aggregate::aggregate_snapshots(
                &task.number,
                &task.content_type,
                &cfg,
                &all_snaps,
                &locks,
            );
            if route.contains(&"jav321")
                && cfg.site("jav321").enabled
                && aggregate::needs_jav321(&agg_mid, &locks)
            {
                let (site, meta, out, from_cache) = fetch_site_or_cached("jav321", None).await;
                record_outcome(&mut outcomes, site, &out, from_cache);
                if let Some(m) = meta {
                    all_snaps.insert(site.to_owned(), m.clone());
                    if !from_cache {
                        new_snaps.insert(site.to_owned(), m);
                    }
                }
            }
            let agg_pre_airav = aggregate::aggregate_snapshots(
                &task.number,
                &task.content_type,
                &cfg,
                &all_snaps,
                &locks,
            );
            if route.contains(&"airav")
                && cfg.site("airav").enabled
                && aggregate::needs_airav(&agg_pre_airav, &locks, &all_snaps, cfg.chinese_preference)
            {
                let (site, meta, out, from_cache) = fetch_site_or_cached("airav", None).await;
                record_outcome(&mut outcomes, site, &out, from_cache);
                if let Some(m) = meta {
                    all_snaps.insert(site.to_owned(), m.clone());
                    if !from_cache {
                        new_snaps.insert(site.to_owned(), m);
                    }
                }
            }
        }
    } else {
        outcomes.insert("mode".into(), json!("reaggregate_only"));
    }

    if all_snaps.is_empty() {
        let has_net_err = outcomes
            .values()
            .any(|v| v["kind"].as_str() == Some("network_error"));
        let err_kind = if outcomes
            .values()
            .any(|v| v["kind"].as_str() == Some("login_required"))
        {
            "login_required"
        } else if has_net_err {
            "network_error"
        } else {
            "no_match"
        };
        let retry = has_net_err && task.kind != "aggregate" && task.attempts < 3;
        finish_failure(&app.db, &task, err_kind, Value::Object(outcomes), retry).await?;
        return Ok(true);
    }

    let agg = aggregate::aggregate_snapshots(
        &task.number,
        &task.content_type,
        &cfg,
        &all_snaps,
        &locks,
    );

    // 下载图片（仅重算时复用已缓存的同 URL 图片，不发外部请求）
    let mut downloaded_images: Vec<(String, i32, CachedImage)> = Vec::new();
    if task.kind != "aggregate" {
        let existing_img_urls: HashMap<(String, i32), String> = sqlx::query_as::<_, (String, i32, String)>(
            "SELECT kind, position, source_url FROM media_images WHERE work_id=$1 AND status='ready'",
        )
        .bind(task.work_id)
        .fetch_all(&app.db)
        .await?
        .into_iter()
        .map(|(k, p, u)| ((k, p), u))
        .collect();

        if !agg.poster_urls.is_empty() {
            let need_dl = existing_img_urls
                .get(&("poster".into(), 0))
                .is_none_or(|u| !agg.poster_urls.contains(u));
            if need_dl {
                if let Some(img) = images::download_first(
                    &client,
                    &agg.poster_urls,
                    agg.poster_source.as_deref(),
                    "poster",
                )
                .await
                {
                    downloaded_images.push(("poster".into(), 0, img));
                }
            }
        }
        if !agg.thumb_urls.is_empty() {
            let need_dl = existing_img_urls
                .get(&("thumb".into(), 0))
                .is_none_or(|u| !agg.thumb_urls.contains(u));
            if need_dl {
                if let Some(img) = images::download_first(
                    &client,
                    &agg.thumb_urls,
                    agg.thumb_source.as_deref(),
                    "thumb",
                )
                .await
                {
                    downloaded_images.push(("thumb".into(), 0, img));
                }
            }
        }
    }

    commit_scraped_work(
        &app.db,
        &task,
        &new_snaps,
        &agg,
        &downloaded_images,
        Value::Object(outcomes),
    )
    .await?;

    Ok(true)
}

fn record_outcome(
    outcomes: &mut serde_json::Map<String, Value>,
    site: &str,
    outcome: &SiteOutcome,
    from_cache: bool,
) {
    let val = match outcome {
        SiteOutcome::Found { .. } => json!({"kind": "found", "cached": from_cache}),
        SiteOutcome::NoMatch => json!({"kind": "no_match"}),
        SiteOutcome::LoginRequired { detail } => json!({"kind": "login_required", "detail": detail}),
        SiteOutcome::ParseError { detail } => json!({"kind": "parse_error", "detail": detail}),
        SiteOutcome::NetworkError { detail } => json!({"kind": "network_error", "detail": detail}),
        SiteOutcome::Disabled => json!({"kind": "disabled"}),
    };
    outcomes.insert(site.to_owned(), val);
}

async fn finish_failure(
    db: &PgPool,
    task: &ClaimedTask,
    error_kind: &str,
    results: Value,
    retry: bool,
) -> sqlx::Result<()> {
    if retry {
        let delay_sec = 30 * i64::from(task.attempts);
        sqlx::query(
            "UPDATE scrape_tasks
             SET status='retry_wait', error_kind=$2, results=$3, lease_until=NULL,
                 next_run_at=now() + make_interval(secs => $4), updated_at=now()
             WHERE id=$1 AND generation=$5",
        )
        .bind(task.id)
        .bind(error_kind)
        .bind(results)
        .bind(delay_sec as f64)
        .bind(task.generation)
        .execute(db)
        .await?;
    } else {
        sqlx::query(
            "UPDATE scrape_tasks
             SET status='failed', error_kind=$2, results=$3, lease_until=NULL, updated_at=now()
             WHERE id=$1 AND generation=$4",
        )
        .bind(task.id)
        .bind(error_kind)
        .bind(results)
        .bind(task.generation)
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn commit_scraped_work(
    db: &PgPool,
    task: &ClaimedTask,
    new_snaps: &HashMap<String, SiteMetadata>,
    agg: &aggregate::AggregatedWork,
    downloaded_images: &[(String, i32, CachedImage)],
    outcomes: Value,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let valid: Option<i64> = sqlx::query_scalar(
        "SELECT t.id
         FROM scrape_tasks t
         JOIN media_works w ON w.id = t.work_id
         WHERE t.id=$1 AND t.generation=$2 AND w.number_key=$3
         FOR UPDATE OF t, w",
    )
    .bind(task.id)
    .bind(task.generation)
    .bind(&task.number_key)
    .fetch_optional(&mut *tx)
    .await?;

    if valid.is_none() {
        tx.rollback().await?;
        return Ok(());
    }

    for (site, meta) in new_snaps {
        sqlx::query(
            "INSERT INTO scrape_snapshots(work_id, site, language, fetched_at, parser_revision, payload)
             VALUES($1, $2, $3, now(), 1, $4)
             ON CONFLICT(work_id, site, language) DO UPDATE SET
               fetched_at=now(), payload=EXCLUDED.payload",
        )
        .bind(task.work_id)
        .bind(site)
        .bind(&meta.language)
        .bind(sqlx::types::Json(meta))
        .execute(&mut *tx)
        .await?;
    }

    // 重读锁定（防执行期间人工加锁冲突），再应用最终字段值
    let fresh_locks: HashMap<String, FieldLock> = sqlx::query_as::<_, (String, bool, Option<Value>)>(
        "SELECT field, locked, locked_value FROM work_fields WHERE work_id=$1",
    )
    .bind(task.work_id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|(f, locked, value)| (f, FieldLock { locked, value }))
    .collect();

    let mut final_agg = agg.clone();
    for (field, lock) in &fresh_locks {
        if !lock.locked {
            continue;
        }
        if let Some(val) = &lock.value {
            match field.as_str() {
                "title" => {
                    if let Some(s) = val.as_str() {
                        final_agg.title = Some(s.to_owned());
                    }
                }
                "original_title" => {
                    if let Some(s) = val.as_str() {
                        final_agg.original_title = Some(s.to_owned());
                    }
                }
                "plot" => {
                    if let Some(s) = val.as_str() {
                        final_agg.plot = Some(s.to_owned());
                    }
                }
                "release" => {
                    if let Some(s) = val.as_str() {
                        final_agg.release = Some(s.to_owned());
                    }
                }
                "studio" => {
                    if let Some(s) = val.as_str() {
                        final_agg.studio = Some(s.to_owned());
                    }
                }
                "publisher" => {
                    if let Some(s) = val.as_str() {
                        final_agg.publisher = Some(s.to_owned());
                    }
                }
                "series" => {
                    if let Some(s) = val.as_str() {
                        final_agg.series = Some(s.to_owned());
                    }
                }
                "runtime" => {
                    if let Some(n) = val.as_i64() {
                        final_agg.runtime_min = Some(n as i32);
                    }
                }
                _ => {}
            }
        }
    }
    let _ = &final_agg;

    let studio_id = upsert_studio(&mut tx, final_agg.studio.as_deref()).await?;
    let publisher_id = upsert_studio(&mut tx, final_agg.publisher.as_deref()).await?;
    let series_id = upsert_series(&mut tx, final_agg.series.as_deref()).await?;

    let display_title = final_agg
        .title
        .as_deref()
        .or(final_agg.original_title.as_deref())
        .unwrap_or(&task.number);
    let runtime_sec = final_agg.runtime_min.map(|m| m * 60);

    sqlx::query(
        "UPDATE media_works
         SET title=$2,
             original_title=coalesce($3, original_title),
             plot=coalesce($4, plot),
             release_date=coalesce($5, release_date),
             runtime_sec=coalesce($6, runtime_sec),
             studio_id=coalesce($7, studio_id),
             publisher_id=coalesce($8, publisher_id),
             series_id=coalesce($9, series_id),
             directors=$10,
             scores=$11,
             external_ids=$12,
             source_urls=$13,
             metadata=$14,
             metadata_revision=metadata_revision+1,
             publication_state='published',
             updated_at=now()
         WHERE id=$1",
    )
    .bind(task.work_id)
    .bind(display_title)
    .bind(&final_agg.original_title)
    .bind(&final_agg.plot)
    .bind(&final_agg.release)
    .bind(runtime_sec)
    .bind(studio_id)
    .bind(publisher_id)
    .bind(series_id)
    .bind(&final_agg.directors)
    .bind(sqlx::types::Json(&final_agg.scores))
    .bind(sqlx::types::Json(&final_agg.external_ids))
    .bind(sqlx::types::Json(&final_agg.source_urls))
    .bind(json!({
        "original_plot": final_agg.original_plot,
        "extrafanart": final_agg.extrafanart,
    }))
    .execute(&mut *tx)
    .await?;

    for (field, sources) in &final_agg.field_sources {
        sqlx::query(
            "INSERT INTO work_fields(work_id, field, sources, updated_at)
             VALUES($1, $2, $3, now())
             ON CONFLICT(work_id, field) DO UPDATE SET
               sources = CASE WHEN work_fields.locked THEN work_fields.sources ELSE EXCLUDED.sources END,
               updated_at = now()",
        )
        .bind(task.work_id)
        .bind(field)
        .bind(sqlx::types::Json(sources))
        .execute(&mut *tx)
        .await?;
    }

    // 标签同步（保留锁）
    if !fresh_locks.get("tags").is_some_and(|l| l.locked) && !final_agg.tags.is_empty() {
        sqlx::query("DELETE FROM work_tags WHERE work_id=$1")
            .bind(task.work_id)
            .execute(&mut *tx)
            .await?;
        for tag in &final_agg.tags {
            let norm_key = tag.to_ascii_lowercase();
            let tag_id: i64 = sqlx::query_scalar(
                "INSERT INTO tags(name, norm_key) VALUES($1, $2)
                 ON CONFLICT(norm_key) DO UPDATE SET name=tags.name RETURNING id",
            )
            .bind(tag)
            .bind(norm_key)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query("INSERT INTO work_tags(work_id, tag_id) VALUES($1, $2) ON CONFLICT DO NOTHING")
                .bind(task.work_id)
                .bind(tag_id)
                .execute(&mut *tx)
                .await?;
        }
    }

    // 演员同步（保留锁）
    if !fresh_locks.get("actors").is_some_and(|l| l.locked) && !final_agg.actors.is_empty() {
        sqlx::query("DELETE FROM work_actors WHERE work_id=$1")
            .bind(task.work_id)
            .execute(&mut *tx)
            .await?;
        for (pos, actor) in final_agg.actors.iter().enumerate() {
            let alias_key = actor.name.trim().to_ascii_lowercase();
            let existing_actor: Option<i64> = sqlx::query_scalar(
                "SELECT actor_id FROM actor_aliases WHERE alias_key=$1 LIMIT 1",
            )
            .bind(&alias_key)
            .fetch_optional(&mut *tx)
            .await?;
            let actor_id = match existing_actor {
                Some(id) => id,
                None => {
                    let id: i64 = sqlx::query_scalar(
                        "INSERT INTO actors(name) VALUES($1) RETURNING id",
                    )
                    .bind(&actor.name)
                    .fetch_one(&mut *tx)
                    .await?;
                    sqlx::query(
                        "INSERT INTO actor_aliases(actor_id, alias, alias_key) VALUES($1, $2, $3) ON CONFLICT DO NOTHING",
                    )
                    .bind(id)
                    .bind(&actor.name)
                    .bind(&alias_key)
                    .execute(&mut *tx)
                    .await?;
                    id
                }
            };
            sqlx::query(
                "INSERT INTO work_actors(work_id, actor_id, position, gender)
                 VALUES($1, $2, $3, $4)
                 ON CONFLICT(work_id, actor_id) DO UPDATE SET position=$3, gender=$4",
            )
            .bind(task.work_id)
            .bind(actor_id)
            .bind(pos as i32)
            .bind(&actor.gender)
            .execute(&mut *tx)
            .await?;
        }
    }

    // 仅更新本次下载成功的图片，保留既有有效缓存
    for (kind, pos, img) in downloaded_images {
        sqlx::query(
            "INSERT INTO media_images(work_id, kind, position, source_site, source_url, cache_key, content_type, revision, status)
             VALUES($1, $2, $3, $4, $5, $6, $7, 1, 'ready')
             ON CONFLICT(work_id, kind, position) WHERE work_id IS NOT NULL DO UPDATE SET
               source_site=EXCLUDED.source_site,
               source_url=EXCLUDED.source_url,
               cache_key=EXCLUDED.cache_key,
               content_type=EXCLUDED.content_type,
               revision=media_images.revision + 1,
               status='ready'",
        )
        .bind(task.work_id)
        .bind(kind)
        .bind(pos)
        .bind(&img.source_site)
        .bind(&img.source_url)
        .bind(&img.cache_key)
        .bind(&img.content_type)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        "UPDATE scrape_tasks
         SET status='succeeded', error_kind=NULL, results=$2, lease_until=NULL, updated_at=now()
         WHERE id=$1 AND generation=$3",
    )
    .bind(task.id)
    .bind(outcomes)
    .bind(task.generation)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

async fn upsert_studio(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    name: Option<&str>,
) -> sqlx::Result<Option<i64>> {
    let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let id = sqlx::query_scalar(
        "INSERT INTO studios(name) VALUES($1) ON CONFLICT(name) DO UPDATE SET name=studios.name RETURNING id",
    )
    .bind(name)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Some(id))
}

async fn upsert_series(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    name: Option<&str>,
) -> sqlx::Result<Option<i64>> {
    let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let id = sqlx::query_scalar(
        "INSERT INTO series(name) VALUES($1) ON CONFLICT(name) DO UPDATE SET name=series.name RETURNING id",
    )
    .bind(name)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Some(id))
}

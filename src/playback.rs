use crate::{
    auth::Owner,
    library::{self, resolve_source, Source},
    App, Result, BAD, MISSING, UPSTREAM,
};
use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, Method, StatusCode},
    response::Response,
    routing::{get, post},
    Extension, Json, Router,
};
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/Items/:item/PlaybackInfo", get(info).post(info))
        .route(
            "/Users/:user/Items/:item/PlaybackInfo",
            get(info).post(info),
        )
        .route("/Videos/:item/:filename", get(stream).head(stream))
        .route("/d/*path", get(direct).head(direct))
        .route("/Playback/BitrateTest", get(bitrate_test).head(bitrate_test))
        .route("/Sessions/Playing", post(progress))
        .route("/Sessions/Playing/Progress", post(progress))
        .route("/Sessions/Playing/Stopped", post(stopped))
}

fn prewarm(app: &App, path: String, ua: String) -> tokio::task::JoinHandle<()> {
    let app = app.clone();
    tokio::spawn(async move {
        let _ = app.alist.resolve(&path, &ua).await;
    })
}

async fn info(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let q = &owner.query;
    let item = q.get("ItemId").ok_or(BAD)?;
    let requested = q.get("MediaSourceId");
    let target = resolve_source(&app, owner.id, item, requested).await?;
    let session = Uuid::new_v4().simple().to_string();
    let media = if requested.is_some() || !item.starts_with("work_") {
        vec![target.media(&owner, &session)]
    } else {
        library::sources(&app, owner.id, &[target.work_id])
            .await?
            .iter()
            .filter(|s| s.part_no == 1)
            .map(|s| s.media(&owner, &session))
            .collect()
    };
    app.sessions
        .insert((owner.token.clone(), session.clone()), target.id)
        .await;
    if !q
        .get("IsPlayback")
        .is_some_and(|v| v.eq_ignore_ascii_case("false"))
    {
        // 超时仅停止等待，释放 JoinHandle 后换链任务仍可填充缓存。
        let _ = tokio::time::timeout(
            Duration::from_millis(3500),
            prewarm(&app, target.logical_path, owner.ua),
        )
        .await;
    }
    Ok(Json(json!({"MediaSources":media,"PlaySessionId":session})))
}

async fn selected(app: &App, owner: &Owner, report: bool) -> Result<Source> {
    let q = &owner.query;
    let item = q.get("ItemId").ok_or(BAD)?;
    let key = q
        .get("PlaySessionId")
        .map(|s| (owner.token.clone(), s.to_owned()));
    let remembered = if let Some(k) = &key {
        app.sessions.get(k).await.map(|id| format!("src_{id}"))
    } else {
        None
    };
    let requested = q.get("MediaSourceId").or(remembered.as_deref());
    if report && requested.is_none() && item.starts_with("work_") {
        let work = resolve_source(app, owner.id, item, None).await?;
        if library::sources(app, owner.id, &[work.work_id]).await?.len() != 1 {
            return Err(BAD);
        }
        return Ok(work);
    }
    let source = resolve_source(app, owner.id, item, requested).await?;
    if let Some(k) = key {
        app.sessions.insert(k, source.id).await;
    }
    Ok(source)
}

async fn stream(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    method: Method,
) -> Result<Response> {
    let source = selected(&app, &owner, false).await?;
    deliver(&app, owner, source, method).await
}

async fn direct(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(path): Path<String>,
    method: Method,
) -> Result<Response> {
    let file = library::by_path(&app, owner.id, &format!("/{path}")).await?;
    let q = &owner.query;
    if let Some(id) = q.get("MediaSourceId") {
        if library::source_id(id)? != file.id {
            return Err(MISSING);
        }
    }
    if let Some(item) = q.get("ItemId") {
        if item != file.item() && item != file.source() {
            return Err(MISSING);
        }
    }
    deliver(&app, owner, file, method).await
}

async fn deliver(app: &App, owner: Owner, file: Source, method: Method) -> Result<Response> {
    if method == Method::HEAD {
        prewarm(app, file.logical_path, owner.ua);
        let mime = match file.container.as_str() {
            "mkv" => "video/x-matroska",
            "mp4" | "m4v" => "video/mp4",
            "webm" => "video/webm",
            "mov" => "video/quicktime",
            "avi" => "video/x-msvideo",
            "ts" | "m2ts" => "video/mp2t",
            _ => "application/octet-stream",
        };
        let mut res = Response::builder()
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_TYPE, mime);
        if let Some(size) = file.size_bytes.filter(|s| *s > 0) {
            res = res.header(header::CONTENT_LENGTH, size)
        }
        // 空 Body 会让 Axum 给未知长度的影片补 Content-Length: 0。
        return res
            .body(Body::from_stream(futures_util::stream::empty::<
                std::io::Result<axum::body::Bytes>,
            >()))
            .map_err(|_| UPSTREAM);
    }
    let url = app
        .alist
        .resolve(&file.logical_path, &owner.ua)
        .await
        .map_err(|_| UPSTREAM)?;
    let item_id = file.item();
    if app
        .active_sessions
        .get(&owner.token_digest)
        .await
        .and_then(|s| s.now_playing_item_id)
        .as_deref()
        != Some(item_id.as_str())
    {
        crate::auth::update_session_playback(
            app,
            &owner,
            Some(&item_id),
            Some(file.work_id),
            Some(&file.title),
            file.runtime_ticks,
            0,
            false,
            false,
            false,
        )
        .await;
    }
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, url)
        .body(Body::empty())
        .map_err(|_| UPSTREAM)
}

async fn stopped(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<StatusCode> {
    record_progress(app, owner, true).await
}

async fn progress(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<StatusCode> {
    record_progress(app, owner, false).await
}

async fn record_progress(app: App, owner: Owner, on_stop: bool) -> Result<StatusCode> {
    let f = selected(&app, &owner, true).await?;
    let ticks = |key: &str| {
        owner
            .query
            .get(key)
            .map(|v| v.parse::<i64>().map_err(|_| BAD))
            .transpose()
    };
    let Some(pos) = ticks("PositionTicks")? else {
        return Ok(StatusCode::NO_CONTENT);
    };
    if pos < 0 {
        return Err(BAD);
    }
    let runtime = ticks("RunTimeTicks")?
        .filter(|n| *n > 0)
        .or(f.runtime_ticks);
    if on_stop {
        crate::preview::maybe_generate(
            app.clone(),
            f.work_id,
            f.logical_path.clone(),
            owner.ua.clone(),
            runtime,
            f.size_bytes,
            3,
        );
    }
    let item_id = f.item();
    let is_paused = matches!(
        owner.query.get("IsPaused"),
        Some(v) if v.eq_ignore_ascii_case("true")
    );
    let fraction = runtime.map_or(0., |n| pos as f64 / n as f64);
    sqlx::query("INSERT INTO play_histories(user_id,version_id,part_no,file_id,position_ticks,runtime_ticks,is_played)
        VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(user_id,version_id,part_no) DO UPDATE SET file_id=$4,
        position_ticks=$5,runtime_ticks=coalesce($6,play_histories.runtime_ticks),
        is_played=play_histories.is_played OR $7,last_played_at=now()")
        .bind(owner.id).bind(f.version_id).bind(f.part_no).bind(f.id).bind(pos).bind(runtime).bind(fraction>=0.90)
        .execute(&app.db).await?;
    let mut next_prewarmed = false;
    if !on_stop && fraction >= 0.85 {
        let next: Option<String> = sqlx::query_scalar(
            "SELECT logical_path FROM playable_files WHERE version_id=$1 AND part_no=$2::bigint+1",
        )
        .bind(f.version_id)
        .bind(i64::from(f.part_no))
        .fetch_optional(&app.db)
        .await?;
        if let Some(path) = next {
            next_prewarmed = true;
            prewarm(&app, path, owner.ua.clone());
        }
    }
    crate::auth::update_session_playback(
        &app,
        &owner,
        Some(&item_id),
        Some(f.work_id),
        Some(&f.title),
        runtime,
        pos,
        on_stop || is_paused,
        on_stop,
        next_prewarmed,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn bitrate_test(Extension(owner): Extension<Owner>, method: Method) -> Result<Response> {
    let size = owner
        .query
        .get("Size")
        .map(|v| v.parse::<usize>().map_err(|_| BAD))
        .transpose()?
        .unwrap_or(100_000)
        .clamp(1, 10_000_000);
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(vec![0u8; size])
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size)
        .body(body)
        .map_err(|_| UPSTREAM)
}

#[cfg(test)]
mod tests {
    use super::bitrate_test;
    use crate::auth::{EmbyQuery, Owner};
    use axum::http::{header, Method, StatusCode};
    use axum::Extension;

    #[tokio::test]
    async fn bitrate_test_returns_requested_length() {
        let owner = Owner {
            id: 1,
            token: "t".into(),
            token_digest: "digest".into(),
            ua: "ua".into(),
            query: EmbyQuery::default(),
            name: "owner".into(),
            is_admin: true,
            device: "dev".into(),
            device_name: "Device".into(),
            client_name: "Client".into(),
        };
        let resp = bitrate_test(Extension(owner), Method::HEAD).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_LENGTH], "100000");
    }
}

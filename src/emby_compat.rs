//! Emby API 扩展兼容层：元数据分类索引、相似/推荐、Shows 空桩、显示偏好、播放列表与合集、系统运维及 WebSocket 通道。

use crate::{
    auth::{self, Owner, WsServerEvent},
    library::{self, stable_tag_id, DynSql},
    playback, scanner, App, Result, BAD, DENIED, MISSING, UPSTREAM,
};
use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        OriginalUri, Path, State,
    },
    http::{header, HeaderMap, Method, StatusCode},
    response::Response,
    routing::{delete, get, post},
    Extension, Json, Router,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};
use xxhash_rust::xxh3::xxh3_64;

/// 64x64 静态 PNG 头像占位图（所有用户共用，不暴露账号是否存在）。
const DEFAULT_AVATAR_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00@\x00\x00\x00@\x08\x02\x00\x00\x00%\x0b\xe6\x89\x00\x00\x00\xa8IDATx\xda\xed\xd8\xb1\r\x800\x0c\x05\xd1?\x1d-\xfbw4\x881\xa0F\x82\x02\xc7Ils\x92\x07\xb8\xd7\x10\x1b\xad\xcb\x9ez\x04\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xc0m\xb6\xe3|\x9c\x04\x80\xb7\xf4~\x0c\r\xaew7h|\xbd\xafAS\xea\x1d\r\x00\xac\xf5^\x06\x00\x00\x00\x00\x00\xc0C\x06 \xff2Wa\x9d\xaep\xd0T8)\xf9+\x01\x00@r@\xd6\xcf(G\xfd$@K\xba\x17C\xd3\xeb\x1b\r\x8aP\xdfbP\x90z\xb3Aq\xeam\x86\x9f\x01z\xd7\x1b\x0c\x00\x12\x01\xc6\xd4\x7f5\x00\x00\x00\x00@\x1a\x00\x0f\x19\x00\xb6\xd1\x12\x80h\x17\xd9\x05\x80\xcb9t\xfd\xc4\x02\x15\x00\x00\x00\x00IEND\xaeB`\x82";
const DEFAULT_AVATAR_ETAG: &str = "\"default-user-avatar-v1\"";

/// 无需登录即可访问的 Emby 公共兼容路由（不暴露任何用户或媒体隐私数据）。
pub fn public_routes() -> Router<App> {
    Router::new()
        .route("/Branding/Configuration", get(branding_configuration))
        .route(
            "/Localization/ParentalRatings",
            get(parental_ratings),
        )
        .route(
            "/Users/:user/Images/:image_type",
            get(user_avatar).head(user_avatar),
        )
        .route(
            "/Users/:user/Images/:image_type/:index",
            get(user_avatar).head(user_avatar),
        )
}

/// 需要鉴权令牌的 Emby 兼容路由。
pub fn protected_routes() -> Router<App> {
    Router::new()
        .route("/Genres", get(get_genres))
        .route("/Genres/:name", get(get_genre_by_name))
        .route("/Studios", get(get_studios))
        .route("/Studios/:name", get(get_studio_by_name))
        .route("/Persons", get(get_persons))
        .route("/Persons/:name", get(get_person_by_name))
        .route("/Artists", get(get_empty_artists))
        .route("/Artists/AlbumArtists", get(get_empty_artists))
        .route("/Artists/:name", get(get_artist_not_found))
        .route("/Tags", get(get_tags))
        .route("/Years", get(get_years))
        .route("/OfficialRatings", get(get_official_ratings))
        .route("/Items/:item/Similar", get(get_similar_items))
        .route("/Movies/:item/Similar", get(get_similar_items))
        .route("/Shows/:item/Similar", get(get_similar_items))
        .route("/Users/:user/Suggestions", get(get_suggestions))
        .route("/Movies/Recommendations", get(get_movie_recommendations))
        .route("/Shows/NextUp", get(get_empty_query_list))
        .route("/Shows/:series/Seasons", get(get_empty_query_list))
        .route("/Shows/:series/Episodes", get(get_empty_query_list))
        .route(
            "/DisplayPreferences/:prefs_id",
            get(get_display_preferences).post(post_display_preferences),
        )
        .route("/Playlists", post(create_playlist))
        .route("/Playlists/:id", delete(delete_list))
        .route(
            "/Playlists/:id/Items",
            get(get_playlist_items)
                .post(add_playlist_items)
                .delete(remove_playlist_items),
        )
        .route("/Playlists/:id/Items/Delete", post(remove_playlist_items))
        .route(
            "/Playlists/:id/Items/:item/Move/:new_index",
            post(move_playlist_item),
        )
        .route("/Collections", post(create_collection))
        .route("/Collections/:id", delete(delete_list))
        .route(
            "/Collections/:id/Items",
            get(get_collection_items)
                .post(add_collection_items)
                .delete(remove_collection_items),
        )
        .route(
            "/Collections/:id/Items/Delete",
            post(remove_collection_items),
        )
        .route("/Library/Refresh", post(post_library_refresh))
        .route("/ScheduledTasks", get(get_scheduled_tasks))
        .route(
            "/ScheduledTasks/Running/:id",
            post(post_run_scheduled_task),
        )
        .route("/System/ActivityLog/Entries", get(get_activity_log_entries))
        .route("/System/Endpoint", get(get_system_endpoint))
        .route("/LiveTv/Info", get(get_livetv_info))
        .route("/Videos/ActiveEncodings", delete(delete_active_encodings))
        .route(
            "/Videos/ActiveEncodings/Delete",
            post(delete_active_encodings),
        )
        .route("/MediaSegments/:item", get(get_media_segments))
        .route("/embywebsocket", get(emby_websocket))
        .route("/socket", get(emby_websocket))
}

// ── 公共外观与头像 ──────────────────────────────────────────────────

async fn branding_configuration() -> Json<Value> {
    Json(json!({
        "LoginDisclaimer": "",
        "CustomCss": ""
    }))
}

async fn parental_ratings() -> Json<Value> {
    Json(json!([
        { "Name": "G", "Value": 1 },
        { "Name": "PG", "Value": 5 },
        { "Name": "PG-13", "Value": 7 },
        { "Name": "R", "Value": 9 },
        { "Name": "NC-17", "Value": 10 },
        { "Name": "TV-Y", "Value": 1 },
        { "Name": "TV-G", "Value": 1 },
        { "Name": "TV-PG", "Value": 5 },
        { "Name": "TV-14", "Value": 8 },
        { "Name": "TV-MA", "Value": 9 }
    ]))
}

async fn user_avatar(headers: HeaderMap, method: Method) -> Result<Response> {
    if crate::images::etag_matches(&headers, DEFAULT_AVATAR_ETAG) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, DEFAULT_AVATAR_ETAG)
            .header(header::CACHE_CONTROL, "private, max-age=604800")
            .body(Body::empty())
            .map_err(|_| UPSTREAM);
    }
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(DEFAULT_AVATAR_PNG)
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::CONTENT_LENGTH, DEFAULT_AVATAR_PNG.len())
        .header(header::ETAG, DEFAULT_AVATAR_ETAG)
        .header(header::CACHE_CONTROL, "private, max-age=604800")
        .body(body)
        .map_err(|_| UPSTREAM)
}

// ── 元数据索引（Genres / Studios / Persons / Tags / Years） ─────────

fn pagination_from_owner(owner: &Owner, default_limit: i64, max_limit: i64) -> Result<(i64, i64)> {
    let start = owner
        .query
        .get("StartIndex")
        .unwrap_or("0")
        .parse::<i64>()
        .map_err(|_| BAD)?
        .max(0);
    let limit = owner
        .query
        .get("Limit")
        .map(|v| v.parse::<i64>().map_err(|_| BAD))
        .transpose()?
        .unwrap_or(default_limit)
        .clamp(1, max_limit);
    Ok((start, limit))
}

fn visible_work_exists_sql() -> &'static str {
    "w.publication_state = 'published' AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)"
}

async fn list_distinct_metadata(
    app: &App,
    owner: &Owner,
    from_sql: &str,
    emby_type: &str,
    prefix: &str,
) -> Result<Json<Value>> {
    let (start, limit) = pagination_from_owner(owner, 200, 1000)?;
    let term = owner
        .query
        .get("SearchTerm")
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut inner = DynSql::new(&format!(
        "SELECT name, COUNT(*) OVER() AS total FROM (SELECT DISTINCT src.name FROM ({from_sql} WHERE {}) src WHERE src.name IS NOT NULL AND src.name <> ''",
        visible_work_exists_sql()
    ));
    if let Some(t) = term {
        inner.push_bind_push(" AND strpos(lower(src.name), lower(", t.to_owned(), ")) > 0")?;
    }
    inner.push(") dedup ORDER BY name ASC");
    inner.push_bind_push(" LIMIT ", limit, "")?;
    inner.push_bind_push(" OFFSET ", start, "")?;

    let rows: Vec<(String, i64)> = sqlx::query_as_with(&inner.sql, inner.args)
        .fetch_all(&app.db)
        .await?;
    let total = rows.first().map(|(_, c)| *c).unwrap_or(0);
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(name, _)| {
            json!({
                "Name": name,
                "ServerId": app.server_id,
                "Id": stable_tag_id(prefix, &name),
                "Type": emby_type
            })
        })
        .collect();
    Ok(Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": start
    })))
}

async fn resolve_metadata_item_by_name_or_id(
    app: &App,
    from_sql: &str,
    emby_type: &str,
    prefix: &str,
    raw_name: &str,
) -> Result<Json<Value>> {
    let names: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT DISTINCT src.name FROM ({from_sql} WHERE {}) src WHERE src.name IS NOT NULL AND src.name <> ''",
        visible_work_exists_sql()
    ))
    .fetch_all(&app.db)
    .await?;

    let found = names
        .into_iter()
        .find(|n| n == raw_name || stable_tag_id(prefix, n) == raw_name)
        .ok_or(MISSING)?;

    Ok(Json(json!({
        "Name": found,
        "ServerId": app.server_id,
        "Id": stable_tag_id(prefix, &found),
        "Type": emby_type
    })))
}

async fn get_genres(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    list_distinct_metadata(
        &app,
        &owner,
        "SELECT t.name AS name FROM tags t JOIN work_tags wt ON wt.tag_id = t.id JOIN media_works w ON w.id = wt.work_id",
        "Genre",
        "genre",
    )
    .await
}

async fn get_genre_by_name(
    State(app): State<App>,
    Path(name): Path<String>,
) -> Result<Json<Value>> {
    resolve_metadata_item_by_name_or_id(
        &app,
        "SELECT t.name AS name FROM tags t JOIN work_tags wt ON wt.tag_id = t.id JOIN media_works w ON w.id = wt.work_id",
        "Genre",
        "genre",
        &name,
    )
    .await
}

async fn get_studios(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    list_distinct_metadata(
        &app,
        &owner,
        "SELECT st.name AS name FROM studios st JOIN media_works w ON w.studio_id = st.id",
        "Studio",
        "studio",
    )
    .await
}

async fn get_studio_by_name(
    State(app): State<App>,
    Path(name): Path<String>,
) -> Result<Json<Value>> {
    resolve_metadata_item_by_name_or_id(
        &app,
        "SELECT st.name AS name FROM studios st JOIN media_works w ON w.studio_id = st.id",
        "Studio",
        "studio",
        &name,
    )
    .await
}

async fn get_persons(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    list_distinct_metadata(
        &app,
        &owner,
        "SELECT a.name AS name FROM actors a JOIN work_actors wa ON wa.actor_id = a.id JOIN media_works w ON w.id = wa.work_id",
        "Person",
        "person",
    )
    .await
}

async fn get_person_by_name(
    State(app): State<App>,
    Path(name): Path<String>,
) -> Result<Json<Value>> {
    resolve_metadata_item_by_name_or_id(
        &app,
        "SELECT a.name AS name FROM actors a JOIN work_actors wa ON wa.actor_id = a.id JOIN media_works w ON w.id = wa.work_id",
        "Person",
        "person",
        &name,
    )
    .await
}

async fn get_empty_artists(Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let (start, _) = pagination_from_owner(&owner, 50, 1000)?;
    Ok(Json(json!({
        "Items": [],
        "TotalRecordCount": 0,
        "StartIndex": start
    })))
}

async fn get_artist_not_found() -> Result<Json<Value>> {
    Err(MISSING)
}

async fn get_tags(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    list_distinct_metadata(
        &app,
        &owner,
        "SELECT ct.name AS name FROM custom_tags ct JOIN work_custom_tags wct ON wct.tag_id = ct.id JOIN media_works w ON w.id = wct.work_id",
        "Tag",
        "tag",
    )
    .await
}

async fn get_years(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let (start, limit) = pagination_from_owner(&owner, 200, 500)?;
    let term = owner
        .query
        .get("SearchTerm")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut sql = DynSql::new(&format!(
        "SELECT yr, COUNT(*) OVER() AS total FROM (SELECT DISTINCT substring(w.release_date, 1, 4)::int AS yr FROM media_works w WHERE w.release_date ~ '^[0-9]{{4}}' AND {}",
        visible_work_exists_sql()
    ));
    if let Some(t) = term {
        if t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(year_num) = t.parse::<i32>() {
                sql.push_bind_push(" AND substring(w.release_date, 1, 4)::int = ", year_num, "")?;
            }
        } else {
            sql.push_bind_push(" AND strpos(w.release_date, ", t.to_owned(), ") > 0")?;
        }
    }
    sql.push(") ys ORDER BY yr DESC");
    sql.push_bind_push(" LIMIT ", limit, "")?;
    sql.push_bind_push(" OFFSET ", start, "")?;
    let rows: Vec<(i32, i64)> = sqlx::query_as_with(&sql.sql, sql.args)
        .fetch_all(&app.db)
        .await?;
    let total = rows.first().map(|(_, c)| *c).unwrap_or(0);
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(y, _)| {
            json!({
                "Name": y.to_string(),
                "Id": format!("year_{y}"),
                "Type": "Year",
                "ServerId": app.server_id
            })
        })
        .collect();
    Ok(Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": start
    })))
}

async fn get_official_ratings(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    let (start, limit) = pagination_from_owner(&owner, 200, 1000)?;
    let term = owner
        .query
        .get("SearchTerm")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut sql = DynSql::new(&format!(
        "SELECT val, COUNT(*) OVER() AS total FROM (SELECT DISTINCT NULLIF(trim(w.metadata->>'rating'), '') AS val FROM media_works w WHERE {} AND NULLIF(trim(w.metadata->>'rating'), '') IS NOT NULL",
        visible_work_exists_sql()
    ));
    if let Some(t) = term {
        sql.push_bind_push(
            " AND strpos(lower(w.metadata->>'rating'), lower(",
            t.to_owned(),
            ")) > 0",
        )?;
    }
    sql.push(") rs ORDER BY val ASC");
    sql.push_bind_push(" LIMIT ", limit, "")?;
    sql.push_bind_push(" OFFSET ", start, "")?;
    let rows: Vec<(String, i64)> = sqlx::query_as_with(&sql.sql, sql.args)
        .fetch_all(&app.db)
        .await?;
    let total = rows.first().map(|(_, c)| *c).unwrap_or(0);
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(name, _)| json!({ "Name": name, "Value": name }))
        .collect();
    Ok(Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": start
    })))
}

// ── 相似推荐 / 首页推荐 / Shows 空桩 ─────────────────────────────────

async fn get_similar_items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(raw_item): Path<String>,
) -> Result<Json<Value>> {
    let (start, limit) = pagination_from_owner(&owner, 12, 50)?;
    let Some(work_id) = library::resolve_work_id(&app, &raw_item).await? else {
        return Ok(Json(json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": start })));
    };
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "WITH target AS (
            SELECT id, studio_id, series_id, content_type
            FROM media_works WHERE id = $1
         )
         SELECT w.id, COUNT(*) OVER() AS total
         FROM media_works w, target t
         WHERE w.id <> t.id
           AND w.publication_state = 'published'
           AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)
           AND (
               (t.series_id IS NOT NULL AND w.series_id = t.series_id)
               OR (t.studio_id IS NOT NULL AND w.studio_id = t.studio_id)
               OR EXISTS (
                   SELECT 1 FROM work_tags wt1
                   JOIN work_tags wt2 ON wt1.tag_id = wt2.tag_id
                   WHERE wt1.work_id = t.id AND wt2.work_id = w.id
               )
               OR w.content_type = t.content_type
           )
         ORDER BY
             CASE WHEN t.series_id IS NOT NULL AND w.series_id = t.series_id THEN 0 ELSE 1 END,
             CASE WHEN t.studio_id IS NOT NULL AND w.studio_id = t.studio_id THEN 0 ELSE 1 END,
             w.updated_at DESC, w.id DESC
         LIMIT $2 OFFSET $3",
    )
    .bind(work_id)
    .bind(limit)
    .bind(start)
    .fetch_all(&app.db)
    .await?;
    let total = rows.first().map(|(_, c)| *c).unwrap_or(0);
    let ids: Vec<i64> = rows.into_iter().map(|(id, _)| id).collect();
    let items = library::render_works_by_ids(&app, &owner, &ids, false).await?;
    Ok(Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": start
    })))
}

async fn get_suggestions(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    let (start, limit) = pagination_from_owner(&owner, 20, 50)?;
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT w.id, COUNT(*) OVER() AS total
         FROM media_works w
         WHERE w.publication_state = 'published'
           AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)
         ORDER BY coalesce((w.scores->0->>'score')::double precision, 0) DESC, w.updated_at DESC, w.id DESC
         LIMIT $1 OFFSET $2",
    )
    .bind(limit)
    .bind(start)
    .fetch_all(&app.db)
    .await?;
    let total = rows.first().map(|(_, c)| *c).unwrap_or(0);
    let ids: Vec<i64> = rows.into_iter().map(|(id, _)| id).collect();
    let items = library::render_works_by_ids(&app, &owner, &ids, false).await?;
    Ok(Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": start
    })))
}

async fn get_movie_recommendations(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT w.id
         FROM media_works w
         WHERE w.publication_state = 'published'
           AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)
         ORDER BY coalesce((w.scores->0->>'score')::double precision, 0) DESC, w.updated_at DESC, w.id DESC
         LIMIT 12",
    )
    .fetch_all(&app.db)
    .await?;
    if ids.is_empty() {
        return Ok(Json(json!([])));
    }
    let items = library::render_works_by_ids(&app, &owner, &ids, false).await?;
    Ok(Json(json!([
        {
            "CategoryId": "rec_top_movies",
            "RecommendationType": "SimilarToRecentlyPlayed",
            "BaselineItemName": "高分精选",
            "Items": items
        }
    ])))
}

async fn get_empty_query_list(Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let (start, _) = pagination_from_owner(&owner, 50, 500)?;
    Ok(Json(json!({
        "Items": [],
        "TotalRecordCount": 0,
        "StartIndex": start
    })))
}

// ── DisplayPreferences ──────────────────────────────────────────────

fn valid_prefs_id(prefs_id: &str) -> bool {
    !prefs_id.is_empty() && prefs_id.chars().count() <= 128
}

fn valid_client_name(client: &str) -> bool {
    !client.is_empty() && client.chars().count() <= 64
}

fn default_display_prefs(prefs_id: &str, client: &str) -> Value {
    json!({
        "Id": prefs_id,
        "ViewType": null,
        "SortBy": "SortName",
        "IndexBy": null,
        "RememberIndexing": false,
        "PrimaryImageHeight": 250,
        "PrimaryImageWidth": 250,
        "CustomPrefs": {},
        "ScrollDirection": "Horizontal",
        "ShowBackdrop": true,
        "RememberSorting": false,
        "SortOrder": "Ascending",
        "Client": client
    })
}

async fn get_display_preferences(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(prefs_id): Path<String>,
) -> Result<Json<Value>> {
    let client = owner
        .query
        .get("Client")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("emby");
    if !valid_prefs_id(&prefs_id) || !valid_client_name(client) {
        return Err(BAD);
    }
    let saved: Option<Value> = sqlx::query_scalar(
        "SELECT prefs_json FROM user_display_preferences
         WHERE user_id = $1 AND client = $2 AND display_prefs_id = $3",
    )
    .bind(owner.id)
    .bind(client)
    .bind(&prefs_id)
    .fetch_optional(&app.db)
    .await?;

    let mut prefs = saved.filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    let defaults = default_display_prefs(&prefs_id, client);
    if let (Some(obj), Some(def_obj)) = (prefs.as_object_mut(), defaults.as_object()) {
        for (k, v) in def_obj {
            obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    Ok(Json(prefs))
}

async fn post_display_preferences(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(prefs_id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<StatusCode> {
    if !valid_prefs_id(&prefs_id) || !payload.is_object() {
        return Err(BAD);
    }
    let client = owner
        .query
        .get("Client")
        .or_else(|| payload.get("Client").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("emby");
    if !valid_client_name(client) {
        return Err(BAD);
    }
    sqlx::query(
        "INSERT INTO user_display_preferences(user_id, client, display_prefs_id, prefs_json, updated_at)
         VALUES($1, $2, $3, $4, now())
         ON CONFLICT(user_id, client, display_prefs_id)
         DO UPDATE SET prefs_json = EXCLUDED.prefs_json, updated_at = now()",
    )
    .bind(owner.id)
    .bind(client)
    .bind(&prefs_id)
    .bind(&payload)
    .execute(&app.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ── 播放列表 (Playlists) 与合集 (Collections / BoxSets) ────────────────

fn parse_csv_tokens(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn extract_body_ids(query_val: Option<&str>, body: &Value, key: &str) -> Vec<String> {
    if let Some(v) = query_val {
        return parse_csv_tokens(Some(v));
    }
    match body.get(key) {
        Some(Value::String(s)) => parse_csv_tokens(Some(s)),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .flat_map(|s| parse_csv_tokens(Some(s)))
            .collect(),
        _ => Vec::new(),
    }
}

async fn resolve_work_ids_from_tokens(app: &App, tokens: &[String]) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in tokens {
        if let Some(wid) = library::resolve_work_id(app, token).await? {
            if seen.insert(wid) {
                out.push(wid);
            }
        }
    }
    Ok(out)
}

fn parse_prefixed_id(raw: &str, prefix: &str) -> Result<i64> {
    raw.strip_prefix(prefix)
        .unwrap_or(raw)
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(BAD)
}

async fn check_list_permission(
    app: &App,
    owner: &Owner,
    collection: bool,
    list_id: i64,
    write: bool,
) -> Result<()> {
    let table = if collection { "collections" } else { "playlists" };
    let row: Option<(Option<i64>,)> =
        sqlx::query_as(&format!("SELECT user_id FROM {table} WHERE id = $1"))
            .bind(list_id)
            .fetch_optional(&app.db)
            .await?;
    let Some((list_owner,)) = row else {
        return Err(MISSING);
    };
    let allowed = if write {
        owner.is_admin || list_owner == Some(owner.id)
    } else {
        owner.is_admin || list_owner.is_none() || list_owner == Some(owner.id)
    };
    if !allowed {
        return Err(DENIED);
    }
    Ok(())
}

async fn create_playlist(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>> {
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let name = owner
        .query
        .get("Name")
        .or_else(|| payload.get("Name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(BAD)?;
    let media_type = owner
        .query
        .get("MediaType")
        .or_else(|| payload.get("MediaType").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Video");
    let item_tokens = extract_body_ids(owner.query.get("Ids"), &payload, "Ids");
    let work_ids = resolve_work_ids_from_tokens(&app, &item_tokens).await?;

    let mut tx = app.db.begin().await?;
    let pid: i64 = sqlx::query_scalar(
        "INSERT INTO playlists(user_id, name, media_type) VALUES($1, $2, $3) RETURNING id",
    )
    .bind(owner.id)
    .bind(name)
    .bind(media_type)
    .fetch_one(&mut *tx)
    .await?;
    for (pos, wid) in work_ids.into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO playlist_items(playlist_id, work_id, position)
             VALUES($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(pid)
        .bind(wid)
        .bind(pos as i32)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "Id": format!("pl_{pid}") })))
}

async fn create_collection(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>> {
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let name = owner
        .query
        .get("Name")
        .or_else(|| payload.get("Name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(BAD)?;
    let is_locked = owner
        .query
        .get("IsLocked")
        .and_then(|v| v.parse::<bool>().ok())
        .or_else(|| payload.get("IsLocked").and_then(Value::as_bool))
        .unwrap_or(false);
    let item_tokens = extract_body_ids(owner.query.get("Ids"), &payload, "Ids");
    let work_ids = resolve_work_ids_from_tokens(&app, &item_tokens).await?;

    let mut tx = app.db.begin().await?;
    let cid: i64 = sqlx::query_scalar(
        "INSERT INTO collections(user_id, name, is_locked) VALUES($1, $2, $3) RETURNING id",
    )
    .bind(owner.id)
    .bind(name)
    .bind(is_locked)
    .fetch_one(&mut *tx)
    .await?;
    for wid in work_ids {
        sqlx::query(
            "INSERT INTO collection_items(collection_id, work_id)
             VALUES($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(cid)
        .bind(wid)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "Id": format!("col_{cid}") })))
}

pub(crate) async fn list_collection_or_playlist_items(
    app: &App,
    owner: &Owner,
    parent_id: &str,
    start: u32,
    limit: u32,
) -> Result<Value> {
    let collection = parent_id.starts_with("col_");
    let prefix = if collection { "col_" } else { "pl_" };
    let list_id = parse_prefixed_id(parent_id, prefix)?;
    check_list_permission(app, owner, collection, list_id, false).await?;

    let (rows, total): (Vec<(i64, i64)>, i64) = if collection {
        let r: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT ci.id, ci.work_id
             FROM collection_items ci
             JOIN media_works w ON w.id = ci.work_id
             WHERE ci.collection_id = $1 AND w.publication_state = 'published'
               AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)
             ORDER BY ci.id ASC
             LIMIT $2 OFFSET $3",
        )
        .bind(list_id)
        .bind(i64::from(limit))
        .bind(i64::from(start))
        .fetch_all(&app.db)
        .await?;
        let t: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM collection_items ci JOIN media_works w ON w.id = ci.work_id
             WHERE ci.collection_id = $1 AND w.publication_state = 'published'
               AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)",
        )
        .bind(list_id)
        .fetch_one(&app.db)
        .await?;
        (r, t)
    } else {
        let r: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT pi.id, pi.work_id
             FROM playlist_items pi
             JOIN media_works w ON w.id = pi.work_id
             WHERE pi.playlist_id = $1 AND w.publication_state = 'published'
               AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)
             ORDER BY pi.position ASC, pi.id ASC
             LIMIT $2 OFFSET $3",
        )
        .bind(list_id)
        .bind(i64::from(limit))
        .bind(i64::from(start))
        .fetch_all(&app.db)
        .await?;
        let t: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM playlist_items pi JOIN media_works w ON w.id = pi.work_id
             WHERE pi.playlist_id = $1 AND w.publication_state = 'published'
               AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)",
        )
        .bind(list_id)
        .fetch_one(&app.db)
        .await?;
        (r, t)
    };

    let work_ids: Vec<i64> = rows.iter().map(|(_, wid)| *wid).collect();
    let mut rendered = library::render_works_by_ids(app, owner, &work_ids, false).await?;
    if !collection {
        for (idx, item) in rendered.iter_mut().enumerate() {
            if let Some((entry_id, _)) = rows.get(idx) {
                item["PlaylistItemId"] = json!(format!("pli_{entry_id}"));
            }
        }
    }
    Ok(json!({
        "Items": rendered,
        "TotalRecordCount": total,
        "StartIndex": start
    }))
}

pub(crate) async fn discover_lists(
    app: &App,
    owner: &Owner,
    include_playlists: bool,
    include_collections: bool,
    start: u32,
    limit: u32,
    search_term: Option<&str>,
) -> Result<Value> {
    let mut all_items = Vec::new();
    let term = search_term.map(str::trim).filter(|s| !s.is_empty());

    if include_playlists {
        let rows: Vec<(i64, String, String, DateTime<Utc>, i64)> = sqlx::query_as(
            "SELECT p.id, p.name, p.media_type, p.created_at,
                    (SELECT COUNT(*) FROM playlist_items pi WHERE pi.playlist_id = p.id)
             FROM playlists p
             WHERE ($1 OR p.user_id = $2)
               AND ($3::text IS NULL OR strpos(lower(p.name), lower($3)) > 0)
             ORDER BY p.updated_at DESC, p.id DESC",
        )
        .bind(owner.is_admin)
        .bind(owner.id)
        .bind(term)
        .fetch_all(&app.db)
        .await?;
        for (id, name, media_type, created_at, child_count) in rows {
            all_items.push(json!({
                "Id": format!("pl_{id}"),
                "Name": name,
                "ServerId": app.server_id,
                "Type": "Playlist",
                "MediaType": media_type,
                "IsFolder": true,
                "ChildCount": child_count,
                "DateCreated": created_at,
                "UserData": { "PlaybackPositionTicks": 0, "PlayCount": 0, "IsFavorite": false, "Played": false }
            }));
        }
    }
    if include_collections {
        let rows: Vec<(i64, String, DateTime<Utc>, i64)> = sqlx::query_as(
            "SELECT c.id, c.name, c.created_at,
                    (SELECT COUNT(*) FROM collection_items ci WHERE ci.collection_id = c.id)
             FROM collections c
             WHERE ($1 OR c.user_id IS NULL OR c.user_id = $2)
               AND ($3::text IS NULL OR strpos(lower(c.name), lower($3)) > 0)
             ORDER BY c.updated_at DESC, c.id DESC",
        )
        .bind(owner.is_admin)
        .bind(owner.id)
        .bind(term)
        .fetch_all(&app.db)
        .await?;
        for (id, name, created_at, child_count) in rows {
            all_items.push(json!({
                "Id": format!("col_{id}"),
                "Name": name,
                "ServerId": app.server_id,
                "Type": "BoxSet",
                "IsFolder": true,
                "ChildCount": child_count,
                "DateCreated": created_at,
                "UserData": { "PlaybackPositionTicks": 0, "PlayCount": 0, "IsFavorite": false, "Played": false }
            }));
        }
    }

    let total = all_items.len();
    let page: Vec<Value> = all_items
        .into_iter()
        .skip(start as usize)
        .take(limit as usize)
        .collect();
    Ok(json!({
        "Items": page,
        "TotalRecordCount": total,
        "StartIndex": start
    }))
}

pub(crate) async fn get_list_detail(app: &App, owner: &Owner, item_id: &str) -> Result<Value> {
    let collection = item_id.starts_with("col_");
    let prefix = if collection { "col_" } else { "pl_" };
    let list_id = parse_prefixed_id(item_id, prefix)?;
    check_list_permission(app, owner, collection, list_id, false).await?;
    if collection {
        let (name, created_at, child_count): (String, DateTime<Utc>, i64) = sqlx::query_as(
            "SELECT name, created_at, (SELECT COUNT(*) FROM collection_items WHERE collection_id = $1)
             FROM collections WHERE id = $1",
        )
        .bind(list_id)
        .fetch_optional(&app.db)
        .await?
        .ok_or(MISSING)?;
        Ok(json!({
            "Id": format!("col_{list_id}"),
            "Name": name,
            "ServerId": app.server_id,
            "Type": "BoxSet",
            "IsFolder": true,
            "ChildCount": child_count,
            "DateCreated": created_at,
            "UserData": { "PlaybackPositionTicks": 0, "PlayCount": 0, "IsFavorite": false, "Played": false }
        }))
    } else {
        let (name, media_type, created_at, child_count): (String, String, DateTime<Utc>, i64) =
            sqlx::query_as(
                "SELECT name, media_type, created_at, (SELECT COUNT(*) FROM playlist_items WHERE playlist_id = $1)
                 FROM playlists WHERE id = $1",
            )
            .bind(list_id)
            .fetch_optional(&app.db)
            .await?
            .ok_or(MISSING)?;
        Ok(json!({
            "Id": format!("pl_{list_id}"),
            "Name": name,
            "ServerId": app.server_id,
            "Type": "Playlist",
            "MediaType": media_type,
            "IsFolder": true,
            "ChildCount": child_count,
            "DateCreated": created_at,
            "UserData": { "PlaybackPositionTicks": 0, "PlayCount": 0, "IsFavorite": false, "Played": false }
        }))
    }
}

async fn get_playlist_items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(raw_id): Path<String>,
) -> Result<Json<Value>> {
    let (start, limit) = pagination_from_owner(&owner, 100, 500)?;
    let val = list_collection_or_playlist_items(
        &app,
        &owner,
        &format!("pl_{}", parse_prefixed_id(&raw_id, "pl_")?),
        start as u32,
        limit as u32,
    )
    .await?;
    Ok(Json(val))
}

async fn get_collection_items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(raw_id): Path<String>,
) -> Result<Json<Value>> {
    let (start, limit) = pagination_from_owner(&owner, 100, 500)?;
    let val = list_collection_or_playlist_items(
        &app,
        &owner,
        &format!("col_{}", parse_prefixed_id(&raw_id, "col_")?),
        start as u32,
        limit as u32,
    )
    .await?;
    Ok(Json(val))
}

async fn add_list_items_inner(
    app: &App,
    owner: &Owner,
    raw_id: &str,
    collection: bool,
    body: Option<Json<Value>>,
) -> Result<StatusCode> {
    let prefix = if collection { "col_" } else { "pl_" };
    let list_id = parse_prefixed_id(raw_id, prefix)?;
    check_list_permission(app, owner, collection, list_id, true).await?;
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let tokens = extract_body_ids(owner.query.get("Ids"), &payload, "Ids");
    let work_ids = resolve_work_ids_from_tokens(app, &tokens).await?;
    if work_ids.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    let mut tx = app.db.begin().await?;
    if collection {
        for wid in work_ids {
            sqlx::query(
                "INSERT INTO collection_items(collection_id, work_id) VALUES($1, $2) ON CONFLICT DO NOTHING",
            )
            .bind(list_id)
            .bind(wid)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE collections SET updated_at = now() WHERE id = $1")
            .bind(list_id)
            .execute(&mut *tx)
            .await?;
    } else {
        let mut next_pos: i32 = sqlx::query_scalar(
            "SELECT coalesce(max(position) + 1, 0) FROM playlist_items WHERE playlist_id = $1",
        )
        .bind(list_id)
        .fetch_one(&mut *tx)
        .await?;
        for wid in work_ids {
            let res = sqlx::query(
                "INSERT INTO playlist_items(playlist_id, work_id, position) VALUES($1, $2, $3) ON CONFLICT DO NOTHING",
            )
            .bind(list_id)
            .bind(wid)
            .bind(next_pos)
            .execute(&mut *tx)
            .await?;
            if res.rows_affected() > 0 {
                next_pos += 1;
            }
        }
        sqlx::query("UPDATE playlists SET updated_at = now() WHERE id = $1")
            .bind(list_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_playlist_items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<StatusCode> {
    add_list_items_inner(&app, &owner, &id, false, body).await
}

async fn add_collection_items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<StatusCode> {
    add_list_items_inner(&app, &owner, &id, true, body).await
}

async fn remove_list_items_inner(
    app: &App,
    owner: &Owner,
    raw_id: &str,
    collection: bool,
    body: Option<Json<Value>>,
) -> Result<StatusCode> {
    let prefix = if collection { "col_" } else { "pl_" };
    let list_id = parse_prefixed_id(raw_id, prefix)?;
    check_list_permission(app, owner, collection, list_id, true).await?;
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let entry_tokens = extract_body_ids(owner.query.get("EntryIds"), &payload, "EntryIds");
    let item_tokens = extract_body_ids(owner.query.get("Ids"), &payload, "Ids");
    let entry_ids: Vec<i64> = entry_tokens
        .iter()
        .filter_map(|t| t.strip_prefix("pli_").unwrap_or(t).parse::<i64>().ok())
        .collect();
    let work_ids = resolve_work_ids_from_tokens(app, &item_tokens).await?;

    let mut tx = app.db.begin().await?;
    if collection {
        if !entry_ids.is_empty() {
            sqlx::query(
                "DELETE FROM collection_items WHERE collection_id = $1 AND id = ANY($2)",
            )
            .bind(list_id)
            .bind(&entry_ids)
            .execute(&mut *tx)
            .await?;
        }
        if !work_ids.is_empty() {
            sqlx::query(
                "DELETE FROM collection_items WHERE collection_id = $1 AND work_id = ANY($2)",
            )
            .bind(list_id)
            .bind(&work_ids)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE collections SET updated_at = now() WHERE id = $1")
            .bind(list_id)
            .execute(&mut *tx)
            .await?;
    } else {
        if !entry_ids.is_empty() {
            sqlx::query(
                "DELETE FROM playlist_items WHERE playlist_id = $1 AND id = ANY($2)",
            )
            .bind(list_id)
            .bind(&entry_ids)
            .execute(&mut *tx)
            .await?;
        }
        if !work_ids.is_empty() {
            sqlx::query(
                "DELETE FROM playlist_items WHERE playlist_id = $1 AND work_id = ANY($2)",
            )
            .bind(list_id)
            .bind(&work_ids)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE playlists SET updated_at = now() WHERE id = $1")
            .bind(list_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_playlist_items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<StatusCode> {
    remove_list_items_inner(&app, &owner, &id, false, body).await
}

async fn remove_collection_items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<StatusCode> {
    remove_list_items_inner(&app, &owner, &id, true, body).await
}

async fn move_playlist_item(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path((raw_id, raw_item, new_index)): Path<(String, String, usize)>,
) -> Result<StatusCode> {
    let list_id = parse_prefixed_id(&raw_id, "pl_")?;
    check_list_permission(&app, &owner, false, list_id, true).await?;

    let mut tx = app.db.begin().await?;
    let mut rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, work_id FROM playlist_items WHERE playlist_id = $1 ORDER BY position ASC, id ASC",
    )
    .bind(list_id)
    .fetch_all(&mut *tx)
    .await?;

    let target_entry = raw_item
        .strip_prefix("pli_")
        .unwrap_or(&raw_item)
        .parse::<i64>()
        .ok();
    let target_work = library::resolve_work_id(&app, &raw_item).await?;
    let pos = rows
        .iter()
        .position(|(eid, wid)| {
            (raw_item.starts_with("pli_") && target_entry == Some(*eid))
                || target_work == Some(*wid)
                || target_entry == Some(*eid)
        })
        .ok_or(MISSING)?;

    let moved = rows.remove(pos);
    let insert_at = new_index.min(rows.len());
    rows.insert(insert_at, moved);

    for (idx, (eid, _)) in rows.into_iter().enumerate() {
        sqlx::query("UPDATE playlist_items SET position = $1 WHERE id = $2")
            .bind(idx as i32)
            .bind(eid)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE playlists SET updated_at = now() WHERE id = $1")
        .bind(list_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_list_by_raw_id(app: &App, owner: &Owner, raw_id: &str, force_kind: Option<bool>) -> Result<StatusCode> {
    let (collection, list_id) = match force_kind {
        Some(true) => (true, parse_prefixed_id(raw_id, "col_")?),
        Some(false) => (false, parse_prefixed_id(raw_id, "pl_")?),
        None if raw_id.starts_with("col_") => (true, parse_prefixed_id(raw_id, "col_")?),
        None if raw_id.starts_with("pl_") => (false, parse_prefixed_id(raw_id, "pl_")?),
        None => return Err(DENIED),
    };
    check_list_permission(app, owner, collection, list_id, true).await?;
    let table = if collection { "collections" } else { "playlists" };
    sqlx::query(&format!("DELETE FROM {table} WHERE id = $1"))
        .bind(list_id)
        .execute(&app.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_list(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    OriginalUri(uri): OriginalUri,
    Path(raw_id): Path<String>,
) -> Result<StatusCode> {
    let collection = uri.path().contains("/Collections/");
    delete_list_by_raw_id(&app, &owner, &raw_id, Some(collection)).await
}

pub(crate) async fn delete_emby_item(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(raw_id): Path<String>,
) -> Result<StatusCode> {
    delete_list_by_raw_id(&app, &owner, &raw_id, None).await
}

// ── 系统运维与状态桩 ─────────────────────────────────────────────────

async fn post_library_refresh(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<StatusCode> {
    if !owner.is_admin {
        return Err(DENIED);
    }
    let _ = scanner::trigger_all_enabled_scans(&app).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_scheduled_tasks(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    if !owner.is_admin {
        return Err(DENIED);
    }
    let scan_running: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scan_runs WHERE status = 'running')")
            .fetch_one(&app.db)
            .await?;
    let last_scan: Option<(DateTime<Utc>, Option<DateTime<Utc>>, String)> = sqlx::query_as(
        "SELECT started_at, finished_at, status FROM scan_runs ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(&app.db)
    .await?;

    let scrape_running: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM scrape_tasks WHERE status IN ('queued','running','retry_wait'))",
    )
    .fetch_one(&app.db)
    .await?;
    let last_scrape: Option<(DateTime<Utc>, String)> = sqlx::query_as(
        "SELECT updated_at, status FROM scrape_tasks WHERE status IN ('succeeded','failed') ORDER BY updated_at DESC LIMIT 1",
    )
    .fetch_optional(&app.db)
    .await?;

    Ok(Json(json!([
        {
            "Name": "扫描小雅媒体库",
            "State": if scan_running { "Running" } else { "Idle" },
            "CurrentProgressPercentage": if scan_running { Some(50.0) } else { None::<f64> },
            "Id": "rx_scan_roots",
            "Category": "Library",
            "Key": "RefreshLibrary",
            "Description": "遍历小雅 AList 白名单根目录并增量同步索引",
            "LastExecutionResult": last_scan.map(|(started, finished, status)| json!({
                "StartTimeUtc": started.to_rfc3339(),
                "EndTimeUtc": finished.unwrap_or(started).to_rfc3339(),
                "Status": if status == "failed" { "Failed" } else { "Completed" }
            }))
        },
        {
            "Name": "后台元数据与封面刮削",
            "State": if scrape_running { "Running" } else { "Idle" },
            "CurrentProgressPercentage": if scrape_running { Some(50.0) } else { None::<f64> },
            "Id": "rx_scrape_metadata",
            "Category": "Library",
            "Key": "RefreshMetadata",
            "Description": "多站点聚合元数据与海报墙图片本地缓存",
            "LastExecutionResult": last_scrape.map(|(updated, status)| json!({
                "StartTimeUtc": updated.to_rfc3339(),
                "EndTimeUtc": updated.to_rfc3339(),
                "Status": if status == "failed" { "Failed" } else { "Completed" }
            }))
        }
    ])))
}

async fn post_run_scheduled_task(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(task_id): Path<String>,
) -> Result<StatusCode> {
    if !owner.is_admin {
        return Err(DENIED);
    }
    if task_id == "rx_scan_roots" {
        let _ = scanner::trigger_all_enabled_scans(&app).await?;
        Ok(StatusCode::NO_CONTENT)
    } else if task_id == "rx_scrape_metadata" {
        sqlx::query(
            "INSERT INTO scrape_tasks(work_id, kind, status)
             SELECT w.id, 'scrape', 'queued'
             FROM media_works w
             WHERE w.metadata_revision = 0
             ON CONFLICT DO NOTHING",
        )
        .execute(&app.db)
        .await?;
        app.scrape_notify.notify_one();
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(MISSING)
    }
}

async fn get_activity_log_entries(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    if !owner.is_admin {
        return Err(DENIED);
    }
    let (start, limit) = pagination_from_owner(&owner, 50, 200)?;
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scan_runs")
        .fetch_one(&app.db)
        .await?;
    let rows: Vec<(i64, String, String, DateTime<Utc>, i64, Option<String>)> = sqlx::query_as(
        "SELECT sr.id, r.logical_path, sr.status, sr.started_at, sr.scanned_count, sr.failure_kind
         FROM scan_runs sr
         JOIN scan_roots r ON r.id = sr.root_id
         ORDER BY sr.id DESC
         LIMIT $1 OFFSET $2",
    )
    .bind(limit)
    .bind(start)
    .fetch_all(&app.db)
    .await?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, root_path, status, started_at, scanned, failure)| {
            let severity = if status == "failed" { "Error" } else { "Info" };
            let overview = match failure {
                Some(ref err) if !err.is_empty() => {
                    format!("目录 {root_path} 扫描异常: {err}（已处理 {scanned} 项）")
                }
                _ => format!("目录 {root_path} 扫描完成，共遍历 {scanned} 个视频条目"),
            };
            json!({
                "Id": id,
                "Name": format!("媒体库扫描 ({status})"),
                "Overview": overview,
                "ShortOverview": overview,
                "Type": "LibrarySync",
                "Date": started_at.to_rfc3339(),
                "Severity": severity
            })
        })
        .collect();
    Ok(Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": start
    })))
}

async fn get_system_endpoint() -> Json<Value> {
    Json(json!({
        "IsLocal": true,
        "IsInNetwork": true
    }))
}

async fn get_livetv_info() -> Json<Value> {
    Json(json!({
        "Services": [],
        "IsEnabled": false,
        "EnabledUsers": []
    }))
}

async fn delete_active_encodings() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn get_media_segments() -> Json<Value> {
    Json(json!({
        "Items": [],
        "TotalRecordCount": 0,
        "StartIndex": 0
    }))
}

// ── Emby WebSocket (/embywebsocket & /socket) ───────────────────────

async fn emby_websocket(
    ws: WebSocketUpgrade,
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Response {
    ws.on_upgrade(move |socket| handle_websocket(socket, app, owner))
}

async fn send_ws_json(socket: &mut WebSocket, msg_type: &str, data: Value) -> bool {
    let payload = json!({
        "MessageType": msg_type,
        "MessageId": uuid::Uuid::new_v4().simple().to_string(),
        "Data": data
    });
    socket
        .send(Message::Text(payload.to_string()))
        .await
        .is_ok()
}

fn sessions_payload_digest(sessions: &[Value]) -> u64 {
    let s = serde_json::to_string(sessions).unwrap_or_default();
    xxh3_64(s.as_bytes())
}

async fn handle_websocket(mut socket: WebSocket, app: App, owner: Owner) {
    let mut rx = app.ws_events.subscribe();
    let mut sessions_subscribed = false;
    let mut last_sessions_digest = 0u64;
    let mut interval = tokio::time::interval(Duration::from_secs(15));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    if let Ok(initial) = auth::list_sessions(&app, owner.id, owner.is_admin, Some(&owner)).await {
        last_sessions_digest = sessions_payload_digest(&initial);
        let _ = send_ws_json(&mut socket, "Sessions", Value::Array(initial)).await;
    }

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else {
                    break;
                };
                match msg {
                    Message::Text(text) => {
                        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let msg_type = parsed
                            .get("MessageType")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        match msg_type {
                            "SessionsStart" => {
                                sessions_subscribed = true;
                                if let Ok(list) = auth::list_sessions(&app, owner.id, owner.is_admin, Some(&owner)).await {
                                    last_sessions_digest = sessions_payload_digest(&list);
                                    if !send_ws_json(&mut socket, "Sessions", Value::Array(list)).await {
                                        break;
                                    }
                                }
                            }
                            "SessionsStop" => {
                                sessions_subscribed = false;
                            }
                            "KeepAlive" => {
                                if !send_ws_json(&mut socket, "KeepAlive", json!({})).await {
                                    break;
                                }
                            }
                            "PlaybackStart" | "PlaybackProgress" | "PlaybackStopped" => {
                                if let Some(data) = parsed.get("Data").cloned() {
                                    let on_stop = msg_type == "PlaybackStopped";
                                    let _ = playback::record_playback_payload(
                                        app.clone(),
                                        owner.clone(),
                                        data,
                                        on_stop,
                                    )
                                    .await;
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Ping(payload) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            event = rx.recv() => {
                let Ok(WsServerEvent { target_user_id, message_type, data }) = event else {
                    continue;
                };
                let visible = owner.is_admin || target_user_id.is_none() || target_user_id == Some(owner.id);
                if !visible {
                    continue;
                }
                if message_type == "Sessions" {
                    if !sessions_subscribed {
                        continue;
                    }
                    if let Ok(list) = auth::list_sessions(&app, owner.id, owner.is_admin, Some(&owner)).await {
                        let digest = sessions_payload_digest(&list);
                        if digest != last_sessions_digest {
                            last_sessions_digest = digest;
                            if !send_ws_json(&mut socket, "Sessions", Value::Array(list)).await {
                                break;
                            }
                        }
                    }
                } else if !send_ws_json(&mut socket, &message_type, data).await {
                    break;
                }
            }
            _ = interval.tick() => {
                if !send_ws_json(&mut socket, "KeepAlive", json!({})).await {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[tokio::test]
    async fn public_compat_routes_work_and_avatar_supports_etag_304() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = public_routes().with_state(crate::tests::lazy_test_app());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{addr}");

        let branding = client
            .get(format!("{base}/Branding/Configuration"))
            .send()
            .await
            .unwrap();
        assert_eq!(branding.status(), reqwest::StatusCode::OK);

        let ratings = client
            .get(format!("{base}/Localization/ParentalRatings"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(ratings.as_array().unwrap().len() >= 5);

        let avatar = client
            .get(format!("{base}/Users/nonexistent/Images/Primary"))
            .send()
            .await
            .unwrap();
        assert_eq!(avatar.status(), reqwest::StatusCode::OK);
        assert_eq!(avatar.headers()[header::CONTENT_TYPE], "image/png");
        let etag = avatar.headers()[header::ETAG].clone();

        let head = client
            .request(Method::HEAD, format!("{base}/Users/nonexistent/Images/Primary"))
            .send()
            .await
            .unwrap();
        assert_eq!(head.status(), reqwest::StatusCode::OK);
        assert_eq!(head.headers()[header::ETAG], etag);

        let cached = client
            .get(format!("{base}/Users/other/Images/Primary"))
            .header(header::IF_NONE_MATCH, etag)
            .send()
            .await
            .unwrap();
        assert_eq!(cached.status(), reqwest::StatusCode::NOT_MODIFIED);
        server.abort();
    }

    #[test]
    fn display_prefs_validation_and_defaults_work() {
        assert!(valid_prefs_id("home"));
        assert!(!valid_prefs_id(""));
        assert!(!valid_prefs_id(&"x".repeat(129)));
        assert!(valid_client_name("emby"));
        assert!(!valid_client_name(""));
        assert!(!valid_client_name(&"c".repeat(65)));
        let d = default_display_prefs("home", "Infuse");
        assert_eq!(d["Id"], "home");
        assert_eq!(d["Client"], "Infuse");
        assert_eq!(d["SortBy"], "SortName");
    }

    #[test]
    fn extracts_csv_and_array_ids_uniformly() {
        assert_eq!(
            extract_body_ids(Some("work_1, work_2"), &json!({}), "Ids"),
            vec!["work_1", "work_2"]
        );
        assert_eq!(
            extract_body_ids(None, &json!({"Ids": ["work_3", "work_4,work_5"]}), "Ids"),
            vec!["work_3", "work_4", "work_5"]
        );
    }
}

use crate::{App, BAD, DENIED};
use axum::{
    extract::{ConnectInfo, Path, Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use chrono::{DateTime, Utc};
use ring::{
    digest::{digest, SHA256},
    pbkdf2,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    num::NonZeroU32,
    time::Duration,
};
use uuid::Uuid;

const ITERATIONS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();

pub async fn initialize(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner: &str,
    revision: &str,
) -> anyhow::Result<String> {
    if let Some((id, server, name, source, is_admin)) =
        sqlx::query_as::<_, (i64, String, String, String, bool)>(
            "SELECT id, server_id, username, source_revision, is_admin
             FROM users
             ORDER BY id ASC
             LIMIT 1",
        )
        .fetch_optional(&mut **tx)
        .await?
    {
        anyhow::ensure!(
            name == owner && source == revision,
            "所有者或小雅挂载已变更，禁止复用旧库"
        );
        if !is_admin {
            sqlx::query("UPDATE users SET is_admin = true WHERE id = $1")
                .bind(id)
                .execute(&mut **tx)
                .await?;
        }
        return Ok(server);
    }
    let salt = Uuid::new_v4();
    let mut hash = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        ITERATIONS,
        salt.as_bytes(),
        crate::secret("RX_AMANE_OWNER_PASSWORD")?.as_bytes(),
        &mut hash,
    );
    let server = Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO users(username,password_hash,salt,server_id,source_revision,is_admin)
         VALUES($1,$2,$3,$4,$5,true)",
    )
    .bind(owner)
    .bind(hash.as_slice())
    .bind(salt.as_bytes().as_slice())
    .bind(&server)
    .bind(revision)
    .execute(&mut **tx)
    .await?;
    Ok(server)
}

#[derive(Clone)]
pub struct CachedToken {
    pub user_id: i64,
    pub username: String,
    pub is_admin: bool,
    pub device_id: String,
    pub device_name: String,
    pub client_name: String,
}

#[derive(Clone)]
pub struct ActiveSession {
    pub last_activity: DateTime<Utc>,
    pub now_playing_item_id: Option<String>,
    pub now_playing_work_id: Option<i64>,
    pub now_playing_name: Option<String>,
    pub now_playing_runtime_ticks: Option<i64>,
    pub position_ticks: i64,
    pub is_paused: bool,
    pub next_part_prewarmed: bool,
}

impl ActiveSession {
    fn idle(now: DateTime<Utc>) -> Self {
        Self {
            last_activity: now,
            now_playing_item_id: None,
            now_playing_work_id: None,
            now_playing_name: None,
            now_playing_runtime_ticks: None,
            position_ticks: 0,
            is_paused: false,
            next_part_prewarmed: false,
        }
    }
}

#[derive(Clone)]
pub struct Owner {
    pub id: i64,
    pub token: String,
    pub token_digest: String,
    pub ua: String,
    pub query: EmbyQuery,
    pub name: String,
    pub is_admin: bool,
    pub device: String,
    pub device_name: String,
    pub client_name: String,
}

#[derive(Clone, Default)]
pub struct EmbyQuery(HashMap<String, String>);

fn key(k: &str) -> String {
    let s = k.to_ascii_lowercase().replace(['_', '-'], "");
    match s.as_str() {
        "xembytoken" | "xmediabrowsertoken" => "apikey".into(),
        _ => s,
    }
}

impl EmbyQuery {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.0.get(&key(k)).map(String::as_str)
    }

    pub(crate) fn from_json_overlay(
        &self,
        obj: &serde_json::Map<String, Value>,
    ) -> crate::Result<Self> {
        let mut next = Self::default();
        for (k, v) in obj {
            if v.is_null() {
                continue;
            }
            if let Some(s) = v.as_str() {
                next.add(k, s)?;
            } else if v.is_number() || v.is_boolean() {
                next.add(k, &v.to_string())?;
            }
        }
        // 保留鉴权参数与未在消息体中覆写的基础参数。
        for (k, v) in &self.0 {
            next.0.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Ok(next)
    }

    fn add(&mut self, k: &str, v: &str) -> crate::Result<()> {
        if v.is_empty() {
            return Ok(());
        }
        let k = key(k);
        if let Some(old) = self.0.get(&k) {
            if matches!(
                k.as_str(),
                "userid" | "mediasourceid" | "itemid" | "playsessionid"
            ) && old != v
            {
                return Err(BAD);
            }
        } else {
            self.0.insert(k, v.to_owned());
        }
        Ok(())
    }
}

fn token_digest_bytes(token: &str) -> Vec<u8> {
    digest(&SHA256, token.as_bytes()).as_ref().to_vec()
}

fn digest_hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(bytes)
}

fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .or_else(|| {
            headers
                .get("x-forwarded-for")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(',').next())
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| peer.map(|address| address.ip().to_string()))
        .unwrap_or_else(|| "unknown".to_string())
}

fn header_lossy(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
}

fn extract_emby_auth_field(auth_header: &str, key: &str) -> Option<String> {
    let bytes = auth_header.as_bytes();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    let mut fields = Vec::new();
    for (i, &byte) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if quoted && byte == b'\\' {
            escaped = true;
            continue;
        }
        if byte == b'"' {
            quoted = !quoted;
            continue;
        }
        if (byte == b',' || byte == b';') && !quoted {
            fields.push(&auth_header[start..i]);
            start = i + 1;
        }
    }
    if !quoted {
        fields.push(&auth_header[start..]);
    }
    for field in fields {
        let Some((name, raw)) = field.trim().split_once('=') else {
            continue;
        };
        let name = name.split_whitespace().last().unwrap_or_default();
        if !name.eq_ignore_ascii_case(key) {
            continue;
        }
        let raw = raw.trim();
        let value = if let Some(rest) = raw.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = rest.chars();
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => break,
                    '\\' => {
                        if let Some(escaped) = chars.next() {
                            out.push(escaped);
                        }
                    }
                    _ => out.push(ch),
                }
            }
            out
        } else {
            raw.trim().to_string()
        };
        if !value.is_empty() {
            return Some(value);
        }
    }
    None
}

pub(super) fn extract_emby_token(headers: &HeaderMap, api_key: Option<&str>) -> Option<String> {
    for key in ["x-emby-token", "x-mediabrowser-token", "x-admin-token"] {
        if let Some(t) = header_lossy(headers, key)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            return Some(t);
        }
    }
    for auth in ["authorization", "x-emby-authorization"]
        .into_iter()
        .filter_map(|key| header_lossy(headers, key))
    {
        if let Some(tok) = extract_emby_auth_field(&auth, "Token") {
            return Some(tok);
        }
        let trimmed = auth.trim();
        if let Some(tok) = trimmed
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
            .map(|(_, token)| token.trim())
            .filter(|s| !s.is_empty())
        {
            return Some(tok.to_string());
        }
    }
    api_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

async fn invalidate_token_caches(app: &App, digests: &[Vec<u8>]) {
    for raw in digests {
        let hex = digest_hex(raw);
        app.token_cache.invalidate(&hex).await;
        app.token_touch_debounce.invalidate(&hex).await;
        app.client_capabilities.invalidate(&hex).await;
        app.active_sessions.invalidate(&hex).await;
    }
}

#[allow(clippy::too_many_arguments)]
fn next_session_state(
    existing: Option<ActiveSession>,
    now: DateTime<Utc>,
    item_id: Option<&str>,
    work_id: Option<i64>,
    item_name: Option<&str>,
    runtime_ticks: Option<i64>,
    position_ticks: i64,
    is_paused: bool,
    stopped: bool,
    next_prewarmed: bool,
) -> ActiveSession {
    if stopped {
        return ActiveSession::idle(now);
    }
    let mut s = existing.unwrap_or_else(|| ActiveSession::idle(now));
    let switching_item = item_id.is_some_and(|id| s.now_playing_item_id.as_deref() != Some(id));
    if switching_item {
        s.next_part_prewarmed = false;
        s.now_playing_runtime_ticks = None;
    }
    s.last_activity = now;
    if let Some(id) = item_id {
        s.now_playing_item_id = Some(id.to_owned());
    }
    if work_id.is_some() {
        s.now_playing_work_id = work_id;
    }
    if let Some(name) = item_name {
        s.now_playing_name = Some(name.to_owned());
    }
    if runtime_ticks.is_some() {
        s.now_playing_runtime_ticks = runtime_ticks;
    }
    s.position_ticks = position_ticks;
    s.is_paused = is_paused;
    if next_prewarmed {
        s.next_part_prewarmed = true;
    }
    s
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn update_session_playback(
    app: &App,
    owner: &Owner,
    item_id: Option<&str>,
    work_id: Option<i64>,
    item_name: Option<&str>,
    runtime_ticks: Option<i64>,
    position_ticks: i64,
    is_paused: bool,
    stopped: bool,
    next_prewarmed: bool,
) {
    let existing = app.active_sessions.get(&owner.token_digest).await;
    let next = next_session_state(
        existing,
        Utc::now(),
        item_id,
        work_id,
        item_name,
        runtime_ticks,
        position_ticks,
        is_paused,
        stopped,
        next_prewarmed,
    );
    app.active_sessions
        .insert(owner.token_digest.clone(), next)
        .await;
    broadcast_sessions(app, owner.id);
}

#[derive(Clone, Debug)]
pub struct WsServerEvent {
    pub target_user_id: Option<i64>,
    pub message_type: String,
    pub data: Value,
}

pub fn broadcast_user_data(app: &App, user_id: i64, item_id: &str, user_data: &Value) {
    let mut item_data = user_data.clone();
    if let Some(obj) = item_data.as_object_mut() {
        obj.entry("ItemId".to_string())
            .or_insert_with(|| json!(item_id));
    }
    let _ = app.ws_events.send(WsServerEvent {
        target_user_id: Some(user_id),
        message_type: "UserDataChanged".to_owned(),
        data: json!({
            "UserId": user_id.to_string(),
            "UserDataList": [item_data]
        }),
    });
}

pub fn broadcast_sessions(app: &App, user_id: i64) {
    let _ = app.ws_events.send(WsServerEvent {
        target_user_id: Some(user_id),
        message_type: "Sessions".to_owned(),
        data: Value::Null,
    });
}

pub fn spawn_cleanup(app: App) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut ticks = 0u64;
        loop {
            interval.tick().await;
            ticks = ticks.wrapping_add(1);
            app.token_cache.run_pending_tasks().await;
            app.token_touch_debounce.run_pending_tasks().await;
            app.failed_login_attempts.run_pending_tasks().await;
            app.client_capabilities.run_pending_tasks().await;
            app.active_sessions.run_pending_tasks().await;
            app.sessions.run_pending_tasks().await;
            if ticks % 60 == 0 {
                let _ = sqlx::query(
                    "DELETE FROM access_tokens
                     WHERE (revoked_at IS NOT NULL AND revoked_at < now() - interval '7 days')
                        OR last_used_at < now() - interval '90 days'",
                )
                .execute(&app.db)
                .await;
                crate::images::run_scheduled_cache_maintenance(&app).await;
            }
        }
    });
}

pub async fn authorize(
    State(app): State<App>,
    Path(params): Path<HashMap<String, String>>,
    mut req: Request,
    next: Next,
) -> std::result::Result<Response, Response> {
    let req_method = req.method().clone();
    let req_path = req.uri().path().to_owned();
    let mut query = EmbyQuery::default();
    for (k, v) in url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes()) {
        if let Err(err) = query.add(&k, &v) {
            eprintln!("emby auth 400 [{req_method} {req_path}]: conflicting query param {k}");
            return Err(err.into_response());
        }
    }
    let token = extract_emby_token(
        req.headers(),
        query.get("apikey").or_else(|| query.get("token")),
    )
    .ok_or_else(|| {
        let present_auth_headers: Vec<&str> = [
            "x-emby-token",
            "x-mediabrowser-token",
            "x-admin-token",
            "x-emby-authorization",
            "authorization",
        ]
        .into_iter()
        .filter(|h| req.headers().contains_key(*h))
        .collect();
        eprintln!(
            "emby auth 401 [{} {}]: missing token (auth_headers={:?}, has_query_apikey={})",
            req_method,
            req_path,
            present_auth_headers,
            query.get("apikey").is_some() || query.get("token").is_some()
        );
        (StatusCode::UNAUTHORIZED, "缺少访问令牌，请先登录").into_response()
    })?;
    let digest_raw = token_digest_bytes(&token);
    let digest_key = digest_hex(&digest_raw);

    let cached = app
        .token_cache
        .try_get_with(digest_key.clone(), async {
            let row: Option<(i64, String, bool, String, String, String)> = sqlx::query_as(
                "SELECT u.id, u.username, u.is_admin, t.device, t.device_name, t.client_name
                 FROM access_tokens t
                 JOIN users u ON u.id = t.user_id
                 WHERE t.digest = $1 AND t.revoked_at IS NULL",
            )
            .bind(&digest_raw)
            .fetch_optional(&app.db)
            .await?;
            let Some((user_id, username, is_admin, device_id, device_name, client_name)) = row
            else {
                return Err(sqlx::Error::RowNotFound);
            };
            Ok::<_, sqlx::Error>(CachedToken {
                user_id,
                username,
                is_admin,
                device_id,
                device_name,
                client_name,
            })
        })
        .await
        .map_err(|error| {
            if matches!(error.as_ref(), sqlx::Error::RowNotFound) {
                eprintln!(
                    "emby auth 401 [{} {}]: token unknown or revoked (token_len={})",
                    req_method,
                    req_path,
                    token.len()
                );
                (
                    StatusCode::UNAUTHORIZED,
                    "登录凭证无效或已过期，请重新登录",
                )
                    .into_response()
            } else {
                (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
            }
        })?;

    if app.token_touch_debounce.get(&digest_key).await.is_none() {
        app.token_touch_debounce
            .insert(digest_key.clone(), ())
            .await;
        let db = app.db.clone();
        let raw_clone = digest_raw.clone();
        tokio::spawn(async move {
            let _ = sqlx::query(
                "UPDATE access_tokens SET last_used_at = now()
                 WHERE digest = $1 AND last_used_at < now() - interval '5 minutes'",
            )
            .bind(&raw_clone)
            .execute(&db)
            .await;
        });
    }

    if let Some(user) = params.get("user") {
        query.add("userid", user).map_err(|e| e.into_response())?;
    }
    for k in ["item", "source"] {
        if let Some(value) = params.get(k) {
            query
                .add(
                    if k == "item" {
                        "itemid"
                    } else {
                        "mediasourceid"
                    },
                    value,
                )
                .map_err(|e| e.into_response())?;
        }
    }
    // 播放器可把同一组参数放在请求体或查询串，冲突时不能切换归属。
    if req.method() == axum::http::Method::POST {
        let body = axum::body::to_bytes(std::mem::take(req.body_mut()), 2 * 1024 * 1024)
            .await
            .map_err(|_| {
                eprintln!("emby auth 400 [{req_method} {req_path}]: failed reading POST body");
                BAD.into_response()
            })?;
        if !body.trim_ascii().is_empty() {
            let payload: Value = serde_json::from_slice(&body).map_err(|_| {
                eprintln!(
                    "emby auth 400 [{req_method} {req_path}]: invalid JSON POST body (len={})",
                    body.len()
                );
                BAD.into_response()
            })?;
            if let Some(obj) = payload.as_object() {
                for (k, v) in obj {
                    if v.is_null()
                        || !matches!(
                            key(k).as_str(),
                            "userid"
                                | "itemid"
                                | "mediasourceid"
                                | "playsessionid"
                                | "positionticks"
                                | "runtimeticks"
                                | "isplayback"
                                | "ispaused"
                        )
                    {
                        continue;
                    }
                    if let Some(s) = v.as_str() {
                        query.add(k, s).map_err(|e| {
                            eprintln!("emby auth 400 [{req_method} {req_path}]: conflicting JSON field {k}");
                            e.into_response()
                        })?;
                    } else if v.is_number() || v.is_boolean() {
                        query.add(k, &v.to_string()).map_err(|e| {
                            eprintln!("emby auth 400 [{req_method} {req_path}]: conflicting JSON field {k}");
                            e.into_response()
                        })?;
                    } else {
                        eprintln!("emby auth 400 [{req_method} {req_path}]: unsupported JSON field type {k}");
                        return Err(BAD.into_response());
                    }
                }
            }
            *req.body_mut() = axum::body::Body::from(body);
        }
    }
    if query
        .get("userid")
        .is_some_and(|user| user != cached.user_id.to_string())
    {
        eprintln!(
            "emby auth 403 [{req_method} {req_path}]: UserId mismatch (token_user={}, requested={})",
            cached.user_id,
            query.get("userid").unwrap_or("-")
        );
        return Err(DENIED.into_response());
    }
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .unwrap_or("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36")
        .to_owned();

    let (req_device_id, req_device_name, req_client_name) =
        parse_emby_client_identity(req.headers());
    let device = if cached.device_id.is_empty() {
        req_device_id
    } else {
        cached.device_id
    };
    let device_name = if cached.device_name.is_empty() {
        req_device_name
    } else {
        cached.device_name
    };
    let client_name = if cached.client_name.is_empty() {
        req_client_name
    } else {
        cached.client_name
    };

    if let Some(mut session) = app.active_sessions.get(&digest_key).await {
        session.last_activity = Utc::now();
        app.active_sessions
            .insert(digest_key.clone(), session)
            .await;
    } else {
        app.active_sessions
            .insert(digest_key.clone(), ActiveSession::idle(Utc::now()))
            .await;
    }

    req.extensions_mut().insert(Owner {
        id: cached.user_id,
        name: cached.username,
        is_admin: cached.is_admin,
        device,
        device_name,
        client_name,
        ua,
        token,
        token_digest: digest_key,
        query,
    });
    Ok(next.run(req).await)
}

pub async fn require_admin(
    Extension(owner): Extension<Owner>,
    req: Request,
    next: Next,
) -> std::result::Result<Response, Response> {
    if !owner.is_admin {
        return Err((
            StatusCode::FORBIDDEN,
            "无权访问：仅系统管理员权限角色可执行管理操作",
        )
            .into_response());
    }
    Ok(next.run(req).await)
}

pub async fn private_response(req: Request, next: Next) -> Response {
    let mut response = if req.method() == Method::OPTIONS {
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(axum::body::Body::empty())
            .unwrap_or_else(|_| StatusCode::NO_CONTENT.into_response())
    } else {
        next.run(req).await
    };
    let headers = response.headers_mut();
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("private, no-store"),
        );
    }
    headers.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        header::HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        header::HeaderValue::from_static("GET, POST, PUT, DELETE, HEAD, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        header::HeaderValue::from_static("86400"),
    );
    response
}

/// 脱敏 Emby 请求 URI 中的凭据参数，避免访问令牌或密码写入日志。
pub(crate) fn redacted_uri(uri: &axum::http::Uri) -> String {
    let Some(query) = uri.query() else {
        return uri.path().to_owned();
    };
    let sanitized: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| {
                let redacted = [
                    "api_key",
                    "apikey",
                    "x-emby-token",
                    "x-mediabrowser-token",
                    "x-admin-token",
                    "token",
                    "pw",
                    "password",
                ]
                .iter()
                .any(|alias| k.eq_ignore_ascii_case(alias));
                let val = if redacted {
                    std::borrow::Cow::Borrowed("[REDACTED]")
                } else {
                    v
                };
                (k, val)
            }),
        )
        .finish();
    format!("{}?{}", uri.path(), sanitized)
}

/// 参照 rx-emby 记录 Emby API 请求、响应状态与耗时（自动跳过正常图片拉取，严格脱敏凭据）。
pub(crate) async fn trace_emby_request(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let is_image = req.uri().path().contains("/Images/");
    let uri = redacted_uri(req.uri());
    let ua = header_lossy(req.headers(), header::USER_AGENT.as_str())
        .map(|s| s.trim().chars().take(120).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "-".to_string());
    let range = header_lossy(req.headers(), header::RANGE.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_string());

    if !is_image {
        println!("[EMBY REQ] {method} {uri} | UA=\"{ua}\" | Range={range}");
    }

    let started = std::time::Instant::now();
    let resp = next.run(req).await;
    let status = resp.status();
    let elapsed_ms = started.elapsed().as_millis();
    let redirect = if resp.headers().contains_key(header::LOCATION) {
        "302-redirect"
    } else {
        "-"
    };

    if is_image {
        if !status.is_success() && status != StatusCode::NOT_MODIFIED || elapsed_ms > 2000 {
            eprintln!("[EMBY IMG] {method} {uri} -> HTTP {status} | elapsed={elapsed_ms}ms");
        }
    } else {
        println!(
            "[EMBY RESP] {method} {uri} -> HTTP {status} | elapsed={elapsed_ms}ms | Location={redirect}"
        );
    }
    resp
}

/// 记录未匹配路由的 404 请求，便于排查客户端路径兼容问题。
pub(crate) async fn log_unmatched_404(req: Request) -> StatusCode {
    let ua = header_lossy(req.headers(), header::USER_AGENT.as_str())
        .map(|s| s.trim().chars().take(120).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "-".to_string());
    eprintln!(
        "[HTTP 404] {} {} | UA=\"{ua}\"",
        req.method(),
        redacted_uri(req.uri())
    );
    StatusCode::NOT_FOUND
}

fn local_address(headers: &HeaderMap) -> String {
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .filter(|host| {
            !host.is_empty() && !host.contains('@') && !host.contains('/') && !host.contains('\\')
        })
        .map(|host| format!("http://{host}"))
        .unwrap_or_else(|| "http://127.0.0.1:18096".to_string())
}

pub async fn ping() -> &'static str {
    "Emby Server"
}

pub async fn info_public(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    Json(json!({
        "Id": app.server_id,
        "ServerName": "rx-amane",
        "Version": "4.8.8.0",
        "OperatingSystem": std::env::consts::OS,
        "LocalAddress": local_address(&headers),
        "StartupWizardCompleted": true
    }))
}

fn websocket_port(headers: &HeaderMap, fallback: u16) -> u16 {
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.rsplit_once(':'))
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .unwrap_or(fallback)
}

pub async fn info(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    Json(json!({
        "Id": app.server_id,
        "ServerName": "rx-amane",
        "Version": "4.8.8.0",
        "OperatingSystem": std::env::consts::OS,
        "LocalAddress": local_address(&headers),
        "HasPendingRestart": false,
        "IsShuttingDown": false,
        "SupportsLibraryMonitor": true,
        "WebSocketPortNumber": websocket_port(&headers, app.listen_port),
        "CanSelfRestart": false,
        "CanLaunchWebBrowser": false,
        "SupportsAutoRunAtStartup": false,
        "HasUpdateAvailable": false,
        "EncoderLocationType": "System",
        "StartupWizardCompleted": true
    }))
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedLoginCredentials {
    username: String,
    password: String,
    body_format: &'static str,
    keys: Vec<String>,
}

fn parse_login_credentials_with_query(
    body: &[u8],
    query: Option<&str>,
) -> std::result::Result<ParsedLoginCredentials, (StatusCode, String)> {
    let mut username: Option<String> = None;
    let mut pw_field: Option<String> = None;
    let mut password_field: Option<String> = None;
    let mut keys: Vec<String> = Vec::new();
    let mut record_key = |k: &str| {
        if keys.len() < 12 && !keys.iter().any(|existing| existing == k) {
            keys.push(k.chars().take(32).collect());
        }
    };

    let mut apply_pair = |k: &str, v: &str| {
        let lower = k.to_ascii_lowercase();
        if lower == "username" {
            let trimmed = v.trim();
            if !trimmed.is_empty() && username.is_none() {
                username = Some(trimmed.to_owned());
            }
        } else if lower == "pw" && pw_field.as_deref().is_none_or(str::is_empty) {
            pw_field = Some(v.to_owned());
        } else if lower == "password" && password_field.as_deref().is_none_or(str::is_empty) {
            password_field = Some(v.to_owned());
        }
    };

    let body_format = if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(body) {
        for (k, v) in obj {
            record_key(&k);
            if let Some(val) = v.as_str() {
                apply_pair(&k, val);
            }
        }
        "json"
    } else if !body.trim_ascii().is_empty() {
        for (k, v) in url::form_urlencoded::parse(body) {
            record_key(&k);
            apply_pair(&k, &v);
        }
        "form"
    } else {
        "empty"
    };

    if let Some(q) = query {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            record_key(&format!("query:{k}"));
            apply_pair(&k, &v);
        }
    }

    let Some(username) = username else {
        return Err((StatusCode::BAD_REQUEST, "请输入用户名".to_string()));
    };
    let password = pw_field
        .filter(|s| !s.is_empty())
        .or(password_field)
        .unwrap_or_default();
    Ok(ParsedLoginCredentials {
        username,
        password,
        body_format,
        keys,
    })
}

#[cfg(test)]
fn parse_login_credentials(
    body: &[u8],
) -> std::result::Result<ParsedLoginCredentials, (StatusCode, String)> {
    parse_login_credentials_with_query(body, None)
}

fn user(id: i64, name: &str, is_admin: bool, has_password: bool, app: &App) -> Value {
    json!({
        "Id": id.to_string(),
        "Name": name,
        "ServerId": app.server_id,
        "HasPassword": has_password,
        "HasConfiguredPassword": has_password,
        "EnableAutoLogin": false,
        "PrimaryImageTag": "default-user-avatar-v1",
        "Policy": {"IsAdministrator": is_admin, "EnableMediaPlayback": true}
    })
}

fn session_json(
    id: i64,
    name: &str,
    device_id: &str,
    device_name: &str,
    client_name: &str,
    active: Option<&ActiveSession>,
    is_active: bool,
) -> Value {
    let mut obj = json!({
        "Id": format!("{device_id}:{id}"),
        "UserId": id.to_string(),
        "UserName": name,
        "Client": client_name,
        "DeviceId": device_id,
        "DeviceName": device_name,
        "SupportsRemoteControl": false,
        "IsActive": is_active
    });
    if let Some(s) = active {
        obj["LastActivityDate"] = json!(s.last_activity);
        if let Some(item_id) = &s.now_playing_item_id {
            obj["NowPlayingItem"] = json!({
                "Id": item_id,
                "Name": s.now_playing_name.as_deref().unwrap_or(""),
                "Type": "Movie",
                "MediaType": "Video",
                "RunTimeTicks": s.now_playing_runtime_ticks
            });
            obj["PlayState"] = json!({
                "PositionTicks": s.position_ticks,
                "IsPaused": s.is_paused,
                "PlayMethod": "DirectStream"
            });
        }
    }
    obj
}

pub(super) fn parse_emby_client_identity(headers: &HeaderMap) -> (String, String, String) {
    let field = |key| {
        ["authorization", "x-emby-authorization"]
            .into_iter()
            .filter_map(|name| header_lossy(headers, name))
            .find_map(|auth| extract_emby_auth_field(&auth, key))
    };
    let ua_owned = header_lossy(headers, "user-agent");
    let ua = ua_owned.as_deref().unwrap_or("EmbyClient").trim();
    let client = field("Client");
    let version = field("Version");
    let device = field("Device");
    let device_id = field("DeviceId");

    let client_name: String = match (client, version) {
        (Some(c), Some(v)) => format!("{c}/{v}"),
        (Some(c), None) => c,
        _ => ua.to_string(),
    }
    .chars()
    .take(60)
    .collect();

    let device_name: String = device
        .unwrap_or_else(|| client_name.clone())
        .chars()
        .take(60)
        .collect();

    let stable_device_id: String = device_id
        .unwrap_or_else(|| format!("anonymous:{}", Uuid::new_v4().simple()))
        .chars()
        .take(128)
        .collect();

    (stable_device_id, device_name, client_name)
}

pub async fn login(
    State(app): State<App>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    peer: Option<ConnectInfo<SocketAddr>>,
    body: axum::body::Bytes,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let ip = client_ip(&headers, peer.map(|ConnectInfo(addr)| addr));
    let (_, _, client_hint) = parse_emby_client_identity(&headers);
    let input = match parse_login_credentials_with_query(&body, uri.query()) {
        Ok(input) => input,
        Err(err) => {
            eprintln!(
                "emby login 400: reason=invalid_credentials_payload, client={}, ip={}, body_len={}",
                client_hint,
                ip,
                body.len()
            );
            return Err(err);
        }
    };
    let username = input.username.trim();
    if app.login_rate_limited(username, &ip).await {
        eprintln!(
            "emby login 429: reason=rate_limited, client={}, ip={}",
            client_hint,
            ip
        );
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            "登录失败次数过多，请稍后重试".to_string(),
        ));
    }

    let user_row: Option<(i64, String, Vec<u8>, Vec<u8>, bool)> = sqlx::query_as(
        "SELECT id, username, salt, password_hash, is_admin
         FROM users
         WHERE lower(username) = lower($1)",
    )
    .bind(username)
    .fetch_optional(&app.db)
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let Some((id, canonical_username, salt, hash, is_admin)) = user_row else {
        eprintln!(
            "emby login 401: reason=user_not_found, client={}, ip={}, pw_len={}",
            client_hint,
            ip,
            input.password.len()
        );
        app.record_failed_login(username, &ip).await;
        return Err((StatusCode::UNAUTHORIZED, "用户名或密码错误".to_string()));
    };

    let has_password = !hash.is_empty();
    let body_format = input.body_format;
    let body_keys = input.keys;
    let content_type = header_lossy(&headers, header::CONTENT_TYPE.as_str())
        .unwrap_or_else(|| "-".to_string());
    let password = input.password;
    let pw_len = password.len();
    let verified = if !has_password {
        password.is_empty()
    } else {
        tokio::task::spawn_blocking(move || {
            pbkdf2::verify(
                pbkdf2::PBKDF2_HMAC_SHA256,
                ITERATIONS,
                &salt,
                password.as_bytes(),
                &hash,
            )
            .is_ok()
        })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    };
    if !verified {
        eprintln!(
            "emby login 401: reason=password_mismatch, client={}, ip={}, user_id={}, has_password={}, pw_len={}, format={}, ct=\"{}\", keys={:?}",
            client_hint,
            ip,
            id,
            has_password,
            pw_len,
            body_format,
            content_type,
            body_keys
        );
        app.record_failed_login(username, &ip).await;
        return Err((StatusCode::UNAUTHORIZED, "用户名或密码错误".to_string()));
    }
    app.clear_failed_login(username).await;
    app.clear_failed_login(&canonical_username).await;

    let token = Uuid::new_v4().simple().to_string();
    let digest_raw = token_digest_bytes(&token);
    let digest_key = digest_hex(&digest_raw);
    let (device_id, device_name, client_name) = parse_emby_client_identity(&headers);

    let mut tx = app
        .db
        .begin()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let rotated = if !device_id.starts_with("anonymous:") {
        sqlx::query_scalar::<_, Vec<u8>>(
            "DELETE FROM access_tokens WHERE user_id=$1 AND device=$2 RETURNING digest",
        )
        .bind(id)
        .bind(&device_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    } else {
        Vec::new()
    };
    sqlx::query(
        "INSERT INTO access_tokens(digest,user_id,device,device_name,client_name) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(&digest_raw)
    .bind(id)
    .bind(&device_id)
    .bind(&device_name)
    .bind(&client_name)
    .execute(&mut *tx)
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    invalidate_token_caches(&app, &rotated).await;

    let session = ActiveSession::idle(Utc::now());
    app.active_sessions
        .insert(digest_key, session.clone())
        .await;

    Ok(Json(json!({
        "User": user(id, &canonical_username, is_admin, has_password, &app),
        "ServerId": app.server_id,
        "AccessToken": token,
        "SessionInfo": session_json(id, &canonical_username, &device_id, &device_name, &client_name, Some(&session), true)
    })))
}

pub async fn logout(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> crate::Result<StatusCode> {
    let raw = token_digest_bytes(&owner.token);
    sqlx::query("UPDATE access_tokens SET revoked_at=now() WHERE digest=$1")
        .bind(&raw)
        .execute(&app.db)
        .await?;
    invalidate_token_caches(&app, &[raw]).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn post_capabilities(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    payload: Option<Json<Value>>,
) -> StatusCode {
    app.client_capabilities
        .insert(
            owner.token_digest.clone(),
            json!({
                "UserId": owner.id.to_string(),
                "DeviceId": owner.device,
                "DeviceName": owner.device_name,
                "Client": owner.client_name,
                "Capabilities": payload.map(|Json(v)| v).unwrap_or_else(|| json!({}))
            }),
        )
        .await;
    if let Some(mut session) = app.active_sessions.get(&owner.token_digest).await {
        session.last_activity = Utc::now();
        app.active_sessions
            .insert(owner.token_digest.clone(), session)
            .await;
    }
    StatusCode::NO_CONTENT
}

pub async fn me(State(app): State<App>, Extension(owner): Extension<Owner>) -> crate::Result<Json<Value>> {
    let has_password: bool =
        sqlx::query_scalar("SELECT octet_length(password_hash) > 0 FROM users WHERE id = $1")
            .bind(owner.id)
            .fetch_optional(&app.db)
            .await?
            .unwrap_or(true);
    Ok(Json(user(owner.id, &owner.name, owner.is_admin, has_password, &app)))
}

pub async fn admin_me(Extension(owner): Extension<Owner>) -> Json<Value> {
    Json(json!({
        "user": {
            "id": owner.id.to_string(),
            "username": owner.name,
            "is_administrator": owner.is_admin
        },
        "session": {
            "device_id": owner.device,
            "device_name": owner.device_name,
            "client_name": owner.client_name
        }
    }))
}

pub(crate) async fn list_sessions(
    app: &App,
    user_id: i64,
    is_admin: bool,
    fallback_owner: Option<&Owner>,
) -> crate::Result<Vec<Value>> {
    let rows: Vec<(Vec<u8>, i64, String, String, String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT t.digest, t.user_id, u.username, t.device, t.device_name, t.client_name, t.last_used_at
         FROM access_tokens t
         JOIN users u ON u.id = t.user_id
         WHERE ($1 OR t.user_id = $2)
           AND t.revoked_at IS NULL
           AND t.last_used_at >= now() - interval '24 hours'
         ORDER BY t.last_used_at DESC
         LIMIT 50",
    )
    .bind(is_admin)
    .bind(user_id)
    .fetch_all(&app.db)
    .await?;

    let mut out = Vec::new();
    let mut seen_devices = HashSet::new();
    for (raw_digest, uid, uname, dev, dev_name, cli_name, last_used) in rows {
        if !seen_devices.insert((uid, dev.clone())) {
            continue;
        }
        let hex = digest_hex(&raw_digest);
        let live = app.active_sessions.get(&hex).await;
        let is_active = live
            .as_ref()
            .is_some_and(|s| (Utc::now() - s.last_activity).num_minutes() < 15)
            || (Utc::now() - last_used).num_minutes() < 15;
        let effective_dev_name = if dev_name.is_empty() {
            dev.clone()
        } else {
            dev_name
        };
        let effective_cli = if cli_name.is_empty() {
            "EmbyClient".to_string()
        } else {
            cli_name
        };
        let mut item = session_json(
            uid,
            &uname,
            &dev,
            &effective_dev_name,
            &effective_cli,
            live.as_ref(),
            is_active,
        );
        if live.is_none() {
            item["LastActivityDate"] = json!(last_used);
        }
        out.push(item);
    }
    if out.is_empty() {
        if let Some(owner) = fallback_owner {
            let live = app.active_sessions.get(&owner.token_digest).await;
            out.push(session_json(
                owner.id,
                &owner.name,
                &owner.device,
                &owner.device_name,
                &owner.client_name,
                live.as_ref(),
                true,
            ));
        }
    }
    Ok(out)
}

pub async fn sessions(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> crate::Result<Json<Value>> {
    let out = list_sessions(&app, owner.id, owner.is_admin, Some(&owner)).await?;
    Ok(Json(Value::Array(out)))
}

async fn revoke_by_device_id(app: &App, user_id: i64, device_id: &str) -> crate::Result<usize> {
    let trimmed = device_id.trim();
    if trimmed.is_empty() {
        return Err(BAD);
    }
    let removed = sqlx::query_scalar::<_, Vec<u8>>(
        "UPDATE access_tokens SET revoked_at=now()
         WHERE user_id=$1 AND device=$2 AND revoked_at IS NULL
         RETURNING digest",
    )
    .bind(user_id)
    .bind(trimmed)
    .fetch_all(&app.db)
    .await?;
    let count = removed.len();
    invalidate_token_caches(app, &removed).await;
    Ok(count)
}

pub async fn delete_device(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> crate::Result<StatusCode> {
    let device_id = owner.query.get("Id").ok_or(BAD)?;
    revoke_by_device_id(&app, owner.id, device_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct RevokeDeviceRequest {
    device_id: String,
    #[serde(default)]
    user_id: Option<String>,
}

pub async fn revoke_session_device(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Json(req): Json<RevokeDeviceRequest>,
) -> crate::Result<Json<Value>> {
    let target_uid = match req.user_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => raw.parse::<i64>().map_err(|_| BAD)?,
        None => owner.id,
    };
    let revoked = revoke_by_device_id(&app, target_uid, &req.device_id).await?;
    Ok(Json(json!({ "revoked": revoked })))
}

async fn collect_sessions_and_tokens(
    app: &App,
    owner: &Owner,
) -> crate::Result<(Vec<Value>, Vec<Value>)> {
    let rows: Vec<(Vec<u8>, i64, String, bool, String, String, String, DateTime<Utc>)> =
        sqlx::query_as(
            "SELECT t.digest, t.user_id, u.username, u.is_admin, t.device, t.device_name, t.client_name, t.last_used_at
             FROM access_tokens t
             JOIN users u ON u.id = t.user_id
             WHERE t.revoked_at IS NULL
             ORDER BY t.last_used_at DESC
             LIMIT 100",
        )
        .fetch_all(&app.db)
        .await?;

    let now = Utc::now();
    let mut active_sessions = Vec::new();
    let mut tokens = Vec::new();

    for (raw_digest, uid, uname, is_admin, dev, dev_name, cli_name, last_used) in rows {
        let hex = digest_hex(&raw_digest);
        let live = app.active_sessions.get(&hex).await;
        let effective_dev_name = if dev_name.is_empty() {
            dev.clone()
        } else {
            dev_name
        };
        let effective_cli = if cli_name.is_empty() {
            "EmbyClient".to_string()
        } else {
            cli_name
        };
        let is_current = hex == owner.token_digest;
        let mut is_playing = false;
        let mut playing_title: Option<String> = None;

        if let Some(ref s) = live {
            if let Some(ref item_id) = s.now_playing_item_id {
                let idle_sec = (now - s.last_activity).num_seconds().max(0);
                if idle_sec < 15 * 60 {
                    is_playing = true;
                    playing_title = s.now_playing_name.clone();
                    let duration_sec = s
                        .now_playing_runtime_ticks
                        .filter(|t| *t > 0)
                        .map(|t| t / 10_000_000)
                        .unwrap_or(0);
                    active_sessions.push(json!({
                        "session_id": hex,
                        "user_id": uid.to_string(),
                        "username": uname,
                        "device_id": dev,
                        "device_name": effective_dev_name,
                        "client_name": effective_cli,
                        "item_id": item_id,
                        "work_id": s.now_playing_work_id.map(|w| format!("work_{w}")),
                        "playing_title": s.now_playing_name.as_deref().unwrap_or("正在播放"),
                        "position_sec": s.position_ticks / 10_000_000,
                        "duration_sec": duration_sec,
                        "is_paused": s.is_paused,
                        "next_part_prewarmed": s.next_part_prewarmed,
                        "idle_sec": idle_sec,
                        "is_current": is_current
                    }));
                }
            }
        }

        let preview = if hex.len() >= 12 {
            format!("{}…{}", &hex[..8], &hex[hex.len() - 4..])
        } else {
            hex.clone()
        };
        tokens.push(json!({
            "token_id": hex,
            "token_preview": preview,
            "user_id": uid.to_string(),
            "username": uname,
            "user_is_admin": is_admin,
            "device_id": dev,
            "device_name": effective_dev_name,
            "client_name": effective_cli,
            "last_used_at": live.as_ref().map(|s| s.last_activity).unwrap_or(last_used),
            "is_current": is_current,
            "is_playing": is_playing,
            "playing_title": playing_title
        }));
    }

    Ok((active_sessions, tokens))
}

pub async fn admin_sessions(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> crate::Result<Json<Value>> {
    let (active_sessions, tokens) = collect_sessions_and_tokens(&app, &owner).await?;
    Ok(Json(json!({
        "active_sessions": active_sessions,
        "total_tokens": tokens.len(),
        "server_id": app.server_id
    })))
}

pub async fn admin_users_and_sessions(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> crate::Result<Json<Value>> {
    let (active_sessions, tokens) = collect_sessions_and_tokens(&app, &owner).await?;
    let rows: Vec<(i64, String, bool, bool, String, DateTime<Utc>, i64, i64)> = sqlx::query_as(
        "SELECT u.id, u.username, u.is_admin,
                (octet_length(u.password_hash) > 0) AS has_password,
                u.server_id, u.created_at,
                (SELECT count(*) FROM play_histories ph WHERE ph.user_id = u.id) AS history_count,
                (SELECT count(*) FROM access_tokens at WHERE at.user_id = u.id AND at.revoked_at IS NULL) AS active_device_count
         FROM users u
         ORDER BY u.is_admin DESC, u.id ASC",
    )
    .fetch_all(&app.db)
    .await?;

    let primary_id: Option<i64> = sqlx::query_scalar("SELECT id FROM users ORDER BY id ASC LIMIT 1")
        .fetch_optional(&app.db)
        .await?;

    let users: Vec<Value> = rows
        .into_iter()
        .map(|(id, username, is_admin, has_password, server_id, created_at, history_count, active_device_count)| {
            json!({
                "id": id.to_string(),
                "username": username,
                "is_admin": is_admin,
                "has_password": has_password,
                "is_primary": primary_id == Some(id),
                "is_self": id == owner.id,
                "server_id": server_id,
                "created_at": created_at,
                "history_count": history_count,
                "active_device_count": active_device_count
            })
        })
        .collect();

    Ok(Json(json!({
        "users": users,
        "tokens": tokens,
        "active_sessions": active_sessions
    })))
}

#[derive(Deserialize)]
pub struct SaveUserRequest {
    #[serde(default)]
    id: Option<String>,
    username: String,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    is_admin: bool,
    #[serde(default)]
    passwordless: bool,
}

fn can_delete_admin(is_target_admin: bool, admin_count: usize) -> bool {
    !is_target_admin || admin_count > 1
}

async fn derive_password_pair(
    password: String,
) -> std::result::Result<(Vec<u8>, Vec<u8>), (StatusCode, String)> {
    let salt = Uuid::new_v4();
    let hash = tokio::task::spawn_blocking(move || {
        let mut out = [0u8; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            ITERATIONS,
            salt.as_bytes(),
            password.as_bytes(),
            &mut out,
        );
        out
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok((salt.as_bytes().to_vec(), hash.to_vec()))
}

pub async fn save_user(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Json(req): Json<SaveUserRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let uname = req.username.trim();
    if uname.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "用户名不能为空".to_string()));
    }
    if req.password.as_deref() == Some("") {
        return Err((
            StatusCode::BAD_REQUEST,
            "密码不能为空（保持原密码请留空或使用免密选项）".to_string(),
        ));
    }
    let clean_password = req.password.filter(|p| !p.is_empty());
    if let Some(ref pw) = clean_password {
        if pw.len() < 4 {
            return Err((
                StatusCode::BAD_REQUEST,
                "登录密码长度至少为 4 个字符".to_string(),
            ));
        }
    }

    let target_id: Option<i64> = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            raw.parse::<i64>()
                .map_err(|_| (StatusCode::BAD_REQUEST, "无效的用户 ID".to_string()))?,
        ),
        None => None,
    };

    if target_id.is_none() && req.is_admin && (req.passwordless || clean_password.is_none()) {
        return Err((
            StatusCode::BAD_REQUEST,
            "管理员账号必须设置非空密码".to_string(),
        ));
    }
    if req.is_admin && req.passwordless {
        return Err((
            StatusCode::BAD_REQUEST,
            "管理员账号不允许设为免密登录".to_string(),
        ));
    }

    let derived = match clean_password {
        Some(pw) => Some(derive_password_pair(pw).await?),
        None => None,
    };

    let db_err = |e: sqlx::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let mut tx = app.db.begin().await.map_err(db_err)?;

    let admin_ids: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM users WHERE is_admin = true ORDER BY id FOR UPDATE")
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;

    let mut revoke_digests: Vec<Vec<u8>> = Vec::new();
    let mut clear_names: Vec<String> = vec![uname.to_string()];

    if let Some(uid) = target_id {
        let primary_id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM users ORDER BY id ASC LIMIT 1")
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
        let row: Option<(String, bool)> =
            sqlx::query_as("SELECT username, is_admin FROM users WHERE id = $1 FOR UPDATE")
                .bind(uid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
        let Some((old_username, was_admin)) = row else {
            return Err((StatusCode::NOT_FOUND, "用户不存在".to_string()));
        };
        if primary_id == Some(uid) && uname != old_username {
            return Err((
                StatusCode::BAD_REQUEST,
                "初始管理员用户名由部署配置 RX_AMANE_OWNER 决定，不可修改".to_string(),
            ));
        }
        if was_admin && !req.is_admin && admin_ids.len() <= 1 {
            return Err((
                StatusCode::BAD_REQUEST,
                "不能取消系统唯一管理员的权限".to_string(),
            ));
        }
        if uid == owner.id && !req.is_admin {
            return Err((
                StatusCode::BAD_REQUEST,
                "不能取消当前登录账号的管理员权限".to_string(),
            ));
        }

        if let Some((salt, hash)) = derived {
            sqlx::query(
                "UPDATE users SET username = $1, is_admin = $2, password_hash = $3, salt = $4 WHERE id = $5",
            )
            .bind(uname)
            .bind(req.is_admin)
            .bind(&hash)
            .bind(&salt)
            .bind(uid)
            .execute(&mut *tx)
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("保存用户失败: {e}")))?;

            let current_digest = token_digest_bytes(&owner.token);
            revoke_digests = sqlx::query_scalar(
                "UPDATE access_tokens SET revoked_at = now()
                 WHERE user_id = $1 AND digest <> $2 AND revoked_at IS NULL
                 RETURNING digest",
            )
            .bind(uid)
            .bind(&current_digest)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;
        } else if req.passwordless {
            let empty: &[u8] = &[];
            sqlx::query(
                "UPDATE users SET username = $1, is_admin = $2, password_hash = $3, salt = $3 WHERE id = $4",
            )
            .bind(uname)
            .bind(req.is_admin)
            .bind(empty)
            .bind(uid)
            .execute(&mut *tx)
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("保存用户失败: {e}")))?;

            let current_digest = token_digest_bytes(&owner.token);
            revoke_digests = sqlx::query_scalar(
                "UPDATE access_tokens SET revoked_at = now()
                 WHERE user_id = $1 AND digest <> $2 AND revoked_at IS NULL
                 RETURNING digest",
            )
            .bind(uid)
            .bind(&current_digest)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;
        } else {
            sqlx::query("UPDATE users SET username = $1, is_admin = $2 WHERE id = $3")
                .bind(uname)
                .bind(req.is_admin)
                .bind(uid)
                .execute(&mut *tx)
                .await
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("保存用户失败: {e}")))?;

            if was_admin && !req.is_admin {
                revoke_digests = sqlx::query_scalar(
                    "UPDATE access_tokens SET revoked_at = now()
                     WHERE user_id = $1 AND revoked_at IS NULL
                     RETURNING digest",
                )
                .bind(uid)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
            } else {
                // 让 CachedToken 中的 username / is_admin 下次请求立即刷新
                revoke_digests = sqlx::query_scalar(
                    "SELECT digest FROM access_tokens WHERE user_id = $1 AND revoked_at IS NULL",
                )
                .bind(uid)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                tx.commit().await.map_err(db_err)?;
                for raw in &revoke_digests {
                    app.token_cache.invalidate(&digest_hex(raw)).await;
                }
                clear_names.push(old_username);
                for n in clear_names {
                    app.clear_failed_login(&n).await;
                }
                return Ok(Json(json!({
                    "status": "ok",
                    "message": "用户账号与权限已保存"
                })));
            }
        }
        clear_names.push(old_username);
    } else {
        let source_revision: String =
            sqlx::query_scalar("SELECT source_revision FROM users ORDER BY id ASC LIMIT 1")
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?;
        let (salt, hash) = derived.unwrap_or_default();
        sqlx::query(
            "INSERT INTO users(username, password_hash, salt, server_id, source_revision, is_admin)
             VALUES($1, $2, $3, $4, $5, $6)",
        )
        .bind(uname)
        .bind(&hash)
        .bind(&salt)
        .bind(&app.server_id)
        .bind(&source_revision)
        .bind(req.is_admin)
        .execute(&mut *tx)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("创建用户失败: {e}")))?;
    }

    tx.commit().await.map_err(db_err)?;
    invalidate_token_caches(&app, &revoke_digests).await;
    for n in clear_names {
        app.clear_failed_login(&n).await;
    }

    Ok(Json(json!({
        "status": "ok",
        "message": if target_id.is_some() { "用户账号与权限已保存" } else { "新用户账号已创建" }
    })))
}

pub async fn delete_user(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(raw_id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let uid = raw_id
        .trim()
        .parse::<i64>()
        .map_err(|_| (StatusCode::BAD_REQUEST, "无效的用户 ID".to_string()))?;
    if uid == owner.id {
        return Err((
            StatusCode::BAD_REQUEST,
            "不能删除当前正在登录的管理员账号".to_string(),
        ));
    }

    let db_err = |e: sqlx::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let mut tx = app.db.begin().await.map_err(db_err)?;

    let admin_ids: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM users WHERE is_admin = true ORDER BY id FOR UPDATE")
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;
    let primary_id: Option<i64> =
        sqlx::query_scalar("SELECT id FROM users ORDER BY id ASC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
    if primary_id == Some(uid) {
        return Err((
            StatusCode::BAD_REQUEST,
            "不能删除初始部署主账号".to_string(),
        ));
    }

    let target: Option<(String, bool)> =
        sqlx::query_as("SELECT username, is_admin FROM users WHERE id = $1 FOR UPDATE")
            .bind(uid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
    let Some((username, is_target_admin)) = target else {
        return Err((StatusCode::NOT_FOUND, "用户不存在".to_string()));
    };
    if !can_delete_admin(is_target_admin, admin_ids.len()) {
        return Err((
            StatusCode::BAD_REQUEST,
            "不能删除系统唯一的管理员账号".to_string(),
        ));
    }

    let digests: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT digest FROM access_tokens WHERE user_id = $1")
            .bind(uid)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;

    invalidate_token_caches(&app, &digests).await;
    app.clear_failed_login(&username).await;

    Ok(Json(json!({
        "status": "ok",
        "message": format!("已删除用户「{username}」")
    })))
}

fn decode_token_digest_hex(raw: &str) -> std::result::Result<Vec<u8>, (StatusCode, String)> {
    let trimmed = raw.trim();
    let bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(trimmed.as_bytes())
        .map_err(|_| (StatusCode::BAD_REQUEST, "无效的令牌摘要格式".to_string()))?;
    if bytes.len() != 32 {
        return Err((StatusCode::BAD_REQUEST, "令牌摘要长度无效".to_string()));
    }
    Ok(bytes)
}

pub async fn revoke_token_by_id(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path(token_id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    let digest_bytes = decode_token_digest_hex(&token_id)?;
    let removed = sqlx::query_scalar::<_, Vec<u8>>(
        "UPDATE access_tokens SET revoked_at = now()
         WHERE digest = $1 AND revoked_at IS NULL
         RETURNING digest",
    )
    .bind(&digest_bytes)
    .fetch_all(&app.db)
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let revoked = removed.len();
    invalidate_token_caches(&app, &removed).await;
    let revoked_self = removed.iter().any(|d| digest_hex(d) == owner.token_digest);

    Ok(Json(json!({
        "status": "ok",
        "revoked": revoked,
        "revoked_self": revoked_self,
        "message": if revoked > 0 { "已注销该客户端设备" } else { "该设备会话已失效" }
    })))
}

pub async fn revoke_other_sessions(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> crate::Result<Json<Value>> {
    let current_digest = token_digest_bytes(&owner.token);
    let removed = sqlx::query_scalar::<_, Vec<u8>>(
        "UPDATE access_tokens SET revoked_at = now()
         WHERE digest <> $1 AND revoked_at IS NULL
         RETURNING digest",
    )
    .bind(&current_digest)
    .fetch_all(&app.db)
    .await?;

    let revoked = removed.len();
    invalidate_token_caches(&app, &removed).await;

    Ok(Json(json!({
        "status": "ok",
        "revoked": revoked,
        "message": format!("已注销其他 {revoked} 台设备")
    })))
}

#[derive(Deserialize)]
pub struct ChangePasswordRequest {
    current_password: String,
    new_password: String,
    #[serde(default)]
    revoke_others: bool,
}

pub async fn change_password(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Json(req): Json<ChangePasswordRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    if req.new_password.trim().is_empty() || req.new_password.len() < 4 {
        return Err((
            StatusCode::BAD_REQUEST,
            "新密码长度至少为 4 个字符".to_string(),
        ));
    }

    let (salt, hash): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT salt, password_hash FROM users WHERE id = $1")
            .bind(owner.id)
            .fetch_one(&app.db)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let current = req.current_password;
    let verified = tokio::task::spawn_blocking(move || {
        pbkdf2::verify(
            pbkdf2::PBKDF2_HMAC_SHA256,
            ITERATIONS,
            &salt,
            current.as_bytes(),
            &hash,
        )
        .is_ok()
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    if !verified {
        return Err((StatusCode::UNAUTHORIZED, "当前密码不正确".to_string()));
    }

    let new_salt = Uuid::new_v4();
    let new_pw = req.new_password;
    let new_hash = tokio::task::spawn_blocking(move || {
        let mut out = [0u8; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            ITERATIONS,
            new_salt.as_bytes(),
            new_pw.as_bytes(),
            &mut out,
        );
        out
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    sqlx::query("UPDATE users SET password_hash = $1, salt = $2 WHERE id = $3")
        .bind(new_hash.as_slice())
        .bind(new_salt.as_bytes().as_slice())
        .bind(owner.id)
        .execute(&app.db)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    app.clear_failed_login(&owner.name).await;

    let mut revoked_others = 0usize;
    if req.revoke_others {
        let current_digest = token_digest_bytes(&owner.token);
        let removed = sqlx::query_scalar::<_, Vec<u8>>(
            "UPDATE access_tokens SET revoked_at = now()
             WHERE user_id = $1 AND digest <> $2 AND revoked_at IS NULL
             RETURNING digest",
        )
        .bind(owner.id)
        .bind(&current_digest)
        .fetch_all(&app.db)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        revoked_others = removed.len();
        invalidate_token_caches(&app, &removed).await;
    }

    Ok(Json(json!({
        "status": "ok",
        "revoked_others": revoked_others,
        "message": if req.revoke_others {
            format!("密码已更新，并已注销其他 {revoked_others} 台设备")
        } else {
            "所有者登录密码已更新".to_string()
        }
    })))
}

#[cfg(test)]
mod tests {
    use super::{
        client_ip, extract_emby_auth_field, extract_emby_token, parse_emby_client_identity,
        EmbyQuery,
    };
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn extracts_tokens_from_headers_and_query_aliases() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-emby-authorization",
            r#"MediaBrowser Client="Infuse", Device="AppleTV", DeviceId="dev-1", Token="tok-123""#
                .parse()
                .unwrap(),
        );
        assert_eq!(
            extract_emby_token(&headers, None).as_deref(),
            Some("tok-123")
        );
        assert_eq!(
            extract_emby_auth_field(
                headers.get("x-emby-authorization").unwrap().to_str().unwrap(),
                "DeviceId"
            )
            .as_deref(),
            Some("dev-1")
        );
        let (dev_id, dev_name, client_name) = parse_emby_client_identity(&headers);
        assert_eq!(dev_id, "dev-1");
        assert_eq!(dev_name, "AppleTV");
        assert_eq!(client_name, "Infuse");
    }

    #[test]
    fn parses_client_identity_with_version_and_anonymous_fallback() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_static(
                r#"MediaBrowser Client="RX-Amane Web", Device="MacBrowser", Version="0.1.0""#,
            ),
        );
        let (dev_id, dev_name, client_name) = parse_emby_client_identity(&headers);
        assert!(dev_id.starts_with("anonymous:"));
        assert_eq!(dev_name, "MacBrowser");
        assert_eq!(client_name, "RX-Amane Web/0.1.0");
    }

    #[test]
    fn client_ip_falls_back_to_connect_info() {
        let ip = client_ip(
            &HeaderMap::new(),
            Some("[2001:db8::1]:1234".parse().unwrap()),
        );
        assert_eq!(ip, "2001:db8::1");
    }

    #[test]
    fn detects_conflicting_scope_params_across_query_and_body() {
        let mut q = EmbyQuery::default();
        q.add("ItemId", "work_1").unwrap();
        assert!(q.add("item_id", "work_1").is_ok());
        assert!(q.add("itemid", "work_2").is_err());
    }

    #[test]
    fn session_playback_transitions_update_and_clear_state() {
        let now = super::Utc::now();
        let started = super::next_session_state(
            None,
            now,
            Some("work_7"),
            Some(7),
            Some("TEST-007"),
            Some(3_600_000_000),
            120_000_000,
            false,
            false,
            false,
        );
        assert_eq!(started.now_playing_item_id.as_deref(), Some("work_7"));
        assert_eq!(started.now_playing_work_id, Some(7));
        assert!(!started.is_paused);
        assert!(!started.next_part_prewarmed);

        let prewarmed = super::next_session_state(
            Some(started),
            now,
            Some("work_7"),
            Some(7),
            None,
            None,
            3_100_000_000,
            true,
            false,
            true,
        );
        assert!(prewarmed.is_paused);
        assert!(prewarmed.next_part_prewarmed);
        assert_eq!(prewarmed.now_playing_name.as_deref(), Some("TEST-007"));

        let stopped = super::next_session_state(
            Some(prewarmed),
            now,
            Some("work_7"),
            Some(7),
            Some("TEST-007"),
            None,
            0,
            true,
            true,
            false,
        );
        assert!(stopped.now_playing_item_id.is_none());
        assert!(stopped.now_playing_work_id.is_none());
        assert!(!stopped.is_paused);
        assert!(!stopped.next_part_prewarmed);
    }

    #[test]
    fn validates_sha256_token_digest_hex() {
        let ok = "a".repeat(64);
        assert_eq!(super::decode_token_digest_hex(&ok).unwrap().len(), 32);
        assert!(super::decode_token_digest_hex("not-hex").is_err());
        assert!(super::decode_token_digest_hex("abcd").is_err());
    }

    #[test]
    fn deleting_the_last_admin_is_rejected() {
        assert!(!super::can_delete_admin(true, 1));
        assert!(super::can_delete_admin(true, 2));
        assert!(super::can_delete_admin(false, 0));
    }

    #[test]
    fn extracts_token_and_identity_from_utf8_and_semicolon_headers() {
        let mut h = HeaderMap::new();
        let raw = "MediaBrowser Client=\"SenPlayer\"; Device=\"张三的iPhone\"; DeviceId=\"dev-123\"; Version=\"1.0\"; Token=\"tok-utf8\"";
        h.insert(
            "x-emby-authorization",
            HeaderValue::from_bytes(raw.as_bytes()).unwrap(),
        );
        assert_eq!(extract_emby_token(&h, None).as_deref(), Some("tok-utf8"));
        let (dev_id, dev_name, client_name) = parse_emby_client_identity(&h);
        assert_eq!(dev_id, "dev-123");
        assert_eq!(dev_name, "张三的iPhone");
        assert_eq!(client_name, "SenPlayer/1.0");
    }

    #[test]
    fn parses_login_credentials_across_case_and_form_variants() {
        let p1 = super::parse_login_credentials(br#"{"Username":"owner","Pw":"secret"}"#).unwrap();
        assert_eq!(p1.username, "owner");
        assert_eq!(p1.password, "secret");

        let p2 =
            super::parse_login_credentials(br#"{"userName":" owner ","Password":"secret2"}"#)
                .unwrap();
        assert_eq!(p2.username, "owner");
        assert_eq!(p2.password, "secret2");

        let p3 = super::parse_login_credentials(br#"{"username":"owner","pw":"secret3"}"#).unwrap();
        assert_eq!(p3.password, "secret3");

        let p4 = super::parse_login_credentials(b"Username=owner&Pw=form%21pw").unwrap();
        assert_eq!(p4.username, "owner");
        assert_eq!(p4.password, "form!pw");

        let p5 =
            super::parse_login_credentials_with_query(b"", Some("Username=owner&Pw=q%21pw"))
                .unwrap();
        assert_eq!(p5.username, "owner");
        assert_eq!(p5.password, "q!pw");

        let p6 = super::parse_login_credentials(
            br#"{"Username":"owner","Password":"legacy-value","Pw":"real-pw"}"#,
        )
        .unwrap();
        assert_eq!(p6.password, "real-pw");
    }

    #[test]
    fn redacted_uri_masks_emby_tokens_and_credentials() {
        let uri: axum::http::Uri =
            "/emby/Items?SortBy=SortName&api_key=secret-tok&X-Emby-Token=tok2&pw=p1"
                .parse()
                .unwrap();
        let redacted = super::redacted_uri(&uri);
        assert!(redacted.contains("SortBy=SortName"));
        assert!(!redacted.contains("secret-tok"));
        assert!(!redacted.contains("tok2"));
        assert!(!redacted.contains("p1"));
        assert!(redacted.contains("api_key=%5BREDACTED%5D"));
    }
}

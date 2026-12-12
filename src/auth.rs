use crate::{App, Error, Result, BAD, DENIED};
use axum::{
    extract::{Path, Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use ring::{
    digest::{digest, SHA256},
    pbkdf2,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, num::NonZeroU32};
use uuid::Uuid;

const ITERATIONS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
const UNAUTHORIZED: Error = Error(StatusCode::UNAUTHORIZED);

pub async fn initialize(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner: &str,
    revision: &str,
) -> anyhow::Result<String> {
    if let Some((server, name, source)) = sqlx::query_as::<_, (String, String, String)>(
        "SELECT server_id,username,source_revision FROM users",
    )
    .fetch_optional(&mut **tx)
    .await?
    {
        anyhow::ensure!(
            name == owner && source == revision,
            "所有者或小雅挂载已变更，禁止复用旧库"
        );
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
    sqlx::query("INSERT INTO users(username,password_hash,salt,server_id,source_revision) VALUES($1,$2,$3,$4,$5)")
        .bind(owner).bind(hash.as_slice()).bind(salt.as_bytes().as_slice()).bind(&server).bind(revision)
        .execute(&mut **tx).await?;
    Ok(server)
}

#[derive(Clone)]
pub struct Owner {
    pub id: i64,
    pub token: String,
    pub ua: String,
    pub query: EmbyQuery,
    pub name: String,
    pub device: String,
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

    fn add(&mut self, k: &str, v: &str) -> Result<()> {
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
        if byte == b',' && !quoted {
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
    for key in ["x-emby-token", "x-mediabrowser-token"] {
        if let Some(t) = headers
            .get(key)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(t.to_string());
        }
    }
    for auth in ["authorization", "x-emby-authorization"]
        .into_iter()
        .filter_map(|key| headers.get(key).and_then(|v| v.to_str().ok()))
    {
        if let Some(tok) = extract_emby_auth_field(auth, "Token") {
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

pub async fn authorize(
    State(app): State<App>,
    Path(params): Path<HashMap<String, String>>,
    mut req: Request,
    next: Next,
) -> Result<Response> {
    let mut query = EmbyQuery::default();
    for (k, v) in url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes()) {
        query.add(&k, &v)?;
    }
    let token = extract_emby_token(req.headers(), query.get("apikey")).ok_or(UNAUTHORIZED)?;
    let (id,name,device):(i64,String,String)=sqlx::query_as(
        "UPDATE access_tokens t SET last_used_at=now() FROM users u
         WHERE t.user_id=u.id AND digest=$1 AND revoked_at IS NULL RETURNING u.id,u.username,t.device")
        .bind(digest(&SHA256,token.as_bytes()).as_ref()).fetch_optional(&app.db).await?.ok_or(UNAUTHORIZED)?;
    if let Some(user) = params.get("user") {
        query.add("userid", user)?;
    }
    for k in ["item", "source"] {
        if let Some(value) = params.get(k) {
            query.add(
                if k == "item" {
                    "itemid"
                } else {
                    "mediasourceid"
                },
                value,
            )?;
        }
    }
    // 播放器可把同一组参数放在请求体或查询串，冲突时不能切换归属。
    if req.method() == axum::http::Method::POST {
        let body = axum::body::to_bytes(std::mem::take(req.body_mut()), 2 * 1024 * 1024)
            .await
            .map_err(|_| BAD)?;
        if !body.is_empty() {
            let payload: Value = serde_json::from_slice(&body).map_err(|_| BAD)?;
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
                        )
                    {
                        continue;
                    }
                    if let Some(s) = v.as_str() {
                        query.add(k, s)?
                    } else if v.is_number() || v.is_boolean() {
                        query.add(k, &v.to_string())?
                    } else {
                        return Err(BAD);
                    }
                }
            }
            *req.body_mut() = axum::body::Body::from(body);
        }
    }
    if query
        .get("userid")
        .is_some_and(|user| user != id.to_string())
    {
        return Err(DENIED);
    }
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .unwrap_or("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36")
        .to_owned();
    req.extensions_mut().insert(Owner {
        id,
        name,
        device,
        ua,
        token,
        query,
    });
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
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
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
        "CanSelfRestart": false,
        "StartupWizardCompleted": true
    }))
}

#[derive(Deserialize)]
pub struct Credentials {
    #[serde(rename = "Username")]
    username: String,
    #[serde(rename = "Pw", default)]
    password: String,
}

fn user(id: i64, name: &str, app: &App) -> Value {
    json!({"Id":id.to_string(),"Name":name,"ServerId":app.server_id,"HasPassword":true,"HasConfiguredPassword":true,"Policy":{"IsAdministrator":true,"EnableMediaPlayback":true}})
}

fn session(id: i64, name: &str, device: &str, client: &str) -> Value {
    json!({
        "Id": format!("{device}:{id}"),
        "UserId": id.to_string(),
        "UserName": name,
        "Client": client,
        "DeviceId": device,
        "DeviceName": device,
        "SupportsRemoteControl": false
    })
}

fn parse_client_identity(headers: &HeaderMap) -> (String, String) {
    let field = |key| {
        ["authorization", "x-emby-authorization"]
            .into_iter()
            .filter_map(|name| headers.get(name).and_then(|v| v.to_str().ok()))
            .find_map(|auth| extract_emby_auth_field(auth, key))
    };
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("EmbyClient")
        .trim();
    let client = match (field("Client"), field("Version")) {
        (Some(c), Some(v)) => format!("{c}/{v}"),
        (Some(c), None) => c,
        _ => ua.to_string(),
    }
    .chars()
    .take(60)
    .collect();
    let device = field("DeviceId")
        .unwrap_or_else(|| Uuid::new_v4().to_string())
        .chars()
        .take(128)
        .collect();
    (device, client)
}

pub async fn login(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Credentials>,
) -> Result<Json<Value>> {
    let username = input.username.trim();
    let (id, salt, hash): (i64, Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT id,salt,password_hash FROM users WHERE username=$1")
            .bind(username)
            .fetch_optional(&app.db)
            .await?
            .ok_or(UNAUTHORIZED)?;
    let password = input.password;
    let verified = tokio::task::spawn_blocking(move || {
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
    .map_err(|_| UNAUTHORIZED)?;
    if !verified {
        return Err(UNAUTHORIZED);
    }
    let token = Uuid::new_v4().simple().to_string();
    let (device, client) = parse_client_identity(&headers);
    sqlx::query("INSERT INTO access_tokens(digest,user_id,device) VALUES($1,$2,$3)")
        .bind(digest(&SHA256, token.as_bytes()).as_ref())
        .bind(id)
        .bind(&device)
        .execute(&app.db)
        .await?;
    Ok(Json(json!({
        "User": user(id, username, &app),
        "ServerId": app.server_id,
        "AccessToken": token,
        "SessionInfo": session(id, username, &device, &client)
    })))
}

pub async fn logout(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<StatusCode> {
    sqlx::query("UPDATE access_tokens SET revoked_at=now() WHERE digest=$1")
        .bind(digest(&SHA256, owner.token.as_bytes()).as_ref())
        .execute(&app.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn me(State(app): State<App>, Extension(owner): Extension<Owner>) -> Json<Value> {
    Json(user(owner.id, &owner.name, &app))
}
pub async fn sessions(Extension(owner): Extension<Owner>) -> Json<Value> {
    Json(json!([session(owner.id, &owner.name, &owner.device, &owner.ua)]))
}

#[cfg(test)]
mod tests {
    use super::{extract_emby_auth_field, extract_emby_token, EmbyQuery};
    use axum::http::HeaderMap;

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
    }

    #[test]
    fn detects_conflicting_scope_params_across_query_and_body() {
        let mut q = EmbyQuery::default();
        q.add("ItemId", "work_1").unwrap();
        assert!(q.add("item_id", "work_1").is_ok());
        assert!(q.add("itemid", "work_2").is_err());
    }
}

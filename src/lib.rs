//! rx-amane 私人媒体库。作品和网盘片源分开建模，同一作品可关联多个版本和分段。

mod admin;
pub mod aggregate;
mod alist;
mod auth;
mod emby_compat;
mod images;
mod library;
pub mod net;
mod playback;
mod preview;
pub mod recognizer;
mod scanner;
mod scraper;
pub mod sites;
mod subtitles;

use anyhow::{ensure, Context};
use axum::{
    http::StatusCode,
    middleware,
    routing::{get, post},
    Router,
};
use ring::digest::{digest, SHA256};
use serde::Deserialize;
use sqlx::{postgres::PgConnectOptions, PgPool};
use std::{env, sync::Arc};
use xxhash_rust::xxh3::xxh3_64;

type App = Arc<Service>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
struct Error(StatusCode);

impl axum::response::IntoResponse for Error {
    fn into_response(self) -> axum::response::Response {
        self.0.into_response()
    }
}
impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

const BAD: Error = Error(StatusCode::BAD_REQUEST);
const MISSING: Error = Error(StatusCode::NOT_FOUND);
const DENIED: Error = Error(StatusCode::FORBIDDEN);
const UPSTREAM: Error = Error(StatusCode::BAD_GATEWAY);

struct Service {
    db: PgPool,
    alist: alist::Alist,
    server_id: String,
    listen_port: u16,
    sessions: moka::future::Cache<(String, String), i64>,
    token_cache: moka::future::Cache<String, auth::CachedToken>,
    token_touch_debounce: moka::future::Cache<String, ()>,
    failed_login_attempts: moka::future::Cache<String, u32>,
    client_capabilities: moka::future::Cache<String, serde_json::Value>,
    active_sessions: moka::future::Cache<String, auth::ActiveSession>,
    subtitle_candidates: moka::future::Cache<String, subtitles::OnlineSubtitleCandidate>,
    scrape_notify: tokio::sync::Notify,
    sync_notify: tokio::sync::Notify,
    ws_events: tokio::sync::broadcast::Sender<auth::WsServerEvent>,
    image_client_cache_enabled: std::sync::atomic::AtomicBool,
}

async fn bump_failed_login_counter_in(
    cache: &moka::future::Cache<String, u32>,
    key: String,
) -> u32 {
    let next = cache.get(&key).await.unwrap_or(0).saturating_add(1);
    cache.insert(key, next).await;
    next
}

async fn login_rate_limited_in(
    cache: &moka::future::Cache<String, u32>,
    username: &str,
    client_ip: &str,
) -> bool {
    let user_key = format!("user:{}", username.trim().to_ascii_lowercase());
    let pair_key = format!("pair:{client_ip}:{}", username.trim().to_ascii_lowercase());
    let ip_key = format!("ip:{client_ip}");
    cache.get(&user_key).await.unwrap_or(0) >= 15
        || cache.get(&pair_key).await.unwrap_or(0) >= 15
        || cache.get(&ip_key).await.unwrap_or(0) >= 30
}

async fn record_failed_login_in(
    cache: &moka::future::Cache<String, u32>,
    username: &str,
    client_ip: &str,
) {
    let lower = username.trim().to_ascii_lowercase();
    let user_key = format!("user:{lower}");
    let pair_key = format!("pair:{client_ip}:{lower}");
    let ip_seen_key = format!("ip-seen:{client_ip}:{lower}");
    let ip_key = format!("ip:{client_ip}");
    bump_failed_login_counter_in(cache, user_key).await;
    bump_failed_login_counter_in(cache, pair_key).await;
    if cache.get(&ip_seen_key).await.is_none() {
        cache.insert(ip_seen_key, 1).await;
        bump_failed_login_counter_in(cache, ip_key).await;
    }
}

async fn clear_failed_login_in(cache: &moka::future::Cache<String, u32>, username: &str) {
    cache
        .invalidate(&format!("user:{}", username.trim().to_ascii_lowercase()))
        .await;
}

impl Service {
    pub(crate) async fn login_rate_limited(&self, username: &str, client_ip: &str) -> bool {
        login_rate_limited_in(&self.failed_login_attempts, username, client_ip).await
    }

    pub(crate) async fn record_failed_login(&self, username: &str, client_ip: &str) {
        record_failed_login_in(&self.failed_login_attempts, username, client_ip).await;
    }

    pub(crate) async fn clear_failed_login(&self, username: &str) {
        clear_failed_login_in(&self.failed_login_attempts, username).await;
    }
}

#[derive(Deserialize)]
struct Config {
    listen: std::net::SocketAddr,
    database_host: String,
    database_port: u16,
    owner: String,
    alist_base_url: String,
    alist_username: String,
    path_prefix: String,
    roots: Vec<String>,
    page_size: i32,
}

fn parse_dotenv_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let body = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
    let (raw_key, raw_val) = body.split_once('=')?;
    let key = raw_key.trim();
    if key.is_empty() {
        return None;
    }
    let val = raw_val.trim();
    let parsed = if let Some(inner) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        inner
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("\\n", "\n")
    } else if let Some(inner) = val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        inner.to_owned()
    } else {
        val.split(" #").next().unwrap_or(val).trim().to_owned()
    };
    Some((key.to_owned(), parsed))
}

/// 在启动异步运行时前加载当前目录 `.env`（已存在的进程环境变量优先）。
pub fn load_dotenv() {
    let Ok(content) = std::fs::read_to_string(".env") else {
        return;
    };
    for line in content.lines() {
        if let Some((key, value)) = parse_dotenv_line(line) {
            if env::var_os(&key).is_none() {
                env::set_var(key, value);
            }
        }
    }
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0'])
}

fn valid_path(path: &str) -> bool {
    path.strip_prefix('/')
        .is_some_and(|p| p.split('/').all(valid_name))
}

fn path_hash(path: &str) -> i64 {
    xxh3_64(path.as_bytes()) as i64
}

fn secret(name: &str) -> anyhow::Result<String> {
    env::var(name)
        .ok()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("缺少环境变量 {name}"))
}

fn opt_env(name: &str) -> Option<String> {
    env::var(name).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn parse_roots(raw: &str) -> anyhow::Result<Vec<String>> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "缺少扫描根 RX_AMANE_ROOTS");
    let roots = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed)
            .context("RX_AMANE_ROOTS JSON 数组格式无效")?
    } else {
        trimmed
            .split([',', '\n'])
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    };
    Ok(roots)
}

fn load_config() -> anyhow::Result<Config> {
    if opt_env("RX_AMANE_ALIST_BASE_URL").is_some() || !std::path::Path::new("config.toml").exists() {
        let listen_raw = opt_env("RX_AMANE_LISTEN").unwrap_or_else(|| "127.0.0.1:18096".into());
        let database_port_raw = opt_env("RX_AMANE_DB_PORT").unwrap_or_else(|| "15432".into());
        let page_size_raw = opt_env("RX_AMANE_PAGE_SIZE").unwrap_or_else(|| "100".into());
        return Ok(Config {
            listen: listen_raw
                .parse()
                .with_context(|| format!("RX_AMANE_LISTEN 地址无效: {listen_raw}"))?,
            database_host: opt_env("RX_AMANE_DB_HOST").unwrap_or_else(|| "127.0.0.1".into()),
            database_port: database_port_raw
                .parse()
                .with_context(|| format!("RX_AMANE_DB_PORT 端口无效: {database_port_raw}"))?,
            owner: opt_env("RX_AMANE_OWNER").unwrap_or_else(|| "owner".into()),
            alist_base_url: secret("RX_AMANE_ALIST_BASE_URL")?,
            alist_username: secret("RX_AMANE_ALIST_USERNAME")?,
            path_prefix: env::var("RX_AMANE_PATH_PREFIX")
                .unwrap_or_default()
                .trim()
                .to_owned(),
            roots: parse_roots(&secret("RX_AMANE_ROOTS")?)?,
            page_size: page_size_raw
                .parse()
                .with_context(|| format!("RX_AMANE_PAGE_SIZE 数值无效: {page_size_raw}"))?,
        });
    }
    Ok(toml::from_str(&std::fs::read_to_string("config.toml")?)?)
}

pub async fn serve() -> anyhow::Result<()> {
    load_dotenv();
    let cfg = load_config()?;
    ensure!(
        cfg.page_size > 0 && !cfg.roots.is_empty() && !cfg.owner.trim().is_empty(),
        "配置缺少所有者、有效分页大小或扫描根"
    );
    ensure!(
        cfg.path_prefix.is_empty() || valid_path(&cfg.path_prefix),
        "挂载前缀无效"
    );
    for (i, root) in cfg.roots.iter().enumerate() {
        ensure!(
            valid_path(root)
                && !cfg.roots[..i].iter().any(|other| {
                    root == other
                        || root.starts_with(&format!("{other}/"))
                        || other.starts_with(&format!("{root}/"))
                }),
            "扫描根不合法或重叠"
        );
    }
    let db = PgPool::connect_with(
        PgConnectOptions::new()
            .host(&cfg.database_host)
            .port(cfg.database_port)
            .database("rx_amane")
            .username("rx_amane")
            .password(&secret("RX_AMANE_DB_PASSWORD")?),
    )
    .await?;
    // 只有持有实例锁的进程可以把上次中断的扫描判为失败。
    let mut lease = db.acquire().await?.detach();
    ensure!(
        sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(72104583)")
            .fetch_one(&mut lease)
            .await?,
        "私人库已有实例运行"
    );
    sqlx::migrate!().run(&db).await?;
    let alist = alist::Alist::new(&cfg, db.clone())?;
    let revision = data_encoding::HEXLOWER.encode(
        digest(
            &SHA256,
            format!(
                "{}\0{}\0{}",
                cfg.alist_base_url, cfg.alist_username, cfg.path_prefix
            )
            .as_bytes(),
        )
        .as_ref(),
    );
    let mut tx = db.begin().await?;
    let server_id = auth::initialize(&mut tx, &cfg.owner, &revision).await?;
    sqlx::query("UPDATE scan_runs SET status='failed',failure_kind='interrupted',finished_at=now() WHERE status='running'")
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE scan_roots SET enabled=false")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO scan_roots(logical_path,source_revision) SELECT unnest($1::text[]),$2
        ON CONFLICT(logical_path) DO UPDATE SET enabled=true",
    )
    .bind(&cfg.roots)
    .bind(revision)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let initial_net_cfg = net::load_config(&db).await.unwrap_or_default();
    let (ws_tx, _) = tokio::sync::broadcast::channel(256);
    let app = Arc::new(Service {
        db,
        alist,
        server_id,
        listen_port: cfg.listen.port(),
        sessions: moka::future::Cache::builder()
            .max_capacity(2048)
            .time_to_idle(std::time::Duration::from_secs(86400))
            .build(),
        token_cache: moka::future::Cache::builder()
            .max_capacity(2000)
            .time_to_live(std::time::Duration::from_secs(60))
            .build(),
        token_touch_debounce: moka::future::Cache::builder()
            .max_capacity(5000)
            .time_to_live(std::time::Duration::from_secs(300))
            .build(),
        failed_login_attempts: moka::future::Cache::builder()
            .max_capacity(50000)
            .time_to_live(std::time::Duration::from_secs(60))
            .build(),
        client_capabilities: moka::future::Cache::builder()
            .max_capacity(2000)
            .time_to_idle(std::time::Duration::from_secs(86400))
            .build(),
        active_sessions: moka::future::Cache::builder()
            .max_capacity(2000)
            .time_to_idle(std::time::Duration::from_secs(1800))
            .build(),
        subtitle_candidates: moka::future::Cache::builder()
            .max_capacity(4096)
            .time_to_live(std::time::Duration::from_secs(1800))
            .build(),
        scrape_notify: tokio::sync::Notify::new(),
        sync_notify: tokio::sync::Notify::new(),
        ws_events: ws_tx,
        image_client_cache_enabled: std::sync::atomic::AtomicBool::new(
            initial_net_cfg.image_client_cache_enabled,
        ),
    });
    scraper::spawn_worker(app.clone());
    scanner::spawn_auto_sync(app.clone());
    auth::spawn_cleanup(app.clone());
    let router = build_router(app);
    let listener = tokio::net::TcpListener::bind(cfg.listen).await?;
    println!("rx-amane {}", listener.local_addr()?);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

pub(crate) fn build_router(app: App) -> Router {
    let private = library::routes()
        .merge(playback::routes())
        .merge(subtitles::routes())
        .merge(images::routes())
        .merge(emby_compat::protected_routes())
        .route("/System/Info", get(auth::info))
        .route("/Users/:user", get(auth::me))
        .route("/Sessions", get(auth::sessions))
        .route("/Sessions/Logout", post(auth::logout))
        .route("/Sessions/Capabilities", post(auth::post_capabilities))
        .route("/Sessions/Capabilities/Full", post(auth::post_capabilities))
        .route("/Devices", axum::routing::delete(auth::delete_device));
    let emby = private
        .route_layer(middleware::from_fn_with_state(app.clone(), auth::authorize))
        .merge(emby_compat::public_routes())
        .route("/Playback/BitrateTest", get(playback::bitrate_test).head(playback::bitrate_test))
        .route("/System/Ping", get(auth::ping).post(auth::ping))
        .route("/System/Info/Public", get(auth::info_public))
        .route(
            "/Users/Public",
            get(|| async { axum::Json(serde_json::json!([])) }),
        )
        .route("/Users/AuthenticateByName", post(auth::login))
        .layer(middleware::from_fn(auth::trace_emby_request));
    let admin = scanner::routes()
        .merge(admin::routes())
        .route("/auth/password", post(auth::change_password))
        .route("/sessions", get(auth::admin_sessions))
        .route("/sessions/revoke", post(auth::revoke_session_device))
        .route("/sessions/revoke-others", post(auth::revoke_other_sessions))
        .route(
            "/users",
            get(auth::admin_users_and_sessions).post(auth::save_user),
        )
        .route(
            "/users/:user_id",
            axum::routing::delete(auth::delete_user),
        )
        .route(
            "/tokens/:token_id",
            axum::routing::delete(auth::revoke_token_by_id),
        )
        .route_layer(middleware::from_fn(auth::require_admin))
        .route("/auth/me", get(auth::admin_me))
        .route_layer(middleware::from_fn_with_state(app.clone(), auth::authorize));
    Router::new()
        .merge(emby.clone())
        .nest("/emby", emby)
        .nest("/api/admin", admin)
        .route(
            "/",
            get(|| async { axum::response::Html(include_str!("../web_ui/index.html")) }),
        )
        .fallback(auth::log_unmatched_404)
        .layer(middleware::from_fn(auth::private_response))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::{
        clear_failed_login_in, login_rate_limited_in, parse_dotenv_line, parse_roots,
        record_failed_login_in,
    };

    #[test]
    fn parses_dotenv_lines_with_quotes_and_comments() {
        assert_eq!(parse_dotenv_line("# comment"), None);
        assert_eq!(parse_dotenv_line(""), None);
        assert_eq!(
            parse_dotenv_line(r#"export RX_AMANE_ROOTS="/🎬我的网盘/合集/其他""#),
            Some((
                "RX_AMANE_ROOTS".into(),
                "/🎬我的网盘/合集/其他".into()
            ))
        );
        assert_eq!(
            parse_dotenv_line("RX_AMANE_ALIST_PASSWORD='p@ss#123'"),
            Some(("RX_AMANE_ALIST_PASSWORD".into(), "p@ss#123".into()))
        );
        assert_eq!(
            parse_dotenv_line("RX_AMANE_PAGE_SIZE=100 # inline comment"),
            Some(("RX_AMANE_PAGE_SIZE".into(), "100".into()))
        );
    }

    #[test]
    fn parses_roots_from_comma_or_json() {
        assert_eq!(
            parse_roots("/🎬我的网盘/合集/其他").unwrap(),
            vec!["/🎬我的网盘/合集/其他"]
        );
        assert_eq!(
            parse_roots("/115/A, /115/B").unwrap(),
            vec!["/115/A", "/115/B"]
        );
        assert_eq!(
            parse_roots(r#"["/🎬我的网盘/合集/其他","/115/B"]"#).unwrap(),
            vec!["/🎬我的网盘/合集/其他", "/115/B"]
        );
    }

    #[tokio::test]
    async fn failed_login_rate_limit_blocks_after_threshold() {
        let cache = moka::future::Cache::builder()
            .max_capacity(500)
            .time_to_live(std::time::Duration::from_secs(60))
            .build();

        for i in 0..14 {
            record_failed_login_in(&cache, "Admin", "10.0.0.1").await;
            assert!(
                !login_rate_limited_in(&cache, "admin", "10.0.0.1").await,
                "attempt {i} should not be rate limited yet"
            );
        }
        record_failed_login_in(&cache, "admin", "10.0.0.1").await;
        assert!(login_rate_limited_in(&cache, "Admin", "10.0.0.2").await);
        assert!(login_rate_limited_in(&cache, "admin", "10.0.0.1").await);

        clear_failed_login_in(&cache, "ADMIN").await;
        assert!(!login_rate_limited_in(&cache, "admin", "10.0.0.2").await);
        // Same (IP, user) pair counter still blocks 10.0.0.1 unless IP differs.
        assert!(login_rate_limited_in(&cache, "admin", "10.0.0.1").await);

        for i in 0..30 {
            record_failed_login_in(&cache, &format!("u{i}"), "10.0.0.9").await;
        }
        assert!(login_rate_limited_in(&cache, "fresh_user", "10.0.0.9").await);
    }

    pub(crate) fn lazy_test_app() -> super::App {
        let db = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:5432/rx_amane")
            .unwrap();
        let (ws_tx, _) = tokio::sync::broadcast::channel(16);
        std::sync::Arc::new(super::Service {
            alist: crate::alist::Alist::lazy_for_test(db.clone()),
            db,
            server_id: "test-server".into(),
            listen_port: 18096,
            sessions: moka::future::Cache::builder().max_capacity(16).build(),
            token_cache: moka::future::Cache::builder().max_capacity(16).build(),
            token_touch_debounce: moka::future::Cache::builder().max_capacity(16).build(),
            failed_login_attempts: moka::future::Cache::builder().max_capacity(16).build(),
            client_capabilities: moka::future::Cache::builder().max_capacity(16).build(),
            active_sessions: moka::future::Cache::builder().max_capacity(16).build(),
            subtitle_candidates: moka::future::Cache::builder().max_capacity(16).build(),
            scrape_notify: tokio::sync::Notify::new(),
            sync_notify: tokio::sync::Notify::new(),
            ws_events: ws_tx,
            image_client_cache_enabled: std::sync::atomic::AtomicBool::new(true),
        })
    }

    #[tokio::test]
    async fn emby_compat_public_and_protected_routes_work_on_root_and_emby_prefix() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = super::build_router(lazy_test_app());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{addr}");

        for prefix in ["", "/emby"] {
            let ping = client
                .get(format!("{base}{prefix}/System/Ping"))
                .send()
                .await
                .unwrap();
            assert_eq!(ping.status(), reqwest::StatusCode::OK);
            assert_eq!(ping.text().await.unwrap(), "Emby Server");

            let users_public = client
                .get(format!("{base}{prefix}/Users/Public"))
                .send()
                .await
                .unwrap();
            assert_eq!(users_public.status(), reqwest::StatusCode::OK);
            assert_eq!(users_public.json::<serde_json::Value>().await.unwrap(), serde_json::json!([]));

            let bitrate_head = client
                .head(format!("{base}{prefix}/Playback/BitrateTest?Size=512"))
                .send()
                .await
                .unwrap();
            assert_eq!(bitrate_head.status(), reqwest::StatusCode::OK);
            assert_eq!(bitrate_head.headers()["content-length"], "512");

            let ratings = client
                .get(format!("{base}{prefix}/Localization/ParentalRatings"))
                .send()
                .await
                .unwrap();
            assert_eq!(ratings.status(), reqwest::StatusCode::OK);

            let branding = client
                .get(format!("{base}{prefix}/Branding/Configuration"))
                .send()
                .await
                .unwrap();
            assert_eq!(branding.status(), reqwest::StatusCode::OK);
        }

        let protected = [
            (reqwest::Method::GET, "/emby/System/Info"),
            (reqwest::Method::GET, "/emby/Sessions"),
            (reqwest::Method::POST, "/emby/Sessions/Capabilities"),
            (reqwest::Method::POST, "/emby/Sessions/Capabilities/Full"),
            (reqwest::Method::GET, "/emby/Items/Counts"),
            (reqwest::Method::GET, "/emby/Genres"),
            (reqwest::Method::GET, "/emby/Studios"),
            (reqwest::Method::GET, "/emby/Persons"),
            (reqwest::Method::GET, "/emby/Artists"),
            (reqwest::Method::GET, "/emby/Tags"),
            (reqwest::Method::GET, "/emby/Years"),
            (reqwest::Method::GET, "/emby/OfficialRatings"),
            (reqwest::Method::GET, "/emby/DisplayPreferences/home"),
            (reqwest::Method::POST, "/emby/Playlists"),
            (reqwest::Method::POST, "/emby/Collections"),
            (reqwest::Method::GET, "/emby/Movies/Recommendations"),
            (reqwest::Method::GET, "/emby/Shows/NextUp"),
            (reqwest::Method::POST, "/emby/Library/Refresh"),
            (reqwest::Method::GET, "/emby/ScheduledTasks"),
            (reqwest::Method::GET, "/emby/System/ActivityLog/Entries"),
            (reqwest::Method::GET, "/emby/System/Endpoint"),
            (reqwest::Method::GET, "/emby/LiveTv/Info"),
            (reqwest::Method::GET, "/emby/MediaSegments/work_1"),
            (reqwest::Method::DELETE, "/emby/Videos/ActiveEncodings"),
            (reqwest::Method::POST, "/emby/Videos/ActiveEncodings/Delete"),
            (reqwest::Method::POST, "/emby/Users/1/Items/work_1/UserData"),
            (reqwest::Method::POST, "/emby/Users/1/Items/work_1/HideFromResume"),
            (reqwest::Method::POST, "/emby/Users/1/PlayedItems/work_1"),
            (reqwest::Method::DELETE, "/emby/Items/pl_1"),
            (reqwest::Method::GET, "/emby/Users/1/Items/work_1/Images/Primary/0"),
        ];
        for (method, path) in protected {
            let resp = client
                .request(method.clone(), format!("{base}{path}"))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body("{}")
                .send()
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                reqwest::StatusCode::UNAUTHORIZED,
                "{method} {path} should require auth"
            );
        }

        let missing = client
            .get(format!("{base}/emby/NonExistent/Route"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);

        server.abort();
    }
}

//! rx-amane 私人媒体库。作品和网盘片源分开建模，同一作品可关联多个版本和分段。

mod admin;
pub mod aggregate;
mod alist;
mod auth;
mod images;
mod library;
pub mod net;
mod playback;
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
    sessions: moka::future::Cache<(String, String), i64>,
    subtitle_candidates: moka::future::Cache<String, subtitles::OnlineSubtitleCandidate>,
    scrape_notify: tokio::sync::Notify,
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

pub async fn serve() -> anyhow::Result<()> {
    let cfg: Config = toml::from_str(&std::fs::read_to_string("config.toml")?)?;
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

    let app = Arc::new(Service {
        db,
        alist,
        server_id,
        sessions: moka::future::Cache::builder()
            .max_capacity(2048)
            .time_to_idle(std::time::Duration::from_secs(86400))
            .build(),
        subtitle_candidates: moka::future::Cache::builder()
            .max_capacity(4096)
            .time_to_live(std::time::Duration::from_secs(1800))
            .build(),
        scrape_notify: tokio::sync::Notify::new(),
    });
    scraper::spawn_worker(app.clone());
    let private = library::routes()
        .merge(playback::routes())
        .merge(subtitles::routes())
        .merge(images::routes())
        .route("/System/Info", get(auth::info))
        .route("/Users/:user", get(auth::me))
        .route("/Sessions", get(auth::sessions))
        .route("/Sessions/Logout", post(auth::logout))
        .route(
            "/Sessions/Capabilities",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/Sessions/Capabilities/Full",
            post(|| async { StatusCode::NO_CONTENT }),
        );
    let emby = private
        .route_layer(middleware::from_fn_with_state(app.clone(), auth::authorize))
        .route("/System/Ping", get(auth::ping).post(auth::ping))
        .route("/System/Info/Public", get(auth::info))
        .route(
            "/Users/Public",
            get(|| async { axum::Json(serde_json::json!([])) }),
        )
        .route("/Users/AuthenticateByName", post(auth::login));
    let admin = scanner::routes()
        .merge(admin::routes())
        .route_layer(middleware::from_fn_with_state(app.clone(), auth::authorize));
    let router = Router::new()
        .merge(emby.clone())
        .nest("/emby", emby)
        .nest("/api/admin", admin)
        .route(
            "/",
            get(|| async { axum::response::Html(include_str!("../web_ui/index.html")) }),
        )
        .layer(middleware::from_fn(auth::private_response))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(cfg.listen).await?;
    println!("rx-amane {}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}

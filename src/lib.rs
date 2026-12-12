//! rx-amane 私人媒体库。作品和网盘片源分开建模，同一作品可关联多个版本和分段。

mod admin;
pub mod aggregate;
mod alist;
mod auth;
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

#[cfg(test)]
mod tests {
    use super::{parse_dotenv_line, parse_roots};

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
}

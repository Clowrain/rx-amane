//! 六大日本有码元数据站点适配器（纯 Rust 实现，移植自 Amane crawlers/sites）。

pub mod airav;
pub mod dmm;
pub mod jav321;
pub mod javbus;
pub mod javdb;
pub mod official;
pub mod parsing;

use crate::net::NetClient;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SiteActor {
    pub name: String,
    pub gender: String, // "female" | "male" | "unknown"
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SiteMetadata {
    pub site: String,
    pub language: String,
    pub number: String,
    pub title: Option<String>,
    pub actors: Vec<SiteActor>,
    pub directors: Vec<String>,
    pub studio: Option<String>,
    pub publisher: Option<String>,
    pub series: Option<String>,
    pub tags: Vec<String>,
    pub release: Option<String>,
    pub runtime_min: Option<i32>,
    pub plot: Option<String>,
    pub poster_urls: Vec<String>,
    pub thumb_urls: Vec<String>,
    pub extrafanart: Vec<String>,
    pub score: Option<f64>,
    pub score_max: Option<f64>,
    pub source_url: Option<String>,
    pub external_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SiteOutcome {
    Found { metadata: SiteMetadata },
    NoMatch,
    LoginRequired { detail: String },
    ParseError { detail: String },
    NetworkError { detail: String },
    Disabled,
}

impl SiteOutcome {
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Found { .. } => "found",
            Self::NoMatch => "no_match",
            Self::LoginRequired { .. } => "login_required",
            Self::ParseError { .. } => "parse_error",
            Self::NetworkError { .. } => "network_error",
            Self::Disabled => "disabled",
        }
    }
}

pub async fn fetch_site(
    client: &NetClient,
    site: &str,
    number: &str,
    partial_studio: Option<&str>,
) -> SiteOutcome {
    if !client.config.site(site).enabled {
        return SiteOutcome::Disabled;
    }
    match site {
        "dmm" => dmm::fetch(client, number).await,
        "javdb" => javdb::fetch(client, number).await,
        "javbus" => javbus::fetch(client, number).await,
        "official" => official::fetch(client, number, partial_studio).await,
        "jav321" => jav321::fetch(client, number).await,
        "airav" => airav::fetch(client, number).await,
        _ => SiteOutcome::Disabled,
    }
}

pub async fn check_connectivity(client: &NetClient, site: &str) -> serde_json::Value {
    let sc = client.config.site(site);
    if !sc.enabled {
        return serde_json::json!({"site": site, "status": "disabled"});
    }
    let url = match site {
        "dmm" => sc.base_url.unwrap_or_else(|| "https://www.dmm.co.jp".into()),
        "javdb" => sc.base_url.unwrap_or_else(|| "https://javdb.com".into()),
        "javbus" => sc.base_url.unwrap_or_else(|| "https://www.javbus.com".into()),
        "official" => {
            let domain = official::representative_domain(&client.config.official_routes);
            format!("https://{domain}")
        }
        "jav321" => sc.base_url.unwrap_or_else(|| "https://www.jav321.com".into()),
        "airav" => sc.base_url.unwrap_or_else(|| "https://airav.io".into()),
        "xunlei" => sc
            .base_url
            .unwrap_or_else(|| "https://api-shoulei-ssl.xunlei.com/oracle/subtitle?name=TEST-001".into()),
        "subtitlecat" => sc
            .base_url
            .unwrap_or_else(|| "https://www.subtitlecat.com".into()),
        _ => return serde_json::json!({"site": site, "status": "unknown"}),
    };

    let extra_cookie = if site == "dmm" {
        Some("age_check_done=1")
    } else if site == "javbus" {
        Some("dv=1")
    } else {
        None
    };

    match client.get_text(&url, site, &[], extra_cookie).await {
        Ok((status, final_url, body)) => {
            if site == "javdb" && javdb::is_login_page(&body) {
                serde_json::json!({
                    "site": site,
                    "status": "login_required",
                    "http_status": status,
                    "url": final_url,
                    "message": "需要配置 javdb Cookie"
                })
            } else if status >= 400 {
                serde_json::json!({
                    "site": site,
                    "status": "blocked",
                    "http_status": status,
                    "url": final_url,
                    "message": format!("HTTP {status}")
                })
            } else {
                serde_json::json!({
                    "site": site,
                    "status": "ok",
                    "http_status": status,
                    "url": final_url
                })
            }
        }
        Err(err) => {
            let msg = err.to_string();
            let status = if msg.contains("timed out") || msg.contains("超时") {
                "timeout"
            } else {
                "network_error"
            };
            serde_json::json!({
                "site": site,
                "status": status,
                "url": url,
                "message": msg
            })
        }
    }
}

//! 独立出站 HTTP 通道：按目标主机选择直连 / 全局代理 / 分站代理（HTTP、SOCKS5、SOCKS5H），
//! 禁用系统代理继承，支持限速、重试、超时、自定义域名、Cookie 域隔离及逐跳重定向重算。
//! 小雅 AList 与网盘字幕使用独立 no_proxy() 客户端，不受本模块配置影响。

use anyhow::{anyhow, bail, ensure, Result};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue, COOKIE, LOCATION, REFERER, USER_AGENT},
    Client, Method, Proxy, StatusCode, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub const CONFIG_KEY: &str = "scraping_network";

pub const SITE_ORDER: &[&str] = &[
    "dmm",
    "javdb",
    "javbus",
    "official",
    "jav321",
    "airav",
    "xunlei",
    "subtitlecat",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SiteConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub use_proxy: bool,
    #[serde(default)]
    pub proxy: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub cookie: Option<String>,
    #[serde(default)]
    pub rate_limit: Option<f64>,
}

impl Default for SiteConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            use_proxy: true,
            proxy: None,
            base_url: None,
            cookie: None,
            rate_limit: None,
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_timeout() -> u64 {
    20
}
fn default_retries() -> u32 {
    2
}
fn default_rate() -> f64 {
    0.8
}
fn default_image_cache_max_mb() -> u64 {
    4096
}
fn default_high_watermark() -> u8 {
    90
}
fn default_low_watermark() -> u8 {
    75
}
fn default_preview_mode() -> String {
    "standard".to_owned()
}
fn default_preview_threads() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScrapingNetworkConfig {
    #[serde(default)]
    pub global_proxy: Option<String>,
    #[serde(default = "default_timeout")]
    pub timeout_sec: u64,
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    #[serde(default = "default_rate")]
    pub default_rate_limit: f64,
    #[serde(default = "default_true")]
    pub chinese_preference: bool,
    #[serde(default = "default_true")]
    pub auto_preview_gif: bool,
    #[serde(default = "default_true")]
    pub image_client_cache_enabled: bool,
    #[serde(default = "default_image_cache_max_mb")]
    pub image_cache_max_mb: u64,
    #[serde(default = "default_high_watermark")]
    pub image_evict_high_watermark: u8,
    #[serde(default = "default_low_watermark")]
    pub image_evict_low_watermark: u8,
    #[serde(default = "default_preview_mode")]
    pub preview_mode: String,
    #[serde(default = "default_preview_threads")]
    pub preview_ffmpeg_threads: u8,
    #[serde(default)]
    pub official_routes: HashMap<String, String>,
    #[serde(default)]
    pub field_priority: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub field_blacklist: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub sites: HashMap<String, SiteConfig>,
}

impl Default for ScrapingNetworkConfig {
    fn default() -> Self {
        let mut sites = HashMap::new();
        for &site in SITE_ORDER {
            sites.insert(site.to_owned(), SiteConfig::default());
        }
        Self {
            global_proxy: None,
            timeout_sec: default_timeout(),
            max_retries: default_retries(),
            default_rate_limit: default_rate(),
            chinese_preference: true,
            auto_preview_gif: true,
            image_client_cache_enabled: true,
            image_cache_max_mb: default_image_cache_max_mb(),
            image_evict_high_watermark: default_high_watermark(),
            image_evict_low_watermark: default_low_watermark(),
            preview_mode: default_preview_mode(),
            preview_ffmpeg_threads: default_preview_threads(),
            official_routes: HashMap::new(),
            field_priority: HashMap::new(),
            field_blacklist: HashMap::new(),
            sites,
        }
    }
}

impl ScrapingNetworkConfig {
    pub fn site(&self, name: &str) -> SiteConfig {
        self.sites.get(name).cloned().unwrap_or_default()
    }

    pub fn effective_cookie(&self, site: &str) -> Option<String> {
        let env_name = format!("RX_AMANE_SITE_COOKIE_{}", site.to_ascii_uppercase());
        if let Ok(val) = std::env::var(&env_name) {
            let t = val.trim();
            if !t.is_empty() {
                return Some(t.to_owned());
            }
        }
        self.sites
            .get(site)
            .and_then(|s| s.cookie.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    pub fn validate(&mut self) -> Result<()> {
        self.timeout_sec = self.timeout_sec.clamp(3, 120);
        self.max_retries = self.max_retries.clamp(0, 5);
        if !self.default_rate_limit.is_finite() || self.default_rate_limit <= 0.0 {
            self.default_rate_limit = 0.8;
        }
        self.default_rate_limit = self.default_rate_limit.clamp(0.1, 100.0);
        self.image_cache_max_mb = self.image_cache_max_mb.min(1_048_576);
        self.image_evict_high_watermark = self.image_evict_high_watermark.clamp(50, 99);
        self.image_evict_low_watermark = self
            .image_evict_low_watermark
            .clamp(10, self.image_evict_high_watermark);
        self.preview_mode = match self.preview_mode.trim().to_ascii_lowercase().as_str() {
            "eco" => "eco".to_owned(),
            "still_only" => "still_only".to_owned(),
            _ => "standard".to_owned(),
        };
        self.preview_ffmpeg_threads = self.preview_ffmpeg_threads.clamp(1, 4);
        if let Some(p) = self.global_proxy.as_deref().map(str::trim) {
            if p.is_empty() {
                self.global_proxy = None;
            } else {
                validate_proxy_url(p)?;
                self.global_proxy = Some(p.to_owned());
            }
        }
        for (site, cfg) in &mut self.sites {
            if let Some(p) = cfg.proxy.as_deref().map(str::trim) {
                if p.is_empty() {
                    cfg.proxy = None;
                } else {
                    validate_proxy_url(p)?;
                    cfg.proxy = Some(p.to_owned());
                }
            }
            if let Some(u) = cfg.base_url.as_deref().map(str::trim) {
                if u.is_empty() {
                    cfg.base_url = None;
                } else {
                    let parsed = Url::parse(u)?;
                    ensure!(
                        matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
                        "站点 {site} 的自定义域名无效"
                    );
                    cfg.base_url = Some(u.trim_end_matches('/').to_owned());
                }
            }
            if let Some(r) = cfg.rate_limit {
                ensure!(r.is_finite() && r > 0.0 && r <= 100.0, "站点 {site} 限速无效");
            }
        }
        Ok(())
    }

    pub fn redacted_view(&self) -> Value {
        let mut sites_json = serde_json::Map::new();
        for &name in SITE_ORDER {
            let cfg = self.site(name);
            let has_cookie = self.effective_cookie(name).is_some();
            sites_json.insert(
                name.to_owned(),
                serde_json::json!({
                    "enabled": cfg.enabled,
                    "use_proxy": cfg.use_proxy,
                    "proxy": cfg.proxy,
                    "base_url": cfg.base_url,
                    "has_cookie": has_cookie,
                    "rate_limit": cfg.rate_limit,
                }),
            );
        }
        serde_json::json!({
            "global_proxy": self.global_proxy,
            "timeout_sec": self.timeout_sec,
            "max_retries": self.max_retries,
            "default_rate_limit": self.default_rate_limit,
            "chinese_preference": self.chinese_preference,
            "auto_preview_gif": self.auto_preview_gif,
            "image_client_cache_enabled": self.image_client_cache_enabled,
            "image_cache_max_mb": self.image_cache_max_mb,
            "image_evict_high_watermark": self.image_evict_high_watermark,
            "image_evict_low_watermark": self.image_evict_low_watermark,
            "preview_mode": self.preview_mode,
            "preview_ffmpeg_threads": self.preview_ffmpeg_threads,
            "official_routes": self.official_routes,
            "field_priority": self.field_priority,
            "field_blacklist": self.field_blacklist,
            "sites": sites_json,
        })
    }
}

pub fn validate_proxy_url(raw: &str) -> Result<()> {
    let url = Url::parse(raw)?;
    ensure!(
        matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h") && url.host_str().is_some(),
        "代理地址仅支持 http / https / socks5 / socks5h"
    );
    Ok(())
}

pub fn default_site_urls(site: &str) -> Vec<&'static str> {
    match site {
        "dmm" => vec![
            "https://www.dmm.co.jp",
            "https://api.video.dmm.co.jp",
            "https://api.tv.dmm.co.jp",
            "https://api.tv.dmm.com",
        ],
        "javdb" => vec!["https://javdb.com"],
        "javbus" => vec!["https://www.javbus.com"],
        "official" => crate::sites::official::ALL_URLS.to_vec(),
        "jav321" => vec!["https://www.jav321.com"],
        "airav" => vec!["https://airav.io"],
        "xunlei" => vec!["https://api-shoulei-ssl.xunlei.com"],
        "subtitlecat" => vec!["https://www.subtitlecat.com", "https://subtitlecat.com"],
        _ => vec![],
    }
}

pub async fn load_config(db: &PgPool) -> Result<ScrapingNetworkConfig> {
    let row: Option<sqlx::types::Json<ScrapingNetworkConfig>> =
        sqlx::query_scalar("SELECT value FROM system_configs WHERE key=$1")
            .bind(CONFIG_KEY)
            .fetch_optional(db)
            .await?;
    let mut cfg = row.map(|j| j.0).unwrap_or_default();
    for &site in SITE_ORDER {
        cfg.sites.entry(site.to_owned()).or_default();
    }
    Ok(cfg)
}

pub async fn save_config(db: &PgPool, mut cfg: ScrapingNetworkConfig) -> Result<ScrapingNetworkConfig> {
    let existing = load_config(db).await.unwrap_or_default();
    // 未显式传新 Cookie 时保留旧值，传入空字符串则清除。
    for &site in SITE_ORDER {
        if let Some(entry) = cfg.sites.get_mut(site) {
            match entry.cookie.as_deref() {
                None => {
                    entry.cookie = existing.sites.get(site).and_then(|s| s.cookie.clone());
                }
                Some(s) if s.trim().is_empty() => {
                    entry.cookie = None;
                }
                Some(s) => {
                    entry.cookie = Some(s.trim().to_owned());
                }
            }
        }
    }
    cfg.validate()?;
    sqlx::query(
        "INSERT INTO system_configs(key, value, revision, updated_at)
         VALUES($1, $2, 1, now())
         ON CONFLICT(key) DO UPDATE SET
           value = EXCLUDED.value,
           revision = system_configs.revision + 1,
           updated_at = now()",
    )
    .bind(CONFIG_KEY)
    .bind(sqlx::types::Json(&cfg))
    .execute(db)
    .await?;
    Ok(cfg)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EgressRoute {
    Direct,
    Proxy(String),
}

pub fn compile_host_overrides(cfg: &ScrapingNetworkConfig) -> HashMap<String, EgressRoute> {
    let mut overrides = HashMap::new();
    for &site in SITE_ORDER {
        let sc = cfg.site(site);
        if sc.use_proxy && sc.proxy.is_none() {
            continue;
        }
        let route = if !sc.use_proxy {
            EgressRoute::Direct
        } else if let Some(proxy) = sc.proxy.as_ref().filter(|p| !p.trim().is_empty()) {
            EgressRoute::Proxy(proxy.clone())
        } else {
            continue;
        };
        for raw_url in default_site_urls(site)
            .into_iter()
            .map(str::to_owned)
            .chain(sc.base_url.into_iter())
        {
            if let Ok(parsed) = Url::parse(&raw_url) {
                if let Some(host) = parsed.host_str() {
                    overrides.insert(host.to_ascii_lowercase(), route.clone());
                }
            }
        }
    }
    overrides
}

fn compile_host_rates(cfg: &ScrapingNetworkConfig) -> HashMap<String, f64> {
    let mut rates = HashMap::new();
    for &site in SITE_ORDER {
        let sc = cfg.site(site);
        let Some(rate) = sc.rate_limit.filter(|r| *r > 0.0) else {
            continue;
        };
        for raw_url in default_site_urls(site)
            .into_iter()
            .map(str::to_owned)
            .chain(sc.base_url.into_iter())
        {
            if let Ok(parsed) = Url::parse(&raw_url) {
                if let Some(host) = parsed.host_str() {
                    rates.insert(host.to_ascii_lowercase(), rate);
                }
            }
        }
    }
    rates
}

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub final_url: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

pub struct NetClient {
    pub config: ScrapingNetworkConfig,
    overrides: HashMap<String, EgressRoute>,
    host_rates: HashMap<String, f64>,
    clients: Mutex<HashMap<Option<String>, Client>>,
    limiters: Mutex<HashMap<String, Arc<Mutex<Instant>>>>,
}

impl NetClient {
    pub fn new(config: ScrapingNetworkConfig) -> Self {
        let overrides = compile_host_overrides(&config);
        let host_rates = compile_host_rates(&config);
        Self {
            config,
            overrides,
            host_rates,
            clients: Mutex::new(HashMap::new()),
            limiters: Mutex::new(HashMap::new()),
        }
    }

    pub fn egress_for_host(&self, host: &str) -> EgressRoute {
        let key = host.to_ascii_lowercase();
        if let Some(route) = self.overrides.get(&key) {
            return route.clone();
        }
        match self.config.global_proxy.as_deref().map(str::trim) {
            Some(p) if !p.is_empty() => EgressRoute::Proxy(p.to_owned()),
            _ => EgressRoute::Direct,
        }
    }

    async fn client_for_route(&self, route: &EgressRoute) -> Result<Client> {
        let key = match route {
            EgressRoute::Direct => None,
            EgressRoute::Proxy(p) => Some(p.clone()),
        };
        let mut guard = self.clients.lock().await;
        if let Some(c) = guard.get(&key) {
            return Ok(c.clone());
        }
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(self.config.timeout_sec.clamp(3, 120)))
            .pool_max_idle_per_host(16);
        if let Some(proxy_url) = &key {
            builder = builder.proxy(Proxy::all(proxy_url)?);
        }
        let client = builder.build()?;
        guard.insert(key, client.clone());
        Ok(client)
    }

    async fn wait_rate_limit(&self, host: &str) {
        let key = host.to_ascii_lowercase();
        if matches!(key.as_str(), "127.0.0.1" | "localhost") {
            return;
        }
        let rate = self
            .host_rates
            .get(&key)
            .copied()
            .unwrap_or(self.config.default_rate_limit)
            .max(0.1);
        let interval = Duration::from_secs_f64(1.0 / rate);
        let slot = {
            let mut guard = self.limiters.lock().await;
            guard
                .entry(key)
                .or_insert_with(|| Arc::new(Mutex::new(Instant::now() - interval)))
                .clone()
        };
        let mut last = slot.lock().await;
        let now = Instant::now();
        let next_allowed = *last + interval;
        if next_allowed > now {
            tokio::time::sleep(next_allowed - now).await;
        }
        *last = Instant::now();
    }

    fn allowed_cookie_hosts(&self, site_hint: Option<&str>) -> Vec<String> {
        let Some(site) = site_hint else {
            return vec![];
        };
        let mut hosts = Vec::new();
        let sc = self.config.site(site);
        for raw in default_site_urls(site)
            .into_iter()
            .map(str::to_owned)
            .chain(sc.base_url.into_iter())
        {
            if let Ok(u) = Url::parse(&raw) {
                if let Some(h) = u.host_str() {
                    hosts.push(h.to_ascii_lowercase());
                }
            }
        }
        hosts
    }

    fn host_matches_owned(host: &str, owned: &[String]) -> bool {
        let lower = host.to_ascii_lowercase();
        owned.iter().any(|o| {
            let o_root = o.strip_prefix("www.").unwrap_or(o);
            let h_root = lower.strip_prefix("www.").unwrap_or(&lower);
            lower == *o || h_root == o_root || lower.ends_with(&format!(".{o_root}"))
        })
    }

    pub async fn send(
        &self,
        method: Method,
        url: &str,
        site_hint: Option<&str>,
        extra_headers: &[(&str, &str)],
        extra_cookie: Option<&str>,
        body: Option<RequestBody>,
    ) -> Result<HttpResponse> {
        let max_attempts = self.config.max_retries + 1;
        let mut last_err = None;
        for attempt in 0..max_attempts {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(300 * u64::from(attempt))).await;
            }
            match self
                .send_once(
                    method.clone(),
                    url,
                    site_hint,
                    extra_headers,
                    extra_cookie,
                    body.as_ref(),
                )
                .await
            {
                Ok(resp) if matches!(resp.status, 408 | 429 | 503 | 504) && attempt + 1 < max_attempts => {
                    last_err = Some(anyhow!("HTTP {}", resp.status));
                }
                Ok(resp) => return Ok(resp),
                Err(e) if attempt + 1 < max_attempts => {
                    last_err = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("请求失败")))
    }

    async fn send_once(
        &self,
        mut method: Method,
        initial_url: &str,
        site_hint: Option<&str>,
        extra_headers: &[(&str, &str)],
        extra_cookie: Option<&str>,
        body: Option<&RequestBody>,
    ) -> Result<HttpResponse> {
        let mut current = Url::parse(initial_url)?;
        let owned_hosts = self.allowed_cookie_hosts(site_hint);
        let site_cookie = site_hint.and_then(|s| self.config.effective_cookie(s));
        let merged_cookie = match (extra_cookie, site_cookie.as_deref()) {
            (Some(a), Some(b)) => Some(format!("{a}; {b}")),
            (Some(a), None) => Some(a.to_owned()),
            (None, Some(b)) => Some(b.to_owned()),
            (None, None) => None,
        };

        for hop in 0..=5 {
            ensure!(
                matches!(current.scheme(), "http" | "https"),
                "拒绝非 HTTP(S) 协议: {}",
                current.scheme()
            );
            let host = current
                .host_str()
                .ok_or_else(|| anyhow!("URL 缺少主机名"))?
                .to_owned();
            self.wait_rate_limit(&host).await;
            let route = self.egress_for_host(&host);
            let client = self.client_for_route(&route).await?;

            let mut hdrs = HeaderMap::new();
            hdrs.insert(
                USER_AGENT,
                HeaderValue::from_static(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
                ),
            );
            hdrs.insert(
                reqwest::header::ACCEPT,
                HeaderValue::from_static(
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                ),
            );
            hdrs.insert(
                reqwest::header::ACCEPT_LANGUAGE,
                HeaderValue::from_static("zh-CN,zh;q=0.9,en;q=0.8"),
            );
            for (k, v) in extra_headers {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(v),
                ) {
                    hdrs.insert(name, val);
                }
            }
            if !hdrs.contains_key(REFERER) && Self::host_matches_owned(&host, &owned_hosts) {
                if let Ok(val) = HeaderValue::from_str(&format!("{}://{host}/", current.scheme())) {
                    hdrs.insert(REFERER, val);
                }
            }
            if let Some(cookie) = &merged_cookie {
                if Self::host_matches_owned(&host, &owned_hosts) {
                    if let Ok(val) = HeaderValue::from_str(cookie) {
                        hdrs.insert(COOKIE, val);
                    }
                }
            }

            let mut req = client.request(method.clone(), current.clone()).headers(hdrs);
            if let Some(payload) = body {
                if matches!(method, Method::POST | Method::PUT | Method::PATCH) {
                    match payload {
                        RequestBody::Json(val) => req = req.json(val),
                        RequestBody::Form(pairs) => req = req.form(pairs),
                    }
                }
            }

            let resp = req.send().await.map_err(|e| match route {
                EgressRoute::Proxy(ref p) => anyhow!("代理 ({p}) 请求失败: {e}"),
                EgressRoute::Direct => anyhow!("直连请求失败: {e}"),
            })?;

            let status = resp.status();
            if matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) {
                if hop == 5 {
                    bail!("重定向次数超过上限");
                }
                let loc = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| anyhow!("重定向缺少 Location"))?;
                let next = current.join(loc)?;
                if status == StatusCode::SEE_OTHER
                    || (matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
                        && method == Method::POST)
                {
                    method = Method::GET;
                }
                current = next;
                continue;
            }

            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let final_url = current.to_string();
            let bytes = resp.bytes().await?;
            ensure!(bytes.len() <= 24 * 1024 * 1024, "响应体超过 24 MiB 上限");
            return Ok(HttpResponse {
                status: status.as_u16(),
                final_url,
                content_type,
                body: bytes.to_vec(),
            });
        }
        bail!("重定向异常")
    }

    pub async fn get_text(
        &self,
        url: &str,
        site: &str,
        headers: &[(&str, &str)],
        cookie: Option<&str>,
    ) -> Result<(u16, String, String)> {
        let resp = self
            .send(Method::GET, url, Some(site), headers, cookie, None)
            .await?;
        let text = String::from_utf8_lossy(&resp.body).into_owned();
        Ok((resp.status, resp.final_url, text))
    }

    pub async fn post_form_text(
        &self,
        url: &str,
        site: &str,
        headers: &[(&str, &str)],
        form: &[(String, String)],
    ) -> Result<(u16, String, String)> {
        let resp = self
            .send(
                Method::POST,
                url,
                Some(site),
                headers,
                None,
                Some(RequestBody::Form(form.to_vec())),
            )
            .await?;
        let text = String::from_utf8_lossy(&resp.body).into_owned();
        Ok((resp.status, resp.final_url, text))
    }

    pub async fn post_json(
        &self,
        url: &str,
        site: &str,
        headers: &[(&str, &str)],
        payload: Value,
    ) -> Result<(u16, Value)> {
        let resp = self
            .send(
                Method::POST,
                url,
                Some(site),
                headers,
                None,
                Some(RequestBody::Json(payload)),
            )
            .await?;
        let val: Value = serde_json::from_slice(&resp.body)?;
        Ok((resp.status, val))
    }

    pub async fn get_bytes(&self, url: &str, site_hint: Option<&str>) -> Result<HttpResponse> {
        self.send(Method::GET, url, site_hint, &[], None, None).await
    }
}

#[derive(Clone)]
pub enum RequestBody {
    Json(Value),
    Form(Vec<(String, String)>),
}

#[cfg(test)]
mod tests {
    use super::{compile_host_overrides, EgressRoute, NetClient, ScrapingNetworkConfig, SiteConfig};

    #[test]
    fn resolves_per_host_proxy_overrides_and_direct_bypass() {
        let mut cfg = ScrapingNetworkConfig::default();
        cfg.global_proxy = Some("socks5h://127.0.0.1:7890".into());
        cfg.sites.insert(
            "dmm".into(),
            SiteConfig {
                enabled: true,
                use_proxy: false,
                ..Default::default()
            },
        );
        cfg.sites.insert(
            "javdb".into(),
            SiteConfig {
                enabled: true,
                use_proxy: true,
                proxy: Some("http://127.0.0.1:8080".into()),
                base_url: Some("https://javdb523.com".into()),
                ..Default::default()
            },
        );
        let overrides = compile_host_overrides(&cfg);
        assert_eq!(overrides.get("www.dmm.co.jp"), Some(&EgressRoute::Direct));
        assert_eq!(
            overrides.get("javdb523.com"),
            Some(&EgressRoute::Proxy("http://127.0.0.1:8080".into()))
        );

        let client = NetClient::new(cfg);
        assert_eq!(client.egress_for_host("www.dmm.co.jp"), EgressRoute::Direct);
        assert_eq!(
            client.egress_for_host("javdb523.com"),
            EgressRoute::Proxy("http://127.0.0.1:8080".into())
        );
        assert_eq!(
            client.egress_for_host("pics.dmm.co.jp"),
            EgressRoute::Proxy("socks5h://127.0.0.1:7890".into())
        );
    }

    #[test]
    fn isolates_cookies_to_owning_domain() {
        let mut cfg = ScrapingNetworkConfig::default();
        cfg.sites.insert(
            "javdb".into(),
            SiteConfig {
                base_url: Some("https://javdb523.com".into()),
                ..Default::default()
            },
        );
        let client = NetClient::new(cfg);
        let owned = client.allowed_cookie_hosts(Some("javdb"));
        assert!(NetClient::host_matches_owned("javdb523.com", &owned));
        assert!(NetClient::host_matches_owned("sub.javdb.com", &owned));
        assert!(!NetClient::host_matches_owned("c0.jdbstatic.com", &owned));
        assert!(!NetClient::host_matches_owned("pics.dmm.co.jp", &owned));
    }

    #[test]
    fn clamps_nas_cache_and_preview_settings() {
        let mut cfg = ScrapingNetworkConfig {
            image_cache_max_mb: 9_999_999,
            image_evict_high_watermark: 20,
            image_evict_low_watermark: 95,
            preview_mode: "  STILL_ONLY ".into(),
            preview_ffmpeg_threads: 16,
            ..Default::default()
        };
        cfg.validate().unwrap();
        assert_eq!(cfg.image_cache_max_mb, 1_048_576);
        assert_eq!(cfg.image_evict_high_watermark, 50);
        assert_eq!(cfg.image_evict_low_watermark, 50);
        assert_eq!(cfg.preview_mode, "still_only");
        assert_eq!(cfg.preview_ffmpeg_threads, 4);

        let mut unknown = ScrapingNetworkConfig {
            preview_mode: "invalid".into(),
            preview_ffmpeg_threads: 0,
            ..Default::default()
        };
        unknown.validate().unwrap();
        assert_eq!(unknown.preview_mode, "standard");
        assert_eq!(unknown.preview_ffmpeg_threads, 1);
    }
}

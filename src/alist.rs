use crate::{valid_name, valid_path, Config};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE, Engine};
use moka::future::Cache;
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use reqwest::{Client, Url};
use ring::hmac;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

fn host_port_key(target_url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(target_url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some(format!("{host}:{port}"))
}

fn should_retry_cold_start_timeout(err: &reqwest::Error) -> bool {
    err.is_timeout() && !err.is_connect()
}

/// 判断网盘 CDN 直链是否强绑定客户端 User-Agent（仅 115 与百度网盘 CDN 强校验 UA，阿里云盘/天翼/夸克/UC/移动等不校验 UA）
fn is_ua_bound_cdn_url(target_url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(target_url) else {
        return true;
    };
    let Some(host) = parsed.host_str() else {
        return true;
    };
    let host_lower = host.to_ascii_lowercase();
    host_lower.contains("115cdn")
        || host_lower.contains("115.com")
        || host_lower.contains("baidupcs.com")
        || host_lower.contains("baidu.com")
        || host_lower.contains("bdimg.com")
}

fn is_internal_alist_redirect(base_url: &str, target_url: &str) -> bool {
    let Ok(target) = reqwest::Url::parse(target_url) else {
        return false;
    };
    let Some(target_host) = target.host_str() else {
        return false;
    };
    if let Ok(base) = reqwest::Url::parse(base_url) {
        if base
            .host_str()
            .is_some_and(|base_host| base_host.eq_ignore_ascii_case(target_host))
        {
            return true;
        }
    }
    if target_host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = target_host
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
    {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
        };
    }
    false
}
/// URL 路径段百分号编码字符集（保留 `/` 分隔符，安全编码中文、空格与 Emoji）
const PATH_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'[')
    .add(b']')
    .add(b'&')
    .add(b'+');

pub fn encode(path: &str) -> String {
    utf8_percent_encode(path, PATH_ENCODE_SET).to_string()
}

#[derive(Deserialize)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: Option<i64>,
    pub modified: Option<chrono::DateTime<chrono::Utc>>,
    pub id: Option<Value>,
}

#[derive(Deserialize)]
pub struct Page {
    pub total: usize,
    // 显式 null 与省略 content 必须区分，后者不能证明目录为空。
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub content: Option<Vec<Entry>>,
    pub provider: Option<String>,
}

pub struct Alist {
    base: String,
    username: String,
    password: String,
    otp: Option<Vec<u8>>,
    prefix: String,
    pub page_size: i32,
    db: PgPool,
    client: Client,
    token: Mutex<Option<String>>,
    direct: Cache<(String, String), String>,
    shared: Cache<String, String>,
    locks: Cache<String, Arc<Mutex<()>>>,
    dirs: Cache<String, ()>,
    unreachable: Cache<String, ()>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn otp(secret: &[u8]) -> String {
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret),
        &(now() / 30).to_be_bytes(),
    );
    let bytes = tag.as_ref();
    let i = usize::from(bytes[19] & 15);
    let code = u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap()) & 0x7fffffff;
    format!("{:06}", code % 1_000_000)
}

fn http_url(url: Url) -> Result<Url> {
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "无效的下载协议"
    );
    Ok(url)
}

impl Alist {
    #[cfg(test)]
    pub(crate) fn lazy_for_test(db: PgPool) -> Self {
        let ttl = Duration::from_secs(60);
        Self {
            base: "http://127.0.0.1:5678".into(),
            username: "test".into(),
            password: "test".into(),
            otp: None,
            prefix: String::new(),
            page_size: 100,
            db,
            client: Client::builder().no_proxy().build().unwrap(),
            token: Mutex::new(None),
            direct: Cache::builder().max_capacity(10).time_to_live(ttl).build(),
            shared: Cache::builder().max_capacity(10).time_to_live(ttl).build(),
            locks: Cache::builder().max_capacity(10).time_to_live(ttl).build(),
            dirs: Cache::builder().max_capacity(10).time_to_live(ttl).build(),
            unreachable: Cache::builder().max_capacity(10).time_to_live(ttl).build(),
        }
    }

    pub fn new(cfg: &Config, db: PgPool) -> Result<Self> {
        let base = cfg.alist_base_url.trim_end_matches('/').to_owned();
        http_url(Url::parse(&base)?)?;
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(35))
            .tcp_keepalive(Duration::from_secs(60))
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(32)
            .build()?;
        let ttl = Duration::from_secs(600);
        Ok(Self {
            base,
            client,
            db,
            username: cfg.alist_username.clone(),
            prefix: cfg.path_prefix.clone(),
            page_size: cfg.page_size,
            password: crate::secret("RX_AMANE_ALIST_PASSWORD")?,
            otp: std::env::var("RX_AMANE_ALIST_OTP_SECRET")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(|s| {
                    data_encoding::BASE32_NOPAD
                        .decode(s.trim_end_matches('=').to_ascii_uppercase().as_bytes())
                })
                .transpose()?,
            token: Mutex::new(None),
            direct: Cache::builder()
                .max_capacity(20000)
                .time_to_live(ttl)
                .support_invalidation_closures()
                .build(),
            shared: Cache::builder()
                .max_capacity(20000)
                .time_to_live(ttl)
                .build(),
            locks: Cache::builder()
                .max_capacity(10000)
                .time_to_idle(Duration::from_secs(120))
                .build(),
            dirs: Cache::builder()
                .max_capacity(5000)
                .time_to_live(ttl)
                .build(),
            unreachable: Cache::builder()
                .max_capacity(128)
                .time_to_live(Duration::from_secs(300))
                .build(),
        })
    }

    async fn read_json(mut resp: reqwest::Response) -> Result<Value> {
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            ensure!(buf.len() + chunk.len() <= 16 * 1024 * 1024, "小雅响应过大");
            buf.extend_from_slice(&chunk);
        }
        Ok(serde_json::from_slice(&buf)?)
    }

    async fn post(
        &self,
        route: &str,
        body: &Value,
        token: Option<&str>,
        ua: &str,
    ) -> Result<Value> {
        let mut req = self
            .client
            .post(format!("{}/api/{route}", self.base))
            .json(body);
        if let Some(t) = token {
            req = req.header("Authorization", t);
        }
        if !ua.is_empty() {
            req = req.header("User-Agent", ua);
        }
        let resp = req.send().await?;
        if resp.status().as_u16() == 401 {
            return Ok(json!({"code":401}));
        }
        ensure!(resp.status().is_success(), "小雅 HTTP 请求失败");
        Self::read_json(resp).await
    }

    async fn login(&self, rejected: Option<&str>) -> Result<String> {
        let mut current = self.token.lock().await;
        if let Some(t) = current.as_ref().filter(|t| Some(t.as_str()) != rejected) {
            return Ok(t.clone());
        }
        let mut body = json!({"username":self.username,"password":self.password});
        if let Some(key) = &self.otp {
            body["otp_code"] = json!(otp(key));
        }
        let response = self.post("auth/login", &body, None, "").await?;
        ensure!(response["code"] == 200, "小雅登录失败");
        let token = response["data"]["token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .context("缺少令牌")?
            .to_owned();
        *current = Some(token.clone());
        Ok(token)
    }

    async fn fs<T: DeserializeOwned>(&self, route: &str, body: Value, ua: &str) -> Result<T> {
        let token = self.login(None).await?;
        let mut response = self.post(route, &body, Some(&token), ua).await?;
        if response["code"] == 401 {
            let fresh = self.login(Some(&token)).await?;
            response = self.post(route, &body, Some(&fresh), ua).await?;
        }
        ensure!(response["code"] == 200, "小雅文件接口失败");
        Ok(serde_json::from_value(response["data"].take())?)
    }

    pub async fn list(&self, dir: &str, page: i32, per_page: i32) -> Result<Page> {
        ensure!(valid_path(dir), "目录路径无效");
        self.fs(
            "fs/list",
            json!({"path":format!("{}{dir}",self.prefix),"password":"",
            "page":page,"per_page":per_page,"refresh":false}),
            "",
        )
        .await
    }

    pub async fn prewarm_dir(&self, dir: String) {
        let _=self.dirs.try_get_with(dir.clone(),async {
            let page=self.list(&dir,1,0).await?;
            let (paths,sizes):(Vec<_>,Vec<_>)=page.content.unwrap_or_default().into_iter().filter_map(|f|{
                if f.is_dir || !valid_name(&f.name){return None}
                Some((format!("{dir}/{}",f.name), f.size.filter(|s|*s>0)?))
            }).unzip();
            sqlx::query("UPDATE media_files f SET size_bytes=p.size FROM unnest($1::text[],$2::bigint[]) p(path,size)
                WHERE f.logical_path=p.path AND f.size_bytes IS NULL AND f.availability='active'")
                .bind(paths).bind(sizes).execute(&self.db).await?;
            Ok::<_,anyhow::Error>(())
        }).await;
    }

    async fn signed(&self, full: &str) -> Result<String> {
        let token = self.login(None).await?;
        let exp = now() + 14400;
        let mac = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes()),
            format!("{full}:{exp}").as_bytes(),
        );
        Ok(format!(
            "{}/d{}?sign={}:{exp}",
            self.base,
            encode(full),
            URL_SAFE.encode(mac.as_ref())
        ))
    }

    async fn probe(&self, url: &str, ua: &str) -> reqwest::Result<reqwest::Response> {
        let send = |seconds| {
            self.client
                .get(url)
                .header("User-Agent", ua)
                .header("Range", "bytes=0-0")
                .timeout(Duration::from_secs(seconds))
                .send()
        };
        match send(10).await {
            Err(e) if should_retry_cold_start_timeout(&e) => send(12).await,
            result => result,
        }
    }

    async fn redirect(&self, full: &str, ua: &str) -> Result<Option<String>> {
        let mut current = format!("{}/d{}", self.base, encode(full));
        for hop in 0..5 {
            let target = host_port_key(&current).context("无效的目标主机")?;
            if hop > 0 && self.unreachable.contains_key(&target) {
                return Ok(None);
            }
            let mut res = match self.probe(&current, ua).await {
                Err(e) if hop > 0 && e.is_connect() => {
                    self.unreachable.insert(target, ()).await;
                    return Ok(None);
                }
                other => other?,
            };
            if hop == 0 && !res.status().is_redirection() {
                // 小雅魔改版也会以 HTTP 200 包装签名错误。
                let unauthorized = if res
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| {
                        v.split(';')
                            .next()
                            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
                    })
                    && res.status().is_success()
                {
                    matches!(
                        Self::read_json(res).await?["code"].as_u64(),
                        Some(401 | 403)
                    )
                } else {
                    matches!(res.status().as_u16(), 401 | 403)
                };
                if !unauthorized {
                    return Ok(None);
                }
                current = self.signed(full).await?;
                res = self.probe(&current, ua).await?;
            }
            if !res.status().is_redirection() {
                return Ok(None);
            }
            let location = res
                .headers()
                .get("location")
                .context("缺少跳转地址")?
                .to_str()?;
            let next = http_url(Url::parse(&current)?.join(location)?)?.to_string();
            if !is_internal_alist_redirect(&self.base, &next) {
                return Ok(Some(next));
            }
            if next == current {
                return Ok(None);
            }
            current = next;
        }
        Ok(None)
    }

    async fn fetch(&self, path: &str, ua: &str) -> Result<String> {
        let full = format!("{}{path}", self.prefix);
        if let Ok(Some(url)) = self.redirect(&full, ua).await {
            return Ok(url);
        }
        let data: Value = self
            .fs("fs/get", json!({"path":full,"password":""}), ua)
            .await?;
        ensure!(data.is_object(), "缺少文件信息");
        if let Some(size) = data["size"].as_i64().filter(|s| *s > 0) {
            let _=sqlx::query("UPDATE media_files SET size_bytes=$1 WHERE path_hash=$2 AND logical_path=$3 AND size_bytes IS NULL")
                .bind(size).bind(crate::path_hash(path)).bind(path).execute(&self.db).await;
        }
        if let Some(raw) = data["raw_url"].as_str().filter(|s| !s.is_empty()) {
            return Ok(http_url(Url::parse(raw)?)?.to_string());
        }
        if let Some(sign) = data["sign"].as_str().filter(|s| !s.is_empty()) {
            let mut url = Url::parse(&format!("{}/d{}", self.base, encode(&full)))?;
            url.query_pairs_mut().append_pair("sign", sign);
            return Ok(url.to_string());
        }
        self.signed(&full).await
    }

    pub async fn invalidate(&self, path: String) {
        self.shared.invalidate(&path).await;
        let _ = self
            .direct
            .invalidate_entries_if(move |(p, _), _| p == &path);
    }

    pub async fn resolve(&self, path: &str, ua: &str) -> Result<String> {
        ensure!(valid_path(path), "无效的片源路径");
        let key = (path.to_owned(), ua.to_owned());
        let cached = || async {
            if let Some(url) = self.direct.get(&key).await {
                return Some(url);
            }
            self.shared.get(path).await
        };
        if let Some(url) = cached().await {
            return Ok(url);
        }
        // UI 与播放器 UA 可能不同，同一路径的分享转存仍须串行。
        let lock = self
            .locks
            .get_with(path.into(), async { Arc::new(Mutex::new(())) })
            .await;
        let _guard = lock.lock().await;
        if let Some(url) = cached().await {
            return Ok(url);
        }
        let url = self
            .fetch(path, ua)
            .await
            .map_err(|_| anyhow!("小雅换链失败"))?;
        if !is_internal_alist_redirect(&self.base, &url) && !is_ua_bound_cdn_url(&url) {
            self.shared.insert(path.into(), url.clone()).await;
        }
        self.direct.insert(key, url.clone()).await;
        Ok(url)
    }
}

#[cfg(test)]
mod tests {
    use super::{encode, host_port_key, is_internal_alist_redirect, is_ua_bound_cdn_url};

    #[test]
    fn encodes_spaces_percent_and_unicode_preserving_slashes() {
        assert_eq!(
            encode("/xiaoya/115/Private/样例 100%/同名/ABC-123.mp4"),
            "/xiaoya/115/Private/%E6%A0%B7%E4%BE%8B%20100%25/%E5%90%8C%E5%90%8D/ABC-123.mp4"
        );
    }

    #[test]
    fn classifies_internal_redirects_and_ua_bound_cdns() {
        assert!(is_internal_alist_redirect(
            "http://127.0.0.1:15678",
            "http://192.168.1.10:5244/p/a.mp4"
        ));
        assert!(!is_internal_alist_redirect(
            "http://127.0.0.1:15678",
            "https://cdnfhnfile.115cdn.net/a.mp4"
        ));
        assert!(is_ua_bound_cdn_url("https://cdnfhnfile.115cdn.net/a.mp4"));
        assert!(!is_ua_bound_cdn_url("https://cn-beijing-data.aliyundrive.net/a.mp4"));
        assert_eq!(
            host_port_key("http://xiaoya.local/d/a.mp4").as_deref(),
            Some("xiaoya.local:80")
        );
    }
}

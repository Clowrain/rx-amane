//! 播放触发视频动态预览 GIF 与静态封面图自动生成：
//! - 仅在播放暂停/结束释放 CDN 连接后触发，不与正片拉流抢占 115 频控额度
//! - 内置本地回环 Range 代理（reqwest / rustls）+ 分片内存缓存（2 MiB 块，单任务最多缓存 32 MiB），
//!   避免多个切片重复向 115 拉取 moov 头部，大幅降低请求密度
//! - 全局并发槽位为 1，限 2 线程，遇 115 pmt / 403 自动长冷却

use crate::{images, net, App};
use anyhow::{ensure, Context, Result};
use moka::future::Cache;
use reqwest::{header, Client, Url};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{oneshot, Mutex, Semaphore},
};
use uuid::Uuid;

const BRIDGE_CHUNK_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CACHED_CHUNKS: usize = 16;

static PREVIEW_SEMAPHORE: Semaphore = Semaphore::const_new(1);
static IN_FLIGHT: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();
static COOLDOWN: OnceLock<Cache<i64, ()>> = OnceLock::new();

fn in_flight() -> &'static Mutex<HashSet<i64>> {
    IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

fn cooldown() -> &'static Cache<i64, ()> {
    COOLDOWN.get_or_init(|| {
        Cache::builder()
            .max_capacity(4096)
            .time_to_live(Duration::from_secs(300))
            .build()
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewMode {
    Standard,
    Eco,
    StillOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewOptions {
    pub mode: PreviewMode,
    pub ffmpeg_threads: u8,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            mode: PreviewMode::Standard,
            ffmpeg_threads: 1,
        }
    }
}

impl PreviewOptions {
    pub fn from_config(cfg: &net::ScrapingNetworkConfig) -> Self {
        let mode = match cfg.preview_mode.trim().to_ascii_lowercase().as_str() {
            "eco" => PreviewMode::Eco,
            "still_only" => PreviewMode::StillOnly,
            _ => PreviewMode::Standard,
        };
        Self {
            mode,
            ffmpeg_threads: cfg.preview_ffmpeg_threads.clamp(1, 4),
        }
    }
}

/// 按视频总时长与预览功耗档位自适应选择连续切片点，避开片头片尾黑场。
pub fn compute_preview_segments_for_mode(duration_sec: f64, mode: PreviewMode) -> Vec<(f64, f64)> {
    if mode == PreviewMode::StillOnly {
        let mid = if duration_sec.is_finite() && duration_sec > 2.0 {
            (duration_sec * 0.5).max(0.0)
        } else {
            0.0
        };
        return vec![(mid, 1.0)];
    }
    if !duration_sec.is_finite() || duration_sec <= 0.5 {
        return vec![(0.0, 2.0)];
    }
    if duration_sec < 8.0 {
        let cap = if mode == PreviewMode::Eco { 4.0 } else { 6.0 };
        return vec![(0.0, duration_sec.clamp(0.5, cap))];
    }
    if duration_sec < 15.0 {
        let start = (duration_sec * 0.10).max(0.0);
        let cap = if mode == PreviewMode::Eco { 4.0 } else { 6.0 };
        let len = (duration_sec - start - 0.5).clamp(1.0, cap);
        return vec![(start, len)];
    }
    let (ratios, seg_len): (&[f64], f64) = if mode == PreviewMode::Eco {
        (&[0.25, 0.65], 1.5)
    } else if duration_sec < 180.0 {
        (&[0.22, 0.60], 2.0)
    } else {
        (&[0.20, 0.50, 0.78], 2.0)
    };
    ratios
        .iter()
        .map(|r| {
            let max_start = (duration_sec - seg_len - 0.2).max(0.0);
            let start = (duration_sec * r).clamp(0.0, max_start);
            let len = (duration_sec - start).min(seg_len).max(0.5);
            (start, len)
        })
        .collect()
}

pub(crate) fn maybe_generate(
    app: App,
    work_id: i64,
    logical_path: String,
    ua: String,
    runtime_ticks: Option<i64>,
    size_bytes: Option<i64>,
    delay_secs: u64,
) {
    tokio::spawn(async move {
        let cfg = net::load_config(&app.db).await.unwrap_or_default();
        if !cfg.auto_preview_gif {
            return;
        }
        let opts = PreviewOptions::from_config(&cfg);
        if cooldown().get(&work_id).await.is_some() {
            return;
        }
        if has_ready_preview(&app, work_id, opts.mode).await.unwrap_or(true) {
            return;
        }
        {
            let mut guard = in_flight().lock().await;
            if !guard.insert(work_id) {
                return;
            }
        }
        struct FlightGuard(i64);
        impl Drop for FlightGuard {
            fn drop(&mut self) {
                let id = self.0;
                if let Ok(mut guard) = in_flight().try_lock() {
                    guard.remove(&id);
                } else {
                    tokio::spawn(async move {
                        in_flight().lock().await.remove(&id);
                    });
                }
            }
        }
        let _flight = FlightGuard(work_id);

        if delay_secs > 0 {
            tokio::time::sleep(Duration::from_secs(delay_secs)).await;
        }

        let Ok(_permit) = PREVIEW_SEMAPHORE.acquire().await else {
            return;
        };
        if has_ready_preview(&app, work_id, opts.mode).await.unwrap_or(true) {
            return;
        }
        cooldown().insert(work_id, ()).await;

        if let Err(err) =
            generate_for_work(&app, work_id, &logical_path, &ua, runtime_ticks, size_bytes, opts)
                .await
        {
            let msg = format!("{err:#}");
            if msg.contains("403") || msg.contains("pmt") {
                app.alist.invalidate(logical_path).await;
            }
            eprintln!("preview generation skipped for work_{work_id}: {msg}");
        }
    });
}

async fn has_ready_preview(app: &App, work_id: i64, mode: PreviewMode) -> Result<bool> {
    let sql = if mode == PreviewMode::StillOnly {
        "SELECT EXISTS(SELECT 1 FROM media_images WHERE work_id=$1 AND kind IN ('preview', 'preview_still') AND status='ready')"
    } else {
        "SELECT EXISTS(SELECT 1 FROM media_images WHERE work_id=$1 AND kind='preview' AND status='ready')"
    };
    let exists: bool = sqlx::query_scalar(sql)
        .bind(work_id)
        .fetch_one(&app.db)
        .await?;
    Ok(exists)
}

async fn generate_for_work(
    app: &App,
    work_id: i64,
    logical_path: &str,
    ua: &str,
    runtime_ticks: Option<i64>,
    size_bytes: Option<i64>,
    opts: PreviewOptions,
) -> Result<()> {
    let url = app.alist.resolve(logical_path, ua).await?;
    let db_runtime_sec: Option<i32> =
        sqlx::query_scalar("SELECT runtime_sec FROM media_works WHERE id=$1")
            .bind(work_id)
            .fetch_optional(&app.db)
            .await?
            .flatten();
    let hinted_sec = runtime_ticks
        .filter(|t| *t > 0)
        .map(|t| t as f64 / 10_000_000.0)
        .or_else(|| db_runtime_sec.filter(|s| *s > 0).map(f64::from));
    let known_size = size_bytes.filter(|s| *s > 0).map(|s| s as u64);

    let bridge = start_range_bridge(&url, ua, known_size).await?;
    let bridge_url = bridge.local_url.clone();
    let bridge_err = bridge.last_error.clone();
    let work_dir = std::env::temp_dir().join(format!(
        "rx_amane_preview_{}_{}",
        work_id,
        Uuid::new_v4().simple()
    ));
    let result = tokio::task::spawn_blocking(move || {
        render_preview_files(&work_dir, &bridge_url, hinted_sec, opts)
    })
    .await?;
    let upstream_err = bridge_err.lock().await.clone();
    drop(bridge);
    let result = match result {
        Ok(r) => r,
        Err(err) => {
            if let Some(up) = upstream_err {
                anyhow::bail!("{err:#}（上游桥接错误: {up}）");
            }
            return Err(err);
        }
    };

    let mut saved_items = Vec::with_capacity(2);
    if let Some(gif_bytes) = &result.gif_bytes {
        let gif_img = images::store_cached_bytes(gif_bytes, "preview", "gif", "image/gif")
            .await
            .context("写入预览 GIF 缓存失败")?;
        saved_items.push(("preview", gif_img));
    }
    let jpg_img =
        images::store_cached_bytes(&result.jpg_bytes, "preview_still", "jpg", "image/jpeg")
            .await
            .context("写入静态预览图缓存失败")?;
    saved_items.push(("preview_still", jpg_img));

    let mut tx = app.db.begin().await?;
    for (kind, img) in saved_items {
        sqlx::query(
            "INSERT INTO media_images(work_id,kind,position,source_site,source_url,cache_key,content_type,status)
             VALUES($1,$2,0,'ffmpeg','',$3,$4,'ready')
             ON CONFLICT(work_id,kind,position) WHERE work_id IS NOT NULL DO UPDATE
             SET source_site='ffmpeg', cache_key=excluded.cache_key, content_type=excluded.content_type,
                 revision=media_images.revision+1, status='ready'",
        )
        .bind(work_id)
        .bind(kind)
        .bind(img.cache_key)
        .bind(img.content_type)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(sec) = result.duration_sec.filter(|d| *d > 1.0) {
        sqlx::query(
            "UPDATE media_works SET runtime_sec=$2, updated_at=now() WHERE id=$1 AND runtime_sec IS NULL",
        )
        .bind(work_id)
        .bind(sec.round() as i32)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

struct BridgeHandle {
    local_url: String,
    last_error: Arc<Mutex<Option<String>>>,
    _shutdown: oneshot::Sender<()>,
}

struct BridgeState {
    client: Client,
    upstream_url: String,
    ua: String,
    total_size: u64,
    last_error: Arc<Mutex<Option<String>>>,
    chunks: Mutex<HashMap<u64, Arc<Vec<u8>>>>,
    fetch_lock: Mutex<()>,
    last_fetch: Mutex<Option<Instant>>,
}

fn parse_total_from_content_range(val: &str) -> Option<u64> {
    let (_, total_part) = val.rsplit_once('/')?;
    total_part.trim().parse::<u64>().ok().filter(|n| *n > 0)
}

async fn start_range_bridge(
    upstream_url: &str,
    ua: &str,
    known_size: Option<u64>,
) -> Result<BridgeHandle> {
    let client = Client::builder()
        .no_proxy()
        .no_gzip()
        .redirect(reqwest::redirect::Policy::limited(5))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(25))
        .build()?;

    let total_size = if let Some(sz) = known_size.filter(|n| *n > 0) {
        sz
    } else {
        let mut req = client.get(upstream_url).header(header::RANGE, "bytes=0-0");
        if !ua.is_empty() {
            req = req.header(header::USER_AGENT, ua);
        }
        let probe = req.send().await.context("探测上游直链失败")?;
        let status = probe.status();
        let host = Url::parse(upstream_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| "upstream".to_owned());
        if !status.is_success() && status != reqwest::StatusCode::PARTIAL_CONTENT {
            let body = probe.text().await.unwrap_or_default();
            anyhow::bail!(
                "上游 {host} 探测失败 (HTTP {}): {}",
                status.as_u16(),
                body.chars().take(180).collect::<String>()
            );
        }
        probe
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_total_from_content_range)
            .or_else(|| {
                probe
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|n| *n > 0)
            })
            .context("上游未返回文件总长度")?
    };

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let local_url = format!("http://127.0.0.1:{port}/video.mp4");
    let (tx, mut rx) = oneshot::channel();
    let last_error = Arc::new(Mutex::new(None));
    let state = Arc::new(BridgeState {
        client,
        upstream_url: upstream_url.to_owned(),
        ua: ua.to_owned(),
        total_size,
        last_error: last_error.clone(),
        chunks: Mutex::new(HashMap::new()),
        fetch_lock: Mutex::new(()),
        last_fetch: Mutex::new(None),
    });

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let st = state.clone();
                    tokio::spawn(async move {
                        if let Err(err) = handle_bridge_conn(stream, st.clone()).await {
                            *st.last_error.lock().await = Some(err.to_string());
                        }
                    });
                }
            }
        }
    });

    Ok(BridgeHandle {
        local_url,
        last_error,
        _shutdown: tx,
    })
}

async fn get_cached_chunk(state: &BridgeState, chunk_idx: u64) -> Result<Arc<Vec<u8>>> {
    if let Some(hit) = state.chunks.lock().await.get(&chunk_idx).cloned() {
        return Ok(hit);
    }
    let _guard = state.fetch_lock.lock().await;
    if let Some(hit) = state.chunks.lock().await.get(&chunk_idx).cloned() {
        return Ok(hit);
    }

    // 控制对上游 CDN 的请求密度，降低 115 pmt 限频触发概率。
    {
        let mut last = state.last_fetch.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            let gap = Duration::from_millis(400);
            if elapsed < gap {
                tokio::time::sleep(gap - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }

    let c_start = chunk_idx * BRIDGE_CHUNK_BYTES;
    let c_end = ((chunk_idx + 1) * BRIDGE_CHUNK_BYTES - 1).min(state.total_size - 1);
    let mut req = state
        .client
        .get(&state.upstream_url)
        .header(header::RANGE, format!("bytes={c_start}-{c_end}"));
    if !state.ua.is_empty() {
        req = req.header(header::USER_AGENT, &state.ua);
    }
    let resp = req.send().await?;
    let st = resp.status();
    if !st.is_success() && st != reqwest::StatusCode::PARTIAL_CONTENT {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!(
            "上游分片 bytes={c_start}-{c_end} 返回 HTTP {}: {}",
            st.as_u16(),
            body.chars().take(160).collect::<String>()
        );
    }
    let data = Arc::new(resp.bytes().await?.to_vec());
    {
        let mut map = state.chunks.lock().await;
        if map.len() < MAX_CACHED_CHUNKS {
            map.insert(chunk_idx, data.clone());
        }
    }
    Ok(data)
}

async fn handle_bridge_conn(mut stream: TcpStream, state: Arc<BridgeState>) -> Result<()> {
    let (reader, mut writer) = stream.split();
    let mut buf = BufReader::new(reader);
    let mut request_line = String::new();
    if buf.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    let is_head = request_line.starts_with("HEAD ");
    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = buf.read_line(&mut line).await?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_owned());
            }
        }
    }

    let total = state.total_size;
    let parsed_range = range_header
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|spec| {
            let (s_str, e_str) = spec.split_once('-')?;
            if s_str.trim().is_empty() {
                let suffix = e_str.trim().parse::<u64>().ok()?;
                let start = total.saturating_sub(suffix);
                Some((start, total - 1))
            } else {
                let start = s_str.trim().parse::<u64>().ok()?;
                let end = e_str
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .unwrap_or(total - 1)
                    .min(total - 1);
                Some((start, end))
            }
        });

    let (status_line, start, end, include_cr) = if let Some((s, e)) = parsed_range {
        if s >= total || s > e {
            let hdr = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nConnection: close\r\n\r\n"
            );
            let _ = writer.write_all(hdr.as_bytes()).await;
            return Ok(());
        }
        ("HTTP/1.1 206 Partial Content", s, e, true)
    } else {
        ("HTTP/1.1 200 OK", 0, total - 1, false)
    };

    let len = end - start + 1;
    let mut head = format!(
        "{status_line}\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\n"
    );
    if include_cr {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    writer.write_all(head.as_bytes()).await?;
    if is_head {
        return Ok(());
    }

    let mut pos = start;
    while pos <= end {
        let chunk_idx = pos / BRIDGE_CHUNK_BYTES;
        let chunk_base = chunk_idx * BRIDGE_CHUNK_BYTES;
        let data = get_cached_chunk(&state, chunk_idx).await?;
        let offset_in_chunk = (pos - chunk_base) as usize;
        if offset_in_chunk >= data.len() {
            break;
        }
        let max_take = (end - pos + 1) as usize;
        let avail = &data[offset_in_chunk..(offset_in_chunk + max_take).min(data.len())];
        if avail.is_empty() {
            break;
        }
        if writer.write_all(avail).await.is_err() {
            return Ok(());
        }
        pos += avail.len() as u64;
    }
    Ok(())
}

struct RenderedPreview {
    gif_bytes: Option<Vec<u8>>,
    jpg_bytes: Vec<u8>,
    duration_sec: Option<f64>,
}

fn run_command_with_timeout(mut cmd: Command, timeout: Duration) -> Result<std::process::Output> {
    use std::io::Read;
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().context("无法启动 ffmpeg/ffprobe（请确认已安装）")?;
    let stdout_handle = child.stdout.take();
    let stderr_handle = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_handle {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_handle {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("命令执行超时（>{}s）", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn probe_duration(url: &str) -> Option<f64> {
    let mut cmd = Command::new("ffprobe");
    cmd.args(["-v", "error", "-icy", "0"]);
    cmd.args([
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
        url,
    ]);
    let out = run_command_with_timeout(cmd, Duration::from_secs(15)).ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|d| d.is_finite() && *d > 0.0)
}

fn extract_remote_clip(
    url: &str,
    start: f64,
    len: f64,
    clip_path: &Path,
    fps: u8,
    width: u16,
    threads: u8,
) -> std::result::Result<(), String> {
    let mut cmd = Command::new("ffmpeg");
    let thread_str = threads.to_string();
    let vf = format!("fps={fps},scale={width}:-2:flags=bilinear,setsar=1");
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-threads",
        &thread_str,
        "-icy",
        "0",
        "-ss",
        &format!("{start:.2}"),
        "-t",
        &format!("{len:.2}"),
        "-i",
        url,
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &vf,
        "-c:v",
        "ffv1",
        clip_path.to_str().unwrap_or_default(),
    ]);
    match run_command_with_timeout(cmd, Duration::from_secs(30)) {
        Ok(out) if out.status.success() && clip_path.metadata().is_ok_and(|m| m.len() > 0) => {
            Ok(())
        }
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

fn render_still_only(
    work_dir: &Path,
    url: &str,
    mid_sec: f64,
    threads: u8,
    duration_sec: Option<f64>,
) -> Result<RenderedPreview> {
    let jpg_path = work_dir.join("still.jpg");
    let thread_str = threads.to_string();
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-threads",
        &thread_str,
        "-icy",
        "0",
        "-ss",
        &format!("{mid_sec:.2}"),
        "-i",
        url,
        "-an",
        "-sn",
        "-dn",
        "-vf",
        "scale=480:-2:flags=bilinear,setsar=1",
        "-frames:v",
        "1",
        "-q:v",
        "3",
        jpg_path.to_str().context("无效临时路径")?,
    ]);
    let out = run_command_with_timeout(cmd, Duration::from_secs(30))?;
    ensure!(
        out.status.success(),
        "ffmpeg 截取静态封面失败: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let jpg_bytes = std::fs::read(&jpg_path)?;
    ensure!(!jpg_bytes.is_empty(), "静态封面产物为空");
    Ok(RenderedPreview {
        gif_bytes: None,
        jpg_bytes,
        duration_sec,
    })
}

fn render_preview_files(
    work_dir: &Path,
    url: &str,
    hinted_sec: Option<f64>,
    opts: PreviewOptions,
) -> Result<RenderedPreview> {
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    std::fs::create_dir_all(work_dir)?;
    let _cleanup = TempDirGuard(work_dir.to_path_buf());

    let duration_sec = hinted_sec
        .filter(|d| *d > 1.0)
        .or_else(|| probe_duration(url));
    let eff_duration = duration_sec.unwrap_or(60.0);
    let segments = compute_preview_segments_for_mode(eff_duration, opts.mode);
    if opts.mode == PreviewMode::StillOnly {
        let mid_sec = segments.first().map(|(s, _)| *s).unwrap_or(0.0);
        return render_still_only(work_dir, url, mid_sec, opts.ffmpeg_threads, duration_sec);
    }

    let (fps, width, max_colors): (u8, u16, u16) = match opts.mode {
        PreviewMode::Eco => (6, 280, 64),
        PreviewMode::Standard | PreviewMode::StillOnly => (10, 360, 128),
    };

    let mut clips: Vec<PathBuf> = Vec::new();
    let mut last_err = String::new();
    for (idx, (start, len)) in segments.iter().enumerate() {
        let clip_path = work_dir.join(format!("clip_{idx}.mkv"));
        match extract_remote_clip(
            url,
            *start,
            *len,
            &clip_path,
            fps,
            width,
            opts.ffmpeg_threads,
        ) {
            Ok(()) => clips.push(clip_path),
            Err(err) => {
                let _ = std::fs::remove_file(&clip_path);
                last_err = err;
            }
        }
    }
    ensure!(
        !clips.is_empty(),
        "ffmpeg 抽帧失败: {}",
        if last_err.is_empty() {
            "未获取到任何视频切片"
        } else {
            &last_err
        }
    );

    let gif_path = work_dir.join("preview.gif");
    let jpg_path = work_dir.join("still.jpg");
    let n = clips.len();
    let mid_idx = n / 2;

    let mut cmd = Command::new("ffmpeg");
    let thread_str = opts.ffmpeg_threads.to_string();
    cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-threads", &thread_str]);
    for clip in &clips {
        cmd.args(["-i", clip.to_str().context("无效切片路径")?]);
    }

    let mut filter = String::new();
    for i in 0..n {
        if i == mid_idx {
            filter.push_str(&format!(
                "[{i}:v]split[v{i}][m_jpg_{i}];[m_jpg_{i}]thumbnail=n=10[jpgout];"
            ));
        } else {
            filter.push_str(&format!("[{i}:v]null[v{i}];"));
        }
    }
    for i in 0..n {
        filter.push_str(&format!("[v{i}]"));
    }
    filter.push_str(&format!(
        "concat=n={n}:v=1:a=0,split[ga][gb];[ga]palettegen=stats_mode=diff:max_colors={max_colors}[pal];[gb][pal]paletteuse=dither=bayer:bayer_scale=5[gifout]"
    ));

    cmd.args([
        "-filter_complex",
        &filter,
        "-map",
        "[gifout]",
        "-loop",
        "0",
        gif_path.to_str().context("无效临时路径")?,
        "-map",
        "[jpgout]",
        "-frames:v",
        "1",
        "-q:v",
        "3",
        jpg_path.to_str().context("无效临时路径")?,
    ]);

    let out = run_command_with_timeout(cmd, Duration::from_secs(45))?;
    ensure!(
        out.status.success(),
        "ffmpeg 合成预览失败: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let gif_bytes = std::fs::read(&gif_path)?;
    let jpg_bytes = std::fs::read(&jpg_path)?;
    ensure!(!gif_bytes.is_empty() && !jpg_bytes.is_empty(), "预览产物为空");
    Ok(RenderedPreview {
        gif_bytes: Some(gif_bytes),
        jpg_bytes,
        duration_sec,
    })
}

fn _assert_sync<T: Send + Sync>() {}
const _: fn() = _assert_sync::<Arc<()>>;

#[cfg(test)]
mod tests {
    use super::{
        compute_preview_segments_for_mode, render_preview_files, start_range_bridge, PreviewMode,
        PreviewOptions,
    };
    use std::{
        io::{Read, Write},
        net::TcpListener,
        process::Command,
    };

    #[test]
    fn computes_adaptive_preview_segments() {
        let short = compute_preview_segments_for_mode(6.0, PreviewMode::Standard);
        assert_eq!(short.len(), 1);
        assert_eq!(short[0], (0.0, 6.0));

        let medium = compute_preview_segments_for_mode(100.0, PreviewMode::Standard);
        assert_eq!(medium.len(), 2);
        assert!(medium.iter().all(|(s, l)| *s >= 0.0 && (*l - 2.0).abs() < 0.01));

        let long = compute_preview_segments_for_mode(3600.0, PreviewMode::Standard);
        assert_eq!(long.len(), 3);
        assert!((long[0].0 - 720.0).abs() < 1.0);
        assert!((long[1].0 - 1800.0).abs() < 1.0);
        assert!((long[2].0 - 2808.0).abs() < 1.0);

        let eco = compute_preview_segments_for_mode(3600.0, PreviewMode::Eco);
        assert_eq!(eco.len(), 2);
        assert!(eco.iter().all(|(_, l)| (*l - 1.5).abs() < 0.01));

        let still = compute_preview_segments_for_mode(3600.0, PreviewMode::StillOnly);
        assert_eq!(still.len(), 1);
        assert!((still[0].0 - 1800.0).abs() < 1.0);
    }

    #[tokio::test]
    async fn renders_gif_and_static_jpg_via_range_bridge_preserving_user_agent() {
        let Ok(check) = Command::new("ffmpeg").arg("-version").output() else {
            return;
        };
        if !check.status.success() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!(
            "rx_amane_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let mp4_path = tmp.join("sample.mp4");
        let gen = Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=16:size=320x240:rate=12",
                "-pix_fmt",
                "yuv420p",
                mp4_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(gen.status.success(), "sample mp4 generation failed");
        let mp4_bytes = std::fs::read(&mp4_path).unwrap();
        let mp4_len = mp4_bytes.len() as u64;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected_ua = "RxAmanePreviewTest/1.0";
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let data = mp4_bytes.clone();
                std::thread::spawn(move || {
                    let mut sock = stream;
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if !req
                        .to_ascii_lowercase()
                        .contains(&format!("user-agent: {}", expected_ua.to_ascii_lowercase()))
                    {
                        let _ = sock.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
                        return;
                    }
                    let total = data.len();
                    let range = req.lines().find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("range") {
                            Some(v.trim().to_ascii_lowercase())
                        } else {
                            None
                        }
                    });
                    if let Some(spec) =
                        range.and_then(|r| r.strip_prefix("bytes=").map(str::to_owned))
                    {
                        let (s_str, e_str) = spec.split_once('-').unwrap_or(("0", ""));
                        let start = s_str.parse::<usize>().unwrap_or(0).min(total.saturating_sub(1));
                        let end = e_str
                            .parse::<usize>()
                            .ok()
                            .map(|e| e.min(total - 1))
                            .unwrap_or(total - 1);
                        let slice = &data[start..=end];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = sock.write_all(head.as_bytes());
                        let _ = sock.write_all(slice);
                    } else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(head.as_bytes());
                        let _ = sock.write_all(&data);
                    }
                });
            }
        });

        let upstream_url = format!("http://127.0.0.1:{port}/sample.mp4");
        let bridge = start_range_bridge(&upstream_url, expected_ua, Some(mp4_len))
            .await
            .unwrap();
        let bridge_url = bridge.local_url.clone();
        let work_dir = tmp.join("out");
        let rendered = tokio::task::spawn_blocking(move || {
            render_preview_files(&work_dir, &bridge_url, None, PreviewOptions::default())
        })
        .await
        .unwrap()
        .unwrap();
        let gif = rendered.gif_bytes.expect("standard mode should emit GIF");
        assert!(gif.starts_with(b"GIF8"));
        assert!(rendered.jpg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(rendered.duration_sec.unwrap_or(0.0) >= 15.0);

        let still_dir = tmp.join("out_still");
        let bridge_url_still = bridge.local_url.clone();
        let still_rendered = tokio::task::spawn_blocking(move || {
            render_preview_files(
                &still_dir,
                &bridge_url_still,
                None,
                PreviewOptions {
                    mode: PreviewMode::StillOnly,
                    ffmpeg_threads: 1,
                },
            )
        })
        .await
        .unwrap()
        .unwrap();
        drop(bridge);
        assert!(still_rendered.gif_bytes.is_none());
        assert!(still_rendered.jpg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        drop(server);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

//! 播放触发视频动态预览 GIF 与静态封面图自动生成：
//! - 仅在真实 GET 拉流时延迟错峰异步触发，不阻塞 302 起播
//! - 全局并发槽位为 1，并限制 ffmpeg 线程，保护 NAS CPU/内存
//! - 严格复用同一客户端 User-Agent 访问 115 / AList 直链

use crate::{images, net, App};
use anyhow::{ensure, Context, Result};
use moka::future::Cache;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Semaphore};
use uuid::Uuid;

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
            .time_to_live(Duration::from_secs(600))
            .build()
    })
}

/// 按视频总时长自适应选择连续切片点（每段 2 秒左右以保证连贯播放感，避开片头片尾黑场）。
pub fn compute_preview_segments(duration_sec: f64) -> Vec<(f64, f64)> {
    if !duration_sec.is_finite() || duration_sec <= 0.5 {
        return vec![(0.0, 2.0)];
    }
    if duration_sec < 8.0 {
        return vec![(0.0, duration_sec.clamp(0.5, 6.0))];
    }
    if duration_sec < 15.0 {
        let start = (duration_sec * 0.10).max(0.0);
        let len = (duration_sec - start - 0.5).clamp(1.0, 6.0);
        return vec![(start, len)];
    }
    let ratios: &[f64] = if duration_sec < 180.0 {
        &[0.22, 0.60]
    } else {
        &[0.20, 0.50, 0.78]
    };
    let seg_len = 2.0;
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
) {
    tokio::spawn(async move {
        let cfg = net::load_config(&app.db).await.unwrap_or_default();
        if !cfg.auto_preview_gif {
            return;
        }
        if cooldown().get(&work_id).await.is_some() {
            return;
        }
        if has_ready_preview(&app, work_id).await.unwrap_or(true) {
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

        // 错开开播瞬间的首包缓冲，避免在低带宽 NAS 上抢占正片起播流量。
        tokio::time::sleep(Duration::from_secs(5)).await;

        let Ok(_permit) = PREVIEW_SEMAPHORE.acquire().await else {
            return;
        };
        if has_ready_preview(&app, work_id).await.unwrap_or(true) {
            return;
        }
        cooldown().insert(work_id, ()).await;

        if let Err(err) = generate_for_work(&app, work_id, &logical_path, &ua, runtime_ticks).await {
            eprintln!("preview generation skipped for work_{work_id}: {err:#}");
        }
    });
}

async fn has_ready_preview(app: &App, work_id: i64) -> Result<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM media_images WHERE work_id=$1 AND kind='preview' AND status='ready')",
    )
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
) -> Result<()> {
    let url = app.alist.resolve(logical_path, ua).await?;
    let hinted_sec = runtime_ticks
        .filter(|t| *t > 0)
        .map(|t| t as f64 / 10_000_000.0);

    let url_clone = url.clone();
    let ua_clone = ua.to_owned();
    let work_dir = std::env::temp_dir().join(format!("rx_amane_preview_{}_{}", work_id, Uuid::new_v4().simple()));
    let result = tokio::task::spawn_blocking(move || {
        render_preview_files(&work_dir, &url_clone, &ua_clone, hinted_sec)
    })
    .await??;

    let gif_img = images::store_cached_bytes(&result.gif_bytes, "preview", "gif", "image/gif")
        .await
        .context("写入预览 GIF 缓存失败")?;
    let jpg_img =
        images::store_cached_bytes(&result.jpg_bytes, "preview_still", "jpg", "image/jpeg")
            .await
            .context("写入静态预览图缓存失败")?;

    let mut tx = app.db.begin().await?;
    for (kind, img) in [("preview", gif_img), ("preview_still", jpg_img)] {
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

struct RenderedPreview {
    gif_bytes: Vec<u8>,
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

fn probe_duration(url: &str, ua: &str) -> Option<f64> {
    let mut cmd = Command::new("ffprobe");
    cmd.args(["-v", "error", "-user_agent", ua]);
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

fn render_preview_files(
    work_dir: &Path,
    url: &str,
    ua: &str,
    hinted_sec: Option<f64>,
) -> Result<RenderedPreview> {
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    std::fs::create_dir_all(work_dir)?;
    let _cleanup = TempDirGuard(work_dir.to_path_buf());

    let duration_sec = probe_duration(url, ua).or(hinted_sec);
    let segments = compute_preview_segments(duration_sec.unwrap_or(60.0));
    let gif_path = work_dir.join("preview.gif");
    let jpg_path = work_dir.join("still.jpg");

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-threads", "2"]);
    for (start, len) in &segments {
        cmd.args([
            "-user_agent",
            ua,
            "-ss",
            &format!("{start:.2}"),
            "-t",
            &format!("{len:.2}"),
            "-i",
            url,
        ]);
    }

    let n = segments.len();
    let mid_idx = n / 2;
    let mut filter = String::new();
    for i in 0..n {
        if i == mid_idx {
            filter.push_str(&format!(
                "[{i}:v]split[m_gif_{i}][m_jpg_{i}];[m_gif_{i}]fps=10,scale=360:-2:flags=lanczos,setsar=1[v{i}];[m_jpg_{i}]scale=480:-2:flags=lanczos,setsar=1,thumbnail=n=10[jpgout];"
            ));
        } else {
            filter.push_str(&format!(
                "[{i}:v]fps=10,scale=360:-2:flags=lanczos,setsar=1[v{i}];"
            ));
        }
    }
    for i in 0..n {
        filter.push_str(&format!("[v{i}]"));
    }
    filter.push_str(&format!(
        "concat=n={n}:v=1:a=0,split[ga][gb];[ga]palettegen=stats_mode=diff:max_colors=128[pal];[gb][pal]paletteuse=dither=bayer:bayer_scale=5[gifout]"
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

    let out = run_command_with_timeout(cmd, Duration::from_secs(60))?;
    ensure!(
        out.status.success(),
        "ffmpeg 执行失败: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let gif_bytes = std::fs::read(&gif_path)?;
    let jpg_bytes = std::fs::read(&jpg_path)?;
    ensure!(!gif_bytes.is_empty() && !jpg_bytes.is_empty(), "预览产物为空");
    Ok(RenderedPreview {
        gif_bytes,
        jpg_bytes,
        duration_sec,
    })
}

/// 仅供 `ffmpeg` 线程检查编译可见性，确保 Arc 持有者不产生警告。
fn _assert_sync<T: Send + Sync>() {}
const _: fn() = _assert_sync::<Arc<()>>;

#[cfg(test)]
mod tests {
    use super::{compute_preview_segments, render_preview_files};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        process::Command,
    };

    #[test]
    fn computes_adaptive_preview_segments() {
        let short = compute_preview_segments(6.0);
        assert_eq!(short.len(), 1);
        assert_eq!(short[0], (0.0, 6.0));

        let medium = compute_preview_segments(100.0);
        assert_eq!(medium.len(), 2);
        assert!(medium.iter().all(|(s, l)| *s >= 0.0 && (*l - 2.0).abs() < 0.01));

        let long = compute_preview_segments(3600.0);
        assert_eq!(long.len(), 3);
        assert!((long[0].0 - 720.0).abs() < 1.0);
        assert!((long[1].0 - 1800.0).abs() < 1.0);
        assert!((long[2].0 - 2808.0).abs() < 1.0);
    }

    #[test]
    fn renders_gif_and_static_jpg_preserving_user_agent() {
        let Ok(check) = Command::new("ffmpeg").arg("-version").output() else {
            return;
        };
        if !check.status.success() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("rx_amane_test_{}", uuid::Uuid::new_v4().simple()));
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
                    if !req.to_ascii_lowercase().contains(&format!("user-agent: {}", expected_ua.to_ascii_lowercase())) {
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
                    if let Some(spec) = range.and_then(|r| r.strip_prefix("bytes=").map(str::to_owned)) {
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

        let work_dir = tmp.join("out");
        let url = format!("http://127.0.0.1:{port}/sample.mp4");
        let rendered = render_preview_files(&work_dir, &url, expected_ua, None).unwrap();
        assert!(rendered.gif_bytes.starts_with(b"GIF8"));
        assert!(rendered.jpg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(rendered.duration_sec.unwrap_or(0.0) >= 15.0);
        drop(server);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

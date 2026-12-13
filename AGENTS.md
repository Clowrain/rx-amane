# AGENTS.md

面向在 `rx-amane` 仓库中工作的编码 Agent 与自动化工具的项目指南。

## Project Overview

`rx-amane` 是一个纯 Rust（2021 edition）实现的私人 115 媒体库与 Emby 兼容服务端，内嵌由 Vue 3 构建的单文件管理前端。服务直连小雅魔改 AList 与 PostgreSQL 16，不依赖 Python、外部 Amane 进程或网盘 STRM/NFO 文件。

核心技术栈：
- **后端**：`axum` 0.7、`tokio`、`sqlx` 0.8（PostgreSQL + 自动迁移）、`moka` 0.12、`reqwest` 0.12（`rustls-tls` + `socks`）、`ring` 0.17（PBKDF2 600k 轮）、`scraper`、`xxhash-rust`、`regex`、`chrono`、`uuid`
- **前端**：Vue 3 + Tailwind CSS + Lucide icons，使用 Vite + `vite-plugin-singlefile` 构建为单个 `web_ui/index.html`，由 `src/lib.rs` 通过 `include_str!("../web_ui/index.html")` 编译进服务端二进制
- **外部运行时可选依赖**：`ffmpeg`（视频暂停/停止播放后在后台生成预览 GIF 与静态 JPG）

## Repository Map

- `src/lib.rs`：配置加载（`.env` / `config.toml`）、数据库连接与 `sqlx::migrate!`、Moka 缓存与登录限流计数、Axum 路由注册及顶层测试
- `src/auth.rs`：所有者初始化、Emby/Admin 登录与设备令牌轮换、Token 缓存与 5 分钟活跃时间防抖、会话与播放状态跟踪、清理后台任务、`/api/admin/auth/me` 与设备吊销
- `src/alist.rs`：小雅 AList 登录、2FA TOTP、`fs/list` 分页遍历、文件直链解析与 115 跳转分类
- `src/scanner.rs`：根目录增量扫描、批次校验与对账、触发识别与刮削入队
- `src/recognizer.rs`：文件名番号提取、分片（part）与画质/字幕标记识别
- `src/scraper.rs`：后台刮削队列（`FOR UPDATE SKIP LOCKED` 租约领取）、三段抓取与结果持久化
- `src/sites/`：各站点爬虫与解析（`dmm.rs`、`javdb.rs`、`javbus.rs`、`jav321.rs`、`airav.rs`、`official.rs`、`parsing.rs`）
- `src/aggregate.rs`：多站字段融合、字段锁（`field_locks`）与字段优先级合并
- `src/images.rs`：海报/背景图/预览图缓存与客户端格式协商（GIF vs 静态图片），拒绝占位图重定向
- `src/preview.rs`：播放停止/暂停后的 `ffmpeg` 抽帧、本地回环 `Range` 代理与分片缓存、115 403/pmt 长冷却保护
- `src/subtitles.rs`：外挂字幕解析、SRT/ASS/SSA 转 WebVTT、在线字幕搜索与绑定
- `src/library.rs` / `src/playback.rs` / `src/admin.rs` / `src/net.rs`：Emby 媒体目录接口、302 播放与进度上报、管理控制台 API（含收藏与自定义标签）、分站点代理与 Cookie 域隔离
- `migrations/`：`0001_private_library.sql` 至 `0007_multi_user.sql`
- `frontend/src/`：Vue 管理界面源码（`App.vue`、`api/admin.js`、`components/`）
- `deploy/`：`postgres.yml`（本地 `127.0.0.1:15432` PostgreSQL 16）与 `bootstrap.sql`
- `specs/private-library/`：`TECH.md`、`DATABASE.md`、`PLAN.md`、`P0.md` 设计文档

## Setup & Local Run Commands

1. 准备配置（运行时优先读取 `.env` 与进程环境变量；仅当未设置 `RX_AMANE_ALIST_BASE_URL` 且存在 `config.toml` 时读取 TOML）：
   ```sh
   cp .env.example .env
   chmod 600 .env
   ```
2. 快速启动（若 `RX_AMANE_DB_PORT=15432` 未监听会自动拉起 `deploy/postgres.yml`，随后编译 release 并运行）：
   ```sh
   ./start.sh
   ```
3. 开发模式启动（`cargo run --locked`）：
   ```sh
   ./start.sh --dev
   ```

## Build & Verification Commands

每次修改后端或前端后，按以下顺序验证：

1. **前端构建**（只要改动了 `frontend/` 就必须在 `cargo build` / `cargo test` 之前执行，否则 `web_ui/index.html` 不会更新）：
   ```sh
   cd frontend && npm ci && npm run build && cd ..
   ```
2. **Rust 单元测试**（测试位于 `src/` 各模块的 `#[cfg(test)]` 块，默认不依赖外部数据库或在线小雅服务）：
   ```sh
   cargo test --locked
   ```
3. **Release 构建**（macOS 工具链下需要 `CARGO_PROFILE_RELEASE_DEBUG=true`，否则 `sqlx-macros` dylib 可能触发 `ld` LINKEDIT 对齐报错；`start.sh` 已默认设置该变量）：
   ```sh
   CARGO_PROFILE_RELEASE_DEBUG=true cargo build --release --locked
   ```
4. **CI 对齐检查**：`.github/workflows/docker.yml` 先执行 `frontend` 构建与 `cargo test --locked`，再使用 `Dockerfile` 构建 `linux/amd64,linux/arm64` 镜像。

## Architecture & Invariants (Do Not Break)

1. **禁止修改上游参考项目**：同级目录可能存在 `../rx-emby` 与 `../amane`，仅作只读参考；所有修改必须在 `rx-amane` 内完成。
2. **隐私与实例隔离**：
   - `GET /Users/Public` 与 `/emby/Users/Public` 必须始终返回 `[]`，禁止向未登录请求暴露用户名列表。
   - `auth::initialize` 校验数据库 `users` 表中的 `username` 与 `source_revision`（由 `alist_base_url`、`alist_username`、`path_prefix` 哈希组成），不匹配时必须拒绝启动，防止误复用旧库或家庭库数据。
   - 认证中间件 `auth::authorize` 会校验请求查询串与 JSON body 中的 `UserId` 冲突及归属，不可绕过。
3. **小雅 / 115 频控边界**：
   - 播放链路保持 AList 302 直链，不在服务器代理整片流量。
   - `preview.rs` 仅允许在暂停/停止播放释放连接后异步抽帧，保持并发度为 1 且通过本地回环 `Range` 代理透传原始 `User-Agent`，遇 403/pmt 必须尊重冷却窗口。
4. **未识别文件直通海报墙**：
   - 未提取出番号的扫描文件直接创建占位作品进入 `media_works` 并呈现在海报墙中（不引入死胡同式待确认中间表隔离）。
5. **刮削字段锁与聚合**：
   - 站点刮削结果写入与展示必须通过 `aggregate.rs` 尊重 `field_locks` 与来源优先级，不能在重试或全量重刮时覆盖用户手动锁定的字段。
6. **数据库迁移规范**：
   - `migrations/` 下的 SQL 文件在应用启动时通过 `sqlx::migrate!()` 自动按序号执行。新增或调整表结构时追加新序号迁移文件，不要直接篡改已提交的历史迁移脚本。

## Security & Secrets Rules

- **绝对禁止**读取、打印或在日志/测试/提交中包含 `.env` 内容或任何真实密码、Token、AList 2FA 密钥、站点 Cookie。
- 环境变量凭据键包括 `RX_AMANE_OWNER_PASSWORD`、`RX_AMANE_DB_PASSWORD`、`POSTGRES_PASSWORD`、`RX_AMANE_ALIST_PASSWORD`、`RX_AMANE_ALIST_OTP_SECRET`、`RX_AMANE_SITE_COOKIE_*`。
- 注意保持 `.gitignore` 忽略 `.env`、`/config.toml`、`/data/`、`/cache/`、`/pg_data/`、`/target/` 与 `/frontend/node_modules/`。

## Code Style & Documentation Conventions

- 代码注释与 UI 文案使用简体中文；修改代码时保留与改动无关的既有注释与 docstring。
- 新增或修改公开接口与关键逻辑时，遵循 `cargo test --locked` 零告警、零失败的标准。
- 若使用本地依赖或 Docker 调试，不要硬编码个人 NAS IP、真实目录路径或账号名进源码、测试或示例配置中。

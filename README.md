# rx-amane

面向个人 115 收藏的纯 Rust 私人媒体库与 Emby 兼容服务端，直连小雅魔改 AList 与 PostgreSQL，提供 Web 海报墙、自动刮削与 302 直链播放。

项目当前为自部署源码版本，持续开发中（`Cargo.toml` 设置 `publish = false`，仓库暂未附带 `LICENSE` 文件）。现已覆盖目录扫描、番号识别、多站聚合刮削、字幕搜索与转换、播放后预览图生成、收藏与自定义标签，以及 Emby/Web 会话管理。

## 为什么做这个设计

常规 Emby 搭配 STRM 需要在网盘或本地生成并维护大量目录文件，刮削和播放记录也容易和家庭媒体库混用同一套服务标识。`rx-amane` 把私人库独立收口为一个单二进制服务：

- 服务端采用 Axum、SQLx 和 Tokio 编写，Vue 3 管理界面构建为单个 [web_ui/index.html](web_ui/index.html) 编译进二进制，运行时不需要 Python、外部 Amane 进程或 Node.js。
- 媒体索引、刮削结果、播放进度和本地图片缓存全部保存在 PostgreSQL 与 `data/images/`，不向小雅或 115 写入 STRM 或 NFO 文件。
- 服务持有独立的 `server_id`、数据库角色 `rx_amane` 与设备会话表；`/Users/Public` 固定返回空数组 `[]`，不向未认证客户端暴露用户名。
- 正片播放走 AList 302 直链，视频暂停或停止释放连接后才异步触发抽帧预览（全局并发为 1），经本地回环 `Range` 代理透传播放器 `User-Agent`，降低触发 115 频控的概率。

## 快速启动

### 运行环境要求

- **必填服务**：运行中的小雅魔改 AList（建议为 `rx-amane` 单独创建只读账号，且该账号 `base_path` 保持 `/`），以及 PostgreSQL 16（本地可用 Docker 自动拉起）。
- **本地源码编译**：Rust 工具链（`cargo`、`rustc`）、`nc`（`start.sh` 用于探测数据库端口）。
- **可选组件**：
  - `ffmpeg`（需在 `PATH` 中）：用于在视频暂停或结束播放后生成动态 GIF / 静态 JPG 预览；缺少时跳过预览生成，不影响主流程。
  - Node.js 22：仅在修改 `frontend/` 源码时需要执行重新打包。

### 使用脚本本地启动

复制配置模板并填写关键配置，建议给 `.env` 设置仅所有者可读权限：

```sh
cp .env.example .env
chmod 600 .env
```

在 `.env` 中填入：

1. `RX_AMANE_OWNER` 与 `RX_AMANE_OWNER_PASSWORD`（首次启动会初始化写入数据库）。
2. `POSTGRES_PASSWORD` 与 `RX_AMANE_DB_PASSWORD`（使用内置 Postgres Compose 时两者保持一致）。
3. `RX_AMANE_ALIST_BASE_URL`、`RX_AMANE_ALIST_USERNAME`、`RX_AMANE_ALIST_PASSWORD`、`RX_AMANE_ROOTS`（不带挂载前缀的小雅目录，多个用英文逗号或 JSON 数组分隔）。

启动服务：

```sh
./start.sh
```

`start.sh` 会自动加载 `.env`。当 `RX_AMANE_DB_PORT=15432` 且本机该端口未监听时，脚本会自动调用 `docker compose -p rx-amane -f deploy/postgres.yml up -d` 拉起 PostgreSQL 容器，随后编译 release 二进制（macOS 上自动携带 `CARGO_PROFILE_RELEASE_DEBUG=true`）并启动监听（默认配置示例为 `0.0.0.0:18096`）。

使用 debug 模式开发调试时可执行：

```sh
./start.sh --dev
```

## Docker 与 CI 部署

项目根目录提供多阶段构建的 [Dockerfile](Dockerfile)，基础镜像已内置 `ca-certificates`、`ffmpeg` 与 `tzdata`，默认监听 `0.0.0.0:18096`，数据目录为 `/data`。

构建并运行容器示例：

```sh
docker build -t rx-amane:local .
docker run -d \
  --name rx-amane \
  --env-file .env \
  -p 18096:18096 \
  -v $(pwd)/data:/data \
  rx-amane:local
```

> [!WARNING]
> 若数据库也跑在同一宿主机或另一个 Docker Compose 网络中，请确保容器内的 `RX_AMANE_DB_HOST` 可到达 PostgreSQL，并将数据库按 [deploy/bootstrap.sql](deploy/bootstrap.sql) 完成初始化。

仓库在 [.github/workflows/docker.yml](.github/workflows/docker.yml) 配置了 GitHub Actions：推送到 `main` / `master` 或打 `v*` 标签时，会先执行前端构建与 `cargo test --locked`，通过后自动构建并推送 `linux/amd64` 与 `linux/arm64` 多架构镜像到 `ghcr.io/<owner>/rx-amane`。

## 环境变量与配置说明

运行时优先从 `.env` 或进程环境变量读取配置（仅在未设置 `RX_AMANE_ALIST_BASE_URL` 且存在 `config.toml` 时才会回退读取 TOML，配置字段参见 [config.example.toml](config.example.toml)）。完整说明见 [.env.example](.env.example)：

| 变量名 | 默认值 / 示例 | 说明 |
| --- | --- | --- |
| `RX_AMANE_LISTEN` | `127.0.0.1:18096`（`.env.example` 为 `0.0.0.0:18096`） | HTTP 服务监听地址与端口 |
| `RX_AMANE_OWNER` | `owner` | 私人库唯一所有者用户名 |
| `RX_AMANE_OWNER_PASSWORD` | 无（必填） | 所有者密码，仅首次启动初始化写入 |
| `RX_AMANE_DB_HOST` | `127.0.0.1` | PostgreSQL 主机地址 |
| `RX_AMANE_DB_PORT` | `15432` | PostgreSQL 端口 |
| `RX_AMANE_DB_PASSWORD` | 无（必填） | 数据库角色 `rx_amane` 的密码 |
| `POSTGRES_PASSWORD` | 无（使用内置 Compose 时必填） | `deploy/postgres.yml` 中 `postgres` 管理员密码 |
| `RX_AMANE_ALIST_BASE_URL` | 无（必填） | 小雅 AList 基址，不带末尾斜杠 |
| `RX_AMANE_ALIST_USERNAME` | 无（必填） | 小雅只读账号 |
| `RX_AMANE_ALIST_PASSWORD` | 无（必填） | 小雅只读账号密码 |
| `RX_AMANE_ALIST_OTP_SECRET` | 空 | 可选，小雅 2FA Base32 密钥 |
| `RX_AMANE_PATH_PREFIX` | 空 | 可选，小雅全局挂载前缀（如 `/xiaoya`） |
| `RX_AMANE_ROOTS` | 无（必填） | 扫描根目录，如 `/115/A,/115/B` 或 JSON 数组；根目录之间不可互相包含 |
| `RX_AMANE_PAGE_SIZE` | `100` | 小雅 `/api/fs/list` 单页条数 |
| `RX_AMANE_SITE_COOKIE_<SITE>` | 空 | 可选，覆盖指定站点 Cookie（如 `RX_AMANE_SITE_COOKIE_JAVDB`） |

代理地址、自定义刮削域名、站点头与 Cookie、字段锁与优先级等策略保存在数据库 `system_configs` 表中，登录后可在 Web 管理端「网络与刮削」标签页直接修改并热生效。

> [!IMPORTANT]
> 首次启动会在数据库 `users` 表写入所有者账号与来源摘要（`alist_base_url`、`alist_username`、`path_prefix`）。后续若更换所有者或小雅来源配置，服务会拒绝复用旧数据库，需先迁移或重建库再启动。

## 使用方式

1. 浏览器打开 `http://127.0.0.1:18096/`（或局域网 IP 对应端口），用 `RX_AMANE_OWNER` 和 `RX_AMANE_OWNER_PASSWORD` 登录管理端；Emby 客户端同样填写该地址与账号密码，兼容根路径和 `/emby` 前缀。
2. 在「任务中心」触发目录扫描。扫描到的媒体文件会按文件名提取番号并进入后台刮削队列；未能识别番号的文件也会直接进入海报墙，后续可在作品详情里手动补充或修改番号。
3. 在「海报墙」浏览封面与详情，可切换收藏、管理自定义标签并批量整理作品。
4. 点击播放直接返回 AList 302 直链，服务端按版本和分段记录进度，可在「数据总览」的「继续观看」里直接续播。如果环境中安装有 `ffmpeg`，视频暂停或结束播放后会自动抽取片段生成预览图，Web 端平时展示静态海报、悬停时播放 GIF，不支持动图的客户端自动接收静态图片。
5. 播放页支持读取网盘外挂 VTT 及 UTF-8 编码的 SRT / ASS / SSA（服务端转换为 WebVTT），也可在作品详情内搜索并绑定在线字幕。

## 前端构建与测试

日常运行服务端不需要 Node.js；如果修改了 `frontend/` 下的界面或 API 封装，必须先重新生成 [web_ui/index.html](web_ui/index.html)，再编译或运行 Rust 测试：

```sh
cd frontend
npm ci
npm run build
cd ..
cargo test --locked
```

## 相关文档

- [specs/private-library/TECH.md](specs/private-library/TECH.md)：模块边界、网络代理隔离与选源逻辑
- [specs/private-library/DATABASE.md](specs/private-library/DATABASE.md)：核心表结构与安全对账说明
- [specs/private-library/P0.md](specs/private-library/P0.md)：小雅 AList 部署契约与实测注意事项
- [specs/private-library/PLAN.md](specs/private-library/PLAN.md)：阶段交付清单与验收条件
- [AGENTS.md](AGENTS.md)：面向 AI 编码助手的仓库上下文、命令与不变量约束

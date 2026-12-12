# rx-amane

面向个人 115 收藏的 Rust 虚拟媒体库。目标是复用小雅魔改 AList 和 PostgreSQL，只新增一个应用容器，为同一位所有者提供 Web 海报墙和 Emby 服务。

当前实现覆盖 P1 的人工入库与播放。Rust 服务内嵌 Vue 3 管理界面，支持小雅只读分页扫描、手动绑定版本和分段、Emby Movie 浏览、302 直链、外挂字幕和分段续播。自动识别和站点刮削属于 P2。

| 阅读入口 | 解决的问题 |
| --- | --- |
| [架构与接口](specs/private-library/TECH.md) | 哪些代码可以移植，如何隔离网盘与刮削流量，播放时如何选择片源 |
| [PostgreSQL 数据设计](specs/private-library/DATABASE.md) | 如何区分作品、版本、分段和路径，如何安全对账与重新刮削 |
| [开发清单](specs/private-library/PLAN.md) | 开发依赖、交付顺序和验收条件 |
| [小雅部署契约](specs/private-library/P0.md) | 魔改版实测响应、签名、权限、对账条件与 115 待验项 |

## 本地启动

使用 Rust、PostgreSQL 16 和小雅魔改 AList。在项目根目录复制 [配置示例](config.example.toml) 为 `config.toml`。扫描根使用不含挂载前缀的绝对路径，不能相互包含。小雅只读账号的可见路径应和下载路径一致。

用环境变量注入凭据。下列命令用于新建本地开发库，已有配置时保留原文件。

```sh
umask 077
cp config.example.toml config.toml
cat > .env <<EOF
POSTGRES_PASSWORD=$(openssl rand -hex 24)
RX_AMANE_DB_PASSWORD=$(openssl rand -hex 24)
RX_AMANE_OWNER_PASSWORD=$(openssl rand -hex 12)
EOF
```

在 `.env` 中加入小雅只读账号的 `RX_AMANE_ALIST_PASSWORD`，启用双因素登录时再加 Base32 格式的 `RX_AMANE_ALIST_OTP_SECRET`。使用 shell 引号保护特殊字符。

```sh
docker compose --env-file .env -p rx-amane -f deploy/postgres.yml up -d
set -a
source .env
set +a
cargo run --locked
```

本地数据库仅监听 `127.0.0.1:15432`。复用现有 PostgreSQL 时，由数据库管理员在空实例或尚无同名角色和库的实例上执行 [bootstrap.sql](deploy/bootstrap.sql)，例如 `psql -U postgres -d postgres -f deploy/bootstrap.sql`，执行前导出 `RX_AMANE_DB_PASSWORD`。应用以 `rx_amane` 角色连接同名数据库，启动时执行 SQLx 迁移。首次启动写入所有者密码哈希和独立 Server ID。更换所有者、小雅地址、账号或前缀时服务拒绝复用旧索引。

## 入库与播放

1. 在 [本机 Web](http://127.0.0.1:18096/) 使用配置中的 `owner` 和首次初始化的 `RX_AMANE_OWNER_PASSWORD` 登录。Emby 客户端使用相同地址和账号，支持根路径及 `/emby`。仅向受控网络开放服务。
2. 在「任务中心」按根目录点击「立即增量同步」。扫描受小雅目录缓存影响。失败批次保留已有片源，重新扫描会从根开始。
3. 在「待确认文件」点击「手动绑定」。同一作品填写相同番号。分段填写相同版本名和不同段号，另一个完整版本填写新版本名和段号 1。已知总段数时填写总数，首段可用后版本才出现在列表。
4. 点击海报墙中的作品，在详情抽屉选择版本与分段。数据总览的「继续观看」可直接续播上次选择的版本和分段。暂停或关闭抽屉后，页面按服务端保存的进度更新。
5. 浏览器使用原生视频播放，客户端必须能访问 302 指向的主机。Web 支持 VTT，以及从 UTF-8 编码的 SRT、ASS、SSA 转换的 WebVTT。ASS 和 SSA 转换保留对白与时间轴，字体、定位和动画特效需用支持原始字幕的 Emby 播放器查看。退出登录会撤销当前令牌。

## 前端构建

[前端源码](frontend/src/App.vue) 沿用 [rx-emby 的 Vue 组件和主题](https://github.com/Clowrain/rx-emby/tree/37862b4fb9167b1d3408164b1d9e5a353887f3b4/frontend/src)，界面和请求按私人库接口适配。修改前端后在项目根目录执行以下命令，更新随仓库分发的 [Web 页面](web_ui/index.html)。Rust 编译时嵌入该文件，运行时无需 Node.js 或外部样式服务。

```sh
cd frontend
npm ci
npm run build
cd ..
cargo build --locked
```

## 使用边界

- 扫描授权目录中的真实文件。索引、元数据和播放记录存入私人数据库，图片存入私人缓存。无需生成 STRM、NFO 或整理网盘原件。
- 服务内用 Rust 实现番号识别、站点刮削、聚合和代理策略。运行时不依赖 Amane 进程、Python 或相邻源码目录。
- 家庭库和私人库使用不同的服务标识、账号、数据库角色、缓存和入口。共用设备只登录家庭库。
- 上游参考版本及实现差异见[源码基线](specs/private-library/TECH.md#源码基线)。

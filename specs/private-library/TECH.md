# 私人虚拟媒体库架构

目标部署为一个 Rust 服务，内嵌 Vue 管理界面，使用现有 PostgreSQL 实例中的独立数据库和现有小雅魔改 AList。下文定义目标契约。表结构见 [DATABASE.md](DATABASE.md)，交付顺序见 [PLAN.md](PLAN.md)。

## 源码基线

| 仓库 | 固定版本 | 移植边界 |
| --- | --- | --- |
| [rx-emby](https://github.com/Clowrain/rx-emby/tree/37862b4fb9167b1d3408164b1d9e5a353887f3b4) | `37862b4fb9167b1d3408164b1d9e5a353887f3b4` | 复用小雅请求、换链和 Emby 协议行为。重写依赖 TMDB、剧集及目录归属的 SQL。 |
| [Amane](https://github.com/sqzw-x/amane/tree/cacfae80ab445724fd5bfffb39eda381b80f606c) | `cacfae80ab445724fd5bfffb39eda381b80f606c` | 移植番号规则、站点适配、网络策略与字段聚合。跳过文件整理、SQLite、桌面端和 Python 服务。 |

两个仓库位于项目的同级目录。下列链接固定到分析时的提交。移植代码时记录文件、版本及改写范围，保留相应的版权和许可说明，参见 [Amane LICENSE](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/LICENSE)。

### 现有实现对设计的影响

| 实现位置 | 约束与决定 |
| --- | --- |
| [alist/mod.rs:287](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/alist/mod.rs#L287-L360)、[alist/mod.rs:619](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/alist/mod.rs#L619-L677) | 现有登录发送 `otp_code: None`。目录预热只请求 `page=1, per_page=0`，缺少内容时返回空列表。递归扫描须单独判断分页和响应完整性。 |
| [emby_api/playback.rs:289](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/emby_api/playback.rs#L289-L322)、[emby_api/sessions.rs:1206](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/emby_api/sessions.rs#L1206-L1272) | 旧模型按目录关联作品、按季集记录进度。新模型按文件绑定版本、分段和作品，播放与会话使用同一套查询。 |
| [emby_api/views.rs:33](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/emby_api/views.rs#L33-L44)、[admin_api/media.rs:182](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/admin_api/media.rs#L182-L216) | 隐藏视图只控制入口，后台查询覆盖正式作品库。私人服务必须独立鉴权和存储。 |
| [parsing/file_info.py:291](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/parsing/file_info.py#L291-L340)、[parsing/file_info.py:616](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/parsing/file_info.py#L616-L634) | 上游路径解析允许用清理后的原文件名兜底。私人扫描只外发确定的番号，避免把私人文件名提交给站点。 |
| [db/models.py:246](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/db/models.py#L246-L262)、[handlers/scrape.py:70](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/handlers/scrape.py#L70-L127) | 上游按忽略大小写的番号查找快照。新库保留这一身份语义，类型决定来源路由，修改类型不会创建第二张海报。 |

## 服务边界

`Tokio + Axum + SQLx` 提供 HTTP、作业调度和持久化。Web 与 Emby 共用作品查询、所有者校验和片源解析。后台作业通过数据库领取，网络调用期间不占用写事务。使用独立的扫描、刮削并发上限，播放请求无需排队等待刮削。

```mermaid
flowchart LR
  X[小雅 AList] -->|目录清单| S[扫描与识别]
  S -->|文件与候选番号| DB[(私人 PostgreSQL)]
  DB -->|按作品领取任务| C[Rust 站点适配器]
  C -->|按目标域名选代理| M[元数据站点和图片 CDN]
  C -->|来源快照| A[字段聚合]
  A --> DB
  A --> I[私人图片缓存]
  DB --> L[作品与片源查询]
  L --> W[Web 海报墙]
  L --> E[Emby API]
  E -->|直连换链| X
  E -->|302| P[播放器]
  P -->|视频字节| D[115 CDN]
```

### 1. 私人访问边界

- 私人实例有独立的 `server_id`、域名或端口、数据库角色、图片目录和凭据。仅在受控网络初始化一个所有者，初始化凭据来自部署配置，禁止首个匿名访客认领、开放注册和普通库令牌复用。
- 登录和必要的 Emby 发现接口只返回最小服务信息。管理 API、搜索、详情、图片、会话、WebSocket、字幕、HEAD、GET 和 `/d/*` 均按令牌中的真实用户授权。显式 UserId 必须与登录者一致。先授权再查缓存，图片和重定向使用 `Cache-Control: private, no-store`。日志隐藏完整路径、查询令牌、Cookie、代理凭据和 CDN 签名。
- 私人小雅账号只读指定目录。普通账号与游客无法列出或下载这些目录。家庭库按其实际逻辑路径配置 `sync.path_exclude_prefixes`，同时核查既有索引、网盘目录树和历史缓存。普通库中的历史数据需要另行处理，新实例不会清除它们。
- 共享设备不登录私人服务。第三方客户端可能在本机保留图片、历史或合并多个服务器的首页，服务端无法擦除已下载的内容。302 唤起后，临时直链的有效期由上游控制。

### 2. 小雅扫描与番号识别

`alist` 管理令牌、目录读取和路径拼接。`scanner` 按互不重叠的白名单根目录调度。`recognizer` 只接收逻辑路径及同目录字幕清单，不访问网盘。扫描只读目录元数据，不预取所有影片直链，不依赖 `strm.txt`。

1. 配置 `path_prefix=/xiaoya`、`root=/115/Private` 时，数据库保存 `/115/Private/A.mkv`，仅在小雅请求前拼接一次前缀。按完整路径段限制根目录。拒绝点段和带分隔符的子项名。AList JSON 中的名称按原文处理，HTTP 路径只解码一次。
2. 每个根目录独立记录扫描批次。分页遍历子目录，检查响应码、有效内容、分页进展和服务端计数。对缺失内容、重复页、超时或中断标记不完整。只有证实完整的批次可以标记该根目录的旧片源失效，详见[对账事务](DATABASE.md#扫描对账)。
3. 按文件名、近到远父目录识别，限定在授权根内。提取规范番号、内容类型、分辨率、字幕标记、CD/PART 和版本特征。特殊前缀优先于通用规则，保留有意义的前导零。无法确定或互相冲突时进入待确认，保留人工绑定。
4. 一个目录可包含多个作品。按番号归组，再按版本特征和分段序号区分同一作品的不同片源。字幕按同目录主名、番号和分段匹配，歧义时不自动分配。参考 [parsing/file_info.py:350](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/parsing/file_info.py#L350-L372)。
5. 新文件命中已有作品时只更新关联。新作品进入待刮削队列。只有已发布且存在有效起播文件的作品可进入两端海报墙。

### 3. Rust 刮削与代理

`scraper` 按内容类型选来源。站点适配器接收规范番号、类型和语言，返回结构化字段、来源标识和图片候选。原始文件路径、网盘凭据和播放直链不得传给站点。以 [Amane 类型路由](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/config/manager.py#L73-L112) 为基线，扩展日本有码影片（`censored`）的来源。各路由只使用已实现且启用的站点。

| 请求 | 网络规则 |
| --- | --- |
| 小雅登录、目录、换链、字幕 | 专用 `no_proxy()` 客户端，关闭自动跳转。参考 [src/state.rs:828](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/state.rs#L828-L839) 和 [emby_api/subtitles.rs:16](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/emby_api/subtitles.rs#L16-L30)。 |
| 影片与演员站点 | `use_proxy=false` 强制直连。开启时优先非空站点代理，再取 `network.proxy`，两者为空才直连。支持 HTTP、SOCKS5 和由代理解析域名的 SOCKS5H。 |
| 图片下载和跨域跳转 | 每跳以目标主机重新计算。站点默认及自定义主机应用显式覆盖，其他 CDN 使用全局策略。仅向所属域发送凭据。代理连接失败记录失败，禁止静默改为直连。 |
| 网络检测 | 使用实际站点客户端、凭据和限速策略。区分缺凭据、需登录、超时、受限、无匹配和解析失败。 |

按 [net/http.py:169](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/net/http.py#L169-L186) 对站点主机生成覆盖表。同一主机有多个显式规则时按固定注册顺序取最后一项。关闭系统代理自动继承，按出口复用连接池。新任务读取新配置，运行中的任务保留原配置。更换小雅账号、地址或前缀时清空旧令牌和换链缓存，禁止沿用其他挂载的片源索引。

#### 日本有码影片的来源与优先级

首批移植六个适配器。先读取匹配的成功快照，再决定哪些站点需要联网。常规查询保留 Amane 的三个综合来源和一个厂牌官网适配器，另加两处按需补充来源。

| 来源 | 调用条件 | 主要字段和校验 |
| --- | --- | --- |
| [DMM / FANZA](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/crawlers/sites/dmm.py#L146-L196) | 常规查询 | 日文原题、简介、片商、系列、配信日期、时长和图片。检索时允许商品 ID 补零，匹配后仍保留标准番号。 |
| [JavDB](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/crawlers/sites/javdb.py#L49-L166) | 常规查询 | 展示标题、演员、标签、社区评分和横版封面。按条目声明的番号筛选，登录页单独标记。 |
| [JavBus](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/crawlers/sites/javbus.py#L40-L137) | 常规查询 | 补演员、系列、发行资料和图片。详情与搜索结果都要核对番号，竖版图按有码目录规则解析。 |
| [厂牌官网](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/crawlers/sites/official.py#L421-L466) | 常规查询后能唯一确定厂牌时，只请求对应官网 | 补原题、简介、演员、系列、海报及剧照。优先按自定义前缀，其次按内置前缀，最后按已有片商别名匹配。 |
| [Jav321](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/crawlers/sites/jav321.py#L17-L68) | 原题、简介、竖版海报中仍有未锁定字段缺失时 | 补目录资料和图片。搜索可能跳到相近作品，详情页品番不符则整条弃用。 |
| [AirAV](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/crawlers/sites/airav.py#L18-L81) | 已启用中文偏好且仍缺未锁定的中文标题或简介时 | 以标题中的番号核对作品，补中文字段，保留日文原题。 |

官网前缀沿用 [Amane 厂牌映射](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/crawlers/sites/official.py#L89-L195)。例如 `SONE/SSIS/SSNI` 对应 S1，`MIDV/MIDE` 对应 MOODYZ，`IPX/IPZZ` 对应 Idea Pocket，`JUQ/JUL` 对应 Madonna，`WAAA/WANZ` 对应 WANZ FACTORY。匹配完整系列前缀，无法确定唯一域名时跳过官网。官网域名纳入站点代理表，图片 CDN 独立按主机选出口。

默认字段顺序如下，人工锁始终优先。只在已取回的候选中择优，响应先后不影响顺序。

- 原题与原文简介优先 DMM，其次厂牌官网、Jav321。中文偏好开启时，展示标题优先 JavDB 的中文值，其次 AirAV 的中文值，缺失时显示原题或其他已核验标题。中文简介优先 AirAV 的中文值，缺失时保留原文。
- 演员和标签优先 JavDB，其次 DMM、JavBus、厂牌官网。片商、系列、时长优先 DMM，其次厂牌官网、JavBus。配信日与实体发行日保留各自来源，避免将不同日期误判为错配。
- 竖版海报优先 DMM、厂牌官网、JavBus、Jav321。横版封面与竖版图分开存储。JavDB 社区评分与 DMM 评分分来源展示。

只在 `censored` 路由执行上述扩展。FC2、素人及未确认类型不触发有码站点全量请求。候选番号不符或存在多个无法区分的命中时，禁止按首条结果归档。首版仅使用 HTTP，记录需浏览器渲染的来源及失败原因。

**字段聚合** 参考 [aggregate/engine.py:89](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/aggregate/engine.py#L89-L125)、[aggregate/engine.py:200](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/aggregate/engine.py#L200-L252) 和 [aggregate/engine.py:557](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/src/amane/aggregate/engine.py#L557-L616)。

- 类型路由决定站点资格。每个字段先排除禁用来源，将合资格的偏好站点前置，再按原顺序补齐。并发响应顺序不改变结果。依赖前序字段的站点在第二轮接收已解析字段。
- 标题、简介、演员、标签等按字段选第一组有效值，演员和标签在选中组内去重。图片地址按优先级合并去重，剧照和评分保留各自来源。锁定字段以人工值为准。
- 普通刮削复用已成功的站点与语言快照。调整优先级只重算已有快照，强制重抓才替换指定来源。失败保留上次有效结果。下载海报、封面、剧照到独立缓存，仅输出本站鉴权图片 URL。
- 翻译、演员补全和海报裁切独立于播放。站点或代理不可用时，已入库作品仍可查询和播放。

#### 中文字幕来源

Amane 的[同目录字幕匹配](https://github.com/sqzw-x/amane/blob/cacfae80ab445724fd5bfffb39eda381b80f606c/docs/user/organize.md#subtitles)用于发现已有外挂。在线检索单独实现 Rust 适配器，参考 [mpv-javsubs 的两个字幕来源](https://github.com/Bolov01/mpv-javsubs)。元数据站点只提供片名、简介等资料，中文标题不能作为有字幕的依据。

1. 优先列出 115 同目录匹配的外挂字幕。文件名中的 `-C`、`-UC` 或「中字」仅标记为疑似自带字幕，不生成可切换字幕轨。
2. 在 Web 片源详情按需搜索迅雷字幕和 SubtitleCat，沿用分站代理、限速与超时。仅提交规范番号，不外发网盘文件名、路径、播放地址或凭据。查询结果标明来源、简体、繁体或未区分的中文、分段和可用时长。
3. 排除番号或分段冲突的候选。已知真实片源时长时按时长差辅助排序，不用发行资料中的整片时长判断分段同步。整片字幕不能自动分配给 CD1 或 CD2。由所有者选择并绑定到当前文件。
4. 选中的字幕校验格式和大小后写入私人缓存，保留来源及语言，既不回写 115，也不向客户端暴露第三方地址。网盘外挂经小雅读取，缓存字幕直接从本地读取，两者共用已鉴权的 Emby 字幕接口。字幕检索不阻塞入库、PlaybackInfo 或 302 播放。

### 4. Web 和 Emby 共用片源

Web 通过 `/api/admin` 下的作品、目录、任务、来源和网络设置接口管理媒体。影片详情显示番号、来源、字段锁、演员、版本与分段。搜索覆盖番号、标题和演员别名。演员、系列、片商、标签、字幕、画质和收藏视图复用同一作品集合，列表先按作品去重再分页。

Emby 保留 [emby_api/mod.rs:53](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/emby_api/mod.rs#L53-L203) 的双前缀路由、`EmbyQuery`、令牌别名及相对播放 URL。`work_<id>` 标识一部作品，`src_<file_id>` 标识实际文件。详情、播放、进度和字幕共用 `resolve_source` 的归属校验，片源必须有效、属于当前条目且位于授权根目录。

| 入口 | 服务契约 |
| --- | --- |
| Views、Items、Search、Images | 按所有者查询，作品使用 Movie。每个版本只把首段列入 MediaSources，后续分段通过附加部分或显式分段列表访问。客户端不支持连续分段时允许手动选择，不承诺无缝拼接。 |
| PlaybackInfo | 选定版本后预热，最多等待 3500 ms，超时后后台继续。返回 PlaySessionId 和相对 DirectStreamUrl。参考 [emby_api/playback.rs:225](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/emby_api/playback.rs#L225-L252)。 |
| Videos、`/d/*` | HEAD 鉴权后立即返回，已知大小才发 Content-Length，后台预热。GET 返回 302，不转发视频字节。按路径访问必须同时匹配 `xxh3_64` 和完整规范路径，见 [emby_api/playback.rs:714](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/web/emby_api/playback.rs#L714-L768)。 |
| Subtitles、Sessions | 视频和音频保留 0、1，外挂字幕从 2 起按文件稳定排序，服务端代理并支持 SRT 转 VTT。85% 时仅预热同版本下一段，90% 记录当前段已看，最后一段完成、前段已看且无已知缺段时才标记作品已看。 |

保留 [alist/mod.rs:363](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/alist/mod.rs#L363-L482) 的精确 UA 缓存、可跨 UA 缓存、路径锁和锁内二次检查。115 直链只进入精确 UA 缓存。按 [alist/mod.rs:679](https://github.com/Clowrain/rx-emby/blob/37862b4fb9167b1d3408164b1d9e5a353887f3b4/src/alist/mod.rs#L679-L835) 透传播放器 UA 与探测 Range，优先小雅 `/d/`，最多五跳，处理内网跳转、冷启动重试、401/403 签名和内网熔断，失败再查 `/api/fs/get`。签名有效期沿用 14400 秒。容器必须能访问小雅返回的内网跳转地址。

## 验收原则

使用 [开发清单](PLAN.md#端到端验收) 的场景核对真实小雅分页、令牌隔离、代理出口、来源重算与客户端播放。上线前记录小雅版本、客户端版本、覆盖的来源和不支持的分段行为。

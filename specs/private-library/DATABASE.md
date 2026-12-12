# PostgreSQL 数据设计

使用独立数据库 `rx_amane` 和专用角色。应用仅连接私人库，禁止依赖家庭库的用户、视图、表或缓存。设计以 PostgreSQL 16 为基线，表名和字段用于编写后续 SQLx 迁移。

## 身份与归属

- `work_id` 是稳定作品身份。唯一业务键 `number_key` 保存按番号族规范化并统一大小写的番号。`number` 保存展示值。`content_type` 只决定来源路由，类型纠正不拆分作品。人工改号遇到已有目标作品时暂停自动更新，要求明确合并或重新绑定。
- `version_id` 表示可独立选择的一个版本。完整影片是只有第 1 段的版本。分段影片共用同一版本，按 `part_no` 从 1 开始。不同版本不得共用播放进度。
- `file_id` 对应小雅中的真实视频文件。一个文件至多占用一个版本中的一个段位。路径哈希只用于加速检索和换链，不作为文件身份。
- 每个根目录保存不含小雅挂载前缀的绝对逻辑路径。目录不能重叠。更换小雅实例或挂载命名空间必须重新确认根目录，不能把旧的同名路径直接视作新文件。

```mermaid
erDiagram
  scan_roots ||--o{ scan_runs : scans
  scan_roots ||--o{ media_files : contains
  media_works ||--o{ media_versions : offers
  media_versions o|--o{ media_files : groups
  media_files ||--o{ media_subtitles : binds
  media_works ||--o{ scrape_snapshots : retains
  media_works ||--o{ work_actors : credits
  actors ||--o{ work_actors : appears
  media_works ||--o{ media_images : displays
  media_versions ||--o{ play_histories : resumes
  users ||--o{ play_histories : owns
```

## 关系与约束

约定 `id` 使用 bigint identity，引用列同型。时间使用 timestamptz，媒体时长和播放位置分别标明秒与 Emby ticks，字节数使用 bigint。下表的 `U` 表示唯一约束，箭头指向外键表。

### 扫描与片源

| 表 | 核心字段 | 约束与用途 |
| --- | --- | --- |
| `scan_roots` | id, logical_path, enabled, source_revision | U(logical_path)。根目录停用后立即禁止播放，保留索引。 |
| `scan_runs` | id, root_id → scan_roots, source_revision, status, started_at, finished_at, scanned_count, failure_kind | 每个根只允许一个 running 批次。终态 completed、partial、failed、cancelled。 |
| `media_files` | id, root_id, logical_path, path_hash, remote_id, size_bytes, modified_at, last_seen_run_id, availability, match_state, candidate_number, binding_locked, version_id, part_no, container, definition, subtitle_in_name | root_id → scan_roots，version_id → media_versions。U(root_id, logical_path)。availability 为 active 或 missing；识别状态独立为 pending、review、bound。 |
| `media_subtitles` | id, file_id → media_files, source, logical_path, path_hash, cache_key, language, format, track_order | `alist` 仅存网盘路径与哈希，`xunlei`、`subtitlecat` 仅存私人缓存键。U(file_id, logical_path)，U(file_id, cache_key)，U(file_id, track_order)。中文按 zh-Hans、zh-Hant 或 zh 记录。track_order 从 0 起，Emby Index 加 2。 |
| `media_works` | id, number, number_key, content_type, publication_state, title, original_title, plot, release_date, runtime_sec, studio_id, publisher_id, series_id, metadata_revision, updated_at | U(number_key)。publication_state 为 draft 或 published。未发布作品仅见于管理队列，失去所有片源不删除作品。 |
| `media_versions` | id, work_id → media_works, version_key, label, priority, expected_parts | U(work_id, version_key)。版本键优先采用人工分组，否则由同组目录、去分段标记后的文件名及版本特征构成。预计段数未知可空。 |

`media_files` 的 version_id、part_no 同时为空或同时非空，绑定时 part_no ≥ 1。有效文件按 (version_id, part_no) 建部分唯一索引，缺失记录不占段位。相同段位有多个候选时保留原绑定，新文件进入待确认。跨目录相同画质不能仅凭画质自动合并。首段缺失的版本不参与默认选源，已知缺段明确显示。

### 刮削与展示

| 表 | 核心字段及约束 |
| --- | --- |
| `scrape_tasks` | id, work_id, actor_id, kind, status, attempts, next_run_at, lease_until, generation, error_kind。目标二选一，同目标同类只允许一个 queued、running 或 retry_wait 任务。 |
| `scrape_snapshots` | work_id, site, language, fetched_at, parser_revision, payload jsonb。U(work_id, site, language)，无语言使用空串。保存最近成功的结构化字段，排除请求凭据。 |
| `work_fields` | work_id, field, sources jsonb, locked, updated_at。主键 (work_id, field)。值保存在作品列或关系表，来源及人工锁独立记录。 |
| `media_images` | id, work_id, actor_id, kind, position, source_site, cache_key, revision, status。目标二选一，同一目标和图片类型按 position 排序。私有缓存用相对键寻址。 |
| `actors`、`actor_aliases`、`work_actors` | actors 保存 id、展示名和简介。别名表 U(actor_id, alias_key)，同名人物不强制合并。关联表主键 (work_id, actor_id)，另存显示顺序。 |
| `studios`、`series`、`tags`、`work_tags` | 片商和发行商分别引用 studios，系列引用 series。标签以归一化名称去重，关联表主键 (work_id, tag_id)。 |
| `virtual_libraries` | id, name, rules jsonb, sort_order。规则限定演员、系列、片商、标签、画质、字幕、收藏等字段，服务端校验后生成参数化查询。 |

刮削任务使用 `queued → running → succeeded / retry_wait / failed`。领取时用 `FOR UPDATE SKIP LOCKED` 短事务写入租约及递增代次。到期重领后，旧执行者无法用旧代次提交。无匹配、凭据缺失和无可用来源保留原因，等待人工处理。临时网络失败按上限重试。

网络请求在事务外执行。提交时校验任务代次、作品编号和类型仍匹配，锁定作品并重新读取字段锁。事务内更新成功快照、来源、展示字段、关联表、版本号和任务状态。部分失败不得清空已有有效值。重新聚合复用快照，翻译和图片更新按作品修订号写回。图片下载完成后再切换缓存键，失败保留旧图。

### 所有者和进度

| 表 | 核心字段及约束 |
| --- | --- |
| `users`、`access_tokens` | users 以唯一固定槽限定单所有者，保存用户名与密码哈希。令牌表保存令牌摘要、user_id、设备、最近使用和撤销时间。Web 与 Emby 分设备撤销。 |
| `user_favorites` | 主键 (user_id, work_id)，以作品为单位收藏。 |
| `play_histories` | 主键 (user_id, version_id, part_no)，保存 position_ticks、runtime_ticks、is_played、last_played_at 和最后选用的 file_id。作品页取最近播放的版本和段。 |
| `system_configs` | key, value jsonb, revision, updated_at。保存非敏感动态设置。数据库连接、网盘口令、站点 Cookie 和代理凭据通过部署密钥引用注入，接口仅显示是否配置。 |

服务端从播放会话和文件绑定推导进度键。版本更换时保留各自进度。文件移到新路径但绑定不变时继续原进度。最后一段达到 90% 且前段已完成、无已知缺段时，作品才显示已看。

## 扫描对账

1. 领取根目录扫描批次，固定配置修订号。每页按 (root_id, logical_path) 写入并标记 last_seen_run_id。目录和文件列表只使用当前根的规范路径。字段缺失时保留未知状态，不把空响应解释为删除。
2. 只有部署返回可验证且在该挂载内稳定的远端文件 ID，才用它识别移动。缺少稳定 ID 时，把新路径作为独立文件重新识别。相同文件名、大小或路径哈希不足以证明文件身份。旧段位尚在使用时，等完整对账后再决定是否可重新绑定。
3. 所有目录读取完整、根仍启用、配置修订未变时，在同一事务锁定批次和根，标记本根未出现的文件及其字幕不可用，完成无歧义的重新关联并结束批次。失效只影响片源及其缓存，保留作品、收藏和历史。
4. 接口超时、目录异常、分页无进展、配置更改或进程退出时，批次不能执行失效更新。成功读到的新增文件仍可保留。重启后中断批次标记失败，新批次从根重新遍历。

## 查询与索引

| 查询 | 访问方式 |
| --- | --- |
| 海报墙 | `media_works(updated_at DESC, id) WHERE publication_state='published'`。用 EXISTS 过滤有首段的有效版本。先分页作品 ID，再批量取演员、海报和版本。 |
| 路径验证 | `media_files(path_hash, logical_path) WHERE availability='active'`。复核规范路径、根目录、归属及可见状态。 |
| 选源与对账 | `media_versions(work_id, priority DESC, id)`，有效段位唯一索引，`media_files(root_id, last_seen_run_id)`。 |
| 关联筛选 | `work_actors(actor_id, work_id)`、`work_tags(tag_id, work_id)`、`actor_aliases(alias_key, actor_id)`。画质和字幕条件必须命中同一个有效版本。 |
| 任务与续播 | 为可领取任务建立 (next_run_at, id) 部分索引，为进度建立 (user_id, last_played_at DESC) 索引。 |

## 归组示例

`/115/Private/A/ABC-123-CD1.mkv` 与同目录 `ABC-123-CD2.mkv` 绑定版本 V1 的第 1、2 段。`/115/Private/B/ABC-123-4K.mkv` 绑定 V2 的第 1 段。三条真实路径共享一个作品 ID、一份收藏和一张海报，返回两个可起播版本。V1 第二段的字幕和续播位置只归该段。

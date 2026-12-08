# Research: 档案/单行本详情与阅读统计

## 1. 来源存在哪里

- **Decision**: 档案 hash 的 `origin` 字段（JSON），`Archive.origin: Option<ArchiveOrigin>`。`create_or_replace` 遇到 `None` 不删除（与 `replaced_at` 同类：历史信息）。
- **Rationale**: 跟着档案记录走，回收站快照（序列化整个 `Archive`）、重键、恢复自然带上，不用另写一套搬移；一本一个字段，读概览时零额外往返。
- **Alternatives**: 独立键 `LANRURUGI_ARCHIVE_ORIGIN:{id}` ——要在删除、回收、重键、覆盖每条路径上同步维护，容易漏。

## 2. 来源在哪一步写

- **Decision**: `IngestOptions` 加 `origin: Option<&ArchiveOrigin>`；`catalogue_new_archive` 写 `origin`，缺省为 `scan`。下载类入库（`ingest_staged_download`）在调用管线前，用 `ingest_clock::queue_item_id()` 读出队列条目构造来源；拆分在 `archive_split.rs` 传 `split`。
- **Rationale**: 只有新建档案的那一刻写一次；所有入库都经过同一个管线函数，缺省值保证扫描入库不留空。
- **订阅匹配时间**: 订阅在判定后立刻入队，队列条目的 `created_at` 就是匹配时间，不需要新字段。订阅名在入库时从订阅仓库读一次作快照。
- **上传原文件名**: 本地上传的队列条目把文件名存在 `url` 字段（既有约定）。

## 3. 覆盖更新

- **Decision**: `revision_carryover` 在搬书签/图章的同一处，把旧档案的 `origin` 复制到新档案并在 `updates` 追加 `{at, kind, url}`（新档案自己的来源）；统计键整体并入新 id（HINCRBY 合并 + 日键改名/合并）。
- **Rationale**: 用户看到的是「这本书最初怎么来的，后来被更新过几次」。

## 4. 老档案回填

- **Decision**: 启动后后台任务，标记 `LANRURUGI_ORIGIN_BACKFILL_035` 存在即跳过。顺序：仍在的下载队列条目（`archive_ids` 含该 id）→ `archive.ingest` 活动记录（只有粗类型与时间）→ 不写（显示「未记录」）。回填的来源带 `backfilled: true`。分批、每批之间让出。
- **Rationale**: 来源是新增信息，不是格式转换，不必阻塞启动；只写空字段，可重跑。

## 5. 访客身份

- **Decision**: 浏览器 localStorage 生成 16 位随机编号（`[a-z0-9]{16}`）随事件上报；服务端只接受这个格式；设置 `guest_read_stats` 默认关，关时访客事件直接丢弃。
- **Rationale**: issue 倾向方案 a；不碰 IP/UA，符合 Principle V。

## 6. 统计存储形状

- **Decision**: 每档案两类 hash，放配置库（与现有阅读统计同库，随快照备份）：
  - `LANRURUGI_READSTAT:{id}` 全部时间，不过期；
  - `LANRURUGI_READSTAT:{id}:{YYYY-MM-DD}` 按设置时区的日期，35 天 TTL。
  字段：`v:{actor}` 查看次数、`a:{actor}` 停留毫秒、`p:{page}` 页查看次数、`d:{page}` 页停留毫秒、`i:{actor}` 身份出现标记、`guests` 访客计数。
- **写入**: 一个 Lua 脚本：先在全部时间 hash 判断访客是否新出现且超过 50 个（是则改记为 `g:other`），再对两个 hash 做同样的 HINCRBY，日 hash 设 TTL。
- **窗口读取**: 7 天 / 30 天按设置时区列出日期，管道 HGETALL 求和；「全部」读一个 hash。
- **Rationale**: 字段数被页数与访客上限封顶；按天键自己过期不需要清扫；窗口求和至多 30 个 hash。
- **Alternatives**: 按 (档案, 页, 身份) 建键——键数爆炸（issue 已列为反例）；Redis Stream 记原始事件——要另做聚合与清理。

## 7. 「一次查看」的定义

- **Decision**: 阅读器在打开一本书（单行本里每进入一个成员）时发 `open`，同一身份 30 分钟没有任何事件后再翻页又算一次；`page` 事件每进入一页计一次；`dwell` 只在页面可见时计时，单次上限 10 分钟，翻页、页面隐藏、关闭时上报（关闭用 `sendBeacon`）。
- **Rationale**: 计时放在前端才知道可见性；服务端只累加。

## 8. 单行本

- **Decision**: 事件总是记在成员档案上（阅读器已知道每页属于哪个成员与本地页码）。单行本统计读取各成员，页码按成员顺序加偏移换算成连续页码，身份合并。
- **Rationale**: 成员单独读与在单行本里读都算到同一本书；单行本不需要自己的统计键。

## 9. 导出

- **Decision**: 服务端生成。`POST /stats/export` 收 `{ids, window, format, labels}`，CSV 为长表（每行：档案、类别、键、名称、次数、停留秒），带 UTF-8 BOM；XLSX 用 `rust_xlsxwriter` 写「汇总 / 身份 / 页面」三张表。表头文字由前端按界面语言传入。
- **Rationale**: 前端不必为 XLSX 新增依赖（也省去 node_modules 卷的重建步骤）；服务端已经有全部数据。

## 10. 关联档案

- **Decision**: `GET /archives/{id}/related`：取该档案的 `artist:` / `group:` / `cosplayer:` 标签值，用搜索引擎做精确标签匹配，每类最多 12 本，另加同单行本成员；返回给前端「在书库中查看全部」用的搜索串。
- **Rationale**: 复用搜索引擎（含访客范围等过滤），单独接口不挡住统计主体。

## 11. 权限

- **Decision**: `POST /archives/{id}/read-events` 对 `token_guest`、`guest_visitor` 放行；统计、来源、关联、导出、清访客对 `token_guest`、`guest_visitor` 显式拒绝（session 与 `token_admin` 允许）。

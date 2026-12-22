# LANrurugi 架构

> **这是一份随代码维护的文档。** 改动了本文描述的东西（进程、存储、键、文件布局、流程），就在同一个
> 提交里改这里。规则见 [`docs/dev/architecture.md`](dev/architecture.md)。
>
> 本文写"是什么、怎么连起来"，细节以代码为准：每节都给了入口文件，查实现去那里。
> 各功能的来龙去脉在 `specs/NNN-*/`。`docs/uml/` 是 2026-11 为 #49 画的一组静态 UMLet 图，不随代码更新，
> 只作历史参考。

## 目录

1. [总览](#1-总览)
2. [代码结构](#2-代码结构)
3. [存储](#3-存储)
4. [核心数据结构](#4-核心数据结构)
5. [流程](#5-流程)
6. [并发与资源约束](#6-并发与资源约束)

---

## 1. 总览

LANrurugi 是 LANraragi 的 Rust 重写：**一个服务进程**（`lanrurugi-server serve`）+ **Redis** + 一个 React
前端，外加几类按需启动的子进程。Redis 的分库、档案记录的字段名、`LRR_*` 键名起初沿用 LANraragi，现在都是本
程序自己的数据：接手 LANraragi 只通过导入它导出的备份（宪法 2.0.0 Principle I），不再直接读写它的 Redis。

```mermaid
flowchart LR
    browser["浏览器<br/>React 前端 apps/frontend"]
    third["第三方客户端<br/>（API Token）"]
    subgraph server["lanrurugi-server serve（一个进程）"]
        axum["HTTP：Axum 路由<br/>lanrurugi-api"]
        jobs["后台任务<br/>JobRegistry（内存）"]
        scan["扫描/监视<br/>lanrurugi-scanner"]
        sched["定时器<br/>订阅、清理、心跳"]
    end
    redis[("Redis<br/>db0 / db2 / db3")]
    fs[("文件系统<br/>书库 / thumb / temp / models / log")]
    deno["Deno 子进程<br/>插件"]
    book["lanrurugi-book-worker<br/>电子书渲染"]
    gpu["lanrurugi-gpu-worker<br/>OCR / 去字"]
    embed["lanrurugi-embed-worker<br/>推荐向量"]
    jw["lanrurugi-server job-worker<br/>批量重任务（032）"]
    remote["外部站点 / LLM / 分享节点"]

    browser -- "/api/*、页面" --> axum
    third -- "/api/*" --> axum
    axum --> redis
    axum --> fs
    jobs --> redis
    scan --> fs
    scan --> redis
    axum <--> deno
    axum <--> book
    axum <--> gpu
    axum <--> embed
    jobs <--> jw
    jw --> redis
    jw --> fs
    deno -- "经宿主中继" --> remote
    axum --> remote
```

- **同一个进程**里有 HTTP 服务、后台任务、文件监视、定时器。没有消息队列，也没有独立的 worker 服务。
- **子进程按需启动**：插件（Deno）、电子书渲染、GPU（OCR/去字）、推荐向量、批量重任务（`job-worker`，
  见 5.10）。每类都有自己的进程池和上限，崩溃只影响那一次调用。
- **部署形态**：Docker 镜像（含 Redis）和原生包（Linux / macOS / FreeBSD，015）。安装位置由
  `crates/lanrurugi-server/src/install_layout.rs` 在启动最早期填好。

服务端子命令（`crates/lanrurugi-server/src/main.rs` 的 `enum Command`）：`serve`、`bench`、`formats`、
`eval-grouping`、`share-node`、`snapshots`、`reset-safety-password`、`telemetry-ingest`，以及不对外的
`job-worker`（主进程自己启动，见 5.10）。

---

## 2. 代码结构

### 2.1 Rust crate（`crates/`）

| crate | 职责 |
|---|---|
| `lanrurugi-server` | 可执行文件：命令行、启动顺序、定时器、全局内存分配器（mimalloc） |
| `lanrurugi-api` | 全部 HTTP 路由与业务逻辑（最大，约 10 万行）；`AppState` 在 `state.rs` |
| `lanrurugi-core` | 共用类型：实体（`entities.rs`）、ID 新类型、标签、后台任务登记表（`jobs.rs`）、并发工具 |
| `lanrurugi-storage` | Redis 仓储：档案/分类/单行本/图章（`repository.rs`）、书签、活动记录、诊断、回收站、订阅、分享… |
| `lanrurugi-search` | 搜索：语法（`grammar.rs`）、执行（`engine.rs`）、索引维护（`indexer.rs`）、归组时按单行本现算哪些行（`grouping.rs`） |
| `lanrurugi-library` | 书库（`state.lifecycle`）：档案与单行本生命周期的唯一入口，写记录时按整条记录重写派生数据（`derived.rs`、`ops.rs`），启动与每日核对（`reconcile.rs`）。规则见 `docs/dev/library-lifecycle.md` |
| `lanrurugi-scanner` | 读档案（`archive_format.rs`）、入库流水线（`pipeline.rs`）、文件监视、缩略图、补丁、页面指纹（`fingerprints.rs`） |
| `lanrurugi-plugin` | Deno 插件进程池（`pool.rs`）、权限、插件 SDK 分发器 |
| `lanrurugi-plugin-converter` | 把 LANraragi 的 Perl 插件转成 TS 插件的工具 |
| `lanrurugi-book` / `-book-worker` | 电子书（PDF/EPUB/MOBI/DjVu/FB2/TXT）：客户端与渲染子进程 |
| `lanrurugi-unpack` | 调用随附的 7-Zip（`7zz`）合并解压分卷或带密码的下载（039），以及它在 `<temp>/handoff/` 的工作目录 |
| `lanrurugi-imgcompare` | 页面感知哈希、两档案逐页对齐（重复档案比较） |
| `lanrurugi-anchoring` | 页面特征定位：书签、图章、目录条目在版本更新后的四级重定位（内容 → 图片 → 名字 → 页数不变时的页码） |
| `lanrurugi-recommend` / `-embed-ipc` / `-embed-worker` | 阅读推荐：本地向量 + LLM 精排 |
| `lanrurugi-ocr` / `-inpaint` / `-translate` / `-fontcache` / `-gpu-ipc` / `-gpu-worker` | 漫画翻译（004/012） |
| `lanrurugi-llm` | 所有模型调用的统一入口（`CallSpec`：超时、重试、用量记录） |
| `lanrurugi-share` / `-share-proto` | 档案分享：协议、iroh 传输、导入流水线（017/022/023） |
| `lanrurugi-backup` | 备份 / 恢复 / 旧版导入 |
| `lanrurugi-equivalence` | 标签等价（折叠、别名） |
| `lanrurugi-egress` | `LD_PRELOAD` 小工具：把出站连接绑到指定网卡 |
| `lanrurugi-bench` | 与旧版的性能对比 |
| `lanrurugi-api-docgen` | 从路由源码生成 OpenAPI 文档（011） |

### 2.2 其它目录

| 目录 | 内容 |
|---|---|
| `apps/frontend/` | React 19 + TypeScript + Vite + Tailwind + Zustand + TanStack Query。页面在 `src/pages/`，所有请求钩子在 `src/api/hooks.ts`，类型在 `src/api/types.ts`，文案在 `src/i18n/locales/` |
| `apps/docs-site/` | 对外文档站（Starlight），含生成的 API 文档 |
| `plugins/` | 内置插件（`metadata/`、`download/`、`login/`、`discovery/`、`script/`），以及插件 SDK |
| `specs/NNN-*/` | 每个功能的规格、计划、任务与实现记录 |
| `docs/dev/` | 开发规范（写记录、提交、发版、标签、本文的更新规则） |
| `scripts/` | 构建、打包、容器内 cargo（`cargo-container-run.sh`）等 |

---

## 3. 存储

### 3.1 Redis 分库

分库编号起初沿用 LANraragi（`crates/lanrurugi-storage/src/redis.rs`）：

| 库 | 用途 | 主要内容 |
|---|---|---|
| **db0** archive | 主数据 | 档案记录（键 = 档案 ID）、分类 `SET_*`、单行本 `TANK_*`、图章 `STAMPS_*`、版本链、回收站、删除台账 |
| db1 minion | 旧版任务队列 | LANrurugi 不用（任务在内存里） |
| **db2** config | 配置与各功能状态 | `LRR_CONFIG`、`LRR_FILEMAP`，以及几乎所有 `LANRURUGI_*` 键 |
| **db3** search | 搜索索引 | `INDEX_<tag>`、`LRR_TITLES(_FOLDED|_SORT)`、`LRR_NEW`、`LRR_UNTAGGED`、`LRR_SUMMARIES_FOLDED`… |
| db4 metrics | 旧版指标 | LANrurugi 不用 |

**db3 可以整个重建**（`rebuild_folded_indexes` 从 db0 的档案记录重算），所以**不能**把"唯一一份"的数据放进 db3。
需要长期保存的标记放在档案记录或 db2。

### 3.2 主要键族

只列有代表性的；完整清单在 `crates/lanrurugi-storage/src/keys.rs` 与各仓储模块的常量里。

| 键 | 库 | 类型 | 内容 | 所属模块 |
|---|---|---|---|---|
| `<档案ID>`（40 位十六进制） | 0 | Hash | 档案记录，见 4.1 | `storage::repository` |
| `SET_<id>` | 0 | Hash | 分类（静态成员列表或动态搜索） | `storage::repository` |
| `TANK_<时间戳>` | 0 | Zset | 单行本：分数 0/-1/-2/-3 存标题、简介、标签、进度，成员档案按 1…N 排顺序（沿用旧版格式） | `storage::repository` |
| `STAMPS_<页>_<毫秒>` | 0 | Hash | 一个图章（内容、位置、选框、页身份） | `storage::repository` |
| `LANRURUGI_ARCHIVE_VERSION_HISTORY_<id>` | 0 | String | 该档案的版本链（E-Hentai 父子修订） | `storage::repository` |
| `LANRURUGI_ARCHIVE_SUCCESSORS` / `LANRURUGI_ARCHIVE_PREDECESSORS` | 0 | Hash | 被替换的档案 ID → 接替它的最新档案（新版、去重重写、改动文件、拆包各卷），及反向表；`LANRURUGI_ARCHIVE_SUCCESSORS_BACKFILL` 标记从活动记录的补录已完成；当前档案的旧 ID 也写进其 sidecar 的 `former_ids`，从磁盘重建时恢复 | `storage::archive_successors` |
| `LANRURUGI_RECYCLE_BIN` / `LANRURUGI_DELETION_JOURNAL` | 0 | Hash | 回收站、删除台账（028） | `storage::recycle`、`api::deletions` |
| `LANRURUGI_PENDING_VISIBILITY` | 0 | Set | 入库中、暂不可见的档案（025） | `api::visibility` |
| `LANRURUGI_REVISION_DIFFS` | 0 | Hash | 新版档案 ID → 与被它替换的旧版相比内容不同的页（按页文件 SHA-1，不看文件名和顺序） | `api::revision_diff` |
| `LRR_CONFIG` | 2 | Hash | 设置 | `api::settings` |
| `LRR_FILEMAP` | 2 | Hash | 文件路径 → 档案 ID | 扫描 / 入库 |
| `LANRURUGI_BOOKMARKS` | 2 | Hash | `<档案ID>:<页>` → `{at,name?,anchor?}`（031） | `storage::bookmarks` |
| `LANRURUGI_DOWNLOAD_QUEUE_*` | 2 | Hash / Zset | 下载队列 | `storage::download_queue` |
| `LANRURUGI_UPLOAD_FOLDER:<id>` | 2 | Hash | 拖入上传的文件夹：文件数、是否建单行本、各文件对应的档案、单行本结果；最后一个文件完成时由服务器建单行本，7 天后过期 | `storage::upload_folders`、`api::upload_folders` |
| `LANRURUGI_SEARCH_HISTORY_<owner>` | 2 | List | 账号最近的搜索，新的在前，最多 100 条 | `storage::search_history` |
| `LANRURUGI_SEARCH_COMMAS_V1` | 2 | String | 已存搜索的逗号分隔符已改成空格的完成时间 | `server::upgrade_search_commas` |
| `LANRURUGI_SUBSCRIPTION*` | 2 | 多种 | 订阅、检查记录、快照 | `storage::subscriptions` |
| `LANRURUGI_ACTIVITY_*` | 2 | String + Zset 索引 | 活动记录与按动作/操作者/结果的索引；一次 API 请求对同一目标的多项修改（元数据/标签/成员/章节名）合并为一条记录（创建单行本带成员也只记一条 `tankoubon.create`）。保留期：存了 `LANRURUGI_ACTIVITY_RETENTION_SECS` 就按它；只有 `LANRURUGI_ACTIVITY_RETENTION_CONFIGURED` 存在而窗口缺失时表示「永久保留」；两者都没有（从没设置过）按默认 30 天（`DEFAULT_RETENTION_SECS`）。`serve` 启动时清一次、之后每 6 小时检查、由 `LANRURUGI_ACTIVITY_SWEPT_AT` 保证最多每 24 小时真正扫一次；每次先以 gzip JSONL 追加到 `LANRURUGI_ACTIVITY_DIR`，默认 `<thumb 目录>/activity`（thumb 是每个部署都已挂载的持久目录，父目录不是）、按 UTC 月份分文件，再删除（归档可由 `GET /api/activity/archived` 按同样的筛选只读翻阅，活动记录页翻到最后一页时加载）；批量扫描不再为每个文件写 `archive.ingest`（上传/下载各自记录，旧噪声由 `LANRURUGI_ACTIVITY_SCANNER_CLEANED` 一次性删除） | `storage::activity` |
| `LANRURUGI_DIAGNOSTIC_*` | 2 | Hash / Zset | 诊断事件与问题（018），每个问题最多保留 20 条 | `storage::diagnostics` |
| `LANRURUGI_RECOMMEND_VECTOR_<档案ID>` | 2 | String | 推荐向量：标题的原始 `f32` 小端字节（384 维 = 1536 B）+ 标题字节，供推荐请求全库排序；不再有每档案 Top-N 表（每本 150 条曾占 83 MiB，而请求本来就要重算，见 5.11 例外） | `api::recommend*` |
| `LANRURUGI_DUP_*` | 2 | 多种 | 重复档案扫描结果、封面哈希、判定 | `api::duplicates` |
| `LANRURUGI_MANUAL_TAGS` | 2 | Hash | 永久登记的标签（无关联档案也保留）：字段为 `namespace:value`，值为 `{tag,namespace,value,created_at,source}`（`manual`/`llm`）；不被档案删除清理，`/database/stats` 合并给自动完成 | `storage::tag_registry` |
| `LANRURUGI_READSTAT:<档案ID>` / `…:<YYYY-MM-DD>` | 2 | Hash | 阅读统计（035）：按读者（`s:<登录设备>` / `t:<令牌>` / `g:<访客编号>` / `g:other`）的打开次数 `v:` 与停留毫秒 `a:`，按页的进入次数 `p:` 与停留 `d:`；全部时间一份不过期，按设置时区的日期一份 35 天过期。每档案最多区分 50 个访客；只经 `POST /archives/{id}/read-events` 写，不碰进度 | `storage::read_stats`、`api::read_stats` |
| `INDEX_<命名空间:值>` | 3 | Set | 带该标签的档案 | `search::indexer` |
| `LRR_TITLES` / `LRR_TITLES_FOLDED` | 3 | Zset | 标题索引（原样 / 折叠后） | `search::indexer` |
| `LRR_TITLES_SORT` | 3 | Zset | 「按标题排序」走的顺序：数字按大小（含汉字数字）、假名按五十音（`search::sort_key`） | `library::derived` |

**一次性迁移的完成标记**也在 db2，名字一般带版本或功能号，如 `LANRURUGI_PAGE_ANCHORS_034`、
`LANRURUGI_REPLACED_AT_BACKFILLED`、`LANRURUGI_DIAGNOSTICS_REPAIRED_V2`、
`LANRURUGI_RECOMMEND_TOPN_DROPPED`。格式变更的做法见 5.11。

### 3.3 文件系统布局

```mermaid
flowchart TB
    subgraph lib["书库 LANRURUGI_LIBRARY_PATH"]
        b["&lt;ab&gt;/&lt;id&gt;.&lt;ext&gt;<br/>按内容哈希命名的档案（020）"]
        s["&lt;ab&gt;/&lt;id&gt;.json<br/>sidecar：原文件名、大小、BLAKE3…"]
        p["&lt;stem&gt;.patch.zip<br/>补丁（替换/新增页）"]
        n["_byname/…<br/>按原名保存的档案"]
        r["回收站目录（019）"]
    end
    subgraph thumb["缩略图目录 LANRURUGI_THUMB_DIR"]
        t1["&lt;ab&gt;/&lt;id&gt;.&lt;fmt&gt; 封面"]
        t2["&lt;ab&gt;/&lt;id&gt;/ 每页缩略图"]
    end
    subgraph cache["缓存目录 LANRURUGI_CACHE_DIR"]
        c1["fingerprints/&lt;ab&gt;/&lt;id&gt;.json<br/>页面指纹（031，034 起在这里）"]
        c2["duplicate-pages/&lt;ab&gt;/&lt;id&gt;.json<br/>档案内重复页检查报告"]
        c3["以后：search/ 搜索索引、lexicon/ 分词词表（#444）…"]
    end
    temp["临时目录 LANRURUGI_TEMP_DIR<br/>下载暂存、页面转换缓存、电子书渲染、快速查看原始页、转交分卷解压"]
    models["模型目录<br/>OCR / 去字 / 推荐向量"]
    log["日志目录"]
```

- **书库**：新档案一律写成 `<ab>/<id>.<ext>`（`ab` 是 ID 前两位）。写入、移动都要经过 `fsutil::in_dir`
  （见 `docs/dev/data-writes.md`）。
- **缩略图目录**只放缩略图（封面、每页缩略图），丢了会按需重算。
- **缓存目录**放其它**可再生的派生数据**，每个功能一个子目录：页面指纹、档案内重复页检查报告，以后的搜索索引、分词词表等。可以整个
  删掉，用到时重建；不进快照、不需要备份。真正算不回来的（模型判定结果、用户手动修改）放 Redis。034 启动时把
  旧位置 `thumb/fingerprints/` 一次性搬过来并删除旧目录。启动时（缓存不处于暂停）在后台删掉书库里已经没有的档案的指纹及重复页报告（一小时内写的不动）：没挂载期间删掉的档案，
  删的是容器内部那份，挂回原来的目录后靠这一步清掉。缓存目录没挂载且管理员没表态时，指纹的生成全部暂停
  （`storage_warnings::hold_cache_work_if_unmounted`，`POST /storage/cache-unmounted` 放行，可选记住）。
- **临时目录**有容量上限（`tempmaxsize`），会被清理，不要放需要保留的东西。
- **转交分卷解压**（039）：一个条目的分卷下完后在 `<temp>/handoff/<队列项>/` 里合并解压（`parts/` 放按真名链接的分卷，
  `out/` 放解压结果），入库成功或删除该行后整个目录删掉；失败时分卷保留，重试只重下缺的分卷。
- **快速查看**（038）的会话只在服务进程内存里（`api::quick_view`，闲置 2 小时或重启即失效），不写 Redis；网页端的阅读地址是 `/quickview/<画廊网址>`，打开时向服务端要（或重新打开）这个网址的会话，所以刷新、重启后照样能读；取回的原始页放在 `<temp>/quickview/<会话>/`（所有会话合计只留最近 100 张），转码结果和普通页面一样进 `resize_page/`，看过的页优先从转码结果出，都计入 `tempmaxsize`。

---

## 4. 核心数据结构

```mermaid
erDiagram
    ARCHIVE ||--o{ STAMP : "stamp_ids"
    ARCHIVE ||--o{ BOOKMARK : "按 档案ID:页"
    ARCHIVE }o--o{ CATEGORY : "成员"
    ARCHIVE }o--o{ TANKOUBON : "成员，有序"
    ARCHIVE ||--o| FINGERPRINTS : "cache/fingerprints"
    ARCHIVE ||--o| SIDECAR : "书库 <id>.json"
    ARCHIVE ||--o{ VERSION_HISTORY : "版本链"
    BOOKMARK ||--o| PAGE_IDENTITY : "anchor"
    STAMP ||--o| PAGE_IDENTITY : "anchor"
```

### 4.1 档案记录（db0，键 = 档案 ID）

Rust 结构 `lanrurugi_core::entities::Archive`，读写在 `storage::repository::ArchiveRepository`。
字段名沿用旧版的 Redis Hash 字段：

| 字段 | 含义 |
|---|---|
| `name` / `title` / `file` | 原文件名 / 标题 / 文件路径 |
| `tags` | 标签；每个标签带"是否手动添加"标记（`TagList`）。`date_added:`、`timestamp:` 只能有一个值，由 `TagList` 自己保证：新值替换旧值，读到多个只留最新 |
| `summary`、`toc` | 简介、目录 |
| `arcsize`、`pagecount` | 文件大小、页数 |
| `isnew`、`progress`、`lastreadtime`、`progress_pages` | 阅读状态（`progress` 是接着读的那一页） |
| `furthest_page` | 读到过的最远一页：只升不降，进度设为 0（标记为未读）时清掉；已读、读完、阅读百分比都按它（缺省时按 `progress`） |
| `stamps` | 本档案的图章键列表（JSON 数组） |
| `thumbhash`、`has_patch`、`has_duplicate_pages`、`corrupted_pages`、`heal_failed_at` | 缩略图、补丁、已发现重复页（`has:duplicate-pages`，检测到重复组但尚未删除覆盖时为 true）、损坏页、修复失败标记（`is:damaged`） |
| `blake3`、`primary_source` | 整文件指纹、主来源 |
| `replaced_at` | 最近一次覆盖旧版本的时间（`is:updated`，031） |
| `origin` | 来源（035，JSON）：上传 / 插件下载 / 订阅 / 分享导入 / 扫描 / 拆分 / 删除重复页重写生成（`deduplicated`），及各自的细节（原文件名、链接、插件、订阅名快照、匹配时间等）；入库时写一次，覆盖更新只在 `updates` 里追加；重复页重写会保留旧细节但以 `deduplicated` 作为新的起点。上线前的档案由启动后的一次性回填补上（`backfilled: true`）：依次查下载队列、分享导入记录、活动记录里的入库 / 覆盖更新 / 拆分生成记录，都查不到的留空 |

**改已有记录必须走 `update` / `update_then`**（按记录加锁、重读、只写改了的字段）；`create_or_replace`
只用于新记录或有意的整体替换。整体写入时，"没有值"的 `blake3` / `thumbhash` / `primary_source` /
`progress_pages` / `replaced_at` / `origin` 不会清掉已有值，`progress` / `furthest_page` 等阅读字段只在原来没有值时写入。详见 `docs/dev/data-writes.md`。

### 4.2 书签、图章与目录（031/035）

- **书签**：`LANRURUGI_BOOKMARKS`（db2）的一个字段，`<档案ID>:<页>` →
  `{"at":<秒>,"name"?:"…","anchor"?:{页身份}}`。只能经 `BookmarksRepository` 里那一个 Lua 脚本读改写，
  跨进程原子。
- **图章**：`STAMPS_<页>_<毫秒>` Hash（db0），字段 `content` / `position` / `icon` / `rect` /
  `archive_id`，另有可缺的 `anchor`。页号在键名里，档案记录的 `stamps` 列出它拥有的图章。
- **目录**：档案记录的 `toc` 是一个条目数组（035 起；此前是 `{页: 名字}` 对象，启动时先做快照、
  再由 `upgrade_toc_array` 一次性转换，运行时只读数组），每条 `{page, name, anchor?}`。锚点在添加/移动章节时后台补上，版本更新时与书签、
  图章走同一套重定位（`lanrurugi_anchoring::relocate`），跟着内容走的条目会带着新页号和新锚点写回。
- **页身份**（`lanrurugi_core::entities::PageIdentity`）：`name`（条目名）、`size`（字节数）、
  `sha1`、`phash`（图片特征：静图 `<原哈希>/<裁白边并均衡后的哈希>` 各 16 位十六进制，比较取两者中较近的；
  034 之前记下的只有原哈希，照样可比；动图 `a<帧数>:<4 个抽样帧哈希>`）。

### 4.3 页面指纹（031）

`<cache>/fingerprints/<ab>/<id>.json`，`lanrurugi_scanner::fingerprints::FingerprintStore`：

```json
{"v":1,"file_len":…,"mtime_ns":…,"pages":[{"name":"0001.jpg","size":…,"crc32":…,"sha1":"…","phash":"…"}]}
```

文件长度或修改时间对不上就整份作废。第一层（名、大小、CRC32）读 zip 中央目录不解压；SHA-1 与图片特征
按需算、算过即存。读它的：031 的页面换位，以及 034 的深度重复扫描。

档案内重复页检查（`api::duplicate_pages`）的完整报告另存 `<cache>/duplicate-pages/<ab>/<id>.json`，同样是
每档案一份的派生缓存：内容含缓存版本、档案文件长度/修改时间戳和 `ArchiveDuplicatePagesJson`（组、理由、页图像
信息）。命中条件为版本与文件长度/修改时间一致；首次检查后写入（原子替换），失效或缺失时重算。单行本不单独缓存，
每次按存活成员读取各自档案的缓存汇总；档案被删除/覆盖（`purge_one_archive`）时随指纹一起删除，启动时的后台
清理也同指纹一样移除书库已不存在的档案报告。

### 4.3a 重复扫描（024、034）

`api::duplicates`，在 `job-worker` 子进程里跑，结果写 `LANRURUGI_DUP_GROUPS`。

- **封面扫描**（默认）：每本封面缩略图一个 8×8 梯度哈希（`LANRURUGI_DUP_COVER_HASH`），8 段鸽笼分桶
  找阈值内的对，再按作者、标题、页数、卷号过滤后成组。
- **深度扫描**（`mode=deep`，034）：封面扫描之后加两个阶段。
  1. 指纹：每本读页面指纹第一层，并在 15%…90% 六处各取连续 3 页算图片特征（存进页面指纹）。
  2. 候选：至少 3 个「大小 + CRC32」相同的页（出现在超过 8 本里的页不算），或至少 2 个抽样页特征
     相近（7 段 9–10 位分桶，距离 ≤ 6 必定共享一段）。
  3. 核验：候选两本的全部页特征做不带宽限制的有序对齐，按对上的页数、覆盖率与在全书的分布判为重复、
     包含关系或无关。重复对作为页级边并入分组，不受卷号、作者等元数据过滤；包含关系各自成组，
     不做模型评审，界面不给删除建议。
- 清理过期分组时，新组继承旧组里同一本档案的保留/删除决定（`scan::inherited_decisions`）。

### 4.4 其它

| 结构 | 位置 | 说明 |
|---|---|---|
| `Category` | `SET_<id>`（db0） | 静态（成员列表）或动态（`search` 查询）；`pinned`、`visible_to_guest` |
| `Grouping`（单行本） | `TANK_<时间戳>`（db0，Zset） | 有序成员、标题、简介、标签、阅读进度。入库时间就是创建时间（`created_at`，没有就用 ID 里的时间戳），自己的标签里不存 `date_added:`/`timestamp:`（仓储层写入时去掉） |
| `JobStatus` | **内存**（`lanrurugi_core::jobs::JobRegistry`） | 后台任务；重启即清空，Jobs 页读它 |
| `DownloadQueueItem` | db2 | 下载队列行：状态、阶段耗时、插件、暂存文件 |
| `DiagnosticEvent` / `DiagnosticIssue` | db2 | 诊断事件与按指纹归组的问题 |
| `ActivityEntry` | db2 | 活动记录（谁、什么时候、对什么做了什么） |
| Sidecar | 书库 `<ab>/<id>.json` | 原文件名、大小、mtime、BLAKE3、主来源、页尺寸；Redis 丢了也能靠它重建 |

---

## 5. 流程

### 5.1 启动顺序

`crates/lanrurugi-server/src/main.rs` 的 `serve()`。原则：**会改数据格式、或要修复崩溃残留的步骤，
都在开始接请求之前做完**；要读大量文件的放到启动后的后台任务。

```mermaid
flowchart TB
    a["main：关透明大页、mimalloc 立即归还、安装位置"] --> b["连 Redis（全部分库）、建仓储"]
    b --> u["033 升级（同步，只跑一次）：<br/>需要时先写 pre-upgrade 快照，<br/>再转换 LANraragi 时代的格式"]
    u --> u2["目录对象转数组、章节代号、<br/>036 退役旧归组名单（同步，各只跑一次，先备份）"]
    u2 --> c["一次性修正（同步）：<br/>队列补字段、反向索引、has:source 索引、<br/>活动记录类型"]
    c --> d["建 AppState"]
    d --> e["崩溃残留修复（同步）：<br/>卡住的队列项、半途改名、僵尸记录、<br/>隐藏中的入库一律公开"]
    e --> f["后台任务（异步）：<br/>补页身份、补 is:updated、补主来源、<br/>推荐缓存重建、诊断库修复"]
    f --> g["定时器：订阅调度、队列孤儿清理、<br/>内存归还（5 分钟）、心跳"]
    g --> h["文件监视 + 启动扫描"]
    h --> i["开始接 HTTP 请求"]
    h --> r["启动扫描结束后：书库核对（后台），<br/>之后每天一次"]
```

**书库核对**（spec 036，`Library::reconcile`）：把全部派生数据（标题 / 摘要 / 标签索引、无标签、有来源、
新名单、档案→单行本反查表）与档案和单行本记录对比，逐本在记录锁下按此刻的记录重写；单行本里已不存在的
成员（不在回收站的）移除。一致时一条 info 日志；不一致时 warn 日志（成为遥测事件）加一条
`library.reconcile` 活动记录。折叠规则变了时它也就是整库重建。

### 5.2 下载入库

入口：`POST /api/download_url`（或下载队列"开始"），任务主体在 `crates/lanrurugi-api/src/plugins.rs`
（`run_managed_downloads` 及其调用方）。

```mermaid
sequenceDiagram
    autonumber
    participant U as 用户 / 订阅
    participant Q as 下载队列（db2）
    participant P as 下载插件（Deno）
    participant D as DownloadManager
    participant I as 入库 ingest.rs
    participant V as 可见性闸门（025）
    participant M as 元数据插件
    participant C as 覆盖与搬运（031）

    U->>Q: 入队（URL、插件、覆盖策略）
    Q->>P: execDownload：解析出真实下载地址
    P-->>D: downloads[]（URL、请求头、文件名）
    D->>D: 按域名并发/限速，流式下载到暂存目录，记进度
    D->>I: ingest_downloaded_file_held
    I->>I: 校验是不是档案、BLAKE3、按内容定 ID
    I->>V: mark_pending（先隐藏）
    I->>I: 移入 <ab>/<id>.<ext>，写记录、sidecar、索引、缩略图、指纹第一层
    I->>M: 跑启用的元数据插件（标签、标题、简介）
    I-->>D: 档案 ID（仍隐藏）
    D->>C: 是旧版本的新修订？（always_overwrite）
    C->>C: 读旧档案书签/图章/进度的页身份
    C->>C: 新档案原位接替旧档案在各单行本里的位置、章节名、封面来源
    C->>C: 新旧两版逐页按文件哈希比对，记下新版里内容不同的页
    C->>C: 删除旧档案（进回收站、写台账）
    C->>C: 四级重定位，把书签、图章、进度、分类写到新档案
    C->>C: 记 replaced_at，替换记录带 carryover 报告
    C->>V: publish（现在才可见）
```

要点：
- **先隐藏后公开**：从字节进入书库到元数据插件跑完、旧版本的书签图章搬完，搜索和阅读接口都看不到它
  （`api::visibility`）。任何提前退出都会经 `PendingGuard` 公开，重启时也会把残留的隐藏档案全部公开。
- **同内容同 ID**：ID 是内容哈希，重复下载同一个文件不会多出一本。
- 每个阶段的耗时记在队列行的 `phases` 里（029），队列页能看到排队、传输、入库各花了多久。
- **检查站点上的新版本**（`POST /archives/check_updates`，`api::revision_check`）：按需问，不定时。
  每个档案按**自己的** `source:` 查：版本链里比它新的版本已在库（特意保留的旧版）就直接答「新版已在库」、
  不问站点；否则交给声明了 `check_revisions` 能力的下载插件（SDK 2.4.0 `checkRevisions`，E-Hentai 一次
  `gdata` 查 25 个）。书库页只问有没有新版（缓存 1 小时、失败 5 分钟、查不到是 `unknown`，界面不把它当
  「已是最新」）；阅读页打开档案时请求带 `with_history`：后端先只做一次快速更新检查并立刻返回
  （站点报告 `has_other_revisions` 时 `versioned` 即为真，界面立刻显示更新组件），若本地还没有完整链，再在
  后台任务里让插件走完整版本链（不受 HTTP 请求断开影响，插件默认 30 秒超时放宽到 180 秒），经与
  「检查版本链」任务相同的 `version_chains::merge_reported_history` 写进
  `LANRURUGI_ARCHIVE_VERSION_HISTORY_<id>`；请求期间该条目带 `history_pending: true`，前端每 3 秒轮询
  检查结果、历史弹窗每 2 秒轮询 `/revisions`，拿到链后自动收起加载状态。已有完整链时不重复走站点。
  没有版本链（本地与站点都无历史）的档案，阅读页不显示更新组件。新版被删或进回收站后，旧版自动接替为要检查
  的那一版。点「下载新版本」只是把它加进下载队列，后面照常走上面的覆盖流程。
- **旧地址跟随**（`api::successors`）：新版覆盖、档案内去重、文件被改动后重新计算 ID、拆包删除源文件时，
  记下「旧 ID → 新 ID」，并把以前指向旧 ID 的记录一起改指新 ID，所以多次更新后任何旧 ID 都一步到最新。
  `GET /archives/{id}/metadata` 对已不存在的档案回 404 时附带 `successor`（`replaced` / `split` / `gone`，
  只列调用者能看的档案），阅读页、编辑页据此跳到新档案或列出拆出的各卷。
  这张表出现之前的替换，启动时从活动记录（含已归档的月份文件）按时间顺序补录一次
  （`successors::backfill_once`，完成标记 `LANRURUGI_ARCHIVE_SUCCESSORS_BACKFILL`）。
- **自动更新**（`api::auto_update`，`LANRURUGI_AUTO_UPDATES`）：每分钟一轮，到点的档案走上面的检查，
  有新版就入队并开始下载，写活动记录 `auto_update.start`；之后每轮看那一行队列是否结束，结束时写 `auto_update.finish`。
  手动开启、修改、关闭分别写 `auto_update.set` / `auto_update.off`（前后的检查时间）。
- **检查版本链**（`api::version_chains`，批量处理抽屉）：后台任务，按来源把档案分给声明了
  `check_revisions` 的下载插件，带 `with_history` 问站点有没有其他版本和完整版本链；本地没有或不全的
  版本链经 `version_chains::merge_reported_history` 补进 `LANRURUGI_ARCHIVE_VERSION_HISTORY_<id>`，
  每批之间停 5 秒。阅读页的后台版本链补全（`with_history`）复用同一个合并函数。
  每条自动更新保留最近 10 条历史（检查结果、开始下载、成功 / 失败及原因 / 取消），连续相同的检查结果合为一条并计数。成功后新版接替旧版，自动更新
  随之转到新版（`carry`）。
- **回收站里有同一个文件**：入库后若回收站还有同 ID（且整文件哈希一致）的条目，下载直接把旧记录合并进来
  （`api::recycle_merge`：只有旧记录有的标签、书签、分类、图章、进度、补丁文件补回，两边都有的以新的为准，
  标题只在新的只是文件名时用旧的），队列行注明；上传只在队列行上提示，由用户决定。合并后条目移出回收站。

- **插件之间转交**（039，`api::handoff`）：下载插件可以不返回 `downloads`，而返回 `handoff`（要交给别的插件的
  链接）或 `options`（先让用户选条目和下载源）。程序按 `url_pattern` 为每个链接找负责的下载插件（带它自己的
  `login_from`），每个条目建一行子项，原来那行变成组头（`handed_off`），组记录复用 `upload_folders`（`kind=handoff`，
  最后一项完成时可建单行本）。只转交一层。`options` 让那一行停在 `awaiting_selection`，`GET/POST
  /download_queue/{id}/selection` 读可选项（程序自己判断各下载源可不可用、哪些条目已在书库）并带着选择再调一次插件；
  插件设置开了自动选择时按下载源优先级直接选。子项启动时逐个分卷向网盘插件换真实地址（失效链接换镜像，
  自动选择的子项镜像用尽再换下一个源），多分卷或带密码的条目下完用 7-Zip 合并解压后入库，档案来源记为
  `<作品页>#<条目键>`。登录凭据过期时插件返回 `relogin`，程序清掉登录缓存重登一次。

### 5.3 上传入库

`crates/lanrurugi-api/src/upload.rs` 的 `upload_archive`：和下载共用 `catalogue_staged_file`，区别是
入库时**不跑**元数据插件（`Publication::AfterUploadPass`），等用户在上传表单里填的标题、标签保存后
再跑一轮插件，然后才公开。

### 5.4 文件监视与启动扫描

`crates/lanrurugi-scanner/src/watcher.rs`（`notify` 监视书库）与 `full_scan.rs`：

```mermaid
flowchart LR
    f["书库里出现新文件"] --> w["watcher：过滤扩展名，<br/>排除 thumb 与回收站目录"]
    w --> s["等文件写完（wait_until_stable）"]
    s --> l["按内容加锁（content_lock）"]
    l --> p["pipeline::ingest_file_with_policy<br/>算 ID、经书库写记录与索引、缩略图"]
    p --> m["自动运行的元数据插件"]
```

### 5.5 阅读取页

`GET /api/archives/{id}/page?path=…` → `archives.rs` 的 `serve_page`：同一页的并发请求合并成一次
（`page_flight_key`），从档案里读出条目（zip 走中央目录随机读；电子书交给 book-worker 渲染；补丁页从
`.patch.zip` 读），按客户端需要缩放或转码（动图有单独的保帧路径，`scanner::animation`），然后预热相邻页
（`warm_neighbours`）。单行本由前端按成员拼成连续页，取页时换算成成员的本地页号。

### 5.6 搜索

`GET /api/search` → `api::search` → `lanrurugi_search::engine::search`：

```mermaid
flowchart LR
    q["查询字符串"] --> g["grammar：分词、引号、括号、<br/>命名空间、$ 精确、- 排除"]
    g --> e["engine：每个词求候选集"]
    e --> t["标签 → INDEX_*"]
    e --> ti["裸词 → 标题 / 摘要索引"]
    e --> a["is: / has: / in: / size: …<br/>读档案记录或索引集合"]
    t & ti & a --> c["求交 / 并 / 差"]
    c --> v["去掉隐藏中的档案（025）<br/>访客限制到可见分类（007）"]
    v --> o["排序、分页"]
```

**合并单行本（`groupby_tanks`）的行按单行本现算**（`grouping::TankView`，一次 `KEYS` 加一个 pipeline）：
没有单行本列着的档案单独成行，每个单行本自己一行（空的也是）。原来的 `LRR_TANKGROUPED` 名单由十来处代码
各自增删、从不核对，曾让 64 本档案在默认搜索中永久消失，036 起删除（首次启动时备份并报告）。

`is:` 系列在 `engine.rs` 的 `state_filter`，例如 `is:damaged` 读 `heal_failed_at`、`is:updated` 读
`replaced_at`。`origin:upload|download|subscription|share|scan|split|deduplicated` 在 `origin_filter`，读 `origin` 的
`kind`；来源留空的旧档案哪个值都不匹配。只有空格分隔条件，逗号是普通字符，只有 `origin:` 在自己的值里把它读成
列表（`origin:download,upload` 表示任一种）。逗号原来也是分隔符，已存的动态分类条件和搜索历史在启动时由
`upgrade_search_commas` 一次性改成空格（先整库快照，引号内和 `origin:` 列表不动，完成标记
`LANRURUGI_SEARCH_COMMAS_V1`）。

**打开书库页时的第一次搜索嵌在页面里**（`lanrurugi-server/src/initial_search.rs`）。服务器返回 `/` 的
`index.html` 时，先把页面主体发出去，同时在内部把 `/api/search` 跑一遍：带着原请求的 cookie 和客户端
地址，经过同一套鉴权、路由策略和访客限制，等同于浏览器自己发的请求。结果作为
`<script id="lrr-initial-search" data-path="…">` 追加在页面末尾。搜索参数由地址栏加上 `lrr_library`
cookie 算出：前端把本地存储里的排序、隐藏已读、单行本归组同步到这个 cookie（`syncLibraryCookie`）；
地址栏里的关键字用 `lanrurugi_search::clean_query` 清理，它是前端 `cleanSearchQuery` 的移植，两边共用
`crates/lanrurugi-search/tests/fixtures/clean_query_cases.json` 这份测试样例。前端的 `useSearch` 只在
自己要发的地址与 `data-path` 完全一致时才使用嵌入的结果（`takeInitialSearch`），否则照常请求，所以
两边算法不一致只会让页面变慢，不会显示错误的结果。没有这个 cookie、搜索失败或超过 3 秒时，页面末尾
不附带数据。页面标题同样由服务器直接写成"站点标题 - 关键字"。

### 5.7 书签与图章

```mermaid
flowchart TB
    subgraph create["新建"]
        c1["POST 书签 / 图章"] --> c2["写记录（书签走 Lua upsert）"]
        c2 --> c3["后台：从指纹库取该页身份<br/>（名、大小、SHA-1、图片特征）"]
        c3 --> c4["set_anchor 写回"]
    end
    subgraph replace["档案被新版本覆盖（5.2）"]
        r1["capture：读旧档案书签、图章、进度<br/>及其页身份（过期则按旧文件重抓）"] --> r2["relocate 四级判定"]
        r2 --> r3["① 内容：大小分组 → SHA-1"]
        r3 -- 没找到 --> r4["② 图片特征：原页号 ± 页数差+5 内，<br/>距离 ≤6 且明显最像"]
        r4 -- 没找到 --> r5["③ 文件名：两边都唯一"]
        r5 -- 没找到 --> r6["④ 页号：仅页数不变时"]
        r6 -- 没找到 --> r7["丢弃并计数"]
        r3 & r4 & r5 & r6 --> r8["写到新档案，带新页身份"]
    end
    subgraph patch["补丁使某页不可读"]
        p1["patch_provenance：按页号平移"] --> p2["书签 put（身份随页走）、图章改键"]
    end
```

实现：`api::page_relocate`（判定）、`api::archive_replace`（共享的继承/搬运；修订替换由
`api::revision_carryover` 调用，`api::duplicate_pages` 删除重复页覆盖档案也走同一套）、
`api::page_identity_jobs`（启动后补身份）、`storage::bookmarks`。档案内重复页检查（`api::duplicate_pages`）先按字节（大小/CRC/SHA-1）找出完全相同页，再对其余页用 031 指纹的感知哈希（普通/等化归一化取较近，距离 ≤2）找不同分辨率或压缩的同一页；页面视觉指纹类型与距离统一在 `lanrurugi_scanner::picture::Picture`，哈希计算在 `lanrurugi_imgcompare::alignment`。手动比较与深扫的页序列对齐也共用 `lanrurugi_imgcompare::alignment` 的阈值/`distinct_matches`（手动比较 `align_with_rescue`，深扫全长对齐 `align_max_matches`）。每组记录判定理由（`identical_bytes` / `same_picture`），并附分辨率、格式、色域/位深、清晰度/噪点/对比度、DPI 与扫描件标记；`same_picture` 组按图像质量（像素数 × 清晰度、噪点惩罚）推荐保留页，同分取页序前者。删除重复页后，阅读器不整页重载：
单档案预取新记录与页后替换当前历史记录并带 `overview=1` 重开概览，单行本保持路由、把新成员页写入缓存并刷新概览。

### 5.8 删除与回收站

所有删除走 `archives.rs` 的 `purge_one_archive`，用 `PurgeOptions`（`SINGLE` / `CLEAN` / `SUPERSEDED` /
`AFTER_RECYCLE`）决定细节：

```mermaid
flowchart LR
    d["删除请求 / 清理 / 被新版本取代"] --> j["写删除台账（028）"]
    j --> r["删记录、索引、书签、图章、<br/>filemap、下载来源"]
    r --> f["文件进回收站或删除，<br/>补丁、sidecar、缩略图、指纹"]
    f --> a["活动记录"]
```

回收站保留期内可以恢复（标签、简介、进度、`replaced_at` 随快照回来）；库里已经又有同一个文件时不能
恢复，但可以把记录合并到库里那本（`POST /recycle-bin/{id}/merge`，规则见 5.2）；一次删除超过四分之一会先拦下来
要求确认（028）。规则详见 `docs/dev/deletion-safety-net.md`。

### 5.9 订阅

`api::subscriptions::runner::scheduler_loop` 是唯一的调度者：到期的订阅交给 `run_check`，用 discovery
插件取候选，按规则判定（`matcher.rs`），通过的入下载队列，之后走 5.2。被规则拒绝的是"暂定"，7 天内
每轮会重新判定。

### 5.10 后台任务与内存归还

- 任务登记在内存里的 `JobRegistry`（`lanrurugi_core::jobs`），Jobs 页读它；重启即清空，持久化的状态
  （下载队列、扫描结果）各自存在 Redis。
- 一次性的批量重任务在**子进程**里跑（032，`crates/lanrurugi-api/src/job_worker.rs`）：坏档扫描、重复档案
  扫描、BLAKE3 补算、页面指纹补算、缩略图全量重生成。主进程照常在 `JobRegistry` 建任务，再启动
  `lanrurugi-server job-worker`；子进程只连 Redis、建仓储和目录（`JobContext`），不建 `AppState`。
  stdin 第一行是任务描述，之后的 `cancel` 行或 stdin 关闭（主进程没了）都让它停下；stdout 每行一条
  JSON 消息（进度、阶段、通知、心跳、结果、错误），日志走 stderr 转记到主进程。60 秒没有任何输出就杀掉。
  子进程启动失败或设了 `LANRURUGI_JOB_WORKER=0` 时，同一份逻辑改在主进程里跑。恢复闸门由主进程看守，
  关上时向子进程发取消。
- CPU 重活用自己的 rayon 线程池，最多占约 30% 核心（`recommend_precompute::precompute_worker_budget`），
  后台任务再用 `LoadThrottle` 在主机繁忙时退让。
- 内存：全局分配器是 mimalloc（计数包装 `resources::memory::TrackedMimalloc`）。mimalloc 把释放的页留在
  用过它的线程名下，别的线程碰不到，所以归还分几处做：
  - 启动时把"延迟归还"设为 0：页一回到公共区域就立即还给系统（`return_memory_promptly`）；
  - Tokio 线程空闲时回收自己的空页（每线程最多每秒一次），退出前再强制回收（`main.rs` 的运行时钩子）；
  - 共用 rayon 池在任务结束时让每个线程各回收一次（`core::concurrency::release_pool_threads`），任务自建的
    临时池在线程退出时回收（`exit_handler`）；
  - 任何任务结束（`jobs::set_job_end_hook`）和每 5 分钟，再在当前线程强制回收一次。

  `core::memory::release_free_heap` 里的 `malloc_trim` 只回收 glibc 自己的 arena，对 mimalloc 无效，
  所以图片任务空闲后的那条路径在服务端属于空操作：它现在按实测的 RSS 变化决定日志（只有真的降了才写
  "returned free heap to the OS"，否则只记 debug 的「没有变化」），真正的归还仍然靠上面的 per-thread 回收。

  `/resources` 页面能看到程序自己"正在使用"的量、"C 库在用与空闲"、mimalloc 区域的常驻量和线程栈。
- mimalloc 以 `override` 方式编译：服务里的 C 库（libarchive、libwebp、OpenSSL、libxml2 等）的 `malloc`
  也走 mimalloc，上面的回收一并覆盖它们，不再积在 glibc 的线程内存池里。Deno 与 book/gpu/embed worker
  是别的程序，不受影响；`job-worker` 与主服务是同一个程序，同样如此。
- 插件的常驻 Deno 进程（每个插件一个）闲置 15 分钟就停掉（`pool::IDLE_WORKER_TIMEOUT`，每分钟检查一次），
  下次调用再启动；连续调用中的插件不受影响。
  插件进程以 `--v8-flags=--expose-gc` 启动，调度器在手头的请求全部结束时做一次垃圾回收：V8 不会自己缩回
  解析页面时长大的堆（实测 1500 次抓取+解析后 95 MiB 不降，每次回收后 24 MiB，每次约 1 毫秒）。
- Tokio 工作线程数 = 核心数，限在 2～8：请求以 I/O 为主，CPU 重活在各自受限的线程池里；每个工作线程会
  一直占着用过的栈（约 1 MB）。
- 服务端错误上报（Sentry）只给错误级别的事件附调用栈，警告不附；每个事件处理完就清掉 `backtrace` 的符号
  缓存（`diagnostics::init_server_capture`）。解析调用栈会把程序的符号表（debug 构建是全部调试信息）读进
  堆里，`backtrace` 原本永久保留：debug 构建里这份缓存约 500 MB，是"在用"里最大的一块。

**查"在用"涨在哪里：抽样堆分析**（`resources::heap_profile`）。设 `LANRURUGI_HEAP_PROFILE=1`（或平均抽样
间隔，单位 KiB）后，计数分配器从 `main` 第一行起大约每分配 512 KiB 抽样一次，记下调用栈，释放时移除；
每 15 分钟（`LANRURUGI_HEAP_PROFILE_EVERY_SECS` 可改）把"仍占着的内存按调用栈汇总"写到
`<日志目录>/heap-profile/heap-<时间>.json`，保留最近 48 份。函数名由服务进程自己启动的
`lanrurugi-server heap-symbolize` 子进程解析，所以符号表不进主进程的堆；子进程失败时保留
`.raw.json`（`文件+偏移` 形式），之后可以手动再解析。报告里的 `sampled_bytes` 与 `in_use_bytes` 应当接近
（开发环境实测误差约 3%）；比较相隔一段时间的两份报告，涨出来的调用栈就是持有新增内存的代码。关闭时
每次分配只多一次原子读取。

### 5.11 存储格式变更（约定）

宪法 2.0.0 Principle I。改 Redis 里某类数据的格式时：
1. 新版本**启动时、接请求前**一次性把旧数据全部转成新格式；转换前先写一份全量快照（`snapshots::take_full_backup_in`），
   不在 Redis 里另留备份键；
2. 运行时代码只认新格式，不保留"读时两种都认"的分支；
3. 需要读大量文件的补算放到启动后的后台任务，自动跑一次，完成后写标记；必须在扫描器启动前完成的（如档案 ID）
   例外，放在接请求前；
4. 退回旧版的唯一途径是恢复那份快照，在发版说明里写明。

例：033 升级（`lanrurugi-server/src/upgrade_033.rs`：逗号标签 → JSON、031 之前的书签、LANraragi 算法的档案 ID、
只为兼容存在的键；完成后写 `LANRURUGI_UPGRADE_033`）、诊断库修复（`DiagnosticsRepo::repair_once`）。

例外：**纯派生缓存**（全部内容可由配置与库重算）不写快照，转换时无法解析的单个键直接丢弃，由后台补算重建；
旧版本读到不认识的格式只会当作缓存未命中重算，恢复快照没有意义。例：旧版本的推荐 Top-N 表
（`recommend_cache::drop_topn_lists` 启动时整体 `UNLINK`，完成后写 `LANRURUGI_RECOMMEND_TOPN_DROPPED`）。

---

## 6. 并发与资源约束

| 约束 | 在哪 | 为什么 |
|---|---|---|
| 改记录用 `update`（按记录加锁、只写改动字段） | `storage::repository`、`record_lock.rs` | 避免用旧快照覆盖别人刚写的值（#302） |
| 同内容入库串行（`content_lock`） | `scanner::pipeline` | 同一文件不会被两条路径同时入库 |
| 入库期间隐藏（`PENDING_VISIBILITY`） | `api::visibility` | 没跑完插件、没搬完书签的档案不能被看到 |
| 书签只经一个 Lua 脚本写 | `storage::bookmarks` | 改名和搬运并发时不互相覆盖，跨进程有效 |
| rayon 并行 ≤ 约 30% 核心 + `LoadThrottle` | `recommend_precompute.rs` 等 | 不抢前台 |
| 插件：每个命名空间一把锁、临时声明进程有上限 | `lanrurugi_plugin::pool` | 一个插件等站点时不拖住别的插件（029） |
| 写入书库目录走 `fsutil::in_dir` | `storage::fsutil` | 并发清理可能删掉分桶目录 |
| 子进程（book / gpu / embed / Deno）都有池和超时 | 各自 crate | 一次崩溃只影响一次调用 |
| 批量重任务在 `job-worker` 子进程里跑 | `api::job_worker` | 峰值和碎片不留在主进程，崩溃不连累服务（032） |

# Research: 快速查看第三方画廊

## 0. 真实站点实测（2026-12-21）

地址取自开发库档案的 `source:` 标签（187 个），不写进仓库。

| 项 | 结果 |
|---|---|
| chaika `/archive/<id>/download/` HEAD | 200，跳转到 `panda.chaika.moe`，`Accept-Ranges: bytes`，`application/vnd.comicbook+zip`，95 MB |
| chaika 末尾 64 KB `Range: bytes=-65536` | 206，含 EOCD；约 1.3 s |
| chaika 中段任意 64 KB | 206；约 1.3 s |
| chaika 两次请求的跳转地址 | 相同（稳定） |
| E-Hentai 画廊页 | 0.33 s；每页列 20 个查看页链接（8 页、38 页两本） |
| E-Hentai 查看页 | 约 0.32 s |
| E-Hentai 图片（H@H 节点） | 0.34–1.13 s，webp，27–296 KB；部分节点支持 Range |
| E-Hentai 平均每页（查看页 + 图片） | 0.72–1.04 s |
| `.env.local` 的 `TEST_REAL_EHENTAI_GALLERY_URL` | 画廊已下架（Gallery Not Available），`TEST_REAL_DOWNLOAD_URL` 未设 |

## 1. zip 按段读取

- **Decision**: 把 `archive_format::ZipIndex` 改为对任意 `Read + Seek` 泛型，新增 `zip_pages_from` / `zip_entry_from` /
  `zip_entry_span_from`；远程一侧实现「稀疏文件」：已取的段放在有序表里，读到没取的位置时返回带
  `NeedRange { offset, len }` 的 `io::Error`；异步驱动捕获后按段请求补齐、在 `run_blocking` 里重试（上限 16 次）。
  打开时先取末尾 `min(len, 66 KB)` 覆盖 EOCD（最大注释 64 KB + 22），目录超出时由缺段机制补取。
  读某页前先用目录里的 `header_start`、名字长度、额外字段长度、压缩后大小估出整段，一次请求取完（再加 4 KB 余量）。
- **Rationale**: zip64、各种额外字段、非 UTF-8 文件名、图片过滤与自然排序全部沿用入库时的同一份代码，FR-009 天然成立；
  不需要阻塞版 HTTP 客户端。
- **Alternatives**: 自己写 EOCD/目录解析（重复且难保证和入库一致）；启用 reqwest blocking（新特性、在阻塞线程里做网络）；
  顺序流式解压（跳页慢，实测服务器已支持 Range，暂不需要）。

## 2. 插件契约

- **Decision**: 可选导出 `openGallery(args)`、`resolvePage(args)`，在 `pluginInfo().capabilities` 里声明 `"quick_view"`；
  仅 `download` 类插件参与；参数沿用 `execDownload` 的 `url`/`customargs`/`user_agent_cookies`/`user_agent_headers`。
  `pages` 三种：`list`（每页地址）、`lazy`（页数 + 可选 `state`，宿主逐页调 `resolvePage`）、`archive`（zip 地址）。
- **Rationale**: 与 `check_revisions` 同样的声明方式；宿主不按插件名分支；登录沿用 `login_from`。
- **Alternatives**: 新插件类型 `reader`（要重复声明网址规则和登录，插件作者要维护两个文件）。

## 3. E-Hentai 逐页解析

- **Decision**: `openGallery` 取画廊第一页，读总页数与每页链接数，`state` 带第一页的查看页链接；`resolvePage(index)` 算出
  该页在第几个画廊分页（`?p=`），取该分页（插件模块内按画廊缓存）、再取查看页里的 `<img id="img">` 地址返回。
  内容警告页加 `nw=always` 重试。
- **Rationale**: 首页只要「画廊页 → 查看页 → 图片」三次请求；跳页最多多一次画廊分页请求。

## 4. 页面转码复用

- **Decision**: 从 `fetch_page` 拆出 `render_raw_page`（拿到原始字节之后的全部逻辑）和 `serve_page` 尾部的
  `page_response`；请求参数解析拆成 `PageRequest`。快速查看的取页处理函数：取原始字节（缓存或站点）→ `render_raw_page`
  → `page_response`，同样经 `page_singleflight` 合并。`mark_page_corrupted` 对 `QV` 编号直接返回。
- **Rationale**: 阅读器拿到完全相同的响应头（尺寸、转码格式、预览尺寸），文件信息条、预览占位、转码缓存都照常工作。

## 5. 会话与回收

- **Decision**: 进程内 `Mutex<HashMap<String, Arc<Session>>>`；同一用户同一地址复用会话；后台任务每 10 分钟清掉闲置超过 2 h
  的会话并删除其目录；首次建会话时清空上次进程遗留的 `<temp>/quickview/`。原始缓存目录同时加入 `tempmaxsize` 回收清单。
- **Rationale**: 会话不需要跨重启；不改 `AppState` 构造（大量测试依赖）。

## 6. 并发与限速

- **Decision**: 取图前按插件的有效域名规则（声明 + 用户覆盖，与下载同一个 `resolve_domain_rules`）求出该主机的
  `max_concurrent`，取 `min(它, 3)` 作为每个规则键的信号量（进程内共享）；逐页模式下插件调用本身按命名空间串行（插件池已保证）。
- **Rationale**: 不与正式下载共用同一组许可（快速查看不应占满下载队列），但遵守站点上限。

## 7. 前端

- **Decision**: `lib/quickView.ts` 提供 `isQuickViewId`、`archiveApiBase(id)`；`useArchiveMetadata`/`useArchivePages`/缩略图 hook
  按编号选 `/archives` 或 `/quickview`；阅读器在快速查看时给书签、图章、进度、阅读统计、推荐、翻译、分类等 hook 传 `null`
  并隐藏对应按钮；顶部显示「快速查看」标记与「保存到书库」（调用已有的下载队列接口）。入口放上传页的下载地址区域。
- **Rationale**: 阅读器改动集中在一处开关；页面地址本来就来自 `/files` 的返回值。

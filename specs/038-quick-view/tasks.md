# Tasks: 快速查看第三方画廊

**Input**: `specs/038-quick-view/`（plan.md、spec.md、research.md、data-model.md、contracts/）

## Phase 1: Setup

- [x] T001 登记 `crates/lanrurugi-api/src/quick_view/cache.rs` 为 `fs-write` 所属模块 in `scripts/resource-access/owners.toml`

## Phase 2: Foundational（所有用户故事的前提）

- [x] T002 `ZipIndex` 改为对 `R: Read + Seek` 泛型，`open` 返回带 io 错误的 `Result`；新增公开的 `zip_pages_from`、`zip_entry_from`、`zip_entry_span_from` 与 `ZipSourceError`（文件路径版本行为不变） in `crates/lanrurugi-scanner/src/archive_format.rs`
- [x] T003 [P] 单元测试：内存 zip 经泛型接口列页顺序与 `list_pages` 一致、读条目字节一致、加密条目报不可读 in `crates/lanrurugi-scanner/src/archive_format.rs`
- [x] T004 从 `serve_page`/`fetch_page` 拆出 `PageRequest::from_request`、`render_raw_page`、`page_response`；`mark_page_corrupted` 对 `QV` 编号直接返回 in `crates/lanrurugi-api/src/archives.rs`
- [x] T005 [P] 插件池加 `open_gallery`、`resolve_page`（超时同 `DEFAULT_TIMEOUT`） in `crates/lanrurugi-plugin/src/pool.rs`
- [x] T006 [P] 分派 `open_gallery` / `resolve_page`（无导出返回 `null`） in `crates/lanrurugi-plugin/dispatcher/dispatcher.ts`
- [x] T007 [P] SDK 类型与 JSDoc（`QuickViewArgs`、`QuickViewGallery`、`QuickViewPageRef`、`capabilities: "quick_view"`），`SDK_VERSION` 升小版本 in `crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts`
- [x] T008 `quick_view_plugin_for(url)`（`download` 类且声明 `quick_view`，按域名匹配）、`quick_view_open`、`quick_view_resolve`（经 `with_login_cookies`） in `crates/lanrurugi-api/src/plugins.rs`

## Phase 3: User Story 1 — E-Hentai 快速查看（P1）🎯 MVP

**Goal**: 粘贴画廊地址，阅读器直接读。**Independent Test**: quickstart 场景 1。

- [x] T009 [US1] 会话表、编号、复用、闲置回收任务、遗留目录清理 in `crates/lanrurugi-api/src/quick_view/mod.rs`
- [x] T010 [P] [US1] 原始页面缓存读写删（原子写） in `crates/lanrurugi-api/src/quick_view/cache.rs`
- [x] T011 [US1] 取页：List/Lazy 两种来源、并发闸门（`min(域名规则, 3)`）、单页失败只报该页 in `crates/lanrurugi-api/src/quick_view/source.rs`
- [x] T012 [US1] 路由与处理函数：POST 建会话、metadata、files、page（经 `page_singleflight` → `render_raw_page` → `page_response`）、thumbnails、thumbnail、DELETE in `crates/lanrurugi-api/src/quick_view/mod.rs`，并在 `crates/lanrurugi-api/src/lib.rs` 挂载
- [x] T013 [US1] `route_policy.csv` 增加 `/api/quickview*`：仅 `session` in `crates/lanrurugi-api/policy/route_policy.csv`
- [x] T014 [P] [US1] 单元测试：会话编号格式、页面名反查、闲置判定、路由策略拒绝令牌与访客 in `crates/lanrurugi-api/src/quick_view/mod.rs`
- [x] T015 [US1] E-Hentai 插件实现 `openGallery`（lazy）与 `resolvePage`，声明 `quick_view` in `plugins/download/ehentai.ts`
- [x] T016 [P] [US1] `isQuickViewId`、`archiveApiBase`、`archiveThumbUrl` in `apps/frontend/src/lib/quickView.ts`
- [x] T017 [US1] `useArchiveMetadata`、`useArchivePages`、`usePageDimensions`（快速查看时不请求）按编号选接口；`useStartQuickView` in `apps/frontend/src/api/hooks.ts`；概览分页取缩略图 in `apps/frontend/src/hooks/usePaginatedOverview.ts`
- [x] T018 [US1] 阅读器快速查看模式：入库功能的 hook 传 `null`、隐藏对应按钮、不保存进度与阅读统计、缩略图地址走 `archiveThumbUrl`、顶部「快速查看」标记 in `apps/frontend/src/pages/Reader/Reader.tsx`、`apps/frontend/src/pages/Reader/ArchiveOverviewOverlay/ArchiveOverviewOverlayPanel.tsx`、`PageLightbox.tsx`
- [x] T019 [US1] 上传页「快速查看」入口（common-ui `Input` + `Button`，错误按 `code` 翻译） in `apps/frontend/src/pages/Upload/UploadPage.tsx`
- [x] T020 [P] [US1] 文案 zh/en/ja in `apps/frontend/src/i18n/locales/{zh,en,ja}.json`

## Phase 4: User Story 2 — 保存到书库（P1）

- [x] T021 [US2] ~~`POST /api/quickview/{id}/save`~~ 改为前端直接调用现有 `POST /api/download_queue`（见 contracts/api.md「保存到书库」），服务端不需要新接口
- [x] T022 [US2] 阅读器「保存到书库」按钮（已加入后禁用） in `apps/frontend/src/pages/Reader/Reader.tsx`、`apps/frontend/src/api/hooks.ts`

## Phase 5: User Story 3 — chaika zip 按段读取（P2）

- [x] T023 [US3] 稀疏文件与按段补齐驱动（末尾段、目录常驻、每页整段一次取回、不支持 Range/非 zip/加密 → unsupported） in `crates/lanrurugi-api/src/quick_view/remote_zip.rs`
- [x] T024 [P] [US3] 单元测试：稀疏文件缺段报告与补齐后读取结果等于完整读取 in `crates/lanrurugi-api/src/quick_view/remote_zip.rs`
- [x] T025 [US3] Archive 来源接入取页与会话（页面名为条目名） in `crates/lanrurugi-api/src/quick_view/source.rs`
- [x] T026 [US3] chaika 插件实现 `openGallery`（archive），声明 `quick_view` in `plugins/download/chaika.ts`

## Phase 6: User Story 4 — 保护（P2）

- [x] T027 [US4] 回收清单加入 `quickview` in `crates/lanrurugi-api/src/download_manager/ingest.rs`
- [x] T028 [US4] ~~阅读器预取窗口取 2~~ 改由服务端闸门约束：预取请求照常发出，但取图并发 ≤ min(插件规则, 3)，超出的在服务端排队，阅读器不用改

## Phase 7: Polish

- [x] T029 [P] 接口文档 in `docs/api/sidecar/quick-view.yaml`，运行 `mise run docs-sdk`
- [x] T030 [P] `docs/architecture.md` 记会话表与 `<temp>/quickview/`；README「能做什么」加一条
- [x] T031 `mise run check-crate -- lanrurugi-scanner lanrurugi-plugin lanrurugi-api`、前端 eslint
- [ ] T032 dev 容器重建后按 quickstart 场景 1–5 实测

## Dependencies

- T002 → T023/T025；T004 → T012；T005–T008 → T009–T015；T016 → T017 → T018。
- US1 完成即 MVP；US2 依赖 US1 的会话；US3 依赖 T002 与 US1 的路由；US4 可在 US1 之后任意时间。

## Parallel Example

T005、T006、T007 互不相干可并行；T010、T014、T016、T020 可与各自故事内的主任务并行。

## Implementation Strategy

先做 Phase 2 与 US1（E-Hentai 能读），再 US2、US3，最后保护与文档。

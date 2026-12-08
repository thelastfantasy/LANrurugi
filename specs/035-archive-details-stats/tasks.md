# Tasks: 档案/单行本详情与阅读统计

**Input**: `specs/035-archive-details-stats/`（spec.md、plan.md、research.md、data-model.md、contracts/api.md、quickstart.md）

**Tests**: 只为纯函数写单测（来源模型、身份键、窗口日期、单行本页码换算、CSV 生成、前端停留计时）；端到端按 quickstart.md 在开发环境实测。

## Phase 1: Setup

- [x] T001 在 workspace `Cargo.toml` 与 `crates/lanrurugi-api/Cargo.toml` 加 `rust_xlsxwriter` 依赖
- [x] T002 [P] 在 `crates/lanrurugi-storage/src/keys.rs` 加 `READSTAT` 键名函数与 `ORIGIN_BACKFILL_MARKER_KEY`

## Phase 2: Foundational

- [x] T003 新建 `crates/lanrurugi-core/src/origin.rs`（`ArchiveOrigin`、`OriginKind`、`OriginUpdate`、`ArchiveOrigin::scan(at)`、`record_update`）并在 `crates/lanrurugi-core/src/lib.rs` 导出，附单测
- [x] T004 `crates/lanrurugi-core/src/entities.rs` 的 `Archive` 加 `origin: Option<ArchiveOrigin>`；补齐全部构造处（`..` 无法用时逐处加 `origin: None`）
- [x] T005 `crates/lanrurugi-storage/src/repository.rs`：`stored_fields` 写 `origin`，`create_or_replace` 收到 `None` 时保留，读取解析 `origin`
- [x] T006 新建 `crates/lanrurugi-storage/src/read_stats.rs`：Lua 写入（访客上限 50、日键 TTL 35 天）、按日期列表读取并求和、全部时间读取、`move_to`（覆盖更新）、`forget`（永久删除）、`clear_guests`；在 `lib.rs` 导出

## Phase 3: User Story 1 — 来源（P1）

- [x] T007 [US1] `crates/lanrurugi-scanner/src/pipeline.rs`：`IngestOptions.origin: Option<&ArchiveOrigin>`，新建档案写入，缺省 `scan`
- [x] T008 [US1] 新建 `crates/lanrurugi-api/src/origin.rs`：由队列条目构造来源（上传/下载/订阅含订阅名快照/分享导入），`GET /archives/{id}/origin`、`GET /tankoubons/{id}/origins`
- [x] T009 [US1] `crates/lanrurugi-api/src/download_manager/ingest.rs`：`ingest_staged_download` 用 `ingest_clock::queue_item_id()` 取条目，把来源传进 `IngestOptions`
- [x] T010 [P] [US1] `crates/lanrurugi-api/src/archive_split.rs`：拆分产物记 `split` 与 `split_from`
- [x] T011 [US1] `crates/lanrurugi-api/src/revision_carryover.rs`：覆盖更新时把旧来源复制到新档案并追加 `updates`
- [x] T012 [US1] `crates/lanrurugi-api/src/origin.rs` 回填：队列条目 → `archive.ingest` 活动记录，标记键，分批；在 `crates/lanrurugi-server/src/main.rs` 启动后台运行
- [x] T013 [US1] 路由挂载与 `crates/lanrurugi-api/policy/route_policy.csv` 拒绝 `token_guest`/`guest_visitor`
- [x] T014 [P] [US1] 前端 `apps/frontend/src/api/{types.ts,hooks.ts}`：`ArchiveOrigin` 类型、`useArchiveOrigin`、`useTankoubonOrigins`
- [x] T015 [US1] 新建 `apps/frontend/src/components/ArchiveStats/OriginSection.tsx`，接进 `pages/Reader/ArchiveOverviewOverlay/ArchiveOverviewOverlayPanel.tsx`（单行本按来源分组计数，可展开）

## Phase 4: User Story 2 — 阅读事件与统计 modal（P1）

- [x] T016 [US2] 新建 `crates/lanrurugi-api/src/read_stats.rs`：`POST /archives/{id}/read-events`（身份解析、访客开关、格式校验、按设置时区取日期）
- [x] T017 [US2] `crates/lanrurugi-api/src/settings.rs` 加 `guest_read_stats`（默认 false）
- [x] T018 [US2] `read_stats.rs`：`GET /archives/{id}/stats`、`GET /tankoubons/{id}/stats`（身份标签：登录设备名、令牌名与状态；单行本页码偏移；章节数）
- [x] T019 [US2] `read_stats.rs`：`GET /archives/{id}/related`（artist/group/cosplayer 精确匹配 + 同单行本）
- [x] T020 [US2] `read_stats.rs`：`DELETE /stats/guests`；`crates/lanrurugi-api/src/recycle.rs` 永久删除时 `forget`；`revision_carryover.rs` 搬统计
- [x] T021 [US2] 路由与 `route_policy.csv`：read-events 对 `token_guest`/`guest_visitor` 放行 POST，其余拒绝
- [x] T022 [P] [US2] 新建 `apps/frontend/src/lib/readEvents.ts`（访客编号、会话 30 分钟、可见时计时、上限 10 分钟、批量上报与 `sendBeacon`）+ `apps/frontend/tests/unit/readEvents.test.ts`
- [x] T023 [US2] `apps/frontend/src/pages/Reader/Reader.tsx` 接入事件上报（单行本按成员档案与本地页码）
- [x] T024 [US2] 新建 `apps/frontend/src/components/ArchiveStats/StatsModal.tsx`（窗口切换、身份表、热门页、停留最久的页、大小/页数/章节、来源、关联档案异步、导出按钮）
- [x] T025 [US2] 入口：`pages/Library/ArchiveContextMenu.tsx`（桌面菜单与手机底部菜单）、阅读页概览；`pages/Library/LibraryPage.tsx` 挂 modal
- [x] T026 [US2] 设置页 `apps/frontend/src/pages/Settings/GlobalSection.tsx`：访客统计开关与清除按钮
- [x] T027 [P] [US2] 5 个主题文件 `apps/frontend/public/legacy/themes/*.css` 加统计条形颜色类

## Phase 5: User Story 3 — 批量统计（P2）

- [x] T028 [US3] `read_stats.rs`：`POST /stats/archives`（档案与单行本混合，分批管道）
- [x] T029 [US3] 新建 `apps/frontend/src/components/ArchiveStats/BatchStats.tsx`，接进 `pages/Library/BatchOperations.tsx`（汇总、逐本列表、展开打开单本统计）

## Phase 6: User Story 4 — 下载（P2）

- [x] T030 [US4] `read_stats.rs`：`POST /stats/export`（CSV 带 BOM 长表；XLSX 汇总/身份/页面三表；表头来自请求）+ CSV 生成单测
- [x] T031 [US4] 前端导出按钮（单本 modal 与批量），以 blob 下载

## Phase 7: Polish

- [x] T032 [P] 4 种语言文案 `apps/frontend/src/i18n/locales/*.json`
- [x] T033 [P] `docs/api/sidecar/` 写全部新接口；`docs/architecture.md` 加新键与来源字段
- [x] T034 `mise run check-crate` 涉及的 crate；`lanrurugi-core` test-crate；前端 eslint、类型检查、新 vitest 单文件
- [x] T035 开发环境按 quickstart.md 实测，`tasks.md` 写 Implementation Record
- [x] T036 README「能做什么」、`docs/comparison-with-lanraragi.md`、CLAUDE.md 规格状态段

## Dependencies

- Phase 2 先于全部故事。US1 与 US2 互不依赖；US3、US4 依赖 US2 的读取函数。
- T007 → T009/T010；T006 → T016/T018/T020；T022 → T023。

## Parallel Examples

- US1：T010、T014 可与 T008 同时做。
- US2：T022、T027 可与后端 T016–T021 同时做。

## Implementation Strategy

先 US1（每晚一天就多一批来源查不到），再 US2，最后 US3/US4。用户要求一次做完，所以按顺序全部完成后统一实测与提交。

## Implementation Record (2026-12-08)

All tasks are built. Scope grew during implementation at the user's request: the modal is
「统计信息」 rather than reading statistics only, and carries the archive's own facts too — format,
file size, file created / modified time, added, published (`timestamp:`), replaced-by-newer and
last-read time, entries inside (files / images / other files / folders), total and average image
size, and the image-type mix (from the archive's directory, nothing decompressed). Tankoubons sum
their members and list each volume with its page range and facts; the batch view and both exports
carry the same columns.

**Verified on the dev instance (curl + Redis):**
- origin: backfill from activity records (`scan`, `backfilled: true`); a fresh upload records
  `upload` with its file name and queue time at ingest;
- read events: an admin session counts under its login device; out-of-range pages are dropped;
  `progress` / `lastreadtime` unchanged; the day key carries the configured timezone's date with a
  35-day TTL;
- a read-only token may report (204) and gets 403 on origin / stats / related / batch / export /
  clear-guests;
- guests: dropped while `guest_read_stats` is off; with it on, 52 distinct visitors give 50 guests
  plus `g:other` = 2; `DELETE /stats/guests` removes every guest field;
- tankoubon stats renumber a member's pages (member 2 page 1 → page 22) and merge image types;
- batch totals; related archives by exact artist tag; CSV (BOM, file-fact columns, times in the
  configured timezone) and XLSX (three sheets, translated names);
- a revoked token's row now keeps its name (snapshot `n:<actor>` taken when it reports);
- `lanrurugi-core` tests (118), `readEvents` / `tocValidation` vitest, `mise run docs-api -- --check`.

**Not verified:** origin of a plugin download, a subscription download (name snapshot, matched
time), a share import and a split, end to end (code paths reviewed; no real download run); the
revision-carryover move of origin and statistics; the reader's live reporting in a browser (unit
tested only); every UI surface's look — the user's to check. `lanrurugi-api` unit tests were written
but not run (heavy crate, by the user's rule).

**Added after review (2026-12-08):** page sizes (average width / height, most common size; measured
and cached for one archive or tankoubon, known sizes only in a batch), the chapter list behind the
chapter count, a version section (how many revisions, this one's place, newest or not), expandable
rows (`common-ui/Display/AccordionRow`) with their own number column, tankoubon members opening the
tankoubon reader at their first page, and a fixed-height modal body. The origin backfill reads share
imports and the activity log's ingest, replacement and split records too (the split volumes it had
missed now read 「拆分获得」 with a link to the archive they came from); a split parent or a
subscription that no longer exists is struck through, and a subscription name opens its
subscription. Whether a download URL still works is not checked (that needs the site).

**Departures from plan:** export is built server-side with `rust_xlsxwriter` (pinned 0.102.0);
statistics are read per member and merged rather than kept per tankoubon; the subscription name opens the
subscriptions modal filtered to it rather than a page of its own.

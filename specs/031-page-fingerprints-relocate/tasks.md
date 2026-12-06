# Tasks: 031 共用页面指纹库 + 三级重定位

## Phase 1: 指纹库（US4）

- [x] T001 [US4] `archive_format::page_directory`：zip 中央目录取名/字节数/CRC32，其它格式头部遍历，电子书只给名字 — `crates/lanrurugi-scanner/src/archive_format.rs`
- [x] T002 [US4] `fingerprints.rs`：文件格式、身份校验、`load`/`layer1`/`ensure_sha1`/`ensure_phash`/`remove`、合并写 — `crates/lanrurugi-scanner/src/fingerprints.rs`
- [x] T003 [US4] 单测：零解压第一层、身份失效、SHA-1 只算一次、合并写 — 同上
- [x] T004 [US4] 入库后异步补第一层 — `crates/lanrurugi-scanner/src/pipeline.rs`
- [x] T005 [US4] 删档案删指纹文件 — `crates/lanrurugi-api/src/archives.rs`
- [x] T006 [US4] 全库补算任务 `/database/fingerprint-backfill` — `crates/lanrurugi-api/src/page_identity_jobs.rs`

## Phase 2: 重定位（US1）

- [x] T010 [US1] `page_relocate.rs` 纯函数 `relocate` + `RelocationReport`
- [x] T011 [US1] 单测覆盖 #435 验收 1–10（尺寸组为空零哈希、同尺寸异内容落 T2、多命中名字优先/页号最近、重复内容不取第一个、重编码走 T2、改名走 T1、页数变不走 T3、页数同走 T3、电子书、每页最多哈希一次）
- [x] T012 [US1] I/O 层：旧档案锚（读指纹库、校验过期、按需 SHA-1）、新档案页表与批量哈希回调（写回指纹库）
- [x] T013 [US1] `revision_carryover` 改用 `page_relocate`，删 `map_page`/`keys_for`/`hashes_of`；`apply` 返回报告
- [x] T014 [US1] 替换报告写进 retired 记录 `carryover` — `crates/lanrurugi-api/src/plugins.rs`
- [x] T015 [US1] 端到端测试更新（插页同名异图、改名、页数变化丢弃）

- [x] T016 [US1] 图片特征一级：`Picture`（静图感知哈希 / 动图总帧数 + 4 抽样帧）、阈值与区分度规则、按需批量计算并写回指纹库；`animation::sample_frames`、`is_animated_bytes`
- [x] T018 [US1] 图片特征的搜索范围：原页号 ± (页数差 + 5)，范围外的页不算也不认
- [x] T017 [US1] 单测：升分辨率 + 插页 + 顺序文件名按图片特征放对、区分度不够时不认、内容已放好时不算图片特征、动图比较与编码、真实像素 1.5 倍放大仍在阈值内、黑色首帧的动图不等于黑色静图

- [x] T019 [US1] 下载覆盖时新版本在搬运完成后才公开：`catalogue_staged_file` 的发布方式改为 `Publication` 三态，下载任务用 `ingest_downloaded_file_held`，`PendingGuard` 保证提前退出也会公开

- [x] T034 [US1] `is:updated`：`Archive.replaced_at`（记录字段、整体重写保留、回收站快照保留），替换完成后、公开前写入；启动时从活动记录一次性补；搜索 `is:updated`；首页快捷筛选与四种语言提示

## Phase 3: 书签记录（US2）

- [x] T020 [US2] `bookmarks.rs`：JSON 记录、兼容解析、Lua upsert、`add`/`set_name`/`set_anchor`/`put`、一次往返删除
- [x] T021 [US2] 单测/Redis 测试：验收 12–15、17
- [x] T022 [US2] 新建书签后 best-effort 补锚 — `crates/lanrurugi-api/src/bookmarks.rs`
- [x] T023 [US2] 替换后一次写入带新锚的记录（验收 14）

## Phase 4: 升级任务（US3）

- [x] T030 [US3] 存储层 `migrate_legacy`：备份（只写一次）、一次性转换、名字表删除；删掉运行时的旧格式分支
- [x] T031 [US3] 启动接线：`migrate_legacy` 同步执行；`anchor_marks_once` 后台给书签和图章补页身份，完成写标记
- [x] T033 [US2] 图章持久化页身份：`Stamp.anchor`、`StampRepository::set_anchor`、新建/搬运/补身份任务都写
- [x] T032 [US4] 路由权限 + 设置页指纹补算按钮 + 文案

## Phase 5: 收尾

- [ ] T040 `mise run check-crate` 涉及的 crate；前端 `npx tsc -b` + lint
- [x] T041 CLAUDE.md 状态块、README/对比文档复核

## Implementation Record (2026-12-03)

**Built**: everything above. Background work lives in `crates/lanrurugi-api/src/page_identity_jobs.rs`
(`/database/fingerprint-backfill`, and `anchor_marks_once`, started from `serve` after the synchronous
`BookmarksRepository::migrate_legacy`); the settings page gets a `StoppableJobRow` for the backfill (`apps/frontend/src/pages/Settings/GlobalSection.tsx`), texts in zh / zh_Hant /
en / ja; new API group `page_identity_jobs` in `docs/api/tag-names.json`.

**Departures from plan / issue #435 text**
- `relocate`'s hash callback is a single batched `FnOnce(&[u32])` (plan.md "Departures").
- Bookmark writes all go through one generic Lua upsert (`UPSERT_SCRIPT`) instead of a `set_name`-only
  script.
- Migration is not the issue's manually triggered, resumable job. The first implementation had one
  (plus read-both-formats, convert-on-write); the user rejected it the same day as leaving a mess
  ("新代码部署的时候一次性替换才对", "升级书签按钮也根本不需要"). Now the format is converted once,
  synchronously, at startup, and the runtime knows only the new shape; anchoring runs once in the
  background after startup.
- Stamps persist an anchor too ("书签和图章是需要一起升级的"); the issue had them anchored only at
  replacement time.
- The new revision stays behind the 025 visibility gate until the carry-over has run ("覆盖档案时对图章和书签的更新应该在新档案URL可用前完成"): download ingests hand publication to the download task, which publishes after the superseded loop; every early exit publishes through `PendingGuard`'s drop. The share-import and re-ingest paths have no supersede step and still publish at once.
- A mark placed by the content tier keeps its old size, SHA-1 and picture under the new page name (`page_relocate::carried_identity`): the bytes are the same, so nothing is re-read. Seen on the first real replacement (2026-12-03, Naruko 59 → 64 pages, every file renamed): the new identities had been re-decoded and came out identical.
- A fourth tier, picture (perceptual hash), between content and name — added after the user raised
  whole-gallery resolution upgrades, where every size and SHA-1 changes and sequential file names
  point at different pictures once a page is inserted. Animations are compared by frame count plus
  four frames sampled at 0/¼/½/¾ ("不能无脑提取第一帧", "抽样然后比较总帧数", "4帧就好"); longer than
  300 frames, or formats this workspace can't decode frame by frame, get no picture at all.
- A carried bookmark is written by `put` (one `HSET` with the new anchor); the old field is already
  gone at that point, removed by `purge_one_archive`'s `remove_all_for_archive`, as before.
- Patch-shifted bookmarks (`patch_provenance::shift_bookmarks_and_stamps`) keep their anchor via `put`.

**Verified**
- `mise run check-crate -- lanrurugi-core lanrurugi-storage lanrurugi-backup lanrurugi-api lanrurugi-server`: clean.
- `mise run test-crate -- lanrurugi-scanner`: passed (fingerprints, `page_directory`); rerun after the
  picture tier, see below.
- eslint on the two touched frontend files: clean.

**Not run** (left to the user, per the no-heavy-test-runs rule)
- T040: `lanrurugi-api` tests (`page_relocate` unit tests — including the real-pixel checks that a
  1.5× re-render stays within the picture distance and that a black-opening GIF is not a black
  still — `revision_carryover` end-to-end, `page_identity_jobs`), `npx tsc -b`, `mise run check`.
- quickstart.md §3 on a real deployment (startup conversion on real bookmarks, the anchor job,
  rollback drill, a real `always_overwrite` replacement).

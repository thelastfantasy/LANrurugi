---

description: "Task list for 036 外部资源访问规范 + 档案/单行本生命周期统管"
---

# Tasks: 外部资源访问规范 + 档案/单行本生命周期统管

**Input**: `specs/036-resource-access-discipline/`（plan.md、spec.md、research.md、data-model.md、contracts/、quickstart.md）

**Tests**: spec 的验收场景与 SC-002/003/004 要求可重复验证，因此书库不变量、现算可见性、核对、检查脚本都配测试任务。

**Rust 构建约束**（CLAUDE.md）：只经 `mise run check-crate -- <crate>` / `mise run clippy`；重型运行（`mise run test`、`dev-rebuild`）用 `setsid nohup … &` 脱离代理进程树。

## Format: `[ID] [P?] [Story] Description`

---

## Phase 1: Setup

- [x] T001 新建 crate `crates/lanrurugi-library/`（`Cargo.toml` 依赖 `lanrurugi-core`、`lanrurugi-storage`、`lanrurugi-search`、`deadpool-redis`、`tracing`、`thiserror`、`serde_json`；`src/lib.rs` 空骨架），加入根 `Cargo.toml` 的 workspace members，并在 `crates/lanrurugi-{api,scanner,backup,share,server}/Cargo.toml` 加依赖
- [x] T002 [P] 新建 `scripts/resource-access/` 目录与空的 `baseline.toml`、`owners.toml`（格式见 data-model.md「检查工具的数据文件」）

---

## Phase 2: Foundational（阻塞所有用户故事）

- [x] T003 在 `crates/lanrurugi-library/src/derived.rs` 实现 `DerivedEntries`、纯函数 `derive_archive(&Archive, &Equivalence)` / `derive_tank(&Grouping, &Equivalence)`（标题/折叠标题/摘要成员的拼法复用 `lanrurugi_search::indexer` 现有 `title_member`/`folded_title_member` 等——必要时把这些 helper 改为 `pub`）与 `DerivedEntries::empty()`
- [x] T004 在 `crates/lanrurugi-library/src/derived.rs` 实现 `apply_derived(search_pool, config_pool, id, old, new)`：一个 `atomic()` pipeline 删 `old − new`、写 `new`（含 `INDEX_*`、`LRR_UNTAGGED`、`LRR_SOURCE_TAGGED`、`LRR_NEW`、`LRR_FILEMAP`）
- [x] T005 [P] 在 `crates/lanrurugi-library/src/derived.rs` 的 `#[cfg(test)]` 写单元测试：`derive_*` 每个字段；`apply_derived` 对「旧有新无 / 旧无新有 / 都有 / new=empty」四种情形的结果（用 `lanrurugi_storage::test_support` 的 Redis 夹具）
- [x] T006 在 `crates/lanrurugi-library/src/lib.rs` 定义 `Library`（持有 `ArchiveRepository`、`GroupingRepository`、`RedisDbs` 中 archive/search/config pool、`Arc<Equivalence>`）、`OpCtx`、错误类型，以及 `refresh(id, also_remove_from)`：在记录锁内（`update_then` 或仓储的 record lock）重读记录并 `apply_derived(old=derive(当前记录)∪also_remove_from, new=derive(当前记录))`；记录不存在时按 empty 重写
- [x] T007 在 `crates/lanrurugi-api/src/state.rs` 的 `AppState` 加 `library: Arc<Library>`，在构造处初始化；`crates/lanrurugi-scanner` 的扫描上下文与 `crates/lanrurugi-api/src/job_worker.rs` 的 `JobContext` 同样持有一份
- [x] T008 `mise run check-crate -- lanrurugi-library lanrurugi-api` 通过

**Checkpoint**: 书库骨架与派生数据重写可用。

---

## Phase 3: User Story 1 — 默认搜索不会再「永久看不见」某本档案 (P1) 🎯 MVP

**Goal**: 合并可见性改为现算；启动后台核对并修复全部派生数据。

**Independent Test**: quickstart 场景 1、2、4。

### Tests for US1

- [x] T009 [P] [US1] 在 `crates/lanrurugi-search/src/grouping.rs` 的测试里覆盖 `standalone_view`：普通档案可见、成员被折叠、空单行本可见、成员同属两个单行本时两者都折叠
- [x] T010 [P] [US1] 调整 `crates/lanrurugi-server/tests/contract_api.rs` 中直接 `SREM`/`SADD LRR_TANKGROUPED` 的用例（约 249、342、564、596、748–761、1025、2627–2685 行附近）：改为通过真实单行本成员关系制造同样的情形，断言的结果与总数不变
- [x] T011 [P] [US1] 在 `crates/lanrurugi-library/src/reconcile.rs` 的测试里覆盖：缺项补回、幽灵 id 删除、悬空成员（不存在 → 移除；在回收站 → 保留并报告）、核对期间并发入库的档案不被误删、一致时 `is_clean()`

### Implementation for US1

- [x] T012 [US1] 新建 `crates/lanrurugi-search/src/grouping.rs`：`StandaloneView { tanks, members, folded }` 与 `standalone_view(archive_conn)`（一次 `KEYS TANK_??????????` + 一个 pipeline 的 `ZRANGEBYSCORE <tank> 1 +inf`），在 `lib.rs` 导出；先核实档案进回收站时其记录键已删除（`crates/lanrurugi-api/src/deletions.rs`），若仍保留则在 view 中排除 `LANRURUGI_RECYCLE_BIN` 的 id
- [x] T013 [US1] 改 `crates/lanrurugi-search/src/engine.rs`：非 member-aware 分组候选集（~601）、`fold_tanks`（~877，复用 view 的成员表，去掉逐单行本往返）、分组总数（~842 的 `SCARD`）、`in_filter` 的 `in:tank`（~1259）全部改读 `StandaloneView`（分组总数是否计入未放行档案，以现有契约测试为准、保持不变）；每次搜索只构建一次 view；测试模块中 `TANKGROUPED_KEY` 的用例（~3329–3460）同步改写
- [x] T014 [US1] 改 `crates/lanrurugi-api/src/tankoubon_grouping/run.rs`（~281）与 `crates/lanrurugi-api/src/bookmarks.rs`（~275 的注释）改用 `standalone_view`
- [x] T015 [US1] 删除 `crates/lanrurugi-search/src/indexer.rs` 中对 `TANKGROUPED_KEY` 的全部读写（`index_new_archive`、`remove_archive_index` 内的 `sadd/srem`，`sync_tank_membership`、`add_tank_to_index`、`remove_tank_from_index` 整个函数）及其调用点；`crates/lanrurugi-search/src/keys.rs` 删 `TANKGROUPED_KEY`，旧键名移到 `crates/lanrurugi-library/src/reconcile.rs` 作为私有常量 `LEGACY_TANKGROUPED_KEY`；更新 `crates/lanrurugi-storage/src/redis.rs` 与 `repository.rs` 中提到它的文档注释
- [x] T016 [US1] 实现 `crates/lanrurugi-library/src/reconcile.rs`：`ReconcileReport`（data-model.md）；`Library::reconcile()` 按 research R8 的 1–5 步（含档案→单行本反查表与单行本 zset 的双向一致）读全部记录与派生集合（`INDEX_*` 用 `SCAN MATCH INDEX_*`）、求差、逐个 `refresh`、处理悬空成员（经 `GroupingRepository::update` 移除）
- [x] T016a [US1] 新建 `crates/lanrurugi-server/src/upgrade_036.rs`（research R1「升级」）：`serve` 中紧接 `upgrade_033` 之后、开始监听之前同步运行；旧名单写 `<snapshot_dir>/pre-upgrade-036-tankgrouped.json` 后对比 `standalone_view` 得 `Upgrade036Report`，`warn!` + 活动记录 `library.upgrade_036`，再 `DEL`；键不存在时只做一次 `EXISTS`。附测试：旧名单缺 2 本、多 1 项时报告与备份文件正确
- [x] T017 [US1] 报告输出：`is_clean()` → `tracing::info!`；否则 `tracing::warn!`（目标 `lanrurugi_library::reconcile`，前 20 个 id + 总数）并写活动记录，动作常量 `LIBRARY_RECONCILE = "library.reconcile"` 与 `LIBRARY_UPGRADE_036 = "library.upgrade_036"` 加到 `crates/lanrurugi-storage/src/activity.rs`（与 `TANKOUBON_*` 同处），`details` 为报告 JSON
- [x] T018 [US1] `crates/lanrurugi-server/src/main.rs` 的 `serve`：033 升级之后、开始监听之后 `tokio::spawn` 一次 `library.reconcile()`；失败只记 `error!`，不影响服务
- [x] T019 [US1] `mise run check-crate -- lanrurugi-search lanrurugi-library lanrurugi-api lanrurugi-server`，并单独跑 `lanrurugi-search`、`lanrurugi-library` 的测试（`mise run test-crate`）

**Checkpoint**: NAS 那 64 本在升级启动瞬间即可见（现算），核对报告随后写入日志——US1 可单独交付。

---

## Phase 4: User Story 2 — 档案与单行本的每一种变化都走同一个入口 (P1)

**Goal**: contracts/library-api.md 的全部方法落地，所有调用方迁移，`library-write` 违规清零。

**Independent Test**: quickstart 场景 3、5；`library-write` 规则在 clippy 中零报告。

### Tests for US2

- [x] T020 [P] [US2] 在 `crates/lanrurugi-library/tests/lifecycle.rs` 为每个方法写不变量测试（contracts/library-api.md「不变量」1–3）：每次操作后对被触及 id 运行 `derive` 并与实际集合比较；单行本操作检查反查表双向一致与活动记录条目

### Implementation for US2

- [x] T021 [US2] `crates/lanrurugi-library/src/tank_ops.rs`：`create_tank`、`update_tank`、`set_members`、`add_member`、`remove_member`、`delete_tank`——基于 `GroupingRepository::update_then`/`create_or_replace`，之后 `apply_derived` 单行本自身，并对成员差集逐个重写 `LANRURUGI_ARCHIVE_TANKOUBONS_<id>`；各写 `tankoubon.*` 活动
- [x] T022 [US2] `crates/lanrurugi-library/src/archive_ops.rs`：`ingest`、`replace`、`update_archive`、`set_new`、`rekey`、`recycle`、`restore`、`purge`——基于 `ArchiveRepository::update_then`/`create_or_replace`/`delete`/`rename_id`，前后记录各 `derive` 一次后 `apply_derived`；`rekey` 同时改写单行本成员与反查表
- [x] T023 [US2] 在根目录新建 `clippy.toml`，先只加入 `library-write` 规则（contracts/access-check.md 第一行的全部方法与 `lanrurugi_search::indexer` 写函数，`reason = "[library-write] …"`）；在 `crates/lanrurugi-library/src/lib.rs`、`crates/lanrurugi-storage/src/repository.rs`、`crates/lanrurugi-search/src/indexer.rs` 顶部加 `#![expect(clippy::disallowed_methods, reason = "resource-owner: library-write")]`。用一次 `mise run clippy` 的输出得到**完整**调用点清单，记到本文件 Implementation Record，作为 T024–T029 的核对表
- [x] T024 [US2] 迁移扫描入库：`crates/lanrurugi-scanner/src/{pipeline,full_scan,relocate}.rs` 改调 `Library::{ingest, replace, update_archive, purge}`
- [x] T025 [US2] 迁移单行本接口：`crates/lanrurugi-api/src/{tankoubons,tank_members}.rs`、`tankoubon_grouping/*.rs`、`scripts.rs`（subfolders-to-tankoubons）
- [x] T026 [US2] 迁移档案接口与删除/回收站：`crates/lanrurugi-api/src/{archives,deletions,recycle,recycle_merge,archive_split,database,search}.rs`（文件移动保持原位，只把状态部分改为 `Library::{recycle, restore, purge, update_archive, set_new}`）
- [x] T027 [US2] 迁移下载/修订/补丁相关：`crates/lanrurugi-api/src/{download_sources,download_manager/ingest,upload,revision_carryover,patch_provenance,redownload_restore,integrity_backfill,share_host,share_imports,plugins,bookmarks,auto_update,artist_backfill,mojibake,origin}.rs` 中 T023 清单列出的写入点
- [x] T028 [US2] 迁移导入/恢复：`crates/lanrurugi-backup/src/{import_legacy,import_snapshot,restore}.rs` 与 `crates/lanrurugi-share/src/import.rs`（LANraragi 导入建单行本走 `create_tank`/`set_members`）
- [x] T029 [US2] 换 id 与全量重建：`crates/lanrurugi-storage/src/rebuild.rs` 的 `rekey_one` 记录部分改由 `Library::rekey` 驱动（storage 不能依赖 library：把 `rekey_one` 的调用方 `crates/lanrurugi-server/src/upgrade_033.rs` 改为调 `Library::rekey`）；`upgrade_033.rs`、`crates/lanrurugi-api/src/database.rs`、`crates/lanrurugi-server/src/main.rs` 中的 `rebuild_folded_indexes` 改为 `Library::reconcile`；删除 `indexer::rebuild_folded_indexes`（若仍有 fold 指纹逻辑依赖，迁到 `reconcile` 内）
- [x] T030 [US2] 剩余 T023 清单项逐条清零（`crates/lanrurugi-server/src/cli/*.rs`、`examples/` 下的工具可用单点 `#[expect(... reason = "resource-exception: library-write: 离线维护工具")]`，并计入基线）；`mise run clippy` 中 `library-write` 报告数为 0
- [x] T031 [US2] `mise run check-crate -- lanrurugi-library lanrurugi-scanner lanrurugi-backup lanrurugi-share lanrurugi-api lanrurugi-server`；`mise run test-crate -- lanrurugi-library`

**Checkpoint**: US1 + US2 完成后，数据层面的目标全部达成。

---

## Phase 5: User Story 3 — 规矩写进宪章与开发文档，违反时自动拦下 (P2)

**Goal**: 宪章 VIII、两份开发文档、按路径规则、PR 模板、全部检查规则与棘轮。

**Independent Test**: quickstart 场景 6。

### Tests for US3

- [x] T032 [P] [US3] `scripts/resource-access/test_ratchet.py`（`python3 -m unittest`）：用构造的 clippy JSON 片段覆盖——超基线失败、低于基线失败并提示、非 disallowed 警告失败、未登记的 `resource-owner` 豁免失败、owners 模块出现不属于它的规则失败；`key-literals.py` 的字面量/`format!`/测试代码豁免

### Implementation for US3

- [x] T033 [P] [US3] 宪章 `.specify/memory/constitution.md`：新增 Principle VIII「外部资源只经由所属模块访问」（资源类别、所属模块、豁免与基线、书库统管档案/单行本生命周期、派生数据整份重写与启动核对），版本 2.0.0 → 2.1.0，顶部同步影响报告
- [x] T034 [P] [US3] `docs/dev/resource-access.md`：每类资源的所属模块与入口、rule-id 锚点（与 `clippy.toml` 的 reason 链接一致）、豁免写法、基线与 `mise run resource-baseline`、评审清单
- [x] T035 [P] [US3] `docs/dev/library-lifecycle.md`：生命周期操作表（contracts/library-api.md）、派生数据清单（data-model.md）、「整份重写」规则、启动核对、评审清单
- [x] T036 [P] [US3] `.claude/rules/resource-access.md`（frontmatter `paths: ["crates/**/*.rs"]`）与 `.claude/rules/library-lifecycle.md`（`paths` 覆盖 api/scanner/backup/library/search/storage/share），各为要点 + 链接
- [x] T037 [P] [US3] `.github/pull_request_template.md`：两项勾选（是否新增外部资源直接访问 / 档案与单行本是否经书库修改）+ 指向两份文档
- [x] T038 [P] [US3] 入口：`docs/dev/README.md` 加两行；CLAUDE.md「Development rules live in docs/dev/」列表加两条
- [x] T039 [US3] `clippy.toml` 补齐其余规则 `redis-conn`、`fs-write`、`subprocess`、`http-client`、`plugin-pool`（以 clippy 实际识别的定义路径为准，逐条用一处已知调用验证会报出）；在各所属模块加 `resource-owner` 豁免并登记 `owners.toml`
- [x] T040 [US3] `scripts/resource-access/ratchet.py`（`check` 与 `rebaseline` 两个子命令，行为见 contracts/access-check.md；测试代码不计）；`.mise.toml` 的 `clippy` 任务改为 `scripts/cargo-container-run.sh cargo clippy --workspace --all-targets --message-format=json | python3 scripts/resource-access/ratchet.py check`（注意保留容器脚本对 exit code 的处理），新增 `resource-baseline` 任务
- [x] T041 [US3] `scripts/resource-access/key-literals.py`；`lefthook.yml` pre-commit 加 `key-literals`（暂存的 `crates/**/*.rs`），pre-push 全仓
- [x] T042 [US3] 基线调大需理由：`scripts/check-commit-msg.py` 在 `baseline.toml` 有数字相对 `git merge-base HEAD origin/dev` 变大时要求 `Resource-Baseline-Raise:` 行
- [x] T043 [US3] `.github/workflows/ci.yml` 的 clippy 步骤（~194）改经 `ratchet.py check`，新增全仓 `key-literals.py` 与 `test_ratchet.py` 步骤
- [x] T044 [US3] 首次生成 `scripts/resource-access/baseline.toml`（`mise run resource-baseline`），确认 `library-write` 不在其中；把各规则存量总数记入 Implementation Record

---

## Phase 6: User Story 4 — 派生数据的健康状况可查 (P3)

**Independent Test**: quickstart 场景 4 的第 3–4 步。

- [x] T045 [US4] 确认 `lanrurugi_library::reconcile` 的 `warn!` 被 `crates/lanrurugi-api/src/diagnostics/report.rs::capture_log_event` 接收为遥测事件（目标前缀 `lanrurugi_`，不在排除列表）；在该文件测试里加一条断言
- [x] T046 [US4] 前端活动记录页对 `library.reconcile`、`library.upgrade_036` 动作显示可读文案：在 `apps/frontend/src/` 的活动动作文案表与三语 i18n（zh/ja/en）加一项，`details` 以「各集合修复数量」展示

---

## Phase 7: Polish & Cross-Cutting

- [x] T047 [P] `docs/architecture.md`：书库 crate、派生数据清单、`LRR_TANKGROUPED` 删除、启动核对的 mermaid 流程
- [x] T048 [P] CLAUDE.md 的 spec 状态列表加 036 条目
- [x] T049 性能（SC-004）：1 万本 / 300 单行本合成库（`crates/lanrurugi-storage/examples/seed_synthetic_metadata.rs`）上改动前后各 200 次默认搜索，记录中位数；增幅 > 10% 时按 research R1 的后备方案加进程内缓存
- [x] T050 性能（SC-005）：10 万本合成库重启，记录 `/api/info` 首次响应时间与核对 `elapsed`
- [x] T051 跑 quickstart 场景 1–7（dev 容器）；全量 `mise run test` 交给用户或脱离进程树运行
- [ ] T052 NAS 验收（FR-019 / 场景 8）：发版后读首次启动日志，确认 `library.upgrade_036` 报告的「此前被藏起来」数量（应约为 64）与核对报告
- [x] T053 README.md / `docs/comparison-with-lanraragi.md` / `CONTRIBUTING.md`：检查是否需要更新（CONTRIBUTING 的检查命令一节需要提到资源访问检查与基线）

---

## Dependencies & Execution Order

- Setup (T001–T002) → Foundational (T003–T008) → US1 / US2。
- **US1** 只依赖 Foundational（`refresh`）；它本身可以先发版（现算可见性即修好 NAS）。
- **US2** 依赖 Foundational；T023 的 clippy 清单依赖 T021–T022；T024–T030 之间互不依赖（不同文件），但都依赖 T023。
- **US3**：T033–T038 纯文档，随时可做；T039–T044 依赖 US2 完成（否则 `library-write` 会进基线，违反 SC-006）。
- **US4** 依赖 US1 的 T017。
- Polish 最后。

## Parallel Opportunities

- T002 与 T001 并行。
- T005、T009、T010、T011、T020、T032 各自独立文件，可与对应实现并行编写。
- US3 的文档任务 T033–T038 全部可并行，也可与 US1/US2 并行。
- T024–T029 分属不同文件，可并行迁移（同一 crate 的检查请串行跑，受 flock 互斥）。

## Implementation Strategy

1. **MVP**：Setup + Foundational + US1 → 发版即修好 NAS 的 64 本，且有核对兜底。
2. **收口**：US2 迁移全部写入点；`library-write` 清零。
3. **立规矩**：US3（文档可提前），全规则 + 基线 + CI。
4. US4 与 Polish。

## Implementation Record

2026-12-10/11，分支 `feat/036-resource-access`。

**完成**：T001–T048（US1–US4 与文档收尾）。`library-write` 在测试代码与所属模块之外为 0 处；其余规则的存量登记在
`scripts/resource-access/baseline.toml`：共 804 处 / 158 个文件（redis-conn 308、fs-write 218、key-literal 224、
plugin-pool 26、http-client 17、subprocess 11）。T023 的调用点清单：迁移前 117 处（不含测试与所属模块），全部迁移或登记。

**性能（T049 / T050，`mise run bench-library`，release，2026-12-10）**：
- SC-004：1 万本 / 300 单行本，搜索里「哪些行」那一段（旧：两次 `KEYS` + `SMEMBERS LRR_TANKGROUPED` + 每个单行本一次
  `ZRANGEBYSCORE` + `SCARD`；新：两次 `KEYS` + 一个 pipeline）中位数 13.2 ms → 4.1 ms（-69 %）；整个默认搜索约 10 ms。
- SC-005：10 万本，从空索引核对 24.1 s，已一致时再核对 5.7 s（目标 ≤ 120 s）；全量读 `list_all` 1.4 s。
- 基准测出两处原有的扩展性缺陷，已修：`ArchiveRepository::list_all` 把 10 万个 `HGETALL` 放进一个 pipeline，超过客户端
  响应超时（改为每 1000 个一批）；客户端默认 500 ms 响应超时在 Redis 刚写完大量数据时连 `KEYS` 都会超（实测 455 ms 的
  一次就差一点），连接池改为 5 s（`lanrurugi_storage::redis::RESPONSE_TIMEOUT`）。核对读大索引改为分段（`ZRANGE` 每段
  1 万、`SSCAN`、按大小分批的标签集合）。
- 复核后（2026-12-11）：搜索取档案 / 单行本 id 改用 `SCAN`（每步 1000），不再用会把 Redis 整个卡住的 `KEYS`；
  `has:new` / 隐藏已读的 `HMGET` 每 1000 个一批。10 万本：遍历档案 id 用 `KEYS` 42 ms（一条阻塞命令）、用 `SCAN` 61 ms（分
  步、不阻塞）。默认分组搜索第一次 1.8 s，之后 50 次 p50 202 ms / p95 1069 ms，最慢的是第 1、2、4 次——紧跟 10 万条
  写入之后的预热，稳定后约 200 ms；`newonly` 50 次 p50 386 ms / p95 406 ms。1 万本那一段因 `SCAN` 变为 6.2 ms（仍比旧
  做法快 55 %）。没有加进程内缓存：入库后紧接着的搜索必须看得到新档案。`TankView::load` 的成员读取也改为每 1000 个
  单行本一个 pipeline。基线抬高的理由行由 CI 的 `resource-baseline-raise` 任务逐个提交复查。

**quickstart（T051，dev 容器，2026-12-10）**：先备份 dev Redis，在旧版本上从 `LRR_TANKGROUPED` 移除 3 本单独显示的档案，
并人为制造三处漂移（「新」名单少一本、无标签名单里一个幽灵 id、单行本里一个不存在的成员），然后用本分支重建并启动：
- 场景 1：`upgrade_036` 报告此前被藏起来 4 本（那 3 本，外加一个单行本 `TANK_1785722037`——回收站恢复缺陷所致），旧名单
  58 个多余条目；备份文件写在快照目录；4 个都回到默认搜索；分组总数与实际行数一致（旧版本 778 / 720）。
- 场景 4：三处漂移全部修复；dev 库里还核出真实漂移：80 条过期标题索引（同一档案的旧标题残留）、11 条过期「新」标记、
  9 条过期标签索引、2 个已不存在的单行本成员。再次重启只有一条 info「derived data matches the records」；两条活动记录在。
- 场景 2：建单行本加入档案后只出现单行本、平铺 `in:tank` 能搜到；移出即单独出现，空单行本仍显示；删除后标题索引一并清除。
- 场景 3：删掉档案的一个标签索引后改标题，标签索引被补回，标题索引中该档案始终只有一条。

**未完成**：
- T052 NAS 验收要等发版：首次启动日志应有 `upgrade_036` 报告（此前被藏起来约 64 本），那几本在默认搜索中可见。

**与 plan 的偏差**：
1. `LRR_FILEMAP` 不算书库的派生数据：它是扫描器自己的路径状态（扫描器内三十多处），仍归扫描器。
2. 单行本操作的活动记录仍在接口层写（那里有操作者信息），`Library` 不写活动记录；`OpCtx` 没有做。
3. `Library` 的方法沿用仓储的 `repository::Result`，派生数据写失败只记 warn、留给核对修复，这样 117 处调用的错误处理
   不用改。
4. 备份恢复、LANraragi 导入（批量写入后由 `run_rebuild_sequence` / 恢复流程统一 `reconcile`）以及存储层的
   `rebuild.rs`（033 换 id）、`tidy_tags.rs` 登记为 `library-write` 的所属模块，而不是逐条经 `Library`。
5. 所属模块的豁免用 `#![allow(...)]` 而不是 `expect`：有的所属模块只在测试里调用被禁方法，正式构建时 expect 落空。
   `allow(clippy::disallowed_methods)` 不分规则，所属模块因此对所有规则都豁免——记为已知限制。
6. 测试代码按大括号配对的 `#[cfg(test)] mod` 范围排除（有的文件测试模块在中间），而不是「第一个 `#[cfg(test)]`
   之后」。
7. CI：原来 PR 只跑 `cargo check`、main 才跑 clippy；现在所有分支都跑 clippy + 棘轮（耗时与 check 相当）。
8. 基线调大的理由行只由 commit-msg 钩子检查（`raise-check.py`），CI 没有再比对一次。
9. 新增每日核对（spec FR-017 补充）；核对同时取代了折叠规则变化时的整库重建，并写折叠指纹。
10. 整理标签（`tidy_tags`）原来在记录锁内回调重建索引，改为书库后会与书库的锁互相等待，改为结束后逐本 `reindex`。
11. 顺带修正：回收站恢复档案会把单行本自己的 id 移出旧归组名单（单行本在默认搜索中消失）；删除单行本时它的标签索引从未
    清除。
12. 发版前（2026-12-11）：`upgrade_036` 不再单独写 `pre-upgrade-036-tankgrouped-*.json`（它不出现在备份列表里，也从不被
    清理），改为和其他启动转换共用一份 `pre-upgrade` 完整备份（其中含旧名单），报告的 `backup_file` 即该备份名。在 NAS
    数据副本上重放（`mise run upgrade-replay`）：第一遍全部成功、第二遍全部无事可做，结束后只剩完成标记和这一份备份。

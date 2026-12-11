# Implementation Plan: 外部资源访问规范 + 档案/单行本生命周期统管

**Branch**: `feat/036-resource-access` | **Date**: 2026-12-10 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `specs/036-resource-access-discipline/spec.md`

## Summary

立规矩并收拢第一块：宪章新增 Principle VIII（外部资源只经由所属模块访问），`docs/dev/` 两份开发标准 + 按路径加载的规则文件 + PR 模板；clippy `disallowed-methods` 加一个按「文件 × 规则」计数的棘轮脚本，存量登记成只减不增的基线。新 crate `lanrurugi-library` 成为档案/单行本生命周期的唯一入口：每次写入在记录锁序内按「整条旧记录 → 整条新记录」重写全部派生数据；`LRR_TANKGROUPED` 删除，「合并单行本时单独可见」改为搜索时由单行本 zset 现算；每次启动在后台核对全部派生数据、逐本修复并报告——NAS 那 64 本由此自动恢复。

## Technical Context

**Language/Version**: Rust 2021（workspace 现行工具链）；Python 3（检查脚本，与 `scripts/check-commit-msg.py` 同类）

**Primary Dependencies**: 现有 `deadpool-redis`、`tokio`、`tracing`；clippy `disallowed-methods`/`disallowed-types`（`clippy.toml`）；lefthook；无新增第三方依赖

**Storage**: Redis——DB_ARCHIVE（档案、单行本 zset、反查表）、DB_SEARCH（`LRR_TITLES`、`LRR_TITLES_FOLDED`、`LRR_SUMMARIES_FOLDED`、`INDEX_*`、`LRR_UNTAGGED`、`LRR_SOURCE_TAGGED`、`LRR_NEW`；删除 `LRR_TANKGROUPED`）

**Testing**: `cargo test`（经 `mise run test-crate`/`check-crate`），`lanrurugi-server/tests/contract_api.rs` 的现有分组搜索契约测试；检查脚本自带 pytest 风格的自测（`python3 -m unittest`）

**Target Platform**: Linux 服务器（Docker / TrueNAS），原生包（015）同代码

**Project Type**: web-service（Cargo workspace + React 前端；本功能不改前端）

**Performance Goals**: 默认分组搜索中位时间增幅 ≤ 10%（SC-004，1 万本 / 数百单行本）；启动核对 10 万本 ≤ 2 分钟且不阻塞请求（SC-005）

**Constraints**: 每次 `mise run clippy` 仍只编译一次；核对修复走单本记录锁；不新增手动修复按钮

**Scale/Scope**: 约 130 处档案/单行本直接写入迁到书库（本 spec 内清零）；其余约 800 处资源直接访问只登记基线

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| 原则 | 结论 |
|---|---|
| I. 用户数据连续性 | ✅（analyze C1 后修正）删除派生键 `LRR_TANKGROUPED` 在接受请求前由 `upgrade_036` 完成，删除前写文件备份；只删除派生键 `LRR_TANKGROUPED`（可完全由单行本记录推出）；不改任何用户记录的存储形状；单行本悬空成员的清理只针对既不存在、也不在回收站的 id。按宪章「启动时一次性转换、运行时只认新形状」：运行时不再读该键。 |
| II. API 契约归属 | ✅ 无接口形状变化；分组搜索结果与总数由现有契约测试锁定（FR-015）。 |
| III. 资源与并发 | ✅ 所有写入走 `update`/`update_then`（书库在其上构建）；核对是 I/O，异步、后台、单本加锁；无新 CPU 并行工作；库目录写入仍经 `fsutil::in_dir`。 |
| IV. 插件 | ✅ 不涉及插件命名；插件池直调只登记基线。 |
| V. 机密与网络 | ✅ 不涉及；`http-client` 规则把新建客户端收口到 `lanrurugi-egress`/`llm`，有利于此原则。 |
| VI. 分期 | ✅ 独立 spec，不阻塞其他功能；资源类别的存量迁移明确分到后续 spec。 |
| VII. 前端 | ✅ 不涉及前端。 |
| 技术栈：共用 helper、newtype ID | ✅ `standalone_view` 由五个读者共用；书库 API 全部用 `ArchiveId`/`TankId`。 |
| 工程流程：宪章修订 | 新增 Principle VIII → 2.0.0 → **2.1.0**（MINOR），附同步影响报告。 |

无违规，Complexity Tracking 为空。

**Post-design re-check**（Phase 1 后）：data-model 与 contracts 未引入新的存储形状；书库新增的活动类型 `library.reconcile` 是新增条目，不改旧条目。仍全部通过。

## Project Structure

### Documentation (this feature)

```text
specs/036-resource-access-discipline/
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── library-api.md        # 书库对其他 crate 暴露的操作
│   └── access-check.md       # 检查规则、基线与豁免文件格式
└── tasks.md                  # /speckit-tasks 生成
```

### Source Code (repository root)

```text
crates/lanrurugi-library/            # 新：书库统管者
├── Cargo.toml                       # deps: core, storage, search
└── src/
    ├── lib.rs                       # Library 类型，#![expect(disallowed_methods, reason="resource-owner: library")]
    ├── derived.rs                   # derive(&Archive)/derive(&Grouping) → DerivedEntries；apply_derived
    ├── archive_ops.rs               # ingest / replace / rekey / update_meta / set_new / recycle / restore / purge
    ├── tank_ops.rs                  # create / rename / set_members / add / remove / delete
    └── reconcile.rs                 # 启动核对 + ReconcileReport

crates/lanrurugi-search/src/
├── grouping.rs                      # 新：standalone_view（替代 TANKGROUPED 的现算）
├── engine.rs                        # 四处读者改读 standalone_view
├── indexer.rs                       # 删 TANKGROUPED 相关函数；写函数列入 disallowed
└── keys.rs                          # 删 TANKGROUPED_KEY（保留常量仅供升级时 DEL，移到 library）

crates/lanrurugi-storage/src/repository.rs   # 写方法列入 disallowed；模块级 expect
crates/lanrurugi-api/src/{tankoubons,tank_members,archives,deletions,recycle,recycle_merge,
    scripts,database,download_sources,revision_carryover,patch_provenance,
    redownload_restore,integrity_backfill,share_host,bookmarks,plugins,
    tankoubon_grouping/run}.rs       # 改调书库
crates/lanrurugi-scanner/src/{pipeline,full_scan,relocate}.rs   # 改调书库
crates/lanrurugi-backup/src/{import_legacy,import_snapshot,restore}.rs
crates/lanrurugi-server/src/{main,upgrade_033}.rs   # 启动 reconcile；rebuild_folded_indexes → reconcile
crates/lanrurugi-server/src/upgrade_036.rs          # 新：接受请求前备份并删除 LRR_TANKGROUPED，报告此前被藏起来的档案

clippy.toml                          # 新：disallowed-methods/types，reason 带 [rule-id]
scripts/resource-access/
├── ratchet.py                       # 读 clippy JSON，计数比基线，其余警告照旧失败
├── key-literals.py                  # Redis 键名字面量扫描
├── baseline.toml                    # 文件 × 规则 → 数量（只减不增）
├── owners.toml                      # 允许 #![expect] 豁免的模块
└── test_ratchet.py                  # 脚本自测
.mise.toml                           # clippy 任务改经 ratchet.py；新增 resource-baseline 任务（重算基线，只能变小）
lefthook.yml                         # pre-commit: key-literals（暂存文件）；commit-msg: 基线调大需理由行
.github/workflows/ci.yml             # clippy 步骤改经 ratchet.py；全仓 key-literals
.github/pull_request_template.md     # 新
.claude/rules/{resource-access,library-lifecycle}.md   # 新，paths 按路径加载
docs/dev/{resource-access,library-lifecycle}.md        # 新
docs/dev/README.md, CLAUDE.md, docs/architecture.md     # 入口与架构图更新
.specify/memory/constitution.md      # Principle VIII，2.1.0
```

**Structure Decision**: 新增一个库 crate（`lanrurugi-library`），其余改动落在现有 crate 与仓库根的检查脚本中；见 research R2 为何不放进 storage/api。

## 实施顺序（供 tasks 参考）

1. **规矩先行**：宪章、两份文档、规则文件、PR 模板（纯文档，可先合）。
2. **检查与基线**：`clippy.toml` + `ratchet.py` + `key-literals.py` + 首次生成基线；`mise run clippy`/CI 切换。此时 `library-write` 规则的基线是全部存量。
3. **现算可见性**：`standalone_view` + 五处读者 + 契约测试；`LRR_TANKGROUPED` 启动 `DEL`。单独即可让 NAS 64 本恢复（US1 的最小可交付）。
4. **书库**：`derived.rs` → 单行本操作 → 档案操作 → 迁移调用方（scanner、backup、api），每迁完一个文件基线对应下降；结束时 `library-write` 基线为 0。
5. **启动核对**：`reconcile.rs`、`serve` 后台启动、报告/活动/遥测；`rebuild_folded_indexes` 与 `rekey_one` 改走书库。
6. **收尾**：`docs/architecture.md`、CLAUDE.md 的 036 条目、性能基准（SC-004/005）、NAS 验收（日志里的修复报告）。

## Complexity Tracking

无。

# Research: 036 外部资源访问规范 + 档案/单行本生命周期统管

调研日期 2026-12-10，基于 `perf/recommend-topn-packed`（d50fff87）。

## R1. 「合并单行本时可见」怎样在搜索时现算

**现状**：`LRR_TANKGROUPED`（`lanrurugi-search::keys::TANKGROUPED_KEY`）由 `indexer::index_new_archive`（25 处调用）、`remove_archive_index`、`sync_tank_membership`（10 处）、`add_tank_to_index`（5 处）、`remove_tank_from_index`（3 处）增删；读者是 `engine.rs` 的四处（非 member-aware 的候选集、`fold_tanks`、分页总数 `SCARD`、`in:tank`）与 `tankoubon_grouping/run.rs`。`engine.rs` 的 member-aware 分支（默认管理员搜索）**已经**用 `KEYS <40 位>` + `KEYS TANK_??????????` 列出全部档案与单行本，再由 `fold_tanks` 逐个读每个单行本的 zset（score ≥ 1 的成员）。

**Decision**：新增 `lanrurugi_search::grouping::standalone_view(archive_conn) -> StandaloneView { tanks, members, standalone }`：一次 `KEYS TANK_??????????`，然后**一个 pipeline** 对每个单行本 `ZRANGEBYSCORE <tank> 1 +inf`，得到「所有成员」并集；`standalone = 档案 id − 成员 − 未放行（025）`，单行本 id 全部保留（含空单行本）。四处读者与 `tankoubon_grouping/run.rs` 全部改读它；`fold_tanks` 直接复用 view 里已读到的成员表，不再逐个往返——默认搜索的往返次数反而从「1 + 单行本数」降为 2。

**Rationale**：权威事实就是单行本 zset，不存在第二份可以漂移的名单；现算的数据量（数百个单行本）一个 pipeline 读完，member-aware 分支本就付出了列 KEYS 的代价。

**Alternatives**：
- 保留 `LRR_TANKGROUPED`、只靠启动核对修复——问题会在两次启动之间复发，且仍要求所有写入点正确，被拒。
- 用每本档案的反查表 `LANRURUGI_ARCHIVE_TANKOUBONS_<id>` 求成员并集——要读 N 本档案的键，比读数百个单行本多得多；且它本身也是派生数据，被拒（它仍保留给「这本档案属于哪些单行本」的单本查询用，纳入核对）。
- 进程内缓存 + 代数计数器——先不做；SC-004 的基准若超 10% 再加，记为 plan 的性能后备方案。

**升级**（宪章 Principle I：接受请求前、先备份）：新增 `crates/lanrurugi-server/src/upgrade_036.rs`，在 `serve` 中紧接 `upgrade_033` 之后同步运行：若 `LRR_TANKGROUPED` 存在 → 读出全部成员 → 写 `<snapshot_dir>/pre-upgrade-036-tankgrouped.json`（文件备份，不留备份键）→ 用 `standalone_view` 求「现算可见但不在旧名单」（此前被藏起来，NAS 的 64 本就在这里）与「在旧名单但现算不可见」两组差 → `warn!` + 活动记录 `library.upgrade_036`（数量 + 前 20 个 id）→ `DEL`。键不存在时是一次 `EXISTS`。

## R2. 书库统管者放在哪个 crate

**依赖图**（`[dependencies]` 实读）：`storage → core`；`search → core, storage`；`scanner → core, storage, search, …`；`backup` 写档案（`import_legacy.rs` 14 处）；`api → 几乎全部`。

**Decision**：新 crate `crates/lanrurugi-library`，依赖 `core`、`storage`、`search`。`scanner`、`backup`、`api`、`server` 依赖它。它持有档案仓储、单行本仓储、搜索索引写入、回收站登记、活动记录。

**Rationale**：书库必须同时写记录（storage）与派生索引（search），只有在两者之上才没有循环依赖；放进 `api` 则 `scanner`/`backup` 无法使用。

**Alternatives**：把 Library 放进 `lanrurugi-storage` 并把索引写入半边从 `search` 搬进 storage——改动面远大于收益（索引键与读取逻辑都在 search），被拒。

**范围界定**：书库负责「记录 + 派生数据 + 活动记录」的状态迁移。删除到回收站、永久删除中的**文件**移动仍由现有模块（`deletions.rs`、`recycle`、`fsutil`）完成，它们在文件那一步之后调用书库完成状态部分；文件访问的收拢是后续「文件」spec 的事。

## R3. 「只有书库能写档案/单行本」如何强制

Rust 的可见性只能限制到「本 crate」，无法限制到「另一个指定 crate」：仓储在 `storage`、书库在 `library`，`pub(crate)` 做不到；用 cargo feature 门控会因 feature 统一而对整个构建打开。

**Decision**：用 clippy `disallowed-methods` 列出 `ArchiveRepository` / `GroupingRepository` 的全部写方法（`create_or_replace`、`update`、`update_then`、`delete`、`rename_id`、`set_isnew`、`set_blake3`、`set_version_history`、`convert_comma_tags`、`rewrite_stored_tags`、`reindex_archive_membership` 等），以及 `lanrurugi_search::indexer` 的全部写函数。资源所属模块（`lanrurugi-library` 全部、`storage::repository` 自身）在模块顶部用 `#![expect(clippy::disallowed_methods, reason = "resource-owner: library")]` 豁免；豁免只允许出现在 `owners.toml` 登记的模块里，由检查脚本核对。`set_progress` / `set_read_state` 是单字段窄写（宪章 III 允许的形式），不影响派生数据，不列入。

**spec 调整**：FR-008 的「编译阶段就失败」改为「在提交前检查与 CI 的静态检查阶段失败」（已同步改 spec）。效果相同：违规无法合入。

**Alternatives**：密封令牌类型（`WriteToken` 构造函数 `#[doc(hidden)] pub`）——任何 crate 都能调用，等于约定，被拒。

## R4. 其余资源类别的检查规则（clippy 能做到的部分）

| 规则 id | 禁止的路径（实现时以 `cargo clippy` 实际报出的定义路径为准） | 所属模块 |
|---|---|---|
| `redis-conn` | `deadpool::managed::Pool::get`（`deadpool_redis::Pool` 是它的别名）、`redis::cmd`、`redis::pipe` | `lanrurugi-storage`、`lanrurugi-search`、`lanrurugi-library` |
| `fs-write` | `std::fs::{write, rename, remove_file, remove_dir, remove_dir_all, create_dir_all, copy}`、`tokio::fs::` 同名函数、`std::fs::File::create` | `storage::fsutil`、`scanner`（库目录遍历/入库）、各缓存模块（登记于 owners） |
| `subprocess` | `std::process::Command::new`、`tokio::process::Command::new` | `lanrurugi-plugin`、`lanrurugi-book`、`job_worker`、各 `*-ipc` crate |
| `http-client` | `reqwest::Client::new`、`reqwest::Client::builder`、`reqwest::ClientBuilder::build` | `lanrurugi-egress`、`lanrurugi-llm` |
| `plugin-pool` | `lanrurugi_plugin::pool::PluginPool` 的调用方法 | `api::plugins` |
| `library-write` | R3 中列出的写方法 | `lanrurugi-library`、`storage::repository` |

Redis 读命令无法用 clippy 区分（`AsyncCommands` 是 trait 的大量方法），所以以「取连接」为闸口：业务代码拿不到连接就发不了命令。

## R5. 存量怎么办：棘轮基线

**现状**：`mise run clippy` 与 CI 都是 `-D warnings`，直接打开上述 lint 会让约 800 处存量全部报错。

**Decision**：
- `clippy.toml` 里 `disallowed-methods` 每项带 `reason = "[rule-id] … see docs/dev/resource-access.md"`，rule id 写在 reason 开头，便于归类。
- 新脚本 `scripts/resource-access/ratchet.py`：读 `cargo clippy --message-format=json` 的输出；`clippy::disallowed_methods` / `disallowed_types` 按「文件 × rule-id」计数并与 `scripts/resource-access/baseline.toml` 比较——超出失败、低于则失败并提示「把基线降到 N」（迫使修复者同步缩小，防止空位被别人用掉）；**其他任何警告照旧失败**（等价于原来的 `-D warnings`）。`mise run clippy` 与 CI 改为经它执行，只编译一次。
- 基线文件只能变小：脚本比较 `git merge-base` 处的基线，数字变大时要求提交消息含 `Resource-Baseline-Raise: <理由>` 行（commit-msg 钩子检查）。
- `#![expect(...)]` 豁免：脚本核对每一处都在 `scripts/resource-access/owners.toml` 中登记。

**Alternatives**：主 clippy 加 `-A clippy::disallowed_*` 再单独跑一次——两次编译，NAS/本机资源上限下不划算，被拒。

**测试代码不计**：`ratchet.py` 忽略 `tests/`、`examples/`、`benches/` 下的文件，以及文件中第一个 `#[cfg(test)]` 之后的诊断（本仓库测试模块一律放在文件末尾）。

## R6. Redis 键名字面量

clippy 不能识别字符串内容。**Decision**：`scripts/resource-access/key-literals.py`，扫描 `crates/**/*.rs` 中形如 `"LRR_…"`、`"LANRURUGI_…"`、`"TANK_…"`、`"INDEX_…"` 的字符串字面量（含 `format!` 模板）；允许位置为 `storage/src/keys.rs`、`search/src/keys.rs` 与 owners 登记的模块、以及 `#[cfg(test)]`/`tests/` 下；计数同样进 `baseline.toml`（rule id `key-literal`）。lefthook pre-commit 只扫暂存文件（毫秒级），pre-push 与 CI 扫全仓。

## R7. 派生数据「整份重写」的落地方式

**Decision**：每种派生数据有纯函数 `derive(&Archive | &Grouping) -> DerivedEntries`（它应出现在哪些标题/摘要/标签集合、无标签、有来源、新、文件映射、反查表里）。书库的每个写操作都基于 `update_then`：闭包在记录锁内算出新记录，随后在同一锁序内执行 `apply_derived(id, old_derived, new_derived)`——删去 `old − new`、写入 `new`（写入是幂等的整份设定，不是「本次变化」）。记录不存在（删除、换 id 的旧 id）时 `new` 为空。

这和「事件补丁」的差别：输入是**整条旧记录与整条新记录**，不是「这次改了哪个字段」，所以任何字段的漂移只要这本档案被任意操作碰过一次就会被纠正。旧记录之外的漂移（例如某个标签集合里有一条与旧记录也对不上的残留）交给 R8 的全量核对。

## R8. 启动核对

**Decision**：`Library::reconcile()`，在 `serve` 完成 033 升级、开始接受请求**之后**作为后台任务运行（FR-017）：
1. 读全部档案与单行本记录（已有 `list_all`），算出每种派生集合的期望内容；
2. 读各派生集合的实际内容（`ZRANGE`/`SMEMBERS`，`INDEX_*` 用 `SCAN` 列键）；
3. 差集得到「可疑 id」及其应删除的集合清单；
4. 对每个可疑 id 调 `Library::refresh(id, also_remove_from)`：在该记录锁内重新读记录、按此刻事实重写，因此与并发写入互不覆盖（核对开始后新入库的档案不会被误删）；
5. 单行本成员里指向不存在档案的 id：若该 id 在回收站里，只报告（恢复时需要它）；否则从单行本移除并报告。
6. 报告：各集合缺项/多余项数、前 20 个 id、总数、用时。有不一致 → `tracing::warn!`（`lanrurugi_*` 目标的 WARN 已由 018 的 `capture_log_event` 自动上报为遥测事件）+ 一条活动记录（`library.reconcile`）；全部一致 → 一条 `info!`。

旧名单的删除与「此前被藏起来的档案」报告由 R1 的 `upgrade_036` 在接受请求前完成，核对不再碰它。核对范围包括档案→单行本反查表与单行本 zset 的双向一致；回收站条目与磁盘的对应沿用 019 自己的核对，不重复。

**Rationale**：差集只占全量读的一小部分，修复走单本锁，安全且幂等。大库：一次全量读约等于现有 `rebuild_folded_indexes` 的成本（10 万本量级实测在分钟内，与 SC-005 一致），不阻塞请求。

## R9. 换 id 与 LANraragi 导入

- `upgrade_033.rs` / `database.rs` 调用的 `rebuild_folded_indexes` 改为 `Library::reconcile()`（对整库按事实重写，覆盖 TITLES/NEW 等）。
- `rebuild::rekey_one`（换 id）改为 `Library::rekey(old, new)`：旧 id 的派生数据按「空」重写，新 id 按新记录重写。
- `lanrurugi-backup::import_legacy` 建单行本改用 `Library::create_tank` / `set_members`。

## R10. 规则文件、文档入口与 PR 模板

- Claude Code 的 `.claude/rules/*.md` 支持 frontmatter `paths:` 按路径自动加载。新增 `.claude/rules/resource-access.md`（`paths: crates/**/*.rs`）与 `.claude/rules/library-lifecycle.md`（`paths: crates/lanrurugi-{api,scanner,backup,library,search,storage}/**`），内容是两份 `docs/dev/` 文档的要点与链接，不复制全文。
- `.github/pull_request_template.md`：两项勾选。
- 宪章：新增 Principle VIII「外部资源只经由所属模块访问」，1.x → 2.1.0（MINOR）。

## R11. 遗留的未决问题

无需要用户决定的问题。以下按推荐做法定下：
- 空单行本继续可见（与现行为一致，spec US1 场景 4）。
- 同一档案在两个单行本中：现算规则下两者都会折叠它；核对只报告不改。
- 不加手动「修复索引」按钮（用户既定偏好，记忆 `feedback-one-shot-format-migration`）。

# Research: 不再兼容 LANraragi

## R1. 升级转换放在哪里、怎么判断要不要做

**Decision**: 新建 `lanrurugi-server` 启动流程里的一步 `upgrade_033::run`，位置取代现在 `serve` 里的 `bookmarks.migrate_legacy()`（建好 Redis 池与仓库之后、建 `AppState`、启动扫描与 HTTP 监听之前）。配置库写标记 `LANRURUGI_UPGRADE_033`（值为完成时间）；标记存在就整步跳过，启动开销只有一次 `EXISTS`。标记不存在时：

1. 只读检测：逗号标签记录数（`stored_tags` 一次管道读取，NAS 11,020 条约百毫秒级）、031 前书签条目数、兼容键是否存在、旧算法 ID 档案（读文件，见 R4）。
2. 有任何一项要改 → 先写全量快照（R2），成功后按 R3–R6 转换。
3. 全部完成 → 写标记。任何一步失败 → 启动失败，不写标记，下次启动从第 1 步重来（每一步本身幂等）。

**Rationale**: 宪法 2.0.0 Principle I 要求「接请求前一次性转换、先备份、运行时只认新格式」；031 已经在同一位置做同步转换，经验证可行。标记让以后的启动不再读文件（SC-002 的「之后每次不超过 1 秒」）。

**Alternatives considered**: 每次启动都全量检测（不需要标记）——旧 ID 检测要读 11,020 个文件，不可接受；把旧 ID 检测放到后台任务——检测期间扫描器可能把旧 ID 档案的文件当成新文件入库，造成重复记录，必须在扫描器启动前完成。

## R2. 转换前的备份

**Decision**: 调用 028 的 `take_full_backup_in(redis, archive_dir, "pre-upgrade", NoProgress)`（`BGSAVE` 后复制 RDB 到快照目录），把 `take_full_backup_in` 改为 `pub` 并允许 `pre-upgrade` 这个原因名。快照失败则不改任何数据、启动失败（FR-002）。

**Rationale**: 全量快照覆盖所有 Redis 库，恢复路径（设置页、`snapshots restore` 命令）已经存在；不再需要 031 那种为了退回旧版而长期留在 Redis 里的备份键（宪法明确不保留）。

**Alternatives considered**: JSON 导出快照（`take_export`）——不含全部键（书签、诊断等），不足以作为「升级前原样」；只备份被改的键——恢复要靠新工具，没有现成路径。

## R3. 标签：逗号字符串 → JSON

**Decision**: 对 `stored_tags()` 里不以 `[` 开头的每条记录，在每条记录的锁内读原值，用 `TagList::parse`（逗号解析器，仍是上传/接口输入要用的纯函数）解析，按现行规则（`keep_one_per_namespace`、去空值、`date_added` 必有）写回 `to_stored()`。复用 `ArchiveRepository::rewrite_stored_tags` 的写法，但解析器显式用 `parse`。

运行时 `TagList::from_stored` 只接受 JSON。读不懂时：记录日志与诊断事件，返回空列表，并在 `Archive` 上标记 `tags_unreadable`；`ArchiveRepository::update`/`update_then` 发现被修改的记录带这个标记且标签字段要被写入时，拒绝写入并返回错误（FR-008）——这样外部写坏的值不会被一次普通编辑悄悄抹掉。

**Rationale**: 运行时读到旧格式时现在本来就是 `parse` 后再套规则，所以转换结果与用户今天看到的完全一致（spec Assumptions）。`LANRURUGI_AUTO_TAGS`（旧的手动标记来源）在 NAS 上不存在；存在时沿用 `tag_migration.rs` 的规则（不在该哈希里的标签记为手动）并在转换后删除，`tag_migration.rs` 本身并入升级模块。

**Alternatives considered**: 保留运行时回退、只在写入时转换（现状）——正是要删的兼容分支；NAS 上 11,020 条一条都没被转换过就是证据。

## R4. 旧算法档案 ID

**Decision**: 升级时一次性用 `parallel_map`（共用的受限线程池）对每个档案计算 `size_aware_id`（读前 512 KB + 文件大小）；与记录 ID 不同的才进入改键。改键复用 `lanrurugi_storage::rebuild::rekey_all` 的逐条逻辑（`rename_id` + 分类、单行本、图章引用），并补上书签（`LANRURUGI_BOOKMARKS` 里 `"{id}:{page}"` 字段，`BookmarksRepository::rename_archive`）；改键后重建折叠索引（`rebuild_folded_indexes`）。缩略图与页面指纹文件按 ID 存放，不改名，改键后按需重新生成。新 ID 已被另一条记录占用时：与 `rekey_all` 现有做法一致，两条都保留、写进报告（`ids_taken`），不自动合并——合并要替用户在两份标签、进度之间取舍，不该在启动时静默发生。文件读不到的档案保持原样，写进报告。

运行时删除：`scanner/verify.rs`（全仓库无调用者，死代码）、`POST /database/rebuild-index`、`rebuild-index` 子命令。`rekey_all` 与 `run_rebuild_sequence` **保留**：从 LANraragi 导出文件导入后，正是它们把 LANraragi 的旧 ID 换成新 ID——这是导入时的格式转换，不是运行时兼容。`legacy_id` 只剩测试与导入用途时一并评估删除（导入后的改键只需要 `size_aware_id`）。

**Rationale**: NAS 实测 0 个旧 ID，但较早直接接手 LANraragi Redis 的库可能有；扫描器启动后会把这类档案的文件当作新文件，留下一条丢了标签与进度的新记录和一条找不到文件的旧记录——这就是 Principle I 禁止的数据丢失，所以检查必须在扫描器启动前做完。

**Alternatives considered**: 因为 NAS 为 0 就不做——无法排除其他部署；用「记录里有没有 LANrurugi 才写的字段」推断旧 ID——没有可靠的区分字段。

## R5. 031 之前的书签

**Decision**: 把 `BookmarksRepository::migrate_legacy` 并入升级模块，去掉其中写 `*_BACKUP_031` 的部分（由 R2 的快照取代）；`LANRURUGI_PAGE_ANCHORS_031` 的后台锚定（`anchor_marks_once`）保持不变，它是 031 自己的数据补全，不是兼容。运行时的 `BookmarksRepository` 删去对旧形状的识别。

## R6. 兼容专属的键与接口

**Decision**:

- `LRR_DUPLICATE_GROUPS`：重复扫描不再写（删 `LEGACY_GROUPS_KEY`、`legacy_composite`）；删 `GET /database/duplicates` 与前端未被调用的 `useDuplicates`；升级时 `DEL`。NAS 上 `LANRURUGI_DUP_GROUPS` 已有同样 596 组，无需搬运；不存在时（理论上的更老部署）先由旧键生成本程序的分组记录再删。
- `LANRURUGI_BOOKMARKS_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES`（R5 并入后）、`LANRURUGI_AUTO_TAGS`（R3 用完后）：升级时 `DEL`。
- `/api/minion/{id}` → 新增 `GET /api/jobs/{id}`，返回与现在 `/minion/{id}` 相同的 `JobStatus`；前端 `pollJob` 改用它；删除 `/minion/*` 三个路由。路由策略 `route_policy.csv` 同步。

## R7. 接口文档去掉 LANraragi 层

**Decision**: 写一次性脚本 `scripts/legacy-openapi-to-sidecar.py`：读取 `docs/api/legacy-openapi.yaml`，取出本程序仍在提供（以 `api-docgen` 的路由扫描结果为准）且 sidecar 尚未覆盖的操作，套用 `legacy.rs` 现有的两处改写（路径前缀、去掉 `security`），连同它们引用到的 `components/schemas` 写入 `docs/api/sidecar/core.yaml`。之后删除 `legacy.rs`、`--legacy` 参数、`merge` 里的 legacy 来源与 `upstream_only_*` 报告，以及 `legacy-openapi.yaml`。生成结果对比：除来源标注外，每个路径的说明与改前一致（SC-006）。

**Rationale**: 宪法 Principle II 2.0.0 明确旧文件不再作为说明来源；一次性搬进来后由本项目维护，后续改接口时一起改。

**Alternatives considered**: 继续读旧文件但不承诺兼容——与宪法冲突，也让文档依赖上游；手工重写 55 个路径的说明——工作量大且容易漏，搬迁后再按需修改更稳。

## R8. 文档与发版说明

**Decision**: README「能做什么」与「快速开始」里的接手方式、`docs/comparison-with-lanraragi.md`（兼容、回退相关条目）、`docs/architecture.md`（Redis 沿用、启动顺序加入 033 升级、§5.11 存储格式变更约定）、CLAUDE.md（Stack 段「Redis reused as-is」、Phase 1 描述、033 状态）、`crates/lanrurugi-storage/src/keys.rs` 与 `bootstrap.rs` 的模块说明改为新方向。提交信息用 `Changelog:` 行写明删除的接口与「升级后不能直接退回旧版」。

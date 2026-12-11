# Data Model: 036

本功能不新增、不改变任何用户记录的存储形状。下面描述的是书库内部的值类型、被删除的派生键，以及检查工具的两份数据文件。

## 派生数据清单（书库负责）

| 派生数据 | 位置 | 由什么推出 | 本功能的变化 |
|---|---|---|---|
| `LRR_TITLES`（zset，`<小写标题>\0<id>`） | DB_SEARCH | 档案标题；单行本名 | 改由书库整份重写 |
| `LRR_TITLES_FOLDED` | DB_SEARCH | 同上，经 `Equivalence` 折叠 | 同上 |
| `LRR_SUMMARIES_FOLDED` | DB_SEARCH | 摘要（空摘要无条目） | 同上 |
| `INDEX_<tag>`（set） | DB_SEARCH | 标签列表 | 同上 |
| `LRR_UNTAGGED` / `LRR_SOURCE_TAGGED` | DB_SEARCH | 标签列表 | 同上 |
| `LRR_NEW` | DB_SEARCH | `isnew` | 同上 |
| `LRR_FILEMAP`（hash，路径 → id） | DB_CONFIG | `file` 字段 | 同上 |
| `LANRURUGI_ARCHIVE_TANKOUBONS_<id>`（set） | DB_ARCHIVE | 各单行本 zset 的成员 | 同上（按单行本成员整份重写） |
| ~~`LRR_TANKGROUPED`~~ | DB_SEARCH | — | **删除**；改为搜索时现算（`StandaloneView`） |

权威事实：档案记录（hash，40 位 id）与单行本 zset（`TANK_<10 位>`，score < 1 为元数据字段，score ≥ 1 为有序成员）。未放行（025 `LANRURUGI_PENDING_VISIBILITY`）与回收站（`LANRURUGI_RECYCLE_BIN`）不属派生数据，由它们各自模块维护，书库只读取。

## 值类型（`lanrurugi-library`）

### `DerivedEntries`

一条记录「此刻应出现在哪里」的完整描述，由纯函数 `derive_archive(&Archive, &Equivalence)` / `derive_tank(&Grouping, &Equivalence)` 产生。

| 字段 | 说明 |
|---|---|
| `title_member: Option<String>` | `LRR_TITLES` 成员 |
| `folded_title_member: Option<String>` | `LRR_TITLES_FOLDED` 成员 |
| `summary_member: Option<String>` | `LRR_SUMMARIES_FOLDED` 成员（无摘要为 `None`） |
| `tag_sets: BTreeSet<String>` | 应包含此 id 的 `INDEX_*` 键 |
| `untagged / source_tagged / is_new: bool` | 三个名单的成员资格 |
| `file: Option<String>` | `LRR_FILEMAP` 的路径（单行本为 `None`） |

规则：
- `apply_derived(id, old: &DerivedEntries, new: &DerivedEntries)`：删除 `old` 中不在 `new` 的每一项，写入 `new` 的全部项；一个 pipeline、`atomic()`。记录被删除时 `new = DerivedEntries::empty()`。
- `derive_*` 是纯函数，单元测试覆盖每个字段。

### `StandaloneView`（`lanrurugi-search::grouping`）

| 字段 | 说明 |
|---|---|
| `tanks: Vec<TankId>` | 全部单行本（含空单行本） |
| `members: HashMap<TankId, Vec<ArchiveId>>` | 每个单行本的有序成员 |
| `folded: HashSet<ArchiveId>` | 所有成员的并集 |

`is_standalone(id) = !id.is_tank() && !folded.contains(id)`；分组搜索的候选与总数 = 档案 id − `folded` − 未放行 + `tanks`。一次 `KEYS` + 一个 pipeline 构建，单次搜索内复用。

### `ReconcileReport`

| 字段 | 说明 |
|---|---|
| `archives_checked / tanks_checked: usize` | |
| `per_index: BTreeMap<&'static str, IndexDiff>` | 每种派生数据：`missing`、`extra`（含幽灵 id）数量 + 前 20 个 id |
| `dangling_members: Vec<(TankId, ArchiveId, DanglingAction)>` | `Removed` 或 `KeptInRecycleBin` |
| `elapsed: Duration` | |

### `Upgrade036Report`（`lanrurugi-server::upgrade_036`）

| 字段 | 说明 |
|---|---|
| `backup_file` | 旧名单的 JSON 备份文件名 |
| `legacy_entries` | 旧名单条目数 |
| `previously_hidden` | 现算可见但不在旧名单的档案：数量 + 前 20 个 id |
| `previously_extra` | 在旧名单但现算不可见：数量 + 前 20 个 id |

`is_clean()` 为真时只记 `info!`；否则 `warn!`（自动成为 018 遥测事件）+ 活动记录 `library.reconcile`（`details` 为报告的 JSON）。

## 状态迁移（档案）

```text
(不存在) --ingest--> 待放行(025) --publish--> 可见
可见 --replace(新版本)/update_meta/set_new/add_to_tank/remove_from_tank--> 可见
可见 --rekey(old→new)--> 可见(new)；old 的派生数据按 empty 重写
可见 --recycle--> 回收站（记录移出、派生数据按 empty 重写、单行本成员关系随回收站条目保存）
回收站 --restore--> 可见（按恢复后的记录整份重写）
回收站 --purge--> (不存在)
```

每个箭头都是 `Library` 的一个方法，均在 `update_then`（或 `create_or_replace` + 锁）内写记录后调用 `apply_derived`。

## 检查工具的数据文件

### `scripts/resource-access/baseline.toml`

```toml
# 文件 × 规则 → 存量违规数。只能变小；见 docs/dev/resource-access.md。
["crates/lanrurugi-api/src/archives.rs"]
redis-conn = 23
fs-write = 11
key-literal = 4
```

- 文件不在表中即视为全部 0。
- `ratchet.py` 实测数 > 基线 → 失败；< 基线 → 失败并提示「运行 `mise run resource-baseline` 缩小基线」。
- `library-write` 规则在本 spec 结束时不得出现在表中。

### `scripts/resource-access/owners.toml`

```toml
# 允许 #![expect(clippy::disallowed_methods, reason = "resource-owner: …")] 的模块与它所属的资源。
"crates/lanrurugi-library/src/lib.rs" = ["library-write", "redis-conn"]
"crates/lanrurugi-storage/src/repository.rs" = ["library-write", "redis-conn"]
```

`ratchet.py` 核对：每个 `resource-owner` 豁免都在此登记；登记的模块里出现了不属于它的规则 → 失败。

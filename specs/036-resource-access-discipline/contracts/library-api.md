# Contract: `lanrurugi_library::Library`

对 `api`、`scanner`、`backup`、`server` 暴露的全部操作。签名为意图描述，实现时参数可按调用方实际需要微调，但**语义与「每个操作完成后派生数据与记录一致」不可放宽**。

```rust
pub struct Library { /* 档案仓储、单行本仓储、search pool、config pool、Equivalence、活动记录 */ }

impl Library {
    pub fn new(redis: &RedisDbs, eq: Arc<Equivalence>) -> Self;

    // ---- 档案 ----
    /// 新档案入库（扫描、上传、下载、分享导入、拆分、导入）。写记录 + 全部派生数据。
    pub async fn ingest(&self, archive: Archive, ctx: &OpCtx) -> Result<()>;
    /// 同 id 文件替换为新版本，或其他整条记录替换（恢复快照）。
    pub async fn replace(&self, archive: Archive, ctx: &OpCtx) -> Result<()>;
    /// 改元数据：闭包在记录锁内执行，返回后整份重写派生数据。慢操作必须在调用前完成。
    pub async fn update_archive<F>(&self, id: &ArchiveId, change: F, ctx: &OpCtx) -> Result<Option<Archive>>
        where F: FnOnce(&mut Archive) + Send;
    pub async fn set_new(&self, id: &ArchiveId, is_new: bool) -> Result<bool>;
    /// 换 id：旧 id 的派生数据按空重写；单行本成员、书签等引用一并改指新 id。
    pub async fn rekey(&self, old: &ArchiveId, new: &ArchiveId, ctx: &OpCtx) -> Result<()>;
    /// 移入回收站的状态部分（文件已由调用方移走）。返回被移出的单行本成员关系，供回收站条目保存。
    pub async fn recycle(&self, id: &ArchiveId, ctx: &OpCtx) -> Result<RecycledState>;
    pub async fn restore(&self, archive: Archive, state: RecycledState, ctx: &OpCtx) -> Result<()>;
    pub async fn purge(&self, id: &ArchiveId, ctx: &OpCtx) -> Result<()>;

    // ---- 单行本 ----
    pub async fn create_tank(&self, grouping: Grouping, ctx: &OpCtx) -> Result<TankId>;
    pub async fn update_tank<F>(&self, id: &TankId, change: F, ctx: &OpCtx) -> Result<Option<Grouping>>
        where F: FnOnce(&mut Grouping) + Send;          // 改名、摘要、标签
    pub async fn set_members(&self, id: &TankId, members: Vec<ArchiveId>, ctx: &OpCtx) -> Result<()>;
    pub async fn add_member(&self, id: &TankId, archive: &ArchiveId, at: Option<usize>, ctx: &OpCtx) -> Result<()>;
    pub async fn remove_member(&self, id: &TankId, archive: &ArchiveId, ctx: &OpCtx) -> Result<()>;
    pub async fn delete_tank(&self, id: &TankId, ctx: &OpCtx) -> Result<()>;

    // ---- 维护 ----
    /// 按此刻事实重写一条记录的派生数据；also_remove_from 是核对发现的、旧记录推不出来的残留。
    pub async fn refresh(&self, id: &RecordId, also_remove_from: &[DerivedSlot]) -> Result<()>;
    /// 全量核对（启动后台任务、033 升级、`POST /database/…` 重建入口共用）。
    pub async fn reconcile(&self) -> Result<ReconcileReport>;
}

/// 谁、为什么：决定活动记录的 actor 与 auto/manual。
pub struct OpCtx { pub actor: Actor, pub mode: AutoOrManual, pub reason: Option<String> }
```

## 不变量（每个方法的后置条件，测试据此编写）

1. 对任一被触及的 id，`derive_*(当前记录)` 与派生集合中的实际条目完全一致；记录不存在时该 id 不出现在任何派生集合里。
2. 单行本成员变化后，`LANRURUGI_ARCHIVE_TANKOUBONS_<member>` 与单行本 zset 一致（双向）。
3. 单行本的创建、改名、成员增删、删除各写一条活动记录（`tankoubon.*` 现有动作）。
4. 闭包在记录锁内执行；网络、渲染、LLM 不得在闭包内。
5. 失败时（Redis 错误）不吞错误，返回给调用方；已写入的部分由下一次操作或启动核对纠正。

## 被取代的入口

| 旧入口 | 新入口 |
|---|---|
| `ArchiveRepository::{create_or_replace, update, update_then, delete, rename_id, set_isnew, set_blake3, set_version_history, convert_comma_tags, rewrite_stored_tags}` | 上表对应方法（仓储方法本身保留，仅书库与仓储模块可调） |
| `GroupingRepository::{create_or_replace, update, update_then, delete}` | `*_tank` / `*_member` |
| `indexer::{index_new_archive, remove_archive_index, update_title_index, update_tag_indexes, update_summary_index, remove_title_index, remove_summary_index, set_isnew_index, sync_tank_membership}` | 书库内部的 `apply_derived` |
| `indexer::{add_tank_to_index, remove_tank_from_index}` | 删除（`LRR_TANKGROUPED` 不再存在） |
| `indexer::rebuild_folded_indexes` | `Library::reconcile` |
| `rebuild::rekey_one` 的记录部分 | `Library::rekey` |

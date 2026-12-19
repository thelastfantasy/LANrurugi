//! Lifecycle operations: the record write and the derived data, together. Each mirrors the
//! repository call it replaces (same arguments, same `repository::Result`), so a caller's error
//! handling does not change; a derived-data write that fails is logged and left to
//! [`Library::reconcile`], since the record itself is already written.

use std::collections::BTreeSet;
use std::future::Future;

use lanrurugi_core::entities::{Archive, Grouping};
use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_storage::repository::Result;

use crate::derived::{self, derive_archive, derive_tank, Slot};
use crate::Library;

impl Library {
    async fn rewrite(&self, id: &str, old: &BTreeSet<Slot>, new: &BTreeSet<Slot>) {
        if let Err(e) = derived::apply(&self.search_pool, old, new).await {
            tracing::warn!(%id, error = %e, "derived data not rewritten; the start-up check will");
        }
    }

    /// After a write that went around the record lock: rewrite from the record as it is now,
    /// dropping whatever `before` warranted that it no longer does.
    async fn settle(&self, id: &str, before: BTreeSet<Slot>) {
        let before: Vec<Slot> = before.into_iter().collect();
        if let Err(e) = self.refresh(id, &before).await {
            tracing::warn!(%id, error = %e, "derived data not rewritten; the start-up check will");
        }
    }

    // ---- archives ----

    /// `ArchiveRepository::update`, with the derived data rewritten under the same lock.
    pub async fn update_archive<F>(&self, id: &ArchiveId, change: F) -> Result<Option<Archive>>
    where
        F: FnOnce(&mut Archive),
    {
        self.update_archive_then(id, change, |_, _| async {}).await
    }

    /// [`Self::update_archive`], then `then(before, after)` under the same lock when it changed.
    /// The lock is not reentrant: `then` must not change this archive again (or anything else that
    /// takes its lock) — spawn that work instead.
    pub async fn update_archive_then<F, A, Fut>(
        &self,
        id: &ArchiveId,
        change: F,
        then: A,
    ) -> Result<Option<Archive>>
    where
        F: FnOnce(&mut Archive),
        A: FnOnce(Archive, Archive) -> Fut,
        Fut: Future<Output = ()>,
    {
        self.archives
            .update_then(id, change, |before, after| async move {
                let old = derive_archive(&before, &self.eq);
                let new = derive_archive(&after, &self.eq);
                self.rewrite(id.as_str(), &old, &new).await;
                then(before, after).await;
            })
            .await
    }

    /// A new archive, or a deliberate whole replacement (`ArchiveRepository::create_or_replace`).
    pub async fn put_archive(&self, archive: &Archive) -> Result<()> {
        let before = self
            .archives
            .get(&archive.id)
            .await?
            .map(|a| derive_archive(&a, &self.eq))
            .unwrap_or_default();
        self.archives.create_or_replace(archive).await?;
        self.settle(archive.id.as_str(), before).await;
        Ok(())
    }

    /// Deletes the record and takes it out of every derived set; the deleted record, if any.
    pub async fn delete_archive(&self, id: &ArchiveId) -> Result<Option<Archive>> {
        let before = self.archives.get(id).await?;
        self.archives.delete(id).await?;
        let slots = before
            .as_ref()
            .map(|a| derive_archive(a, &self.eq))
            .unwrap_or_default();
        self.settle(id.as_str(), slots).await;
        Ok(before)
    }

    /// The record moves to a new id: the old id leaves every derived set, the new one joins.
    pub async fn rekey_archive(&self, old: &ArchiveId, new: &ArchiveId) -> Result<()> {
        let before = self
            .archives
            .get(old)
            .await?
            .map(|a| derive_archive(&a, &self.eq))
            .unwrap_or_default();
        self.archives.rename_id(old, new).await?;
        self.settle(old.as_str(), before).await;
        self.settle(new.as_str(), BTreeSet::new()).await;
        // Same work under a new content id: a link to the old id follows it.
        if let Err(e) = self
            .successors()
            .record(old.as_str(), &[new.as_str().to_string()])
            .await
        {
            tracing::warn!(%old, %new, error = %e, "could not record where a re-keyed archive went");
        }
        Ok(())
    }

    /// Where replaced archives went (`lanrurugi_storage::archive_successors`).
    pub fn successors(&self) -> lanrurugi_storage::archive_successors::ArchiveSuccessorsRepository {
        lanrurugi_storage::archive_successors::ArchiveSuccessorsRepository::new(
            self.archive_pool.clone(),
        )
    }

    /// The "new" flag alone (never a whole-record write, #302); whether the record exists.
    pub async fn set_new(&self, id: &ArchiveId, isnew: bool) -> Result<bool> {
        let exists = self.archives.set_isnew(id, isnew).await?;
        self.settle(id.as_str(), BTreeSet::new()).await;
        Ok(exists)
    }

    /// Rewrites an archive's or Tankoubon's derived data from its record, e.g. after a write
    /// another module made through its own narrow writer.
    pub async fn reindex(&self, id: &str) {
        self.settle(id, BTreeSet::new()).await;
    }

    // ---- Tankoubons ----

    /// `GroupingRepository::update`, with the Tankoubon's derived data rewritten under its lock.
    pub async fn update_tank<F>(&self, id: &TankId, change: F) -> Result<Option<Grouping>>
    where
        F: FnOnce(&mut Grouping),
    {
        self.update_tank_then(id, change, |_, _| async {}).await
    }

    /// [`Self::update_tank`], then `then(before, after)` under the same lock when it changed.
    /// As with [`Self::update_archive_then`], `then` must not take this Tankoubon's lock again.
    pub async fn update_tank_then<F, A, Fut>(
        &self,
        id: &TankId,
        change: F,
        then: A,
    ) -> Result<Option<Grouping>>
    where
        F: FnOnce(&mut Grouping),
        A: FnOnce(Grouping, Grouping) -> Fut,
        Fut: Future<Output = ()>,
    {
        self.groupings
            .update_then(id, change, |before, after| async move {
                let old = derive_tank(&before, &self.eq);
                let new = derive_tank(&after, &self.eq);
                self.rewrite(id.as_str(), &old, &new).await;
                then(before, after).await;
            })
            .await
    }

    /// A new Tankoubon, or a deliberate whole replacement.
    pub async fn put_tank(&self, grouping: &Grouping) -> Result<()> {
        let before = self
            .groupings
            .get(&grouping.tankid)
            .await?
            .map(|g| derive_tank(&g, &self.eq))
            .unwrap_or_default();
        self.groupings.create_or_replace(grouping).await?;
        self.settle(grouping.tankid.as_str(), before).await;
        Ok(())
    }

    /// Deletes the Tankoubon and its derived data; the deleted record, if any.
    pub async fn delete_tank(&self, id: &TankId) -> Result<Option<Grouping>> {
        let before = self.groupings.get(id).await?;
        self.groupings.delete(id).await?;
        let slots = before
            .as_ref()
            .map(|g| derive_tank(g, &self.eq))
            .unwrap_or_default();
        self.settle(id.as_str(), slots).await;
        Ok(before)
    }
}

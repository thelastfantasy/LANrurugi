//! The library: the one owner of archive and Tankoubon lifecycles (spec 036). A record and
//! everything derived from it — the search indexes, the archive→Tankoubon reverse index — change
//! together through here, and derived data is always rewritten from the record as it is now, never
//! patched with "what this call changed". [`Library::reconcile`] checks all of it at start-up and
//! puts right whatever has drifted, reporting what it found.
//!
//! Development rules: `docs/dev/library-lifecycle.md`.

#![allow(
    clippy::disallowed_methods,
    reason = "resource-owner: library-write, redis-conn"
)]

pub mod derived;
mod ops;
pub mod reconcile;

use std::collections::BTreeSet;
use std::sync::Arc;

use deadpool_redis::Pool;
use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_search::Equivalence;
use lanrurugi_storage::redis::RedisDbs;
use lanrurugi_storage::repository::{ArchiveRepository, GroupingRepository};
use thiserror::Error;

pub use derived::Slot;
pub use reconcile::ReconcileReport;

#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("pool error: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    #[error("repository error: {0}")]
    Repository(#[from] lanrurugi_storage::repository::RepositoryError),
    #[error("recycle bin error: {0}")]
    Recycle(#[from] lanrurugi_storage::recycle::RecycleError),
    #[error("search index error: {0}")]
    Index(#[from] lanrurugi_search::indexer::IndexerError),
}

pub type Result<T> = std::result::Result<T, LibraryError>;

#[derive(Clone)]
pub struct Library {
    archives: ArchiveRepository,
    groupings: GroupingRepository,
    archive_pool: Pool,
    search_pool: Pool,
    eq: Arc<Equivalence>,
}

impl Library {
    pub fn new(redis: &RedisDbs, eq: Arc<Equivalence>) -> Self {
        Self::with_pools(redis.archive.clone(), redis.search.clone(), eq)
    }

    /// On given pools — the scanner's own, so its writes queue behind other scan writes instead of
    /// behind requests (#206).
    pub fn with_pools(archive: Pool, search: Pool, eq: Arc<Equivalence>) -> Self {
        Library {
            archives: ArchiveRepository::new(archive.clone()),
            groupings: GroupingRepository::new(archive.clone()),
            archive_pool: archive,
            search_pool: search,
            eq,
        }
    }

    /// Rewrites one record's derived data from the record as it is now, under its lock, so a
    /// concurrent write of the same record cannot be undone. `also_remove` names memberships found
    /// elsewhere that the record may have had (a check's leftovers); any of them the record still
    /// warrants stay. A record that no longer exists is removed from all of them.
    pub async fn refresh(&self, id: &str, also_remove: &[Slot]) -> Result<()> {
        let old: BTreeSet<Slot> = also_remove.iter().cloned().collect();
        if id.starts_with("TANK_") {
            let tankid = TankId(id.to_string());
            let _guard = lanrurugi_storage::record_lock::lock(&format!("tankoubon:{tankid}")).await;
            let new = match self.groupings.get(&tankid).await? {
                Some(grouping) => derived::derive_tank(&grouping, &self.eq),
                None => BTreeSet::new(),
            };
            derived::apply(&self.search_pool, &old, &new).await
        } else {
            let archive_id = ArchiveId(id.to_string());
            let _guard =
                lanrurugi_storage::record_lock::lock(&format!("archive:{archive_id}")).await;
            let new = match self.archives.get(&archive_id).await? {
                Some(archive) => derived::derive_archive(&archive, &self.eq),
                None => BTreeSet::new(),
            };
            derived::apply(&self.search_pool, &old, &new).await
        }
    }

    pub fn equivalence(&self) -> &Equivalence {
        &self.eq
    }

    /// The archive repository, for reads. Its writes are the library's own (`library-write`).
    pub fn archives(&self) -> &ArchiveRepository {
        &self.archives
    }

    /// The Tankoubon repository, for reads.
    pub fn groupings(&self) -> &GroupingRepository {
        &self.groupings
    }
}

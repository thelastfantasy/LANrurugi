//! ToC entries as an array: chapters were stored as a `{page: name}` object, which has no room for
//! the page anchor each entry now carries (`TocEntry::anchor`). This converts every archive still
//! holding the object, once, after a full snapshot, before the server takes requests; the runtime
//! reads only the array afterwards (constitution Principle I). Recycle-bin snapshots are serialized
//! `Archive`s and were always arrays. [`MARKER_KEY`] records completion, after which a start costs
//! one `EXISTS`. Runs before [`crate::upgrade_toc_codes`], which reads chapters through the runtime.

use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_storage::redis::RedisDbs;
use lanrurugi_storage::repository::{legacy_toc, ArchiveRepository};

/// Config DB: set (to the completion time) once no archive holds the object shape.
pub const MARKER_KEY: &str = "LANRURUGI_TOC_ARRAY_V1";

/// Converts what is left in the object shape if it has not run yet; how many archives changed,
/// `None` when it had already completed earlier.
pub async fn run(redis: &RedisDbs, archive_dir: &Path) -> anyhow::Result<Option<usize>> {
    let mut config = redis.config.get().await?;
    let done: bool = config.exists(MARKER_KEY).await?;
    if done {
        return Ok(None);
    }
    drop(config);

    let archives = ArchiveRepository::new(redis.archive.clone());
    let pending: Vec<ArchiveId> = archives
        .stored_tocs()
        .await?
        .into_iter()
        .filter(|(_, raw)| legacy_toc(raw))
        .map(|(id, _)| ArchiveId(id))
        .collect();

    let mut converted = 0;
    if !pending.is_empty() {
        let snapshot = lanrurugi_api::snapshots::take_full_backup_in(
            redis,
            archive_dir,
            "pre-upgrade",
            Arc::new(lanrurugi_api::snapshots::NoProgress),
        )
        .await
        .map_err(anyhow::Error::msg)
        .context("ToC array: the pre-upgrade snapshot failed, so nothing was converted")?;
        tracing::info!(snapshot = %snapshot.name, "ToC array: pre-upgrade snapshot written");
        for id in &pending {
            if archives.convert_legacy_toc(id).await? {
                converted += 1;
            }
        }
    }

    let mut config = redis.config.get().await?;
    let _: () = config
        .set(MARKER_KEY, jiff::Timestamp::now().to_string())
        .await?;
    tracing::info!(
        archives = converted,
        "ToC array: stored chapter objects converted"
    );
    Ok(Some(converted))
}

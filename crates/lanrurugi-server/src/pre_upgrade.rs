//! The one full backup the start-up conversions share. Each conversion that finds work asks for it
//! before changing anything; the first ask writes a `pre-upgrade` backup and the rest reuse it, so a
//! start that runs several conversions costs one Redis copy rather than one each.

use std::path::Path;
use std::sync::Arc;

use lanrurugi_storage::redis::RedisDbs;
use tokio::sync::OnceCell;

pub struct PreUpgradeBackup<'a> {
    redis: &'a RedisDbs,
    archive_dir: &'a Path,
    taken: OnceCell<String>,
}

impl<'a> PreUpgradeBackup<'a> {
    pub fn new(redis: &'a RedisDbs, archive_dir: &'a Path) -> Self {
        Self {
            redis,
            archive_dir,
            taken: OnceCell::new(),
        }
    }

    /// The backup's name, writing it the first time. A failure is not remembered: the next ask
    /// tries again (and the caller that got the error converts nothing).
    pub async fn ensure(&self) -> anyhow::Result<String> {
        let name = self
            .taken
            .get_or_try_init(|| async {
                let entry = lanrurugi_api::snapshots::take_full_backup_in(
                    self.redis,
                    self.archive_dir,
                    "pre-upgrade",
                    Arc::new(lanrurugi_api::snapshots::NoProgress),
                )
                .await
                .map_err(anyhow::Error::msg)?;
                tracing::info!(snapshot = %entry.name, "pre-upgrade backup written");
                anyhow::Ok(entry.name)
            })
            .await?;
        Ok(name.clone())
    }
}

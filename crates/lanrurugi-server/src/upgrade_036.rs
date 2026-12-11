//! Retires `LRR_TANKGROUPED` (spec 036). Grouped searches now work out their rows from the
//! Tankoubons themselves (`lanrurugi_search::grouping`), so the set — which about ten writers kept
//! by hand and nothing ever checked — has no reader left. Before it goes, once and before the
//! server takes requests: its members are written to a JSON file next to the snapshots (the
//! backup Principle I asks for; it holds nothing a Tankoubon record does not), and it is compared
//! with what the Tankoubons say, so the log and the activity record name every archive the old set
//! had been hiding from the default search. Afterwards a start costs one `EXISTS`.

use std::collections::HashSet;
use std::path::Path;

use anyhow::Context;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_search::grouping::{archive_ids, TankView};
use lanrurugi_search::keys::LEGACY_TANKGROUPED_KEY;
use lanrurugi_storage::redis::RedisDbs;
use serde::Serialize;

/// How many ids each list in the report names; the counts are always complete.
const SAMPLE: usize = 20;

#[derive(Debug, Default, Serialize)]
pub struct Upgrade036Report {
    pub backup_file: String,
    pub legacy_entries: usize,
    /// Archives the grouped search shows now that the old set had left out.
    pub previously_hidden: usize,
    pub previously_hidden_ids: Vec<String>,
    /// Entries the old set had that are no row now: folded members, deleted ids.
    pub previously_extra: usize,
    pub previously_extra_ids: Vec<String>,
}

/// Runs if the old set still exists; `None` when there is nothing to do.
pub async fn run(redis: &RedisDbs, archive_dir: &Path) -> anyhow::Result<Option<Upgrade036Report>> {
    let mut search = redis.search.get().await?;
    let exists: bool = search.exists(LEGACY_TANKGROUPED_KEY).await?;
    if !exists {
        return Ok(None);
    }
    let mut legacy: Vec<String> = search.smembers(LEGACY_TANKGROUPED_KEY).await?;
    legacy.sort_unstable();

    let dir = lanrurugi_storage::paths::snapshot_dir(archive_dir);
    std::fs::create_dir_all(&dir).context("036 upgrade: cannot create the snapshot directory")?;
    let backup_file = format!(
        "pre-upgrade-036-tankgrouped-{}.json",
        jiff::Timestamp::now().as_second()
    );
    std::fs::write(dir.join(&backup_file), serde_json::to_vec(&legacy)?)
        .context("036 upgrade: the backup of LRR_TANKGROUPED failed, so it was kept")?;

    let mut archive = redis.archive.get().await?;
    let view = TankView::load(&mut archive).await?;
    let rows = view.rows(archive_ids(&mut archive).await?);
    let old: HashSet<&String> = legacy.iter().collect();
    let mut hidden: Vec<String> = rows
        .iter()
        .filter(|id| !old.contains(id))
        .cloned()
        .collect();
    let mut extra: Vec<String> = legacy
        .iter()
        .filter(|id| !rows.contains(*id))
        .cloned()
        .collect();
    hidden.sort_unstable();
    extra.sort_unstable();

    let _: () = search.del(LEGACY_TANKGROUPED_KEY).await?;
    let report = Upgrade036Report {
        backup_file,
        legacy_entries: legacy.len(),
        previously_hidden: hidden.len(),
        previously_hidden_ids: hidden.into_iter().take(SAMPLE).collect(),
        previously_extra: extra.len(),
        previously_extra_ids: extra.into_iter().take(SAMPLE).collect(),
    };
    if report.previously_hidden > 0 || report.previously_extra > 0 {
        tracing::warn!(
            report = %serde_json::to_string(&report).unwrap_or_default(),
            "036 upgrade: the old grouped-search set disagreed with the Tankoubons; the default search now follows the Tankoubons"
        );
    } else {
        tracing::info!(
            entries = report.legacy_entries,
            "036 upgrade: old grouped-search set removed"
        );
    }
    Ok(Some(report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_storage::test_support::{test_redis_dbs, RedisTestLock};

    /// The NAS case: archives missing from the old set are named as previously hidden, a folded
    /// member it still listed as extra; the set is backed up to a file and gone afterwards.
    #[tokio::test]
    async fn the_old_set_is_backed_up_compared_and_removed() {
        let Some(redis) = test_redis_dbs().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let lock = RedisTestLock::acquire(&redis.config, "upgrade-036").await;
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let hidden_a = format!("{:0>40}", format!("{n}a"));
        let hidden_b = format!("{:0>40}", format!("{n}b"));
        let shown = format!("{:0>40}", format!("{n}c"));
        let member = format!("{:0>40}", format!("{n}d"));
        let tank = format!("TANK_{:0>10}", n % 10_000_000_000);
        let mut archive = redis.archive.get().await.unwrap();
        let mut search = redis.search.get().await.unwrap();
        for id in [&hidden_a, &hidden_b, &shown, &member] {
            let _: () = archive.hset(id, "title", "t").await.unwrap();
        }
        let _: () = archive
            .zadd_multiple(&tank, &[(0, "name_x"), (1, member.as_str())])
            .await
            .unwrap();
        let _: () = search
            .sadd(
                LEGACY_TANKGROUPED_KEY,
                &[shown.as_str(), member.as_str(), tank.as_str()],
            )
            .await
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let report = run(&redis, dir.path())
            .await
            .unwrap()
            .expect("the set existed");

        let hidden = &report.previously_hidden_ids;
        assert!(hidden.contains(&hidden_a) || report.previously_hidden > SAMPLE);
        assert!(report.previously_hidden >= 2);
        assert!(!hidden.contains(&shown) && !hidden.contains(&member));
        assert!(report.previously_extra >= 1);
        let backup = lanrurugi_storage::paths::snapshot_dir(dir.path()).join(&report.backup_file);
        let saved: Vec<String> = serde_json::from_slice(&std::fs::read(backup).unwrap()).unwrap();
        assert!(saved.contains(&member) && saved.contains(&tank));
        let exists: bool = search.exists(LEGACY_TANKGROUPED_KEY).await.unwrap();
        assert!(!exists);
        assert!(
            run(&redis, dir.path()).await.unwrap().is_none(),
            "once only"
        );

        for id in [&hidden_a, &hidden_b, &shown, &member, &tank] {
            let _: () = archive.del(id).await.unwrap();
        }
        lock.release().await;
    }
}

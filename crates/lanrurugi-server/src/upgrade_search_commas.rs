//! A comma no longer separates search terms (only an `origin:` list reads it, inside its value), so
//! the searches a library keeps — dynamic categories' predicates and every account's history — are
//! rewritten once with spaces where they had separating commas, after a full snapshot, before the
//! server takes requests. Quoted text stays as written. A marker records completion
//! (`keys::SEARCH_COMMAS_MARKER_KEY`), after which a start costs one `EXISTS`.

use anyhow::Context;
use lanrurugi_search::grammar::without_comma_separators;
use lanrurugi_storage::redis::RedisDbs;
use lanrurugi_storage::repository::CategoryRepository;
use lanrurugi_storage::search_history::SearchHistoryRepository;

/// Converts stored searches if it has not run yet; returns how many changed, `None` when it had
/// already completed earlier.
pub async fn run(
    redis: &RedisDbs,
    backup: &crate::pre_upgrade::PreUpgradeBackup<'_>,
) -> anyhow::Result<Option<usize>> {
    let categories = CategoryRepository::new(redis.archive.clone());
    let history = SearchHistoryRepository::new(redis.config.clone());
    if history.commas_converted().await? {
        return Ok(None);
    }
    let pending: Vec<_> = categories
        .list_all()
        .await?
        .into_iter()
        .filter(|c| c.search.as_deref().is_some_and(|s| s.contains(',')))
        .map(|c| c.catid)
        .collect();

    // The snapshot is only worth taking when something will change.
    if !pending.is_empty() || history.any(|e| e.contains(',')).await? {
        backup
            .ensure()
            .await
            .context("search commas: the pre-upgrade snapshot failed, so nothing was converted")?;
    }
    let mut changed = 0;
    for catid in &pending {
        categories
            .update(catid, |c| {
                if let Some(search) = &c.search {
                    let rewritten = without_comma_separators(search);
                    if rewritten != *search {
                        changed += 1;
                        c.search = Some(rewritten);
                    }
                }
            })
            .await?;
    }
    let history_changed = history
        .rewrite_all(|entry| {
            if entry.contains(',') {
                without_comma_separators(entry)
            } else {
                entry.to_string()
            }
        })
        .await?;

    history
        .mark_commas_converted(&jiff::Timestamp::now().to_string())
        .await?;
    tracing::info!(
        categories = changed,
        history = history_changed,
        "search commas: stored searches rewritten with spaces"
    );
    Ok(Some(changed + history_changed))
}

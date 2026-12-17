//! Which source URLs have already produced an archive.
//!
//! Content addressing (`020`) makes a re-download of an unchanged gallery land on the same
//! archive id, but only *after* the bytes are fetched and hashed again — a full re-download the
//! user did not ask for. This registry remembers the first archive a URL produced, so a second
//! attempt is refused before the plugin runs. It is deliberately advisory: a URL can legitimately
//! serve different bytes later (a live gallery gaining pages), which is what the queue row's
//! "download anyway" action is for.

use deadpool_redis::redis::AsyncCommands;

use crate::AppState;

/// Hash of `source URL -> archive id`, in the config database next to the queue itself.
pub const SOURCES_KEY: &str = "LANRURUGI_DOWNLOAD_SOURCES";

/// Remembers `url` as producing `archive_id`. `HSETNX`, so a later revision of the same URL does
/// not rewrite what the row will link to; empty URLs (local uploads) are ignored.
pub async fn record(state: &AppState, url: &str, archive_id: &str) {
    if url.is_empty() || !url.starts_with("http") {
        return;
    }
    let mut conn = match state.redis.config.get().await {
        Ok(conn) => conn,
        Err(e) => {
            tracing::warn!(error = %e, "could not record the download source");
            return;
        }
    };
    let written: Result<bool, _> = conn.hset_nx(SOURCES_KEY, url, archive_id).await;
    if let Err(e) = written {
        tracing::warn!(error = %e, "could not record the download source");
    }
}

/// Drops every URL recorded as producing `archive_id`, for a permanent delete that must leave no
/// trace of where the archive came from.
pub async fn forget(state: &AppState, archive_id: &str) {
    let mut conn = match state.redis.config.get().await {
        Ok(conn) => conn,
        Err(e) => {
            tracing::warn!(error = %e, "could not drop a purged archive's download sources");
            return;
        }
    };
    let all: std::collections::HashMap<String, String> = match conn.hgetall(SOURCES_KEY).await {
        Ok(all) => all,
        Err(e) => {
            tracing::warn!(error = %e, "could not drop a purged archive's download sources");
            return;
        }
    };
    let urls: Vec<String> = all
        .into_iter()
        .filter(|(_, id)| id == archive_id)
        .map(|(url, _)| url)
        .collect();
    if !urls.is_empty()
        && let Err(e) = conn.hdel::<_, _, ()>(SOURCES_KEY, &urls).await
    {
        tracing::warn!(error = %e, "could not drop a purged archive's download sources");
    }
}

/// The archive `url` already produced, if that archive is still in the library (a deleted one
/// must not block a re-download).
///
/// The registry holds URLs exactly as they were added, so it misses the same gallery written
/// another way (`/g/1` vs `/g/1/`) and archives that never came through the queue (an upload, a
/// share import). Those still carry the URL as a `source:` tag in `trim_url` form, which is what
/// the fallback looks for. A URL with a query is left to the registry: `trim_url` drops the query,
/// and on some sites that is what tells two works apart.
pub async fn lookup(state: &AppState, url: &str) -> Option<String> {
    if url.is_empty() || !url.starts_with("http") {
        return None;
    }
    let mut conn = state.redis.config.get().await.ok()?;
    let found: Option<String> = conn.hget(SOURCES_KEY, url).await.ok()?;
    drop(conn);
    if let Some(id) = found
        && in_library(state, &id).await
    {
        return Some(id);
    }
    if url.contains('?') {
        return None;
    }
    let tag = format!("source:{}", crate::plugins::trim_url(url));
    let mut ids =
        lanrurugi_search::indexer::ids_with_tag(&state.redis.search, &state.equivalence, &tag)
            .await
            .ok()?;
    ids.retain(|id| !id.starts_with("TANK_"));
    ids.sort();
    for id in ids {
        if in_library(state, &id).await {
            return Some(id);
        }
    }
    None
}

async fn in_library(state: &AppState, id: &str) -> bool {
    state
        .repos
        .archives
        .get(&lanrurugi_core::ids::ArchiveId::from(id.to_string()))
        .await
        .ok()
        .flatten()
        .is_some_and(|archive| !archive.file.trim().is_empty())
}

/// The `source:` tag's own value (the trimmed URL the archive came from), when the tag string has
/// one. `Archive::primary_source` is exactly this value, and the sidecar is its on-disk copy — so a
/// user who types a `source:` tag into the reader's metadata editor gets both, not just the tag.
pub(crate) fn source_tag_value(tags: &str) -> Option<String> {
    tags.split(',')
        .map(str::trim)
        .find_map(|t| t.strip_prefix("source:"))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// Copies an archive's primary source into its sidecar, the copy a rebuild after a lost Redis reads
/// back. A no-op for an archive without one, or without a sidecar (by-name archives).
pub(crate) async fn sync_sidecar_primary(
    state: &AppState,
    archive: &lanrurugi_core::entities::Archive,
) {
    let Some(primary) = archive.primary_source.clone() else {
        return;
    };
    if let Err(e) =
        lanrurugi_storage::sidecar::amend(&state.library.archive_dir, archive.id.as_str(), |s| {
            s.primary_source = Some(primary)
        })
        .await
    {
        tracing::warn!(archive = %archive.id, error = %e, "could not record the primary source in the sidecar");
    }
}

/// Set once [`backfill_primary_sources`] has run, so later startups skip it.
const PRIMARY_BACKFILLED_KEY: &str = "LANRURUGI_PRIMARY_SOURCE_BACKFILLED";

/// Gives archives downloaded before `primary_source` existed the URL they were downloaded from,
/// as this registry recorded it — when that URL is still one of their `source:` tags and they have
/// no primary source yet. Runs once; returns how many archives it marked.
pub async fn backfill_primary_sources(state: &AppState) -> usize {
    let Ok(mut conn) = state.redis.config.get().await else {
        return 0;
    };
    let done: bool = conn.exists(PRIMARY_BACKFILLED_KEY).await.unwrap_or(false);
    if done {
        return 0;
    }
    let entries: std::collections::HashMap<String, String> = match conn.hgetall(SOURCES_KEY).await {
        Ok(entries) => entries,
        Err(e) => {
            // A failed read is not an empty registry: marking the back-fill done here would mean
            // it never runs again and those archives keep no primary source forever.
            tracing::warn!(error = %e, "could not read the download source registry; leaving the primary-source back-fill unmarked");
            return 0;
        }
    };
    drop(conn);
    let mut marked = 0;
    for (url, id) in entries {
        let source = crate::plugins::trim_url(&url);
        let tag = format!("source:{source}");
        let mut set = false;
        let updated = state
            .lifecycle
            .update_archive(&lanrurugi_core::ids::ArchiveId::from(id), |a| {
                if a.primary_source.is_none()
                    && a.tags.as_string().split(',').any(|t| t.trim() == tag)
                {
                    a.primary_source = Some(source);
                    set = true;
                }
            })
            .await;
        if let (true, Ok(Some(archive))) = (set, &updated) {
            sync_sidecar_primary(state, archive).await;
        }
        marked += usize::from(set);
    }
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn.set(PRIMARY_BACKFILLED_KEY, 1).await;
    }
    marked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_tag_is_what_becomes_the_primary_source() {
        assert_eq!(
            source_tag_value("date_added:1,source:e-hentai.org/g/1/abc,artist:x"),
            Some("e-hentai.org/g/1/abc".to_string())
        );
        assert_eq!(source_tag_value("date_added:1,artist:x"), None);
        assert_eq!(source_tag_value("source:"), None);
        assert_eq!(source_tag_value(""), None);
    }

    #[tokio::test]
    async fn a_non_http_source_is_never_recorded() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        record(&state, "local_upload", "abc").await;
        assert!(lookup(&state, "local_upload").await.is_none());
    }

    /// An archive whose `source:` tag names the gallery counts as already imported even when the
    /// registry never saw that spelling of the URL (or the archive never came through the queue).
    #[tokio::test]
    async fn a_source_tag_blocks_another_spelling_of_the_same_url() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        let id = "5a7e".repeat(10);
        let tags = "source:nhentai.net/g/987654,artist:x";
        let archive = lanrurugi_core::entities::Archive {
            id: lanrurugi_core::ids::ArchiveId(id.clone()),
            name: "n".into(),
            title: "t".into(),
            file: "/x.zip".into(),
            tags: tags.into(),
            summary: String::new(),
            arcsize: 1,
            pagecount: 1,
            isnew: false,
            lastreadpage: 0,
            lastreadtime: 0,
            thumbhash: None,
            toc: vec![],
            stamp_ids: vec![],
            heal_failed_at: None,
            replaced_at: None,
            corrupted_pages: vec![],
            has_patch: false,
            has_duplicate_pages: false,
            title_locked: false,
            blake3: None,
            primary_source: None,
            progress_pages: None,
            furthest_page: 0,
            origin: None,
        };
        state
            .repos
            .archives
            .create_or_replace(&archive)
            .await
            .unwrap();
        lanrurugi_search::indexer::update_tag_indexes(
            &state.redis.search,
            &state.equivalence,
            &id,
            "",
            tags,
        )
        .await
        .unwrap();

        for url in [
            "https://nhentai.net/g/987654/",
            "http://www.nhentai.net/g/987654",
        ] {
            assert_eq!(
                lookup(&state, url).await.as_deref(),
                Some(id.as_str()),
                "{url}"
            );
        }
        assert_eq!(lookup(&state, "https://nhentai.net/g/9876540/").await, None);
        // A query can be what identifies the work, so it is not folded away.
        assert_eq!(
            lookup(&state, "https://nhentai.net/g/987654/?x=1").await,
            None
        );

        let _ = lanrurugi_search::indexer::update_tag_indexes(
            &state.redis.search,
            &state.equivalence,
            &id,
            tags,
            "",
        )
        .await;
        let _ = state
            .repos
            .archives
            .delete(&lanrurugi_core::ids::ArchiveId(id))
            .await;
    }

    /// #302: the registry gives an already-downloaded archive its primary source, but only while
    /// that URL is still one of its `source:` tags, and never replaces one it already has.
    #[tokio::test]
    async fn the_backfill_marks_the_url_an_archive_was_downloaded_from() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        let archive =
            |id: &str, tags: &str, primary: Option<&str>| lanrurugi_core::entities::Archive {
                id: lanrurugi_core::ids::ArchiveId(id.to_string()),
                name: "n".into(),
                title: "t".into(),
                file: "/x.zip".into(),
                tags: tags.into(),
                summary: String::new(),
                arcsize: 1,
                pagecount: 1,
                isnew: false,
                lastreadpage: 0,
                lastreadtime: 0,
                thumbhash: None,
                toc: vec![],
                stamp_ids: vec![],
                heal_failed_at: None,
                replaced_at: None,
                corrupted_pages: vec![],
                has_patch: false,
                has_duplicate_pages: false,
                title_locked: false,
                blake3: None,
                primary_source: primary.map(str::to_string),
                progress_pages: None,
                furthest_page: 0,
                origin: None,
            };
        let downloaded = "302c".repeat(10);
        let retagged = "302d".repeat(10);
        let marked = "302e".repeat(10);
        for a in [
            archive(
                &downloaded,
                "source:panda.chaika.moe/archive/1,source:e-hentai.org/g/1/a",
                None,
            ),
            archive(&retagged, "source:e-hentai.org/g/2/b", None),
            archive(
                &marked,
                "source:panda.chaika.moe/archive/3",
                Some("e-hentai.org/g/3/c"),
            ),
        ] {
            state.repos.archives.create_or_replace(&a).await.unwrap();
        }
        record(&state, "https://panda.chaika.moe/archive/1/", &downloaded).await;
        record(&state, "https://panda.chaika.moe/archive/2/", &retagged).await;
        record(&state, "https://panda.chaika.moe/archive/3/", &marked).await;
        let mut conn = state.redis.config.get().await.unwrap();
        let _: () = conn.del(PRIMARY_BACKFILLED_KEY).await.unwrap();
        drop(conn);

        backfill_primary_sources(&state).await;
        let primary = |id: &str| {
            let state = state.clone();
            let id = id.to_string();
            async move {
                state
                    .repos
                    .archives
                    .get(&lanrurugi_core::ids::ArchiveId(id))
                    .await
                    .unwrap()
                    .unwrap()
                    .primary_source
            }
        };
        assert_eq!(
            primary(&downloaded).await.as_deref(),
            Some("panda.chaika.moe/archive/1")
        );
        assert_eq!(primary(&retagged).await, None);
        assert_eq!(
            primary(&marked).await.as_deref(),
            Some("e-hentai.org/g/3/c")
        );
        // Once only.
        assert_eq!(backfill_primary_sources(&state).await, 0);
        for id in [&downloaded, &retagged, &marked] {
            let _ = state
                .repos
                .archives
                .delete(&lanrurugi_core::ids::ArchiveId(id.clone()))
                .await;
        }
    }
}

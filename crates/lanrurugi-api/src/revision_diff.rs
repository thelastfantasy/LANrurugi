//! Which pages of a newer revision differ from the revision it replaced, by file hash: a page counts
//! as unchanged only when the old revision had a page with the very same bytes (SHA-1). Taken while
//! both files still exist, just before the old revision is deleted, and kept on the new archive
//! (`LANRURUGI_REVISION_DIFFS`, archive database) for the reader overview's "changed pages" filter.
//! A replaced revision's file and fingerprints are deleted, so there is no computing it later.

use std::collections::HashSet;
use std::path::Path;

use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_scanner::fingerprints::FingerprintStore;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::common::ok;
use crate::page_relocate::{self, NewPage, PageHash};
use crate::AppState;

const KEY: &str = "LANRURUGI_REVISION_DIFFS";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RevisionDiff {
    /// The revision this one replaced.
    pub from: String,
    pub from_title: String,
    pub from_pages: u32,
    pub pages: u32,
    /// 1-based pages of this revision with no byte-identical page in the old one.
    pub changed: Vec<u32>,
    /// How many pages of the old revision have no byte-identical page here.
    pub removed: u32,
    pub at: i64,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/archives/{id}/revision-diff", get(get_one))
}

/// `GET /archives/{id}/revision-diff` — `diff`, or `null` when the archive did not replace an older
/// revision (or replaced it before this was recorded).
async fn get_one(State(state): State<AppState>, UrlPath(id): UrlPath<String>) -> Response {
    let diff = load(&state, &id).await;
    ok("revision_diff", [("diff", json!(diff))])
}

async fn load(state: &AppState, id: &str) -> Option<RevisionDiff> {
    let mut conn = state.redis.archive.get().await.ok()?;
    let raw: Option<String> = conn.hget(KEY, id).await.ok()?;
    serde_json::from_str(&raw?).ok()
}

pub(crate) async fn save(state: &AppState, new_id: &str, diff: &RevisionDiff) {
    let Ok(mut conn) = state.redis.archive.get().await else {
        return;
    };
    if let Ok(raw) = serde_json::to_string(diff) {
        let result: Result<(), _> = conn.hset(KEY, new_id, raw).await;
        if let Err(e) = result {
            tracing::warn!(archive = %new_id, error = %e, "could not save a revision's changed pages");
        }
    }
}

/// Drops the diff of an archive that is itself being replaced.
pub(crate) async fn remove(state: &AppState, id: &str) {
    if let Ok(mut conn) = state.redis.archive.get().await {
        let _: Result<(), _> = conn.hdel(KEY, id).await;
    }
}

/// Compares `old` with `new`; `None` for a book (its pages are rendered, not stored) or when either
/// side cannot be listed or hashed.
pub(crate) async fn compute(
    state: &AppState,
    old: &ArchiveId,
    new: &ArchiveId,
) -> Option<RevisionDiff> {
    let old_archive = state.repos.archives.get(old).await.ok().flatten()?;
    let new_archive = state.repos.archives.get(new).await.ok().flatten()?;
    let store = FingerprintStore::new(&state.library.cache_dir);
    let (old_id, new_id) = (old.as_str().to_string(), new.as_str().to_string());
    let (old_file, new_file) = (old_archive.file.clone(), new_archive.file.clone());
    let (old_blake3, new_blake3) = (old_archive.blake3.clone(), new_archive.blake3.clone());
    let (from_pages, pages, changed, removed) = tokio::task::spawn_blocking(move || {
        let (old_path, new_path) = (Path::new(&old_file), Path::new(&new_file));
        let old_pages = pages_of(&store, &old_id, old_path, old_blake3.as_deref())?;
        let new_pages = pages_of(&store, &new_id, new_path, new_blake3.as_deref())?;
        let old_side = hashed(&store, &old_id, old_path, &old_pages, &sizes(&new_pages))?;
        let new_side = hashed(&store, &new_id, new_path, &new_pages, &sizes(&old_pages))?;
        let changed = differing(&new_side, &old_side);
        let removed = differing(&old_side, &new_side).len();
        Some((
            old_side.len() as u32,
            new_side.len() as u32,
            changed
                .into_iter()
                .map(|i| i as u32 + 1)
                .collect::<Vec<_>>(),
            removed as u32,
        ))
    })
    .await
    .ok()??;
    Some(RevisionDiff {
        from: old.as_str().to_string(),
        from_title: old_archive.title,
        from_pages,
        pages,
        changed,
        removed,
        at: lanrurugi_core::clock::now_secs(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    sha1: Option<PageHash>,
}

/// A revision's own pages; patch pages are left out, as they are not the archive's own bytes.
fn pages_of(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    blake3: Option<&str>,
) -> Option<Vec<NewPage>> {
    if lanrurugi_scanner::archive_format::is_book(path) {
        return None;
    }
    let pages: Vec<NewPage> = page_relocate::new_pages(store, id, path, blake3)
        .into_iter()
        .filter(|p| p.hashable)
        .collect();
    (!pages.is_empty()).then_some(pages)
}

/// The sizes a revision's pages have; `None` when any is unknown, so nothing can be ruled out.
fn sizes(pages: &[NewPage]) -> Option<HashSet<u64>> {
    pages.iter().map(|p| p.size).collect()
}

/// `pages` with SHA-1s for those whose size the other revision also has (`other_sizes`). A page of
/// a size the other side lacks cannot have an identical twin there, so it is never decompressed.
fn hashed(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    pages: &[NewPage],
    other_sizes: &Option<HashSet<u64>>,
) -> Option<Vec<Entry>> {
    let could_match = |p: &NewPage| match (p.size, other_sizes) {
        (Some(size), Some(other)) => other.contains(&size),
        _ => true,
    };
    let names: Vec<String> = pages
        .iter()
        .filter(|p| could_match(p))
        .map(|p| p.name.clone())
        .collect();
    let hashes = match store.ensure_sha1(id, path, &names) {
        Ok(hashes) => hashes,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not hash pages to compare revisions");
            return None;
        }
    };
    Some(
        pages
            .iter()
            .map(|p| Entry {
                sha1: hashes.get(&p.name).copied(),
            })
            .collect(),
    )
}

/// Indices of `a` with no byte-identical page in `b`. A page that could not be hashed counts as
/// different.
fn differing(a: &[Entry], b: &[Entry]) -> Vec<usize> {
    let hashes: HashSet<PageHash> = b.iter().filter_map(|e| e.sha1).collect();
    a.iter()
        .enumerate()
        .filter(|(_, e)| !e.sha1.is_some_and(|h| hashes.contains(&h)))
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(byte: u8) -> Entry {
        Entry {
            sha1: Some([byte; 20]),
        }
    }

    #[test]
    fn only_pages_without_an_identical_twin_differ() {
        let old = vec![entry(1), entry(2), entry(3)];
        // Page 2 kept, page 1 re-encoded, a page added, old page 3 dropped.
        let new = vec![entry(9), entry(2), entry(4)];
        assert_eq!(differing(&new, &old), vec![0, 2]);
        assert_eq!(differing(&old, &new), vec![0, 2]);
    }

    #[test]
    fn a_moved_page_is_unchanged_and_an_unhashed_one_differs() {
        let old = vec![entry(1), entry(2)];
        let new = vec![entry(2), entry(1), Entry { sha1: None }];
        assert_eq!(differing(&new, &old), vec![2]);
        assert!(differing(&old, &new).is_empty());
    }
}

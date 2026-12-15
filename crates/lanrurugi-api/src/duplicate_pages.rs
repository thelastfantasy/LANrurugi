//! Within-archive duplicate page check (`GET /archives/{id}/duplicate-pages`) and the explicit
//! delete-and-overwrite step (`POST /archives/{id}/duplicate-pages/delete`).
//!
//! Reuses the shared page fingerprint cache (031): the archive directory gives every page's size
//! and (for zip) CRC32, then pages that could be byte-identical are confirmed with SHA-1. The
//! GET only reports exact byte duplicates; removing pages is a separate request that rewrites
//! and replaces the archive and inherits its marks through `crate::archive_replace`. A TANK_ id
//! checks every live member archive separately (pages are never compared across archives) and
//! cannot be rewritten directly.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_scanner::archive_format;
use lanrurugi_scanner::fingerprints::{FingerprintStore, PageFingerprint};
use lanrurugi_scanner::pipeline::{DuplicatePolicy, IngestOptions, IngestOutcome};
use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::activity::record_manual;
use crate::archive_replace::{ExactPages, PageMapping, Replacement};
use crate::common::{error, not_found, ok};
use crate::AppState;

const OPERATION: &str = "duplicate_pages";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/archives/{id}/duplicate-pages", get(get_duplicate_pages))
        .route(
            "/archives/{id}/duplicate-pages/delete",
            post(delete_duplicate_pages),
        )
}

#[derive(Debug, Deserialize)]
struct DeleteDuplicatePagesBody {
    /// 1-based page numbers to delete, as reported by the GET endpoint.
    pages: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct DuplicatePageJson {
    page: u32,
    name: String,
    size: u64,
    crc32: Option<u32>,
    sha1: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct DuplicateGroupJson {
    keep: DuplicatePageJson,
    duplicates: Vec<DuplicatePageJson>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ArchiveDuplicatePagesJson {
    archive_id: String,
    title: String,
    page_count: u32,
    duplicate_group_count: usize,
    extra_page_count: usize,
    extra_bytes: u64,
    /// Sum of every page's uncompressed size in this archive: lets the UI preview the rewritten
    /// archive's approximate size as duplicate pages are selected (`total_bytes - extra_bytes`).
    total_bytes: u64,
    groups: Vec<DuplicateGroupJson>,
}

async fn get_duplicate_pages(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let mut targets: Vec<(String, String, String)> = Vec::new();
    let grouping = match state.repos.groupings.get_if_tank(&id).await {
        Ok(grouping) => grouping,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
    };
    if let Some(grouping) = grouping {
        for member in grouping.archives {
            let Ok(Some(archive)) = state.repos.archives.get(&member).await else {
                continue;
            };
            if archive.file.is_empty() || archive_format::is_book(Path::new(&archive.file)) {
                continue;
            }
            targets.push((
                member.as_str().to_string(),
                archive.title.clone(),
                archive.file.clone(),
            ));
        }
    } else {
        let archive_id = ArchiveId::from(id.clone());
        let archive = match state.repos.archives.get(&archive_id).await {
            Ok(Some(archive)) => archive,
            Ok(None) => return not_found(OPERATION, format!("{id} does not exist.")),
            Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
        };
        if !archive.file.is_empty() && !archive_format::is_book(Path::new(&archive.file)) {
            targets.push((id, archive.title, archive.file));
        }
    }

    let store = FingerprintStore::new(&state.library.cache_dir);
    let inspected = tokio::task::spawn_blocking(move || {
        let mut reports = Vec::with_capacity(targets.len());
        for (archive_id, title, file) in targets {
            match inspect_archive(&store, &archive_id, &title, Path::new(&file)) {
                Ok(report) => reports.push(report),
                Err(e) => tracing::warn!(archive = %archive_id, error = %e, "could not check duplicate pages"),
            }
        }
        reports
    })
    .await;
    let archives = match inspected {
        Ok(reports) => reports,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
    };
    let total_groups: usize = archives.iter().map(|r| r.duplicate_group_count).sum();
    let total_extra_pages: usize = archives.iter().map(|r| r.extra_page_count).sum();
    let total_extra_bytes: u64 = archives.iter().map(|r| r.extra_bytes).sum();
    ok(
        OPERATION,
        [
            ("archives", json!(archives)),
            ("total_groups", json!(total_groups)),
            ("total_extra_pages", json!(total_extra_pages)),
            ("total_extra_bytes", json!(total_extra_bytes)),
        ],
    )
}

/// Groups the archive's own pages into exact byte-duplicate sets. SHA-1 is only computed for pages
/// that share a size (and CRC32 when every entry in that size group has one), so ordinary archives
/// do no decompression at all.
fn inspect_archive(
    store: &FingerprintStore,
    archive_id: &str,
    title: &str,
    path: &Path,
) -> Result<ArchiveDuplicatePagesJson, String> {
    let fp = store
        .layer1(archive_id, path)
        .map_err(|e| format!("could not read page directory: {e}"))?;
    let pages = fp.pages;
    let groups = duplicate_groups(store, archive_id, path, &pages)?;
    let extra_page_count: usize = groups.iter().map(|g| g.duplicates.len()).sum();
    let extra_bytes: u64 = groups
        .iter()
        .flat_map(|g| g.duplicates.iter())
        .map(|p| p.size)
        .sum();
    let total_bytes: u64 = pages.iter().map(|p| p.size.unwrap_or(0)).sum();
    Ok(ArchiveDuplicatePagesJson {
        archive_id: archive_id.to_string(),
        title: title.to_string(),
        page_count: pages.len() as u32,
        duplicate_group_count: groups.len(),
        extra_page_count,
        extra_bytes,
        total_bytes,
        groups,
    })
}

fn duplicate_groups(
    store: &FingerprintStore,
    archive_id: &str,
    path: &Path,
    pages: &[PageFingerprint],
) -> Result<Vec<DuplicateGroupJson>, String> {
    let candidate_names = candidate_names(pages);
    if candidate_names.is_empty() {
        return Ok(Vec::new());
    }
    let hashes = store
        .ensure_sha1(archive_id, path, &candidate_names)
        .map_err(|e| format!("could not hash duplicate candidates: {e}"))?;
    Ok(build_duplicate_groups(pages, &hashes))
}

/// Pages whose size (and CRC32 when the whole size class has one) matches another page — the only
/// ones whose bytes could be identical, so only these get hashed.
fn candidate_names(pages: &[PageFingerprint]) -> Vec<String> {
    let mut names = Vec::new();
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, page) in pages.iter().enumerate() {
        if let Some(size) = page.size {
            by_size.entry(size).or_default().push(index);
        }
    }
    for indexes in by_size.values() {
        if indexes.len() < 2 {
            continue;
        }
        let all_crc = indexes.iter().all(|&i| pages[i].crc32.is_some());
        if all_crc {
            let mut by_crc: HashMap<u32, Vec<usize>> = HashMap::new();
            for &index in indexes {
                if let Some(crc) = pages[index].crc32 {
                    by_crc.entry(crc).or_default().push(index);
                }
            }
            for same in by_crc.values().filter(|v| v.len() >= 2) {
                names.extend(same.iter().map(|&i| pages[i].name.clone()));
            }
        } else {
            names.extend(indexes.iter().map(|&i| pages[i].name.clone()));
        }
    }
    names
}

/// Confirms the candidates by SHA-1 and turns each duplicate set into keep-first + duplicates.
fn build_duplicate_groups(
    pages: &[PageFingerprint],
    hashes: &HashMap<String, [u8; 20]>,
) -> Vec<DuplicateGroupJson> {
    let mut by_hash: HashMap<(u64, [u8; 20]), Vec<usize>> = HashMap::new();
    for (index, page) in pages.iter().enumerate() {
        let Some(size) = page.size else { continue };
        let Some(hash) = hashes.get(&page.name) else {
            continue;
        };
        by_hash.entry((size, *hash)).or_default().push(index);
    }
    let mut groups: Vec<Vec<usize>> = by_hash.into_values().filter(|v| v.len() >= 2).collect();
    groups.sort_by_key(|v| v[0]);
    groups
        .into_iter()
        .map(|indexes| {
            let page_json = |index: usize| {
                let page = &pages[index];
                let sha1 = hashes.get(&page.name).map(hex).unwrap_or_default();
                DuplicatePageJson {
                    page: index as u32 + 1,
                    name: page.name.clone(),
                    size: page.size.unwrap_or(0),
                    crc32: page.crc32,
                    sha1,
                }
            };
            let mut iter = indexes.into_iter();
            let keep = page_json(iter.next().expect("duplicate group is non-empty"));
            let duplicates = iter.map(page_json).collect();
            DuplicateGroupJson { keep, duplicates }
        })
        .collect()
}

/// Rewrites an archive without the selected duplicate pages and catalogues the result as a new
/// archive, carrying over the old record's metadata, bookmarks, stamps, reading progress, ToC and
/// category/Tankoubon memberships.
async fn delete_duplicate_pages(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    auth: Option<Extension<crate::auth_context::AuthContext>>,
    Json(body): Json<DeleteDuplicatePagesBody>,
) -> Response {
    if lanrurugi_storage::repository::is_tank_id(&id) {
        return error(
            StatusCode::BAD_REQUEST,
            OPERATION,
            "duplicate pages of a Tankoubon are deleted per member archive".to_string(),
        );
    }
    let old_id = ArchiveId::from(id.clone());
    let old = match state.repos.archives.get(&old_id).await {
        Ok(Some(archive)) => archive,
        Ok(None) => return not_found(OPERATION, format!("{id} does not exist.")),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
    };
    if old.file.is_empty() || archive_format::is_book(Path::new(&old.file)) {
        return error(
            StatusCode::BAD_REQUEST,
            OPERATION,
            "this archive has no pages that can be rewritten".to_string(),
        );
    }

    let cache_dir = state.library.cache_dir.clone();
    let old_file = old.file.clone();
    let inspect_id = old_id.as_str().to_string();
    let analysis = tokio::task::spawn_blocking(
        move || -> Result<(Vec<String>, Vec<DuplicateGroupJson>), String> {
            let store = FingerprintStore::new(&cache_dir);
            let path = Path::new(&old_file);
            let fp = store
                .layer1(&inspect_id, path)
                .map_err(|e| format!("could not read page directory: {e}"))?;
            let groups = duplicate_groups(&store, &inspect_id, path, &fp.pages)?;
            Ok((fp.pages.into_iter().map(|p| p.name).collect(), groups))
        },
    )
    .await;
    let (old_pages, groups) = match analysis {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
    };
    let plan = match plan_removal(&old_pages, &groups, &body.pages) {
        Ok(plan) => plan,
        Err(e) => return error(StatusCode::BAD_REQUEST, OPERATION, e),
    };

    let old_groupings = state
        .repos
        .groupings
        .for_archive(&old_id)
        .await
        .unwrap_or_default();
    // Read everything the old record carries before anything is changed.
    let replacement = Replacement::capture_rewrite(&state, old.clone()).await;

    // Rewrite into a temporary zip outside the library, then place and catalogue it.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_path = state
        .library
        .temp_dir
        .join(format!("dedup-{}-{stamp}.zip", old_id.as_str()));
    let source_path = Path::new(&old.file).to_path_buf();
    let removed_names = plan.removed_names.clone();
    let temp_for_rewrite = temp_path.clone();
    let rewritten = tokio::task::spawn_blocking(move || {
        let pages = archive_format::rewrite_archive_without(
            &source_path,
            &temp_for_rewrite,
            &removed_names,
        )
        .map_err(|e| e.to_string())?;
        let new_id =
            lanrurugi_storage::id::size_aware_id(&temp_for_rewrite).map_err(|e| e.to_string())?;
        Ok::<_, String>((pages, new_id))
    })
    .await;
    let (new_pages, new_id_str) = match rewritten {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
            return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e);
        }
        Err(e) => {
            let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
            return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string());
        }
    };
    if new_pages.len() + body.pages.len() != old_pages.len()
        || new_pages.iter().any(|p| plan.removed_names.contains(p))
    {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            OPERATION,
            "rewritten archive does not match the selected pages".to_string(),
        );
    }
    let new_id = ArchiveId::from(new_id_str);
    if new_id == old_id {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return error(
            StatusCode::BAD_REQUEST,
            OPERATION,
            "no pages would be removed".to_string(),
        );
    }
    if matches!(state.repos.archives.get(&new_id).await, Ok(Some(_))) {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return error(
            StatusCode::CONFLICT,
            OPERATION,
            "an archive with the remaining pages already exists".to_string(),
        );
    }
    let extension = if old.file.to_ascii_lowercase().ends_with(".cbz") {
        "cbz"
    } else {
        "zip"
    };
    let dest = lanrurugi_storage::paths::hash_layout_path(
        &state.library.archive_dir,
        new_id.as_str(),
        extension,
    );
    let _content_guard = lanrurugi_scanner::pipeline::content_lock(new_id.as_str()).await;
    let copy_options = lanrurugi_core::io::CopyOptions {
        strict_verify: crate::settings::read_ingest_strict_verify(&state).await,
    };
    let placed = lanrurugi_storage::fsutil::in_dir(&dest, || {
        let (from, to) = (temp_path.clone(), dest.clone());
        async move {
            crate::download_manager::place_into_library(&from, &to, false, &copy_options)
                .await
                .map_err(|e| match e {
                    lanrurugi_core::io::CopyError::Io(inner) => inner,
                    other => std::io::Error::other(other.to_string()),
                })
        }
    })
    .await;
    if let Err(e) = placed {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string());
    }
    if matches!(placed, Ok(crate::download_manager::Placed::Copied(_))) {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
    }
    let ingest = lanrurugi_scanner::pipeline::ingest_file_with_policy(
        &state.lifecycle,
        &state.redis.config,
        &state.library.thumb_dir,
        &dest,
        IngestOptions {
            duplicate_policy: DuplicatePolicy::Reject,
            intended_filename: None,
            title_filename: None,
            defer_file_path: false,
            locked: true,
            blake3: None,
            origin: None,
        },
    )
    .await;
    let ingested_ok = match ingest {
        Ok(IngestOutcome::Catalogued { id })
        | Ok(IngestOutcome::Unchanged { id })
        | Ok(IngestOutcome::Rekeyed { new_id: id, .. })
            if id == new_id =>
        {
            true
        }
        Ok(IngestOutcome::Rejected { .. }) => {
            let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&dest).await;
            return error(
                StatusCode::CONFLICT,
                OPERATION,
                "an archive with the remaining pages already exists".to_string(),
            );
        }
        Ok(_) => false,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
    };
    if !ingested_ok {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&dest).await;
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            OPERATION,
            "the rewritten archive was not catalogued".to_string(),
        );
    }

    let new_pagecount = new_pages.len() as u32;
    let mapping = ExactPages::new(plan.old_to_new_page.clone(), &new_pages);
    // Copies the record's metadata, moves reading statistics, and carries bookmarks, stamps,
    // chapters, category membership and origin through the same code revision replacement uses.
    let _ = replacement.apply_rewrite(&state, &new_id, &mapping).await;

    // Tankoubons: swap the member, remap its chapter entry, manual-cover source and global progress.
    for grouping in &old_groupings {
        let mut old_counts = Vec::with_capacity(grouping.archives.len());
        let mut new_counts = Vec::with_capacity(grouping.archives.len());
        for member in &grouping.archives {
            let count = if member == &old_id {
                old.pagecount
            } else {
                state
                    .repos
                    .archives
                    .get(member)
                    .await
                    .ok()
                    .flatten()
                    .map_or(0, |a| a.pagecount)
            };
            old_counts.push(count);
            new_counts.push(if member == &old_id {
                new_pagecount
            } else {
                count
            });
        }
        let mapped_progress = map_global_page(
            grouping.progress,
            &grouping.archives,
            &old_counts,
            &new_counts,
            &old_id,
            &plan,
        );
        let tank_id = grouping.tankid.clone();
        let thumb_page = grouping
            .thumbnail_source_archive
            .as_ref()
            .filter(|a| *a == &old_id)
            .and(grouping.thumbnail_source_page)
            .and_then(|p| mapping.map(p));
        if let Err(e) = state
            .lifecycle
            .update_tank(&tank_id, |g| {
                crate::tank_members::swap_member(g, &old_id, &new_id);
                if let Some(page) = thumb_page {
                    g.thumbnail_source_page = Some(page);
                }
                g.progress = mapped_progress;
            })
            .await
        {
            tracing::warn!(old = %old_id, new = %new_id, tank = %tank_id, error = %e, "could not update a Tankoubon membership");
        }
    }

    // Retire the old record through the one archive-purge path every other delete uses:
    // removes the record and its derived data, old bookmarks/stamps, filemap entry, cover and
    // page thumbnails, fingerprint cache, recommendation cache, download-queue rows, journal,
    // and the old archive file.
    let _ = crate::archives::purge_one_archive(
        &state,
        &old_id,
        auth.as_ref().map(|e| &e.0),
        crate::archives::PurgeOptions::SUPERSEDED,
    )
    .await;

    record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::ARCHIVE_METADATA_UPDATE,
        ActivityTarget {
            id: Some(new_id.as_str().to_string()),
            label: Some(old.title.clone()),
            kind: Some("archive".to_string()),
        },
        Outcome::Success,
        Some(json!({ "page_count": old.pagecount })),
        Some(json!({
            "page_count": new_pagecount,
            "removed_duplicate_pages": body.pages,
        })),
    )
    .await;

    ok(
        OPERATION,
        [
            ("archive_id", json!(new_id)),
            ("previous_archive_id", json!(old_id)),
            ("page_count", json!(new_pagecount)),
            ("removed_page_count", json!(body.pages.len())),
            ("removed_pages", json!(body.pages)),
        ],
    )
}

#[derive(Debug, Clone)]
struct RemovalPlan {
    removed_names: HashSet<String>,
    old_to_new_page: HashMap<u32, u32>,
}

/// Validates the selected pages against the reported duplicate groups and builds the old→new page
/// mapping (a removed page points at the first remaining page of its group).
fn plan_removal(
    pages: &[String],
    groups: &[DuplicateGroupJson],
    requested: &[u32],
) -> Result<RemovalPlan, String> {
    if requested.is_empty() {
        return Err("select at least one duplicate page".to_string());
    }
    let selected: HashSet<u32> = requested.iter().copied().collect();
    let total = pages.len() as u32;
    if let Some(bad) = selected.iter().find(|p| **p == 0 || **p > total) {
        return Err(format!("page {bad} does not exist in this archive"));
    }
    let mut group_of: HashMap<u32, usize> = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        group_of.insert(group.keep.page, index);
        for duplicate in &group.duplicates {
            group_of.insert(duplicate.page, index);
        }
    }
    if let Some(bad) = selected.iter().find(|p| !group_of.contains_key(p)) {
        return Err(format!("page {bad} is not part of a duplicate group"));
    }
    let mut survivor_by_group: HashMap<usize, u32> = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        let group_pages: Vec<u32> = std::iter::once(group.keep.page)
            .chain(group.duplicates.iter().map(|d| d.page))
            .collect();
        let survivor = group_pages.iter().copied().find(|p| !selected.contains(p));
        match survivor {
            Some(page) => {
                survivor_by_group.insert(index, page);
            }
            None => {
                return Err(format!(
                    "the duplicate group at page {} would be removed entirely; keep at least one page",
                    group.keep.page
                ));
            }
        }
    }
    let removed_names: HashSet<String> = selected
        .iter()
        .filter_map(|p| pages.get((*p - 1) as usize).cloned())
        .collect();
    let new_page_by_name: HashMap<&str, u32> = pages
        .iter()
        .filter(|name| !removed_names.contains(*name))
        .enumerate()
        .map(|(i, name)| (name.as_str(), i as u32 + 1))
        .collect();
    let mut old_to_new_page = HashMap::with_capacity(total as usize);
    for old_page in 1..=total {
        let name = &pages[(old_page - 1) as usize];
        if removed_names.contains(name) {
            let group_index = group_of[&old_page];
            let survivor = survivor_by_group[&group_index];
            let survivor_name = &pages[(survivor - 1) as usize];
            let mapped = new_page_by_name
                .get(survivor_name.as_str())
                .copied()
                .ok_or_else(|| "could not map a removed page to its kept duplicate".to_string())?;
            old_to_new_page.insert(old_page, mapped);
        } else {
            let mapped = new_page_by_name
                .get(name.as_str())
                .copied()
                .ok_or_else(|| "could not map a kept page".to_string())?;
            old_to_new_page.insert(old_page, mapped);
        }
    }
    Ok(RemovalPlan {
        removed_names,
        old_to_new_page,
    })
}

fn map_global_page(
    progress: u32,
    old_members: &[ArchiveId],
    old_counts: &[u32],
    new_counts: &[u32],
    old_id: &ArchiveId,
    plan: &RemovalPlan,
) -> u32 {
    if progress == 0 {
        return 0;
    }
    let mut old_offset = 0u32;
    for (index, (member, count)) in old_members.iter().zip(old_counts).enumerate() {
        if progress <= old_offset + count {
            let local = progress - old_offset;
            let mapped_local = if member == old_id {
                plan.old_to_new_page.get(&local).copied().unwrap_or(local)
            } else {
                local
            };
            let new_offset: u32 = new_counts[..index].iter().sum();
            let bounded = mapped_local.min(new_counts[index]).max(1);
            return new_offset + bounded;
        }
        old_offset += count;
    }
    new_counts.iter().sum()
}

fn hex(bytes: &[u8; 20]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(40);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str, size: u64, crc: Option<u32>) -> PageFingerprint {
        PageFingerprint {
            name: name.to_string(),
            size: Some(size),
            crc32: crc,
            sha1: None,
            phash: None,
        }
    }

    #[test]
    fn candidates_are_pages_sharing_a_size_and_crc() {
        let pages = vec![
            page("001.jpg", 10, Some(1)),
            page("002.jpg", 20, Some(2)),
            page("003.jpg", 10, Some(1)),
            page("004.jpg", 10, Some(1)),
            page("005.jpg", 20, Some(9)),
        ];
        let mut names = candidate_names(&pages);
        names.sort();
        assert_eq!(names, vec!["001.jpg", "003.jpg", "004.jpg"]);
    }

    #[test]
    fn a_size_class_without_crcs_falls_back_to_size_only() {
        let pages = vec![
            page("001.jpg", 10, None),
            page("002.jpg", 20, None),
            page("003.jpg", 10, None),
        ];
        let mut names = candidate_names(&pages);
        names.sort();
        assert_eq!(names, vec!["001.jpg", "003.jpg"]);
    }

    #[test]
    fn duplicate_groups_keep_the_first_page_and_confirm_equal_hashes() {
        let pages = vec![
            page("001.jpg", 10, Some(1)),
            page("002.jpg", 20, Some(2)),
            page("003.jpg", 10, Some(1)),
            page("004.jpg", 10, Some(1)),
            page("005.jpg", 20, Some(9)),
        ];
        let mut hashes = HashMap::new();
        hashes.insert("001.jpg".to_string(), [1u8; 20]);
        hashes.insert("002.jpg".to_string(), [2u8; 20]);
        hashes.insert("003.jpg".to_string(), [1u8; 20]);
        hashes.insert("004.jpg".to_string(), [1u8; 20]);
        hashes.insert("005.jpg".to_string(), [5u8; 20]);
        let groups = build_duplicate_groups(&pages, &hashes);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].keep.page, 1);
        assert_eq!(groups[0].keep.name, "001.jpg");
        let pages_removed: Vec<u32> = groups[0].duplicates.iter().map(|p| p.page).collect();
        assert_eq!(pages_removed, vec![3, 4]);
        assert_eq!(groups[0].keep.sha1, "01".repeat(20));
    }

    fn dup_group(keep: u32, dup: u32) -> DuplicateGroupJson {
        let p = |page: u32| DuplicatePageJson {
            page,
            name: format!("{page:03}.jpg"),
            size: 10,
            crc32: Some(1),
            sha1: "00".to_string(),
        };
        DuplicateGroupJson {
            keep: p(keep),
            duplicates: vec![p(dup)],
        }
    }

    #[test]
    fn removing_a_duplicate_maps_its_mark_to_the_kept_page() {
        let pages = vec!["001.jpg", "002.jpg", "003.jpg", "004.jpg"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let groups = vec![dup_group(1, 3), dup_group(2, 4)];
        let plan = plan_removal(&pages, &groups, &[3]).unwrap();
        assert!(plan.removed_names.contains("003.jpg"));
        assert_eq!(plan.old_to_new_page.get(&1), Some(&1));
        assert_eq!(plan.old_to_new_page.get(&2), Some(&2));
        assert_eq!(plan.old_to_new_page.get(&3), Some(&1));
        assert_eq!(plan.old_to_new_page.get(&4), Some(&3));
    }

    #[test]
    fn removing_every_page_of_a_group_is_rejected() {
        let pages = vec!["001.jpg", "002.jpg", "003.jpg"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let groups = vec![dup_group(1, 3)];
        assert!(plan_removal(&pages, &groups, &[1, 3]).is_err());
        let plan = plan_removal(&pages, &groups, &[1]).unwrap();
        assert_eq!(plan.old_to_new_page.get(&1), Some(&2));
        assert_eq!(plan.old_to_new_page.get(&2), Some(&1));
        assert_eq!(plan.old_to_new_page.get(&3), Some(&2));
    }

    #[test]
    fn pages_outside_a_duplicate_group_cannot_be_removed() {
        let pages = vec!["001.jpg", "002.jpg", "003.jpg"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let groups = vec![dup_group(1, 3)];
        assert!(plan_removal(&pages, &groups, &[2]).is_err());
        assert!(plan_removal(&pages, &groups, &[]).is_err());
        assert!(plan_removal(&pages, &groups, &[9]).is_err());
    }

    #[test]
    fn equal_size_and_crc_but_different_bytes_are_not_duplicates() {
        let pages = vec![page("001.jpg", 10, Some(1)), page("002.jpg", 10, Some(1))];
        let mut hashes = HashMap::new();
        hashes.insert("001.jpg".to_string(), [1u8; 20]);
        hashes.insert("002.jpg".to_string(), [2u8; 20]);
        assert!(build_duplicate_groups(&pages, &hashes).is_empty());
    }
}

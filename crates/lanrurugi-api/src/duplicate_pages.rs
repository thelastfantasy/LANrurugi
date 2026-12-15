//! `GET /archives/{id}/duplicate-pages` — within-archive duplicate page check.
//!
//! Reuses the shared page fingerprint cache (031): the archive directory gives every page's size
//! and (for zip) CRC32, then pages that could be byte-identical are confirmed with SHA-1. Only
//! exact byte duplicates are reported; no page is ever removed here. A TANK_ id checks every live
//! member archive separately (pages are never compared across archives).

use std::collections::HashMap;
use std::path::Path;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_scanner::archive_format;
use lanrurugi_scanner::fingerprints::{FingerprintStore, PageFingerprint};
use serde::Serialize;
use serde_json::json;

use crate::common::{error, not_found, ok};
use crate::AppState;

const OPERATION: &str = "duplicate_pages";

pub fn router() -> Router<AppState> {
    Router::new().route("/archives/{id}/duplicate-pages", get(get_duplicate_pages))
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
    Ok(ArchiveDuplicatePagesJson {
        archive_id: archive_id.to_string(),
        title: title.to_string(),
        page_count: pages.len() as u32,
        duplicate_group_count: groups.len(),
        extra_page_count,
        extra_bytes,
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

    #[test]
    fn equal_size_and_crc_but_different_bytes_are_not_duplicates() {
        let pages = vec![page("001.jpg", 10, Some(1)), page("002.jpg", 10, Some(1))];
        let mut hashes = HashMap::new();
        hashes.insert("001.jpg".to_string(), [1u8; 20]);
        hashes.insert("002.jpg".to_string(), [2u8; 20]);
        assert!(build_duplicate_groups(&pages, &hashes).is_empty());
    }
}

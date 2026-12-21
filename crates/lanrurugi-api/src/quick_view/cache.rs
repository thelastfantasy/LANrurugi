//! `<temp>/quickview/`: each quick-view session's original page bytes, one file per page. Written
//! only here; the `tempmaxsize` sweep may also evict files (they are refetched on demand).

#![allow(clippy::disallowed_methods, reason = "resource-owner: fs-write")]

use std::path::{Path, PathBuf};

pub(crate) const DIR: &str = "quickview";

fn session_dir(temp_dir: &Path, id: &str) -> PathBuf {
    temp_dir.join(DIR).join(id)
}

pub(crate) fn page_path(temp_dir: &Path, id: &str, index: usize) -> PathBuf {
    session_dir(temp_dir, id).join(format!("{index:05}.bin"))
}

pub(crate) async fn read_page(path: &Path) -> Option<bytes::Bytes> {
    tokio::fs::read(path).await.ok().map(bytes::Bytes::from)
}

/// Written under a temporary name and renamed, so a page is never read half-written.
pub(crate) async fn write_page(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    tokio::fs::write(&tmp, contents).await?;
    tokio::fs::rename(&tmp, path).await
}

/// Keeps the `keep` most recently written originals across every session and deletes the rest:
/// a page's converted rendering is what the reader keeps asking for, and it lives in the
/// conversion cache under `tempmaxsize`, so the originals only need to cover pages in flight.
pub(crate) async fn prune_originals(temp_dir: &Path, keep: usize) {
    let mut pages: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let Ok(mut sessions) = tokio::fs::read_dir(temp_dir.join(DIR)).await else {
        return;
    };
    while let Ok(Some(session)) = sessions.next_entry().await {
        let Ok(mut files) = tokio::fs::read_dir(session.path()).await else {
            continue;
        };
        while let Ok(Some(file)) = files.next_entry().await {
            let path = file.path();
            if path.extension().is_none_or(|e| e != "bin") {
                continue;
            }
            if let Ok(modified) = file.metadata().await.and_then(|m| m.modified()) {
                pages.push((modified, path));
            }
        }
    }
    if pages.len() <= keep {
        return;
    }
    pages.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in pages.into_iter().skip(keep) {
        let _ = tokio::fs::remove_file(path).await;
    }
}

pub(crate) async fn remove_session(temp_dir: &Path, id: &str) {
    let _ = tokio::fs::remove_dir_all(session_dir(temp_dir, id)).await;
}

/// Sessions live only in memory, so whatever an earlier process left here belongs to nobody.
pub(crate) async fn clear_all(temp_dir: &Path) {
    let _ = tokio::fs::remove_dir_all(temp_dir.join(DIR)).await;
}

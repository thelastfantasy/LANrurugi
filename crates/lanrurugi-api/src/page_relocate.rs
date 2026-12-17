//! HTTP-layer glue around [`lanrurugi_anchoring`]: the relocation cascade itself lives in the
//! `lanrurugi-anchoring` crate (it was `page_relocate.rs` here), and this module keeps the one part
//! that needs `AppState` — writing a just-recorded anchor back to a bookmark or stamp.

pub(crate) use lanrurugi_anchoring::*;

use std::path::Path;

use lanrurugi_scanner::fingerprints::FingerprintStore;

/// What [`anchor_later`] records an anchor on.
pub(crate) enum AnchorTarget {
    /// The bookmark of this kind (ordinary and quick live in separate fields).
    Bookmark {
        quick: bool,
    },
    Stamp(lanrurugi_core::ids::StampId),
    /// A ToC entry, matched by name: a chapter code is unique within an archive, so it survives a
    /// move to another page between the click and the background write.
    Toc(String),
}

/// Records, in the background, which page a just-made bookmark or stamp is on. Best-effort (#435
/// acceptance 13): a deleted archive, a page past the end or an unreadable file leaves it without
/// an anchor, which relocation handles by reading the page from the old file instead.
pub(crate) fn anchor_later(
    state: &crate::AppState,
    archive: &lanrurugi_core::entities::Archive,
    page: u32,
    target: AnchorTarget,
) {
    let state = state.clone();
    let store = FingerprintStore::new(&state.library.cache_dir);
    let id = archive.id.as_str().to_string();
    let file = archive.file.clone();
    let blake3 = archive.blake3.clone();
    tokio::spawn(async move {
        let blocking_id = id.clone();
        let anchor = tokio::task::spawn_blocking(move || {
            let path = Path::new(&file);
            let pages = new_pages(&store, &blocking_id, path, blake3.as_deref());
            page_identity(&store, &blocking_id, path, &pages, page)
        })
        .await
        .ok()
        .flatten();
        let Some(anchor) = anchor else { return };
        let written = match &target {
            AnchorTarget::Bookmark { quick } => state
                .bookmarks
                .set_anchor(&id, page, *quick, &anchor)
                .await
                .map_err(|e| e.to_string()),
            AnchorTarget::Stamp(stamp_id) => state
                .repos
                .stamps
                .set_anchor(stamp_id, &anchor)
                .await
                .map_err(|e| e.to_string()),
            AnchorTarget::Toc(name) => {
                let archive_id = lanrurugi_core::ids::ArchiveId::from(id.as_str());
                let name = name.clone();
                let anchor = anchor.clone();
                state
                    .lifecycle
                    .update_archive(&archive_id, move |archive| {
                        if let Some(entry) = archive.toc.iter_mut().find(|t| t.name == name) {
                            entry.anchor = Some(anchor);
                        }
                    })
                    .await
                    .map(|found| found.is_some())
                    .map_err(|e| e.to_string())
            }
        };
        if let Err(e) = written {
            tracing::debug!(archive_id = %id, page, error = %e, "could not record which page a mark is on");
        }
    });
}

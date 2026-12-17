//! What a reader attached to an old archive page — bookmarks, stamps, reading position,
//! table of contents, categories and reading statistics — and how a replacement archive
//! inherits it.
//!
//! Two callers replace an archive: a newer revision takes its predecessor's place (#107,
//! `revision_carryover`), and deleting duplicate pages rewrites an archive in place under a new
//! content id (`duplicate_pages`). Both use [`Replacement::capture_rewrite`] or
//! [`Replacement::capture_revision`] and [`Replacement::apply`] with a [`PageMapping`]: the
//! relocation-based map finds each old page by content/name/number, while [`ExactPages`] carries
//! the explicit old→new page map a rewrite already knows.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use lanrurugi_core::entities::{Archive, Stamp, TocEntry};
use lanrurugi_core::ids::{ArchiveId, StampId};
use lanrurugi_core::origin::ArchiveOrigin;
use lanrurugi_scanner::fingerprints::FingerprintStore;
use lanrurugi_storage::bookmarks::{Bookmark, PageIdentity};
use lanrurugi_storage::repository::{stamp_id, stamp_millis as storage_stamp_millis};

use crate::page_relocate::{self, PageAnchor, Placement, RelocationReport, Tier};
use crate::AppState;

/// How an old page number becomes a page number in the replacement.
pub(crate) trait PageMapping: Send + Sync {
    fn map(&self, old_page: u32) -> Option<u32>;

    /// Where the moved mark was placed, for the relocation report.
    fn placement(&self, old_page: u32) -> Option<Placement> {
        self.map(old_page).map(|page| Placement {
            page,
            tier: Tier::Page,
        })
    }

    /// Identity the moved mark gets on its new page.
    fn anchor(&self, old_page: u32, old: Option<&PageIdentity>) -> Option<PageIdentity>;

    /// The page file name of a new page, when the mapping knows the rewritten archive's pages.
    fn new_name(&self, _new_page: u32) -> Option<&str> {
        None
    }
}

/// Explicit old→new page map for a rewrite that already knows every kept page's new number.
pub(crate) struct ExactPages {
    old_to_new: HashMap<u32, u32>,
    new_names: HashMap<u32, String>,
    new_identities: HashMap<u32, PageIdentity>,
}

impl ExactPages {
    pub(crate) fn new(old_to_new: HashMap<u32, u32>, new_pages: &[String]) -> Self {
        Self::with_identities(old_to_new, new_pages, HashMap::new())
    }

    pub(crate) fn with_identities(
        old_to_new: HashMap<u32, u32>,
        new_pages: &[String],
        new_identities: HashMap<u32, PageIdentity>,
    ) -> Self {
        let new_names = new_pages
            .iter()
            .enumerate()
            .map(|(index, name)| (index as u32 + 1, name.clone()))
            .collect();
        Self {
            old_to_new,
            new_names,
            new_identities,
        }
    }
}

impl PageMapping for ExactPages {
    fn map(&self, old_page: u32) -> Option<u32> {
        self.old_to_new.get(&old_page).copied()
    }

    fn anchor(&self, old_page: u32, old: Option<&PageIdentity>) -> Option<PageIdentity> {
        let new_page = self.map(old_page)?;
        if let Some(identity) = self.new_identities.get(&new_page) {
            return Some(identity.clone());
        }
        let old = old?;
        let mut updated = old.clone();
        if let Some(name) = self.new_names.get(&new_page) {
            updated.name = name.clone();
        }
        Some(updated)
    }

    fn new_name(&self, new_page: u32) -> Option<&str> {
        self.new_names.get(&new_page).map(String::as_str)
    }
}

/// What the relocation cascade found for the old pages: the new page each is on and the identity
/// recorded for marks that landed there.
struct RelocatedPages {
    placements: HashMap<u32, Placement>,
    new_anchors: HashMap<u32, PageIdentity>,
}

impl PageMapping for RelocatedPages {
    fn map(&self, old_page: u32) -> Option<u32> {
        self.placements.get(&old_page).map(|p| p.page)
    }

    fn placement(&self, old_page: u32) -> Option<Placement> {
        self.placements.get(&old_page).copied()
    }

    fn anchor(&self, old_page: u32, _old: Option<&PageIdentity>) -> Option<PageIdentity> {
        let new_page = self.map(old_page)?;
        self.new_anchors.get(&new_page).cloned()
    }
}

struct RelocationData {
    /// One per old page something above sits on.
    anchors: Vec<PageAnchor>,
    /// The old revision's page names, when it could be listed.
    old_names: Option<Vec<String>>,
    /// The old revision's pictures around the marks, read before the old file is deleted.
    old_pictures: HashMap<u32, page_relocate::Picture>,
}

/// Everything an old archive carries that can be inherited by its replacement.
pub(crate) struct Replacement {
    old_id: ArchiveId,
    archive: Archive,
    bookmarks: Vec<Bookmark>,
    stamps: Vec<Stamp>,
    categories: Vec<String>,
    /// The old archive's table of contents: chapters the reader added, with the page each was on.
    toc: Vec<TocEntry>,
    origin: Option<lanrurugi_core::origin::ArchiveOrigin>,
    /// It has reading statistics (035), which move to the replacement.
    has_stats: bool,
    /// Pictures/anchors needed by [`PageMapping`] relocation; absent for a rewrite.
    relocation: Option<RelocationData>,
}

impl Replacement {
    /// Reads what `old_id` carries before a revision replacement. `None` when there is nothing to
    /// carry, or the record is gone.
    pub(crate) async fn capture_revision(state: &AppState, old_id: &ArchiveId) -> Option<Self> {
        let archive = state.repos.archives.get(old_id).await.ok().flatten()?;
        let attached = read_attached(state, &archive).await;

        if attached.bookmarks.is_empty()
            && attached.stamps.is_empty()
            && archive.toc.is_empty()
            && attached.categories.is_empty()
            && archive.lastreadpage == 0
            && archive.origin.is_none()
            && !attached.has_stats
        {
            return None;
        }

        let wanted: BTreeSet<u32> = attached
            .bookmarks
            .iter()
            .map(|b| b.page)
            .chain(attached.stamps.iter().filter_map(Stamp::page))
            .chain(archive.toc.iter().map(|entry| entry.page))
            .chain((archive.lastreadpage > 0).then_some(archive.lastreadpage))
            .collect();
        let stored: HashMap<u32, PageIdentity> = attached
            .bookmarks
            .iter()
            .filter_map(|b| Some((b.page, b.anchor.clone()?)))
            .chain(
                attached
                    .stamps
                    .iter()
                    .filter_map(|s| Some((s.page()?, s.anchor.clone()?))),
            )
            .chain(
                archive
                    .toc
                    .iter()
                    .filter_map(|entry| Some((entry.page, entry.anchor.clone()?))),
            )
            .collect();
        let store = FingerprintStore::new(&state.library.cache_dir);
        let id = old_id.as_str().to_string();
        let file = archive.file.clone();
        let (anchors, old_names, old_pictures) = tokio::task::spawn_blocking(move || {
            let path = Path::new(&file);
            let (anchors, names) = page_relocate::old_anchors(&store, &id, path, &wanted, &stored);
            let pictures = page_relocate::neighbour_pictures(&store, &id, path, &wanted);
            (anchors, names, pictures)
        })
        .await
        .unwrap_or_default();

        let toc = archive.toc.clone();
        let origin = archive.origin.clone();
        Some(Self {
            old_id: old_id.clone(),
            archive,
            bookmarks: attached.bookmarks,
            stamps: attached.stamps,
            categories: attached.categories,
            toc,
            origin,
            has_stats: attached.has_stats,
            relocation: Some(RelocationData {
                anchors,
                old_names,
                old_pictures,
            }),
        })
    }

    /// Reads what `archive` carries before a rewrite replaces it under a new id. Needs no file
    /// scan: the caller already knows every old page's new page number.
    pub(crate) async fn capture_rewrite(state: &AppState, archive: Archive) -> Self {
        let attached = read_attached(state, &archive).await;
        let old_id = archive.id.clone();
        let toc = archive.toc.clone();
        let origin = archive.origin.clone();
        Self {
            old_id,
            archive,
            bookmarks: attached.bookmarks,
            stamps: attached.stamps,
            categories: attached.categories,
            toc,
            origin,
            has_stats: attached.has_stats,
            relocation: None,
        }
    }

    /// Puts what was captured onto `new_id` through `mapping` and reports what moved.
    pub(crate) async fn apply<M: PageMapping + ?Sized>(
        &self,
        state: &AppState,
        new_id: &ArchiveId,
        mapping: &M,
        options: ReplaceOptions,
    ) -> Option<RelocationReport> {
        let Ok(Some(new_archive)) = state.repos.archives.get(new_id).await else {
            return None;
        };
        let old = &self.archive;

        if options.inherit_record {
            let new_pagecount = new_archive.pagecount;
            let mapped_lastread = mapping.map(old.lastreadpage).unwrap_or(0);
            let mapped_furthest = mapping.map(old.furthest_page).unwrap_or(0);
            let kept_names: HashSet<String> = (1..=new_pagecount)
                .filter_map(|page| mapping.new_name(page).map(str::to_string))
                .collect();
            let mapped_corrupted: Vec<String> = old
                .corrupted_pages
                .iter()
                .filter(|name| kept_names.contains(name.as_str()))
                .cloned()
                .collect();
            let old_for_meta = old.clone();
            // A rewrite produces a new record, so its origin is a fresh kind that keeps the old
            // download details only as context.
            let origin = ArchiveOrigin::deduplicated_from(old.origin.as_ref(), now_secs());
            if let Err(e) = state
                .lifecycle
                .update_archive(new_id, move |a| {
                    a.name = old_for_meta.name.clone();
                    a.title = old_for_meta.title.clone();
                    a.tags = old_for_meta.tags.clone();
                    a.summary = old_for_meta.summary.clone();
                    a.isnew = old_for_meta.isnew;
                    a.lastreadpage = mapped_lastread;
                    a.lastreadtime = old_for_meta.lastreadtime;
                    a.furthest_page = mapped_furthest;
                    a.progress_pages = old_for_meta.progress_pages.map(|_| new_pagecount);
                    a.corrupted_pages = mapped_corrupted;
                    a.replaced_at = old_for_meta.replaced_at;
                    a.heal_failed_at = old_for_meta.heal_failed_at;
                    a.primary_source = old_for_meta.primary_source.clone();
                    a.origin = Some(origin);
                    a.title_locked = old_for_meta.title_locked;
                })
                .await
            {
                tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "could not copy archive metadata onto the replacement archive");
            }
        } else if options.inherit_origin
            && let Some(old_origin) = &self.origin
        {
            let _ = state
                .lifecycle
                .update_archive(new_id, |a| {
                    a.origin = Some(match &a.origin {
                        Some(newer) => old_origin.replaced_by(newer),
                        None => old_origin.clone(),
                    });
                })
                .await;
        }

        if options.move_stats
            && self.has_stats
            && let Err(e) = crate::read_stats::repo(state)
                .move_to(self.old_id.as_str(), new_id.as_str())
                .await
        {
            tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "failed to move reading statistics to the new archive");
        }

        let mut report = RelocationReport::default();

        let mut placed: HashSet<(u32, bool)> = HashSet::new();
        let mut sorted_bookmarks = self.bookmarks.clone();
        sorted_bookmarks.sort_by_key(|b| (b.page, b.quick, b.bookmarked_at));
        for bookmark in &sorted_bookmarks {
            let placement = mapping.placement(bookmark.page);
            if options.report_moves {
                report.record(placement);
            }
            let Some(placement) = placement else {
                continue;
            };
            // Two bookmarks of the same kind that land on one page become one; the first name
            // found is kept; ordinary and quick bookmarks stay independent.
            if !placed.insert((placement.page, bookmark.quick)) {
                continue;
            }
            let anchor = mapping.anchor(bookmark.page, bookmark.anchor.as_ref());
            if let Err(e) = state
                .bookmarks
                .put(
                    new_id.as_str(),
                    placement.page,
                    bookmark.quick,
                    bookmark.bookmarked_at,
                    bookmark.name.as_deref(),
                    anchor.as_ref(),
                )
                .await
            {
                tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "could not carry over a bookmark");
            }
        }

        for stamp in &self.stamps {
            let old_page = stamp.page();
            let placement = old_page.and_then(|page| mapping.placement(page));
            if options.report_moves {
                report.record(placement);
            }
            let Some(page) = placement.map(|p| p.page) else {
                continue;
            };
            let mut millis = stamp_millis(&stamp.stamp_id).unwrap_or(0);
            let mut tries = 0;
            while tries < 1000
                && matches!(
                    state.repos.stamps.get(&stamp_id(page, millis)).await,
                    Ok(Some(_))
                )
            {
                millis += 1;
                tries += 1;
            }
            match state
                .repos
                .stamps
                .create(
                    new_id,
                    page,
                    &stamp.content,
                    &stamp.position,
                    &stamp.icon,
                    &stamp.rect,
                    millis,
                )
                .await
            {
                Ok(new_stamp) => {
                    let anchor = old_page
                        .and_then(|old_page| mapping.anchor(old_page, stamp.anchor.as_ref()));
                    if let Some(anchor) = anchor
                        && let Err(e) = state.repos.stamps.set_anchor(&new_stamp, &anchor).await
                    {
                        tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "could not record a carried stamp's page");
                    }
                }
                Err(e) => {
                    tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "could not carry over a stamp")
                }
            }
        }

        if !self.toc.is_empty() {
            let mut carried: Vec<TocEntry> = self
                .toc
                .iter()
                .filter_map(|entry| {
                    let placement = mapping.placement(entry.page)?;
                    Some(TocEntry {
                        page: placement.page,
                        name: entry.name.clone(),
                        anchor: mapping.anchor(entry.page, entry.anchor.as_ref()),
                    })
                })
                .collect();
            // A book's own outline (013) names real pages too; keep what the new file supplied
            // unless a carried chapter already names it.
            let carried_names: HashSet<String> = carried.iter().map(|e| e.name.clone()).collect();
            carried.extend(
                new_archive
                    .toc
                    .iter()
                    .filter(|e| !carried_names.contains(&e.name))
                    .cloned(),
            );
            carried.sort_by_key(|e| e.page);
            carried.dedup_by_key(|e| e.page);
            if let Err(e) = state
                .lifecycle
                .update_archive(new_id, |archive| archive.toc = carried.clone())
                .await
            {
                tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "could not carry the table of contents");
            }
        }

        if old.lastreadpage > 0 && new_archive.lastreadpage == 0 {
            let placement = mapping.placement(old.lastreadpage);
            if options.report_moves {
                report.record(placement);
            }
            match options.progress {
                ProgressCarry::IfNewUnread => {
                    if let Some(placement) = placement
                        && let Err(e) = state
                            .repos
                            .archives
                            .set_progress(new_id, placement.page, None, now_secs())
                            .await
                    {
                        tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "could not carry the reading position");
                    }
                }
                ProgressCarry::KeepOldTime => {
                    if let Some(placement) = placement {
                        let read_at = old.lastreadtime;
                        if let Err(e) = state
                            .lifecycle
                            .update_archive(new_id, |a| {
                                a.lastreadpage = placement.page;
                                if read_at > 0 {
                                    a.lastreadtime = read_at;
                                }
                            })
                            .await
                        {
                            tracing::warn!(old = %self.old_id, new = %new_id, error = %e, "could not carry the reading position");
                        }
                    }
                }
                ProgressCarry::None => {}
            }
        }

        for catid in &self.categories {
            if let Err(e) =
                crate::categories::add_archive_to_category(state, catid, new_id.as_str()).await
            {
                tracing::warn!(old = %self.old_id, new = %new_id, catid, error = ?e, "could not carry a category");
            }
        }

        tracing::info!(
            old = %self.old_id,
            new = %new_id,
            moved = report.moved,
            dropped = report.dropped,
            by_content = report.by_tier.content,
            by_name = report.by_tier.name,
            by_page = report.by_tier.page,
            categories = self.categories.len(),
            chapters = self.toc.len(),
            "carried bookmarks, stamps and chapters across a replacement"
        );
        Some(report)
    }

    /// Old page numbers that currently carry a bookmark, stamp or ToC entry. A rewrite uses this
    /// to compute the new page identities only for pages that need anchors.
    pub(crate) fn marked_pages(&self) -> Vec<u32> {
        let mut pages = std::collections::BTreeSet::new();
        pages.extend(self.bookmarks.iter().map(|bookmark| bookmark.page));
        pages.extend(self.stamps.iter().filter_map(Stamp::page));
        pages.extend(self.toc.iter().map(|entry| entry.page));
        pages.into_iter().collect()
    }

    /// Revision replacement: find every marked page again in the new revision's file.
    pub(crate) async fn apply_relocated(
        self,
        state: &AppState,
        new_id: &ArchiveId,
    ) -> Option<RelocationReport> {
        let Ok(Some(new_archive)) = state.repos.archives.get(new_id).await else {
            return None;
        };
        let mapping = self.resolve_relocated(state, new_id, &new_archive).await;
        self.apply(state, new_id, &mapping, ReplaceOptions::REVISION)
            .await
    }

    /// Rewrite replacement: use the caller's explicit old→new page map. The replacement's own
    /// activity entry is recorded here so every rewrite path leaves one.
    pub(crate) async fn apply_rewrite(
        &self,
        state: &AppState,
        auth: Option<&crate::auth_context::AuthContext>,
        new_id: &ArchiveId,
        mapping: &ExactPages,
        removed_pages: &[u32],
    ) -> Option<RelocationReport> {
        let report = self
            .apply(state, new_id, mapping, ReplaceOptions::REWRITE)
            .await?;
        let new_pagecount = state
            .repos
            .archives
            .get(new_id)
            .await
            .ok()
            .flatten()
            .map_or(0, |a| a.pagecount);
        crate::activity::record_manual(
            state,
            auth,
            lanrurugi_storage::activity::action_types::ARCHIVE_DUPLICATE_PAGES_DELETE,
            lanrurugi_storage::activity::ActivityTarget {
                id: Some(new_id.as_str().to_string()),
                label: Some(self.archive.title.clone()),
                kind: Some("archive".to_string()),
            },
            lanrurugi_storage::activity::Outcome::Success,
            Some(serde_json::json!({ "page_count": self.archive.pagecount })),
            Some(serde_json::json!({
                "page_count": new_pagecount,
                "removed_duplicate_pages": removed_pages,
                "removed_page_count": removed_pages.len(),
                "previous_archive_id": self.old_id.as_str(),
                "reason": "duplicate_pages_delete",
            })),
        )
        .await;
        Some(report)
    }

    async fn resolve_relocated(
        &self,
        state: &AppState,
        new_id: &ArchiveId,
        new_archive: &Archive,
    ) -> RelocatedPages {
        let (anchors, old_names, old_pictures) = match &self.relocation {
            Some(data) => (
                data.anchors.clone(),
                data.old_names.clone(),
                data.old_pictures.clone(),
            ),
            None => (Vec::new(), None, HashMap::new()),
        };
        let store = FingerprintStore::new(&state.library.cache_dir);
        let id = new_id.as_str().to_string();
        let file = new_archive.file.clone();
        let blake3 = new_archive.blake3.clone();
        let marked_pages: Vec<u32> = self
            .bookmarks
            .iter()
            .map(|b| b.page)
            .chain(self.stamps.iter().filter_map(Stamp::page))
            .chain(self.toc.iter().map(|entry| entry.page))
            .collect();
        let (placements, new_anchors) = tokio::task::spawn_blocking(move || {
            let path = Path::new(&file);
            let pages = page_relocate::new_pages(&store, &id, path, blake3.as_deref());
            let placements = page_relocate::relocate_with(
                &anchors,
                old_names.as_deref(),
                &old_pictures,
                &pages,
                |wanted| page_relocate::hash_new_pages(&store, &id, path, &pages, wanted),
                |wanted| page_relocate::picture_new_pages(&store, &id, path, &pages, wanted),
            );
            // The identity each carried bookmark or stamp gets on its new page (#435 acceptance
            // 14). A page found by content has the old page's very bytes, so its size, SHA-1 and
            // picture carry over under the new name; any other tier reads the new page.
            let by_old_page: HashMap<u32, &PageAnchor> =
                anchors.iter().map(|a| (a.page, a)).collect();
            let new_anchors: HashMap<u32, PageIdentity> = marked_pages
                .iter()
                .filter_map(|old| Some((by_old_page.get(old).copied(), placements.get(old)?)))
                .filter_map(|(old, p)| {
                    let identity = match old {
                        Some(old) if p.tier == page_relocate::Tier::Content => {
                            page_relocate::carried_identity(old, &pages, p.page)?
                        }
                        _ => page_relocate::page_identity(&store, &id, path, &pages, p.page)?,
                    };
                    Some((p.page, identity))
                })
                .collect();
            (placements, new_anchors)
        })
        .await
        .unwrap_or_default();
        RelocatedPages {
            placements,
            new_anchors,
        }
    }
}

/// How the reading position crosses a replacement.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgressCarry {
    /// Leave the replacement record's own reading position alone.
    None,
    /// Move the old position onto an unread replacement and stamp it as read now (a newer
    /// revision taking its predecessor's place).
    IfNewUnread,
    /// Map the old page onto the replacement and keep the old timestamp (one source split into
    /// several volumes; the position lives in the volume that holds it).
    KeepOldTime,
}

/// Follows one page of `old` into `new` with the same cascade bookmarks and stamps use:
/// content, then picture, then name, then page number when the count is unchanged.
///
/// Used for a Tankoubon's own reading position when a newer revision replaces one of its members.
pub(crate) async fn relocate_page(
    state: &AppState,
    old: &ArchiveId,
    new: &ArchiveId,
    local: u32,
) -> Option<u32> {
    let old_archive = state.repos.archives.get(old).await.ok().flatten()?;
    let new_archive = state.repos.archives.get(new).await.ok().flatten()?;
    let store = FingerprintStore::new(&state.library.cache_dir);
    let old_id = old.as_str().to_string();
    let old_file = old_archive.file.clone();
    let old_blake3 = old_archive.blake3.clone();
    let (anchor, old_names, old_pictures) = tokio::task::spawn_blocking(move || {
        let path = Path::new(&old_file);
        let pages = page_relocate::new_pages(&store, &old_id, path, old_blake3.as_deref());
        let identity = page_relocate::page_identity(&store, &old_id, path, &pages, local)?;
        let mut stored = HashMap::new();
        stored.insert(local, identity);
        let wanted = BTreeSet::from([local]);
        let (anchors, names) = page_relocate::old_anchors(&store, &old_id, path, &wanted, &stored);
        let pictures = page_relocate::neighbour_pictures(&store, &old_id, path, &wanted);
        Some((anchors.into_iter().next()?, names, pictures))
    })
    .await
    .ok()
    .flatten()?;

    let store = FingerprintStore::new(&state.library.cache_dir);
    let new_id = new.as_str().to_string();
    let new_file = new_archive.file.clone();
    let new_blake3 = new_archive.blake3.clone();
    tokio::task::spawn_blocking(move || {
        let path = Path::new(&new_file);
        let pages = page_relocate::new_pages(&store, &new_id, path, new_blake3.as_deref());
        let placements = page_relocate::relocate_with(
            std::slice::from_ref(&anchor),
            old_names.as_deref(),
            &old_pictures,
            &pages,
            |wanted| page_relocate::hash_new_pages(&store, &new_id, path, &pages, wanted),
            |wanted| page_relocate::picture_new_pages(&store, &new_id, path, &pages, wanted),
        );
        placements.get(&local).map(|placement| placement.page)
    })
    .await
    .ok()
    .flatten()
}

#[derive(Clone, Copy)]
pub(crate) struct ReplaceOptions {
    pub(crate) inherit_record: bool,
    /// Merge the old origin into the replacement's origin (revision replacement). A rewrite sets
    /// `OriginKind::Deduplicated` inside `inherit_record`; splits leave the new record's origin.
    pub(crate) inherit_origin: bool,
    /// Move the reading statistics (035) key from the old id to the new one.
    pub(crate) move_stats: bool,
    pub(crate) progress: ProgressCarry,
    pub(crate) report_moves: bool,
}

impl ReplaceOptions {
    pub(crate) const REVISION: Self = Self {
        inherit_record: false,
        inherit_origin: true,
        move_stats: true,
        progress: ProgressCarry::IfNewUnread,
        report_moves: true,
    };
    pub(crate) const REWRITE: Self = Self {
        inherit_record: true,
        inherit_origin: false,
        move_stats: true,
        progress: ProgressCarry::None,
        report_moves: false,
    };
    /// One archive split into several volumes: tags are stamped per volume by the caller, the
    /// record keeps its own default metadata, the new origin stays `Split`, statistics have no
    /// single successor, and the old reading position follows the page into its volume keeping
    /// its timestamp.
    pub(crate) const SPLIT: Self = Self {
        inherit_record: false,
        inherit_origin: false,
        move_stats: false,
        progress: ProgressCarry::KeepOldTime,
        report_moves: false,
    };
}

struct Attached {
    bookmarks: Vec<Bookmark>,
    stamps: Vec<Stamp>,
    categories: Vec<String>,
    has_stats: bool,
}

async fn read_attached(state: &AppState, archive: &Archive) -> Attached {
    let bookmarks = state
        .bookmarks
        .list_for_archive(archive.id.as_str())
        .await
        .unwrap_or_default();
    let mut stamps = Vec::new();
    for stamp_id in &archive.stamp_ids {
        if let Ok(Some(stamp)) = state.repos.stamps.get(stamp_id).await {
            stamps.push(stamp);
        }
    }
    let categories: Vec<String> = state
        .repos
        .categories
        .for_archive(&archive.id)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.is_dynamic())
        .map(|c| c.catid.to_string())
        .collect();
    let has_stats = crate::read_stats::repo(state)
        .exists(archive.id.as_str())
        .await
        .unwrap_or(false);
    Attached {
        bookmarks,
        stamps,
        categories,
        has_stats,
    }
}

/// The millisecond timestamp in a `STAMPS_<page>_<ms>` key.
pub(crate) fn stamp_millis(stamp_id: &StampId) -> Option<u64> {
    let millis = storage_stamp_millis(stamp_id.as_str());
    (millis != 0).then_some(millis)
}

fn now_secs() -> u64 {
    lanrurugi_core::clock::now_secs() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_mapping_updates_a_carried_anchor_to_the_kept_page_name() {
        let mapping = ExactPages::new(
            HashMap::from([(1, 1), (2, 1), (3, 2)]),
            &["001.jpg".to_string(), "003.jpg".to_string()],
        );
        assert_eq!(mapping.map(2), Some(1));
        assert_eq!(mapping.map(3), Some(2));
        assert_eq!(mapping.map(9), None);

        let old = PageIdentity {
            name: "002.jpg".to_string(),
            size: Some(10),
            sha1: Some("abcd".repeat(10)),
            phash: None,
        };
        let anchor = mapping.anchor(2, Some(&old)).expect("mapped anchor");
        assert_eq!(anchor.name, "001.jpg");
        assert_eq!(anchor.size, Some(10));
        assert!(mapping.anchor(2, None).is_none());
    }
}

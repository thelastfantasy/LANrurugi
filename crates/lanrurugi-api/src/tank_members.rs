//! Keeps a Tankoubon consistent when one of its member archives goes away.
//!
//! Deleting an archive is deliberately untidy about Tankoubons — the member ID is left in the
//! listing so restoring the archive from the recycle bin brings it back where it was. What that
//! leaves behind is a *page marker* (`Grouping::progress`, a global page number spanning the whole
//! tank) that can now point into a member nobody can read.
//!
//! Two cases, because they have different futures:
//! - **Recycled** (bin): the member stays listed, so page numbers do not move. Only a marker
//!   pointing inside the unreadable member is nudged to the previous member's last page (or the
//!   next member's first page), so opening the tank does not land in a skipped chapter.
//! - **Permanently deleted**: the member and its chapter name are dropped, later pages move down
//!   by its page count, and a tank whose only member this was is deleted along with it.

use lanrurugi_core::entities::{Archive, Grouping};
use lanrurugi_core::ids::{ArchiveId, TankId};

use crate::AppState;

/// 1-based global page where `grouping.archives[index]` starts.
async fn start_page(state: &AppState, grouping: &Grouping, index: usize) -> u32 {
    let mut start = 1u32;
    for member in &grouping.archives[..index] {
        if let Ok(Some(a)) = state.repos.archives.get(member).await {
            start = start.saturating_add(a.pagecount);
        }
    }
    start
}

/// The archive went to the recycle bin: it keeps its place, but a marker inside it must not stay.
///
/// While it is in the bin it counts as 0 pages (it has no live record), so markers *after* it point
/// that many pages too far until it is restored, when the numbering — and they — are right again.
/// They are deliberately left alone: moving them here would need the inverse on restore and on a
/// re-download, all three agreeing.
pub(crate) async fn after_recycle(state: &AppState, archive: &Archive) {
    let groupings = match state.repos.groupings.for_archive(&archive.id).await {
        Ok(groupings) => groupings,
        Err(e) => {
            // The page marker stays inside a member nobody can read, so the failure is reported
            // even though the recycle itself already succeeded.
            tracing::warn!(id = %archive.id, error = %e, "could not read a recycled archive's tankoubons; its page markers are unchanged");
            return;
        }
    };
    for grouping in groupings {
        let Some(index) = grouping.archives.iter().position(|a| *a == archive.id) else {
            continue;
        };
        let start = start_page(state, &grouping, index).await;
        let last = start.saturating_add(archive.pagecount.saturating_sub(1));
        let member = archive.id.clone();
        let tank_id = grouping.tankid.clone();
        // Decided on the tank as it is now: the reader may have moved on since the listing above.
        let result = state
            .lifecycle
            .update_tank(&tank_id, move |g| {
                // The member moved since the listing: the page range above no longer describes it,
                // so the marker is left where it is rather than moved on a guess.
                if g.archives.iter().position(|a| *a == member) != Some(index) {
                    return;
                }
                if g.progress < start || g.progress > last {
                    return;
                }
                g.progress = recycled_marker(start, index);
            })
            .await;
        if let Err(e) = result {
            tracing::warn!(tank = %grouping.tankid, error = %e, "failed to move a tank's page marker out of a recycled member");
        }
    }
}

/// The archive is gone for good: take it out of its tanks, and take a tank out with it when it was
/// the only member left.
pub(crate) async fn after_permanent_delete(state: &AppState, archive: &Archive) {
    after_permanent_delete_with(state, &archive.id, archive.pagecount).await;
}

/// The same cleanup when only the ID and page count are still known — a recycled member being
/// purged from the bin, whose live record is long gone.
pub(crate) async fn after_permanent_delete_with(state: &AppState, id: &ArchiveId, pagecount: u32) {
    let groupings = match state.repos.groupings.for_archive(id).await {
        Ok(groupings) => groupings,
        Err(e) => {
            // The deleted member stays in its tanks' listings and page counts, so this is the only
            // trace of a cleanup that did not run.
            tracing::warn!(%id, error = %e, "could not read a deleted archive's tankoubons; it stays in their listings");
            return;
        }
    };
    let old_id = id.clone();
    for grouping in groupings {
        let Some(index) = grouping.archives.iter().position(|a| *a == old_id) else {
            continue;
        };
        let tank_id = grouping.tankid.clone();
        let start = start_page(state, &grouping, index).await;

        let removed_id = old_id.clone();
        let removed_str = old_id.to_string();
        let result = state
            .lifecycle
            .update_tank(&tank_id, move |g| {
                // Decided on the tank as it is now. The page numbers come from the listing above,
                // so a member that moved since is only taken out, its marker left alone.
                let same_slot = g.archives.iter().position(|a| *a == removed_id) == Some(index);
                // Move the marker before the member disappears from the listing: after it, "the
                // previous member's last page" is no longer `start - 1`.
                if same_slot {
                    g.progress = marker_after_removal(g.progress, start, pagecount, index);
                }
                g.archives.retain(|a| *a != removed_id);
                g.chapter_names.retain(|c| c.id != removed_str);
            })
            .await;
        match result {
            // The tank's last member is gone, so the tank goes too. Judged after the removal, not
            // from the listing: a member added in the meantime keeps the tank.
            Ok(Some(g)) if g.archives.is_empty() => {
                if let Err(e) = state.lifecycle.delete_tank(&g.tankid).await {
                    tracing::warn!(tank = %tank_id, error = %e, "failed to delete a tank whose only member was deleted");
                }
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(tank = %grouping.tankid, error = %e, "failed to remove a deleted archive from its tank")
            }
        }
    }
}

/// An archive's page count, or `None` when its record is already gone.
async fn pagecount(state: &AppState, id: &ArchiveId) -> Option<u32> {
    state
        .repos
        .archives
        .get(id)
        .await
        .ok()
        .flatten()
        .map(|archive| archive.pagecount)
}

/// Where `progress` sits inside the member that starts at `start` and has `pages` pages, as a
/// 1-based page inside that member. `None` when the marker is not inside it.
fn member_local_page(progress: u32, start: u32, pages: u32) -> Option<u32> {
    let end = start.checked_add(pages)?;
    (progress >= start && progress < end).then(|| progress - start + 1)
}

/// Follows one page of `old` into `new` with the same cascade bookmarks and stamps use: content,
/// then picture, then name, then page number when the count is unchanged.
///
/// A newer revision is not always the same length — a re-encode can add or drop a page anywhere —
/// so the arithmetic in [`marker_after_resize`] is only the fallback for markers that are not
/// inside the replaced member.
async fn page_inside_member(
    state: &AppState,
    old: &ArchiveId,
    new: &ArchiveId,
    local: u32,
) -> Option<u32> {
    crate::archive_replace::relocate_page(state, old, new, local).await
}

/// How a page of the old member becomes a page of the new member during [`replace_member_with`].
pub(crate) enum MemberPageMapping<'a> {
    /// Find the old page's content in the new archive (a newer revision).
    Relocate,
    /// The caller already knows the old→new page map.
    Explicit(&'a (dyn Fn(u32) -> Option<u32> + Send + Sync)),
}

/// A tank whose membership was updated by [`replace_member_with`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReplacedMemberTank {
    pub(crate) tank_id: TankId,
    pub(crate) tank_name: String,
}

/// A newer revision `new` replaces `old` (`always_overwrite`): it takes `old`'s place in each of its
/// tanks — same position, chapter name and cover source. Called before `old` is deleted, which then
/// finds it in no tank; otherwise the delete would drop the member, or the whole tank when it was
/// the only one.
pub(crate) async fn replace_member(state: &AppState, old: &ArchiveId, new: &ArchiveId) {
    let _ = replace_member_with(state, old, new, MemberPageMapping::Relocate, None, None).await;
}

/// The shared member-replacement path for a newer revision (`Relocate`) and a rewritten record
/// whose old→new page map is already known (`Explicit`). Returns the tanks that were updated.
pub(crate) async fn replace_member_with(
    state: &AppState,
    old: &ArchiveId,
    new: &ArchiveId,
    mapping: MemberPageMapping<'_>,
    auth: Option<&crate::auth_context::AuthContext>,
    removed_pages: Option<&[u32]>,
) -> Vec<ReplacedMemberTank> {
    let groupings = match state.repos.groupings.for_archive(old).await {
        Ok(groupings) => groupings,
        Err(e) => {
            tracing::warn!(%old, error = %e, "could not read a replaced archive's tankoubons; the newer revision does not join them");
            return Vec::new();
        }
    };
    // A newer revision can be longer or shorter than the one it replaces; everything after it in
    // the tank then sits at a different global page, so the tank's own marker has to move too.
    let old_pages = pagecount(state, old).await;
    let new_pages = pagecount(state, new).await;
    let old_title = state
        .repos
        .archives
        .get(old)
        .await
        .ok()
        .flatten()
        .map(|a| a.title)
        .unwrap_or_default();
    let mut replaced = Vec::new();
    for grouping in groupings {
        let tank_id = grouping.tankid.clone();
        let start = match grouping.archives.iter().position(|a| a == old) {
            Some(index) => start_page(state, &grouping, index).await,
            None => 0,
        };
        // A marker inside this member follows the page it was on; one after it only slides by the
        // length difference.
        let anchored = match (
            old_pages,
            member_local_page(grouping.progress, start, old_pages.unwrap_or(0)),
        ) {
            (Some(_), Some(local)) => match &mapping {
                MemberPageMapping::Relocate => page_inside_member(state, old, new, local).await,
                MemberPageMapping::Explicit(map) => map(local),
            },
            _ => None,
        };
        let thumb_page = grouping
            .thumbnail_source_archive
            .as_ref()
            .filter(|a| *a == old)
            .and(grouping.thumbnail_source_page);
        let thumb_page = match thumb_page {
            Some(page) => match &mapping {
                MemberPageMapping::Relocate => page_inside_member(state, old, new, page).await,
                MemberPageMapping::Explicit(map) => map(page),
            },
            None => None,
        };
        let (from, to) = (old.clone(), new.clone());
        let read_progress = grouping.progress;
        let result = state
            .lifecycle
            .update_tank(&tank_id, move |g| {
                swap_member(g, &from, &to);
                if let Some(page) = thumb_page {
                    g.thumbnail_source_page = Some(page);
                }
                // The anchor was worked out from the marker read before the lock; a reader who
                // turned the page since then keeps their page, adjusted only by the length.
                if let Some(local) = anchored.filter(|_| g.progress == read_progress) {
                    // `start` is 1-based, so a 1-based local page maps back by -1.
                    g.progress = start.saturating_add(local).saturating_sub(1);
                } else if let (Some(old_pages), Some(new_pages)) = (old_pages, new_pages) {
                    g.progress = marker_after_resize(g.progress, start, old_pages, new_pages);
                }
            })
            .await;
        match result {
            Ok(Some(_)) => {
                let tank_name = grouping.name.clone();
                let old_pagecount = old_pages.unwrap_or(0);
                let new_pagecount = new_pages.unwrap_or(0);
                let mut after = serde_json::json!({
                    "archive": new.as_str(),
                    "previous_archive_id": old.as_str(),
                    "title": &old_title,
                    "page_count": new_pagecount,
                    "page_count_before": old_pagecount,
                    "reason": if removed_pages.is_some() { "duplicate_pages_delete" } else { "revision" },
                });
                if let Some(pages) = removed_pages {
                    after["removed_duplicate_pages"] = serde_json::json!(pages);
                    after["removed_page_count"] = serde_json::json!(pages.len());
                }
                crate::activity::record_manual(
                    state,
                    auth,
                    lanrurugi_storage::activity::action_types::TANKOUBON_MEMBER_REPLACE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: Some(tank_id.as_str().to_string()),
                        label: Some(tank_name.clone()),
                        kind: Some("tankoubon".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Success,
                    Some(serde_json::json!({
                        "archive": old.as_str(),
                        "title": &old_title,
                        "page_count": old_pagecount,
                    })),
                    Some(after),
                )
                .await;
                replaced.push(ReplacedMemberTank { tank_id, tank_name });
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(tank = %tank_id, error = %e, "failed to put a newer revision in its predecessor's place");
            }
        }
    }
    replaced
}

/// `new` in `old`'s slot; when `new` is somehow already a member, `old` just leaves.
pub(crate) fn swap_member(g: &mut Grouping, old: &ArchiveId, new: &ArchiveId) {
    if g.archives.contains(new) {
        g.archives.retain(|a| a != old);
        g.chapter_names.retain(|c| c.id != old.as_str());
    } else {
        for member in g.archives.iter_mut().filter(|a| *a == old) {
            *member = new.clone();
        }
        for chapter in g.chapter_names.iter_mut().filter(|c| c.id == old.as_str()) {
            chapter.id = new.to_string();
        }
    }
    if g.thumbnail_source_archive.as_ref() == Some(old) {
        g.thumbnail_source_archive = Some(new.clone());
    }
}

/// Where a marker that sat inside the member at `index` (starting at global page `start`) is parked
/// when that member goes to the recycle bin: the previous member's last page, or — for the first
/// member — `start` itself. A member without a live record counts as 0 pages in the tank's numbering
/// (`resolve_global_page`), so once it is recycled `start` is already the next member's first page.
pub(crate) fn recycled_marker(start: u32, index: usize) -> u32 {
    if index > 0 {
        start.saturating_sub(1)
    } else {
        start
    }
}

/// The tank's marker after a member's page count changes in place (a newer revision replaced it):
/// pages after it shift by the delta. A marker inside it stays on the same page of the same volume,
/// or on its last page when the newer revision is too short to have that page.
fn marker_after_resize(progress: u32, start: u32, old_pages: u32, new_pages: u32) -> u32 {
    if new_pages == old_pages {
        return progress;
    }
    let last = start.saturating_add(old_pages.saturating_sub(1));
    if progress > last {
        if new_pages > old_pages {
            progress.saturating_add(new_pages - old_pages)
        } else {
            progress.saturating_sub(old_pages - new_pages)
        }
    } else if progress >= start && new_pages > 0 {
        progress.min(start.saturating_add(new_pages - 1))
    } else {
        progress
    }
}

/// Where a tank's marker goes when the member at `index` (pages `start..start + pagecount`) is taken
/// out: later pages move down by its length, a marker inside it lands on the previous member's last
/// page (or, for the first member, on the page the next member now starts at).
fn marker_after_removal(progress: u32, start: u32, pagecount: u32, index: usize) -> u32 {
    let last = start.saturating_add(pagecount.saturating_sub(1));
    if progress > last {
        progress.saturating_sub(pagecount)
    } else if progress >= start {
        if index > 0 {
            start - 1
        } else {
            start
        }
    } else {
        progress
    }
}

#[cfg(test)]
mod tests {
    use super::{
        marker_after_removal, marker_after_resize, member_local_page, replace_member, swap_member,
    };

    use crate::AppState;
    use lanrurugi_core::entities::{Archive, Grouping};
    use lanrurugi_core::ids::{ArchiveId, TankId};

    fn zip_with(dir: &std::path::Path, name: &str, pages: &[(&str, &str)]) -> String {
        use std::io::Write as _;
        let path = dir.join(name);
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for (entry, content) in pages {
            writer.start_file(*entry, options).unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        path.to_string_lossy().into_owned()
    }

    fn archive(id: &str, pagecount: u32) -> Archive {
        Archive {
            id: ArchiveId(id.to_string()),
            name: "n".into(),
            title: "t".into(),
            file: "/x.zip".into(),
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 1,
            pagecount,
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
        }
    }

    fn tank(id: &str, progress: u32, members: &[&Archive]) -> Grouping {
        Grouping {
            tankid: TankId(id.to_string()),
            name: String::new(),
            summary: String::new(),
            tags: String::new(),
            progress,
            lastreadtime: None,
            archives: members.iter().map(|a| a.id.clone()).collect(),
            thumbnail_manual: false,
            thumbnail_source_archive: None,
            thumbnail_source_page: None,
            chapter_names: Vec::new(),
            created_at: None,
            updated_at: None,
        }
    }

    /// A tank's marker after one of its members is recycled, `recycled` being the member whose live
    /// record goes (as `recycle_archive` drops it before calling `after_recycle`).
    async fn marker_after_recycle(
        state: &AppState,
        tank_id: &str,
        progress: u32,
        members: &[&Archive],
        recycled: &Archive,
    ) -> u32 {
        for a in members {
            state.repos.archives.create_or_replace(a).await.unwrap();
        }
        state
            .repos
            .groupings
            .create_or_replace(&tank(tank_id, progress, members))
            .await
            .unwrap();
        state.repos.archives.delete(&recycled.id).await.unwrap();
        super::after_recycle(state, recycled).await;
        let tank_id = TankId(tank_id.to_string());
        let marker = state
            .repos
            .groupings
            .get(&tank_id)
            .await
            .unwrap()
            .unwrap()
            .progress;
        let _ = state.repos.groupings.delete(&tank_id).await;
        for a in members {
            let _ = state.repos.archives.delete(&a.id).await;
        }
        marker
    }

    #[tokio::test]
    async fn a_marker_inside_a_recycled_member_lands_on_the_neighbouring_page() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        let a = archive(&"302f".repeat(10), 20);
        let b = archive(&"3030".repeat(10), 30);
        // First member recycled: B now numbers 1..=30, so the marker goes to its first page.
        assert_eq!(
            marker_after_recycle(&state, "TANK_3020000001", 5, &[&a, &b], &a).await,
            1
        );
        // Second member recycled: the marker goes to A's last page.
        assert_eq!(
            marker_after_recycle(&state, "TANK_3020000002", 25, &[&a, &b], &b).await,
            20
        );
        // A marker outside the member is left alone.
        assert_eq!(
            marker_after_recycle(&state, "TANK_3020000003", 7, &[&a, &b], &b).await,
            7
        );
    }

    #[tokio::test]
    async fn deleting_the_last_member_deletes_the_tank() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        let a = archive(&"3031".repeat(10), 10);
        state.repos.archives.create_or_replace(&a).await.unwrap();
        let tank_id = TankId("TANK_3020000004".to_string());
        state
            .repos
            .groupings
            .create_or_replace(&tank(tank_id.as_str(), 3, &[&a]))
            .await
            .unwrap();
        super::after_permanent_delete(&state, &a).await;
        assert!(state.repos.groupings.get(&tank_id).await.unwrap().is_none());
        let _ = state.repos.archives.delete(&a.id).await;
    }

    #[test]
    fn markers_inside_the_deleted_member_land_on_a_neighbour() {
        // Member 2 spans pages 101..=160; the marker at 130 becomes page 100 (member 1's last).
        assert_eq!(marker_after_removal(130, 101, 60, 1), 100);
        // Member 1 spans 1..=60; the marker moves to page 1, where member 2 now starts.
        assert_eq!(marker_after_removal(30, 1, 60, 0), 1);
    }

    #[test]
    fn markers_after_the_member_move_down_by_its_page_count() {
        assert_eq!(marker_after_removal(200, 101, 60, 1), 140);
    }

    #[test]
    fn markers_before_the_member_stay() {
        assert_eq!(marker_after_removal(50, 101, 60, 1), 50);
    }

    /// Membership changes happen on the grouping only: a member's own bookmarks, chapters and
    /// stamps (and the anchors that let relocation find them again) must survive another member
    /// being recycled and re-added.
    #[tokio::test]
    async fn another_members_marks_and_chapters_survive_a_membership_change() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        let a = archive(&"3032".repeat(10), 10);
        let mut b = archive(&"3033".repeat(10), 10);
        let anchor = lanrurugi_core::entities::PageIdentity {
            name: "0003.jpg".into(),
            size: Some(7),
            sha1: Some("ab".repeat(20)),
            phash: Some(format!("{}/{}", "cd".repeat(8), "ef".repeat(8))),
        };
        b.toc = vec![lanrurugi_core::entities::TocEntry {
            page: 3,
            name: "characters1".into(),
            anchor: Some(anchor.clone()),
        }];
        state.repos.archives.create_or_replace(&a).await.unwrap();
        state.repos.archives.create_or_replace(&b).await.unwrap();
        state
            .bookmarks
            .put(b.id.as_str(), 3, false, 111, Some("mark"), Some(&anchor))
            .await
            .unwrap();
        let stamp = state
            .repos
            .stamps
            .create(
                &b.id,
                3,
                "data:image/png;base64,x",
                "0 0",
                "fa-star",
                "0 0 10 10",
                5,
            )
            .await
            .unwrap();
        let tank_id = TankId("TANK_3020000005".to_string());
        state
            .repos
            .groupings
            .create_or_replace(&tank(tank_id.as_str(), 0, &[&a, &b]))
            .await
            .unwrap();

        // First member removed, then put back: B is untouched either way.
        state.repos.archives.delete(&a.id).await.unwrap();
        super::after_recycle(&state, &a).await;
        state.repos.archives.create_or_replace(&a).await.unwrap();
        let mut g = state.repos.groupings.get(&tank_id).await.unwrap().unwrap();
        g.archives = vec![a.id.clone(), b.id.clone()];
        state.repos.groupings.create_or_replace(&g).await.unwrap();

        let now = state.repos.archives.get(&b.id).await.unwrap().unwrap();
        assert_eq!(now.toc, b.toc);
        let bookmarks = state
            .bookmarks
            .list_for_archive(b.id.as_str())
            .await
            .unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].page, 3);
        assert_eq!(bookmarks[0].anchor.as_ref(), Some(&anchor));
        assert!(state.repos.stamps.get(&stamp).await.unwrap().is_some());

        state
            .bookmarks
            .remove_all_for_archive(b.id.as_str())
            .await
            .unwrap();
        let _ = state.repos.stamps.delete(&stamp).await;
        let _ = state.repos.groupings.delete(&tank_id).await;
        for a in [&a, &b] {
            let _ = state.repos.archives.delete(&a.id).await;
        }
    }

    #[test]
    fn a_newer_revision_takes_its_predecessor_s_slot_chapter_and_cover() {
        let (a, b, c) = (archive("a", 5), archive("b", 5), archive("c", 5));
        let mut g = tank("TANK_1", 0, &[&a, &b, &c]);
        g.chapter_names = vec![lanrurugi_core::entities::ChapterNameEntry {
            id: "b".into(),
            name: "Vol. 2".into(),
        }];
        g.thumbnail_manual = true;
        g.thumbnail_source_archive = Some(ArchiveId("b".into()));
        swap_member(&mut g, &ArchiveId("b".into()), &ArchiveId("b2".into()));
        let ids: Vec<&str> = g.archives.iter().map(|a| a.as_str()).collect();
        assert_eq!(ids, ["a", "b2", "c"]);
        assert_eq!(g.chapter_names[0].id, "b2");
        assert_eq!(g.chapter_names[0].name, "Vol. 2");
        assert_eq!(g.thumbnail_source_archive, Some(ArchiveId("b2".into())));
    }

    #[test]
    fn a_newer_revision_already_in_the_tank_is_not_listed_twice() {
        let (a, b) = (archive("a", 5), archive("b", 5));
        let mut g = tank("TANK_1", 0, &[&a, &b]);
        swap_member(&mut g, &ArchiveId("a".into()), &ArchiveId("b".into()));
        let ids: Vec<&str> = g.archives.iter().map(|a| a.as_str()).collect();
        assert_eq!(ids, ["b"]);
    }
    #[test]
    fn a_longer_revision_pushes_later_pages_down() {
        assert_eq!(marker_after_resize(200, 101, 60, 70), 210);
    }

    #[test]
    fn a_shorter_revision_pulls_later_pages_up() {
        assert_eq!(marker_after_resize(200, 101, 60, 50), 190);
    }

    #[test]
    fn a_marker_inside_the_replaced_member_stays() {
        assert_eq!(marker_after_resize(130, 101, 60, 70), 130);
    }

    #[test]
    fn a_marker_past_the_end_of_a_shorter_revision_stays_in_its_volume() {
        // Pages 101..=160 shrink to 101..=150: page 158 would belong to the next volume.
        assert_eq!(marker_after_resize(158, 101, 60, 50), 150);
        assert_eq!(marker_after_resize(120, 101, 60, 50), 120);
    }

    /// A page inserted before the held one: the marker has to follow its bytes, not its number.
    #[tokio::test]
    async fn a_replaced_members_marker_follows_the_page_it_was_on() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let old_file = zip_with(
            dir.path(),
            "old.zip",
            &[
                ("01.jpg", "a"),
                ("02.jpg", "b"),
                ("03.jpg", "c"),
                ("04.jpg", "d"),
            ],
        );
        // A page inserted before 02 pushes everything after it down by one.
        let new_file = zip_with(
            dir.path(),
            "new.zip",
            &[
                ("01.jpg", "a"),
                ("01b.jpg", "new"),
                ("02.jpg", "b"),
                ("03.jpg", "c"),
                ("04.jpg", "d"),
            ],
        );
        let old_id = ArchiveId(format!("tank-old-{}", uuid::Uuid::new_v4()));
        let new_id = ArchiveId(format!("tank-new-{}", uuid::Uuid::new_v4()));
        let mut old = archive(old_id.as_str(), 4);
        old.file = old_file;
        let mut new = archive(new_id.as_str(), 5);
        new.file = new_file;
        state.repos.archives.create_or_replace(&old).await.unwrap();
        state.repos.archives.create_or_replace(&new).await.unwrap();

        let tank_id = TankId(format!("TANK_{}", uuid::Uuid::new_v4()));
        state
            .repos
            .groupings
            .create_or_replace(&tank(tank_id.as_str(), 4, &[&old]))
            .await
            .unwrap();

        replace_member(&state, &old_id, &new_id).await;

        let after = state.repos.groupings.get(&tank_id).await.unwrap().unwrap();
        assert_eq!(after.archives, vec![new_id]);
        assert_eq!(
            after.progress, 5,
            "the marker should follow 04.jpg to page 5"
        );
    }

    /// The tank's marker inside a member replaced by a re-encoded, renamed revision with the same
    /// page count but one page inserted and one removed: neither the page number nor the name
    /// knows where the page went, only its picture does.
    #[tokio::test]
    async fn a_replaced_members_marker_follows_its_picture() {
        use lanrurugi_anchoring::test_pages as tp;
        let Some(state) = crate::plugins::tests::test_state().await else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, seeds: &[u64], scale: f32| {
            let entries: Vec<(String, Vec<u8>)> = seeds
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let page = tp::scaled(&tp::page(*s), scale);
                    (format!("{:04}.jpg", i + 1), tp::jpeg(&page, 85))
                })
                .collect();
            let path = dir.path().join(name);
            std::fs::write(&path, tp::zip(&entries)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let old_file = write("old.zip", &(1..=10).collect::<Vec<u64>>(), 1.0);
        // 1 2 [X] 3 4 5 6 8 9 10: page 7 gone, so the count is still 10.
        let new_file = write("new.zip", &[1, 2, 900, 3, 4, 5, 6, 8, 9, 10], 1.4);
        let old_id = ArchiveId(format!("tank-pic-old-{}", uuid::Uuid::new_v4()));
        let new_id = ArchiveId(format!("tank-pic-new-{}", uuid::Uuid::new_v4()));
        let mut old = archive(old_id.as_str(), 10);
        old.file = old_file;
        let mut new = archive(new_id.as_str(), 10);
        new.file = new_file;
        state.repos.archives.create_or_replace(&old).await.unwrap();
        state.repos.archives.create_or_replace(&new).await.unwrap();

        let tank_id = TankId(format!("TANK_{}", uuid::Uuid::new_v4()));
        state
            .repos
            .groupings
            .create_or_replace(&tank(tank_id.as_str(), 5, &[&old]))
            .await
            .unwrap();

        replace_member(&state, &old_id, &new_id).await;

        let after = state.repos.groupings.get(&tank_id).await.unwrap().unwrap();
        assert_eq!(
            after.progress, 6,
            "page 5's picture is page 6 of the new revision"
        );
        state.repos.groupings.delete(&tank_id).await.unwrap();
        state.repos.archives.delete(&old_id).await.unwrap();
        state.repos.archives.delete(&new_id).await.unwrap();
    }

    #[test]
    fn a_marker_is_localised_to_the_member_it_falls_in() {
        // 1-based pages: a 60-page member starting at 101 owns 101..=160.
        assert_eq!(member_local_page(101, 101, 60), Some(1));
        assert_eq!(member_local_page(130, 101, 60), Some(30));
        assert_eq!(member_local_page(160, 101, 60), Some(60));
        assert_eq!(member_local_page(100, 101, 60), None);
        assert_eq!(member_local_page(161, 101, 60), None);
        assert_eq!(member_local_page(5, 1, 0), None);
    }
}

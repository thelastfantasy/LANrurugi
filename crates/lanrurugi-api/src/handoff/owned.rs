//! 039: which items of an `options` answer the library already holds. First by the source an
//! earlier hand-off wrote (`<page>#<key>`); then, best effort, by archives whose cleaned title is
//! the work's title and whose volume number the item covers.

use std::collections::HashSet;

use lanrurugi_plugin::protocol::HandoffOptions;
use lanrurugi_search::engine::{search, SearchParams};
use lanrurugi_storage::download_queue::DownloadQueueState;

use crate::AppState;

/// Archives considered for the title match.
const TITLE_CANDIDATES: usize = 200;

/// Lower-cased, full-width folded, release markers and spaces dropped: two spellings of one
/// title compare equal.
pub(crate) fn normalize_title(title: &str) -> String {
    let cleaned = lanrurugi_scanner::release_markers::clean_title(title);
    cleaned
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// A title's volume number and the title without it: `作品 第3巻`, `Title vol.03`, `Title v03`.
pub(crate) fn split_volume(title: &str) -> Option<(String, u32)> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(?:第\s*([0-9０-９]+)\s*巻|\bvol(?:ume)?\.?\s*([0-9]+)|\bv([0-9]{1,3})\b)",
        )
        .expect("volume pattern")
    });
    let found = re.captures(title)?;
    let digits = (1..=3).find_map(|i| found.get(i))?.as_str();
    let ascii: String = digits
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            _ => c,
        })
        .collect();
    let volume = ascii.parse().ok()?;
    let whole = found.get(0)?;
    let rest = format!("{}{}", &title[..whole.start()], &title[whole.end()..]);
    Some((rest, volume))
}

/// Keys of the items whose every volume is already in `held` (or that came in through a hand-off
/// of the same item).
pub(crate) fn covered(
    options: &HandoffOptions,
    by_source: &HashSet<String>,
    held: &HashSet<u32>,
) -> HashSet<String> {
    options
        .items
        .iter()
        .filter(|item| {
            by_source.contains(&item.key)
                || item
                    .volumes
                    .is_some_and(|v| (v.from..=v.to).all(|n| held.contains(&n)))
        })
        .map(|item| item.key.clone())
        .collect()
}

pub(crate) async fn owned_items(
    state: &AppState,
    page: &str,
    options: &HandoffOptions,
) -> HashSet<String> {
    let mut by_source = HashSet::new();
    for item in &options.items {
        if crate::download_sources::lookup(state, &super::item_source(page, &item.key))
            .await
            .is_some()
        {
            by_source.insert(item.key.clone());
        }
    }
    let held = held_volumes(state, &options.title).await;
    covered(options, &by_source, &held)
}

/// Keys of the items an earlier hand-off of the same page already queued and that have not failed
/// or been cancelled: picking the same work again must not download them twice.
pub(crate) async fn queued_items(
    state: &AppState,
    page: &str,
    options: &HandoffOptions,
) -> HashSet<String> {
    let Ok(rows) = state.download_queue.list_all().await else {
        return HashSet::new();
    };
    let live: HashSet<String> = rows
        .into_iter()
        .filter(|r| {
            !matches!(
                r.state,
                DownloadQueueState::Error | DownloadQueueState::Cancelled
            )
        })
        .filter_map(|r| r.handoff.map(|h| h.source))
        .collect();
    options
        .items
        .iter()
        .filter(|i| live.contains(&super::item_source(page, &i.key)))
        .map(|i| i.key.clone())
        .collect()
}

/// Volume numbers of library archives that are this work by title.
async fn held_volumes(state: &AppState, work_title: &str) -> HashSet<u32> {
    let wanted = normalize_title(work_title);
    let mut held = HashSet::new();
    if wanted.is_empty() {
        return held;
    }
    let params = SearchParams {
        filter: lanrurugi_scanner::release_markers::clean_title(work_title),
        ..Default::default()
    };
    let Ok(result) = search(
        &state.redis.archive,
        &state.redis.search,
        &state.equivalence,
        &state.bookmarks,
        &params,
    )
    .await
    else {
        return held;
    };
    for id in result
        .ids
        .iter()
        .filter(|id| !id.starts_with("TANK"))
        .take(TITLE_CANDIDATES)
    {
        let Ok(Some(archive)) = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId(id.clone()))
            .await
        else {
            continue;
        };
        if let Some((rest, volume)) = split_volume(&archive.title)
            && normalize_title(&rest) == wanted
        {
            held.insert(volume);
        }
    }
    held
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_plugin::protocol::{HandoffOptionItem, HandoffSource, VolumeRange};

    #[test]
    fn volume_numbers_are_read_in_the_usual_spellings() {
        assert_eq!(split_volume("作品 第3巻").map(|v| v.1), Some(3));
        assert_eq!(split_volume("作品 第０７巻").map(|v| v.1), Some(7));
        assert_eq!(split_volume("Title vol.03").map(|v| v.1), Some(3));
        assert_eq!(split_volume("Title_v12").map(|v| v.1), None);
        assert_eq!(split_volume("Title v12").map(|v| v.1), Some(12));
        assert_eq!(split_volume("Title"), None);
    }

    #[test]
    fn titles_compare_without_spacing_or_width() {
        assert_eq!(normalize_title("ＡＢＣ　作品"), normalize_title("abc作品"));
    }

    #[test]
    fn an_item_is_owned_when_all_its_volumes_are() {
        let item = |key: &str, from, to| HandoffOptionItem {
            key: key.into(),
            label: key.into(),
            volumes: Some(VolumeRange { from, to }),
            variant: false,
            sources: Default::default(),
        };
        let options = HandoffOptions {
            title: "t".into(),
            sources: vec![HandoffSource {
                id: "rg".into(),
                name: "rg".into(),
                sample_url: "u".into(),
            }],
            items: vec![item("v01-02", 1, 2), item("v03", 3, 3), item("v04", 4, 4)],
        };
        let held: HashSet<u32> = [1, 2, 3].into();
        let by_source: HashSet<String> = ["v04".to_string()].into();
        let owned = covered(&options, &by_source, &held);
        assert!(owned.contains("v01-02") && owned.contains("v03") && owned.contains("v04"));
        assert_eq!(covered(&options, &HashSet::new(), &[1].into()).len(), 0);
    }
}

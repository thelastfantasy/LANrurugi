//! The groups list, a page at a time: each group gets one reason (why its members are alike), and
//! the list filters by reason, by handled or not, and by a text that matches member titles and tags.
//! A large scan has hundreds of groups; building every card's view on each request made the page
//! slow to load and to render.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::model::{DecisionRecord, GroupRecord};

/// Why a group's members are alike, most telling first: a group takes the first that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// One holds (nearly) all of another's pages.
    Contains,
    /// Their `language:` tags differ: a translation and its original, or two translations.
    Language,
    /// The same work with pages added or missing.
    Pages,
    /// The same pages at a different file size: another scan, resolution or encoding.
    Quality,
    /// Nothing tells them apart.
    Same,
}

impl Reason {
    pub const ALL: [Reason; 5] = [
        Reason::Contains,
        Reason::Language,
        Reason::Pages,
        Reason::Quality,
        Reason::Same,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Contains => "contains",
            Reason::Language => "language",
            Reason::Pages => "pages",
            Reason::Quality => "quality",
            Reason::Same => "same",
        }
    }
}

/// Page counts this far apart (smaller over larger) are different editions, not the same pages.
const PAGES_ALIKE: f64 = 0.97;
/// File sizes this far apart with the same pages are a different scan or encoding.
const SIZE_ALIKE: f64 = 0.85;

/// What the list needs of one member without reading its whole record.
#[derive(Debug, Clone, Default)]
pub struct MemberText {
    pub title: String,
    pub tags: Vec<String>,
}

impl MemberText {
    fn languages(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .tags
            .iter()
            .filter_map(|t| t.strip_prefix("language:"))
            .map(|v| v.trim().to_lowercase())
            .filter(|v| v != "translated" && v != "rewrite")
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

pub fn reason(group: &GroupRecord, members: &HashMap<String, MemberText>) -> Reason {
    if group.containment {
        return Reason::Contains;
    }
    let languages: Vec<Vec<String>> = group
        .members
        .iter()
        .filter_map(|id| members.get(id))
        .map(MemberText::languages)
        .collect();
    if languages.windows(2).any(|w| w[0] != w[1]) {
        return Reason::Language;
    }
    if group
        .pairs
        .iter()
        .any(|p| p.pages_ratio > 0.0 && p.pages_ratio < PAGES_ALIKE)
    {
        return Reason::Pages;
    }
    if group
        .pairs
        .iter()
        .any(|p| p.size_ratio > 0.0 && p.size_ratio < SIZE_ALIKE)
    {
        return Reason::Quality;
    }
    Reason::Same
}

/// Whether `needle` (already lower-cased) is in a member's title or tags, or starts its id.
pub fn matches(group: &GroupRecord, members: &HashMap<String, MemberText>, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    group.members.iter().any(|id| {
        id.starts_with(needle)
            || members.get(id).is_some_and(|m| {
                m.title.to_lowercase().contains(needle)
                    || m.tags.iter().any(|t| t.to_lowercase().contains(needle))
            })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    #[default]
    Pending,
    Handled,
    All,
}

#[derive(Debug, Deserialize, Default)]
pub struct ListQuery {
    #[serde(default)]
    pub reason: Option<Reason>,
    #[serde(default)]
    pub status: StatusFilter,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub offset: usize,
    /// Position after the last group of the previous page: its first member id. Groups are ordered
    /// by that id, which is a total order (an archive belongs to one group), so the boundary still
    /// lands where it should when the scan rewrites the table between two requests.
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// One group to show, by key or by any of its member ids (#525's "see this group" links).
    /// A value that names no live group matches nothing, so a stale link shows an empty page
    /// rather than falling back to the whole list.
    #[serde(default)]
    pub group: Option<String>,
}

/// Groups shown on one request, by default and at most.
pub const DEFAULT_LIMIT: usize = 30;
pub const MAX_LIMIT: usize = 200;

/// The list after the filters: the page to show, the total it was cut from, and how many groups
/// each reason and each status would show with the other filters as they are.
pub struct Listing<'a> {
    pub page: Vec<(&'a GroupRecord, Reason)>,
    /// Where the next page starts, or `None` on the last page.
    pub next_cursor: Option<String>,
    pub total: usize,
    pub reasons: HashMap<Reason, usize>,
    pub pending: usize,
    pub handled: usize,
}

pub fn list<'a>(
    groups: &'a [GroupRecord],
    members: &HashMap<String, MemberText>,
    decisions: &HashMap<String, DecisionRecord>,
    key_of: impl Fn(&GroupRecord) -> String,
    query: &ListQuery,
) -> Listing<'a> {
    let needle = query.q.as_deref().unwrap_or("").trim().to_lowercase();
    let group_value = query
        .group
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let wanted = group_value.and_then(|value| resolve_group(groups, value, &key_of));
    let mut reasons: HashMap<Reason, usize> = HashMap::new();
    let (mut pending, mut handled) = (0, 0);
    let mut kept = Vec::new();
    for group in groups.iter().filter(|g| g.members.len() >= 2) {
        if !matches(group, members, &needle) {
            continue;
        }
        // A requested group that no longer exists matches nothing: the link is stale, and
        // falling back to the whole list would show everything under a "one group" heading.
        if group_value.is_some() && wanted.as_deref() != Some(key_of(group).as_str()) {
            continue;
        }
        let why = reason(group, members);
        let resolved = decisions
            .get(&key_of(group))
            .is_some_and(|d| d.keeps_all(&group.members));
        let status_ok = match query.status {
            StatusFilter::Pending => !resolved,
            StatusFilter::Handled => resolved,
            StatusFilter::All => true,
        };
        let reason_ok = query.reason.is_none_or(|r| r == why);
        if reason_ok {
            if resolved {
                handled += 1;
            } else {
                pending += 1;
            }
        }
        if status_ok {
            *reasons.entry(why).or_default() += 1;
        }
        if status_ok && reason_ok {
            kept.push((group, why));
        }
    }
    let total = kept.len();
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let start = match query
        .cursor
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        Some(cursor) => kept
            .iter()
            .position(|(group, _)| first_member(group) > cursor)
            .unwrap_or(kept.len()),
        None => query.offset.min(kept.len()),
    };
    let page: Vec<(&GroupRecord, Reason)> = kept
        .iter()
        .skip(start)
        .take(limit)
        .map(|(group, reason)| (*group, *reason))
        .collect();
    // Only a full page followed by more groups needs a cursor; a short page is the end even when
    // the scan inserts groups after it, since those sort after the ones already handed out.
    let next_cursor = (page.len() == limit && start + page.len() < total)
        .then(|| {
            page.last()
                .map(|(group, _)| first_member(group).to_string())
        })
        .flatten();
    Listing {
        page,
        next_cursor,
        total,
        reasons,
        pending,
        handled,
    }
}

/// The key of the group a value names: the key itself, or any member id in it. Callers hand the
/// member id (a card knows nothing else), and the group key is what the page filters by.
pub fn resolve_group(
    groups: &[GroupRecord],
    value: &str,
    key_of: &impl Fn(&GroupRecord) -> String,
) -> Option<String> {
    let value = value.trim();
    groups
        .iter()
        .find(|group| key_of(group) == value || group.members.iter().any(|member| member == value))
        .map(key_of)
}

/// The sort key groups are ordered by: the lowest member id.
fn first_member(group: &GroupRecord) -> &str {
    group.members.first().map(String::as_str).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duplicates::model::{EvidenceMethod, PairEvidence};

    fn pair(pages_ratio: f64, size_ratio: f64) -> PairEvidence {
        PairEvidence {
            a: "a".into(),
            b: "b".into(),
            distance: 0,
            similarity: 1.0,
            title_similarity: 1.0,
            pages_ratio,
            size_ratio,
            shared_tags: Vec::new(),
            chained: false,
            method: EvidenceMethod::Cover,
            pages_matched: None,
            coverage_a: None,
            coverage_b: None,
            contains: None,
        }
    }

    fn group(pairs: Vec<PairEvidence>, containment: bool) -> GroupRecord {
        GroupRecord {
            algorithm: String::new(),
            threshold: 7,
            built_at: 0,
            members: vec!["a".into(), "b".into()],
            pairs,
            chained: false,
            middle: None,
            patch_pages: HashMap::new(),
            patch_links: Vec::new(),
            containment,
        }
    }

    fn members(a: &[&str], b: &[&str]) -> HashMap<String, MemberText> {
        let m = |tags: &[&str]| MemberText {
            title: "t".into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        };
        HashMap::from([("a".to_string(), m(a)), ("b".to_string(), m(b))])
    }

    #[test]
    fn each_group_takes_the_first_reason_that_applies() {
        let none = members(&[], &[]);
        assert_eq!(
            reason(&group(vec![pair(0.5, 0.5)], true), &none),
            Reason::Contains
        );
        let langs = members(&["language:chinese"], &["language:japanese"]);
        assert_eq!(
            reason(&group(vec![pair(0.9, 0.5)], false), &langs),
            Reason::Language
        );
        assert_eq!(
            reason(&group(vec![pair(0.9, 0.5)], false), &none),
            Reason::Pages
        );
        assert_eq!(
            reason(&group(vec![pair(1.0, 0.5)], false), &none),
            Reason::Quality
        );
        assert_eq!(
            reason(&group(vec![pair(1.0, 0.95)], false), &none),
            Reason::Same
        );
    }

    #[test]
    fn translated_is_not_a_language_of_its_own() {
        let m = members(
            &["language:chinese", "language:translated"],
            &["language:chinese"],
        );
        assert_eq!(
            reason(&group(vec![pair(1.0, 1.0)], false), &m),
            Reason::Same
        );
    }

    #[test]
    fn the_text_matches_titles_tags_and_id_prefixes() {
        let g = group(Vec::new(), false);
        let m = members(&["artist:someone"], &[]);
        assert!(matches(&g, &m, "someone"));
        assert!(matches(&g, &m, "a"));
        assert!(!matches(&g, &m, "nobody"));
    }

    #[test]
    fn one_group_can_be_asked_for_by_its_key_or_by_a_member() {
        let groups: Vec<GroupRecord> = (0..3)
            .map(|i| GroupRecord {
                members: vec![format!("a{i}"), format!("b{i}")],
                ..group(Vec::new(), false)
            })
            .collect();
        let key_of = |g: &GroupRecord| g.members.join(",");
        let by_member = ListQuery {
            group: Some("b2".into()),
            ..ListQuery::default()
        };
        let listing = list(
            &groups,
            &members(&[], &[]),
            &HashMap::new(),
            key_of,
            &by_member,
        );
        assert_eq!(listing.total, 1);
        assert_eq!(listing.page[0].0.members, vec!["a2", "b2"]);

        let by_key = ListQuery {
            group: Some("a0,b0".into()),
            ..ListQuery::default()
        };
        let listing = list(
            &groups,
            &members(&[], &[]),
            &HashMap::new(),
            key_of,
            &by_key,
        );
        assert_eq!(listing.page[0].0.members, vec!["a0", "b0"]);

        // A group that no longer exists shows an empty page, not the whole list.
        let stale = ListQuery {
            group: Some("gone".into()),
            ..ListQuery::default()
        };
        let listing = list(&groups, &members(&[], &[]), &HashMap::new(), key_of, &stale);
        assert_eq!(listing.total, 0);
    }

    #[test]
    fn counts_follow_the_other_filters_and_the_page_is_cut_last() {
        let groups: Vec<GroupRecord> = (0..5)
            .map(|i| GroupRecord {
                members: vec![format!("a{i}"), format!("b{i}")],
                ..group(vec![pair(if i < 2 { 0.5 } else { 1.0 }, 1.0)], false)
            })
            .collect();
        let query = ListQuery {
            reason: Some(Reason::Same),
            limit: Some(2),
            ..ListQuery::default()
        };
        let listing = list(
            &groups,
            &HashMap::new(),
            &HashMap::new(),
            |g| g.members.join(","),
            &query,
        );
        assert_eq!(listing.total, 3);
        assert_eq!(listing.page.len(), 2);
        assert_eq!(listing.reasons.get(&Reason::Pages), Some(&2));
        assert_eq!(listing.pending, 3);
    }

    #[test]
    fn a_cursor_lands_after_the_last_group_and_never_repeats_it() {
        let groups: Vec<GroupRecord> = (0..5)
            .map(|i| GroupRecord {
                members: vec![format!("a{i}"), format!("b{i}")],
                ..group(vec![pair(1.0, 1.0)], false)
            })
            .collect();
        let first = list(
            &groups,
            &HashMap::new(),
            &HashMap::new(),
            |g| g.members.join(","),
            &ListQuery {
                limit: Some(2),
                ..ListQuery::default()
            },
        );
        assert_eq!(first.page.len(), 2);
        assert_eq!(first.next_cursor.as_deref(), Some("a1"));
        let second = list(
            &groups,
            &HashMap::new(),
            &HashMap::new(),
            |g| g.members.join(","),
            &ListQuery {
                limit: Some(2),
                cursor: first.next_cursor.clone(),
                ..ListQuery::default()
            },
        );
        assert_eq!(
            second
                .page
                .iter()
                .map(|(g, _)| g.members[0].as_str())
                .collect::<Vec<_>>(),
            vec!["a2", "a3"]
        );
        assert_eq!(second.next_cursor.as_deref(), Some("a3"));
        let third = list(
            &groups,
            &HashMap::new(),
            &HashMap::new(),
            |g| g.members.join(","),
            &ListQuery {
                limit: Some(2),
                cursor: second.next_cursor,
                ..ListQuery::default()
            },
        );
        assert_eq!(third.page.len(), 1);
        assert_eq!(third.next_cursor, None);
    }

    #[test]
    fn a_cursor_still_advances_when_the_group_it_names_was_rewritten() {
        let groups: Vec<GroupRecord> = ["a2", "a3", "a4"]
            .into_iter()
            .map(|id| GroupRecord {
                members: vec![id.into(), format!("{id}-b")],
                ..group(vec![pair(1.0, 1.0)], false)
            })
            .collect();
        // The cursor names "a1", which no longer exists after the scan replaced the table.
        let listing = list(
            &groups,
            &HashMap::new(),
            &HashMap::new(),
            |g| g.members.join(","),
            &ListQuery {
                limit: Some(2),
                cursor: Some("a1".into()),
                ..ListQuery::default()
            },
        );
        assert_eq!(listing.page.len(), 2);
        assert_eq!(listing.page[0].0.members[0], "a2");
    }

    #[test]
    fn a_cursor_past_the_end_yields_an_empty_page() {
        let groups: Vec<GroupRecord> = (0..2)
            .map(|i| GroupRecord {
                members: vec![format!("a{i}"), format!("b{i}")],
                ..group(vec![pair(1.0, 1.0)], false)
            })
            .collect();
        let listing = list(
            &groups,
            &HashMap::new(),
            &HashMap::new(),
            |g| g.members.join(","),
            &ListQuery {
                cursor: Some("zz".into()),
                ..ListQuery::default()
            },
        );
        assert!(listing.page.is_empty());
        assert_eq!(listing.next_cursor, None);
    }
}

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
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Groups shown on one request, by default and at most.
pub const DEFAULT_LIMIT: usize = 30;
pub const MAX_LIMIT: usize = 200;

/// The list after the filters: the page to show, the total it was cut from, and how many groups
/// each reason and each status would show with the other filters as they are.
pub struct Listing<'a> {
    pub page: Vec<(&'a GroupRecord, Reason)>,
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
    let mut reasons: HashMap<Reason, usize> = HashMap::new();
    let (mut pending, mut handled) = (0, 0);
    let mut kept = Vec::new();
    for group in groups.iter().filter(|g| g.members.len() >= 2) {
        if !matches(group, members, &needle) {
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
    let page = kept.into_iter().skip(query.offset).take(limit).collect();
    Listing {
        page,
        total,
        reasons,
        pending,
        handled,
    }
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
}

//! Data shapes for duplicate detection and review (see `specs/024-duplicate-review/data-model.md`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PairEvidence {
    pub a: String,
    pub b: String,
    pub distance: u32,
    pub similarity: f64,
    pub title_similarity: f64,
    pub pages_ratio: f64,
    pub size_ratio: f64,
    pub shared_tags: Vec<String>,
    #[serde(default)]
    pub chained: bool,
    /// Where the pair's evidence came from: the covers, or the pages themselves (034).
    #[serde(default)]
    pub method: EvidenceMethod,
    /// Page level: pages aligned between the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages_matched: Option<u32>,
    /// Page level: `pages_matched` over each side's page count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_a: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_b: Option<f64>,
    /// Containment: the archive that holds (nearly) all of the other's pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceMethod {
    #[default]
    Cover,
    Pages,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GroupRecord {
    pub algorithm: String,
    pub threshold: u32,
    pub built_at: i64,
    pub members: Vec<String>,
    pub pairs: Vec<PairEvidence>,
    #[serde(default)]
    pub chained: bool,
    #[serde(default)]
    pub middle: Option<String>,
    /// Pages each member's `.patch.zip` adds (members without one are absent).
    #[serde(default)]
    pub patch_pages: std::collections::HashMap<String, u32>,
    /// Members whose patch was built from another member of this group.
    #[serde(default)]
    pub patch_links: Vec<PatchLink>,
    /// One archive holds the other's pages (an anthology and a single chapter): not a duplicate,
    /// so no review and no delete suggestion.
    #[serde(default)]
    pub containment: bool,
}

/// `target`'s patch holds pages taken from `source`, matched by the source file's CRC32.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatchLink {
    pub target: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReviewVerdict {
    pub verdict: String,
    pub keep: Vec<String>,
    pub discard: Vec<String>,
    pub reason: String,
    pub confidence: f64,
    pub model: String,
    pub prompt_version: u32,
    #[serde(default)]
    pub fallback: bool,
    pub created_at: i64,
    /// The model's one-line note on each member, by archive id (empty for local verdicts).
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub notes: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DecisionRecord {
    #[serde(default)]
    pub decisions: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub not_duplicate: Vec<[String; 2]>,
    #[serde(default)]
    pub updated_at: i64,
}

impl DecisionRecord {
    /// A member with no explicit decision is kept.
    pub fn state(&self, id: &str) -> &str {
        self.decisions.get(id).map(String::as_str).unwrap_or("keep")
    }

    /// Every member was explicitly kept ("keep all"): the group is handled. A rescan that finds the
    /// same members gets the same group key and so stays handled; a new member makes a new key.
    pub fn keeps_all(&self, members: &[String]) -> bool {
        !members.is_empty()
            && members
                .iter()
                .all(|id| self.decisions.get(id).map(String::as_str) == Some("keep"))
    }

    pub fn rejects(&self, a: &str, b: &str) -> bool {
        self.not_duplicate
            .iter()
            .any(|[x, y]| (x == a && y == b) || (x == b && y == a))
    }
}

/// Compact metadata the detector and the reviewer both need.
#[derive(Debug, Clone)]
pub struct ArchiveMeta {
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub pages: u32,
    pub size: u64,
}

impl ArchiveMeta {
    pub fn artists(&self) -> Vec<&str> {
        tag_values(&self.tags, "artist")
    }

    pub fn circles(&self) -> Vec<&str> {
        tag_values(&self.tags, "circle")
    }

    pub fn language(&self) -> String {
        tag_values(&self.tags, "language")
            .first()
            .map(|s| (*s).to_string())
            .unwrap_or_default()
    }

    /// Artist and circle as one set: a different circle with the same artist is still a different
    /// release, and vice versa.
    pub fn creators(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for tag in &self.tags {
            let lower = tag.to_ascii_lowercase();
            if lower.starts_with("artist:") || lower.starts_with("circle:") {
                out.push(lower);
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

fn tag_values<'a>(tags: &'a [String], namespace: &str) -> Vec<&'a str> {
    let prefix = format!("{namespace}:");
    tags.iter()
        .filter_map(|t| t.strip_prefix(&prefix))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_all_needs_an_explicit_keep_for_every_member() {
        let members = vec!["a".to_string(), "b".to_string()];
        let mut record = DecisionRecord::default();
        assert!(!record.keeps_all(&members), "no decision is not a decision");
        record.decisions.insert("a".into(), "keep".into());
        assert!(!record.keeps_all(&members));
        record.decisions.insert("b".into(), "discard".into());
        assert!(!record.keeps_all(&members));
        record.decisions.insert("b".into(), "keep".into());
        assert!(record.keeps_all(&members));
    }
}

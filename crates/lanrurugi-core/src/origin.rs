//! How an archive came into the library (035): written once when it is catalogued, then only
//! appended to when a newer revision replaces it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginKind {
    Upload,
    Download,
    Subscription,
    ShareImport,
    Scan,
    Split,
    /// Rewritten from another archive by removing duplicate pages (same file, new record).
    Deduplicated,
}

/// A later revision that replaced this archive's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginUpdate {
    pub at: u64,
    pub kind: OriginKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveOrigin {
    pub kind: OriginKind,
    /// Unix seconds it was catalogued.
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// When it joined the download queue; for a subscription, when the check matched it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The subscription's name when it matched, kept after a rename or delete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_name: Option<String>,
    /// An upload's own file name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_import_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_from: Option<String>,
    /// Filled in afterwards from what records were left, so only some fields may be known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backfilled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<OriginUpdate>,
}

impl ArchiveOrigin {
    pub fn new(kind: OriginKind, at: u64) -> Self {
        Self {
            kind,
            at,
            url: None,
            plugin: None,
            queued_at: None,
            subscription_id: None,
            subscription_name: None,
            filename: None,
            share_import_id: None,
            share_label: None,
            split_from: None,
            backfilled: false,
            updates: Vec::new(),
        }
    }

    /// A record produced by cleaning duplicate pages out of `previous`: it is a new source of its
    /// own, keeping the previous origin's download details as context for where the content came
    /// from, but starting a fresh `at` and update list.
    pub fn deduplicated_from(previous: Option<&ArchiveOrigin>, at: u64) -> ArchiveOrigin {
        let mut origin = previous
            .cloned()
            .unwrap_or_else(|| ArchiveOrigin::new(OriginKind::Deduplicated, at));
        origin.kind = OriginKind::Deduplicated;
        origin.at = at;
        origin.backfilled = false;
        origin.updates.clear();
        origin
    }

    /// This origin, carried onto the revision `newer` came in as.
    pub fn replaced_by(&self, newer: &ArchiveOrigin) -> ArchiveOrigin {
        let mut carried = self.clone();
        carried.updates.push(OriginUpdate {
            at: newer.at,
            kind: newer.kind,
            url: newer.url.clone(),
        });
        carried
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_without_empty_fields() {
        let mut origin = ArchiveOrigin::new(OriginKind::Subscription, 10);
        origin.subscription_name = Some("weekly".into());
        let json = serde_json::to_string(&origin).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"subscription","at":10,"subscription_name":"weekly"}"#
        );
        assert_eq!(
            serde_json::from_str::<ArchiveOrigin>(&json).unwrap(),
            origin
        );
    }

    #[test]
    fn deduplicated_starts_a_fresh_origin_but_keeps_source_details() {
        let mut previous = ArchiveOrigin::new(OriginKind::Download, 1);
        previous.url = Some("example.org/g/1".into());
        previous.plugin = Some("download/ehentai".into());
        previous.updates.push(OriginUpdate {
            at: 2,
            kind: OriginKind::Scan,
            url: None,
        });
        let deduplicated = ArchiveOrigin::deduplicated_from(Some(&previous), 10);
        assert_eq!(deduplicated.kind, OriginKind::Deduplicated);
        assert_eq!(deduplicated.at, 10);
        assert_eq!(deduplicated.url.as_deref(), Some("example.org/g/1"));
        assert_eq!(deduplicated.plugin.as_deref(), Some("download/ehentai"));
        assert!(deduplicated.updates.is_empty());
        assert!(!deduplicated.backfilled);
        let json = serde_json::to_string(&deduplicated).unwrap();
        assert!(json.contains(r#""kind":"deduplicated""#));
        assert_eq!(
            ArchiveOrigin::deduplicated_from(None, 10),
            ArchiveOrigin::new(OriginKind::Deduplicated, 10)
        );
    }

    #[test]
    fn a_replacement_keeps_the_first_origin_and_appends() {
        let first = ArchiveOrigin::new(OriginKind::Upload, 1);
        let mut newer = ArchiveOrigin::new(OriginKind::Download, 5);
        newer.url = Some("example.org/g/1".into());
        let twice = first.replaced_by(&newer).replaced_by(&newer);
        assert_eq!(twice.kind, OriginKind::Upload);
        assert_eq!(twice.at, 1);
        assert_eq!(twice.updates.len(), 2);
        assert_eq!(twice.updates[0].url.as_deref(), Some("example.org/g/1"));
    }
}

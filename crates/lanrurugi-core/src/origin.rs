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

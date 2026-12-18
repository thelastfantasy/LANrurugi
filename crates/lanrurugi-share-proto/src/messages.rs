//! Request and response messages (contracts/share-protocol.md). Ids are plain strings on the wire;
//! the server converts them to its own newtypes.

use serde::{Deserialize, Serialize};

use crate::ticket::SignedTicket;

/// The protocol version carried by every request. ALPN is `h3`, so this is the only place the
/// application protocol is identified (FR-045).
/// 2: archive entries carry their table of contents (`ArchiveEntry::toc`).
/// 3: node lookup returns the node's record rather than an address list.
/// 4: the node record carries the peer's direct addresses (`KnockV1::direct_addrs`), so a peer
///    reached by node code can be dialled directly instead of only through its relay.
/// The sharing engine's version: the wire protocol this build speaks, carried in every frame.
/// Any two builds at or above [`MIN_SHARE_ENGINE_VERSION`] import from and help deliver to each
/// other whatever their own versions, so the messages that version defines never change shape:
/// new data rides the extras trailer (`extras.rs`) and new requests are new variants at the end of
/// their enum (`docs/dev/release.md`).
pub const SHARE_ENGINE_VERSION: u16 = 4;

/// The oldest engine this build still talks to: version 4 fixed the shapes every later build keeps.
pub const MIN_SHARE_ENGINE_VERSION: u16 = 4;

/// The iroh release underneath this engine, shown on the settings page so two administrators can
/// compare. It never decides compatibility: an iroh upgrade, major ones included, must keep talking
/// to the previous release (`docs/dev/release.md`). Read from `Cargo.lock` at build time (`build.rs`).
/// Builds up to 1.0.0-beta.20 still compare it exactly, which [`ShareEngine::answering`] and the
/// client's retry with the peer's engine work around.
pub const SHARE_TRANSPORT: &str = concat!("iroh ", env!("LANRURUGI_IROH_VERSION"));

/// A build's sharing engine: the protocol epoch, which alone decides compatibility, and the
/// transport underneath it for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareEngine {
    /// Wire protocol epoch: every message's shape, and this handshake.
    pub protocol: u16,
    /// Transport generation, e.g. `iroh 1.4.1`.
    pub transport: String,
}

impl ShareEngine {
    /// What this build speaks.
    pub fn current() -> Self {
        Self {
            protocol: SHARE_ENGINE_VERSION,
            transport: SHARE_TRANSPORT.to_string(),
        }
    }

    /// Whether this build can talk to a peer announcing `self`: any engine from
    /// [`MIN_SHARE_ENGINE_VERSION`] on, older or newer than ours; the transport is informational.
    pub fn is_compatible(&self) -> bool {
        self.protocol >= MIN_SHARE_ENGINE_VERSION
    }

    /// The engine to put on an answer to `requester`: its own, so a build that still demands an
    /// exact match (up to 1.0.0-beta.20) accepts the answer; ours when it is not one we talk to.
    pub fn answering(requester: &Self) -> Self {
        if requester.is_compatible() {
            requester.clone()
        } else {
            Self::current()
        }
    }
}

impl std::fmt::Display for ShareEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "v{} ({})", self.protocol, self.transport)
    }
}

pub type Blake3Hash = [u8; 32];
/// An instance's ed25519 public key, i.e. its iroh `EndpointId`.
pub type EndpointKey = [u8; 32];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub import: bool,
    pub read: bool,
    pub download: bool,
}

impl Permissions {
    pub const ALL: Self = Self {
        import: true,
        read: true,
        download: true,
    };

    pub fn is_empty(&self) -> bool {
        !(self.import || self.read || self.download)
    }
}

/// One chapter: its 1-based first page and its name (a library preset identifier or free text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chapter {
    pub page: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub archive_id: String,
    pub title: String,
    pub tags: String,
    pub summary: String,
    pub pagecount: u32,
    pub filename: String,
    pub size: u64,
    /// Present only in a claim manifest, and only once the sharer has fingerprinted the archive;
    /// `None` there means "send `Prepare` first".
    pub blake3: Option<Blake3Hash>,
    /// Names of the sharer's static categories holding the archive; only in a claim manifest,
    /// so link recipients never see them.
    #[serde(default)]
    pub categories: Vec<String>,
    /// The archive's chapters, for the recipient's reader and an import. `default` reads import
    /// records saved before chapters were carried.
    #[serde(default)]
    pub toc: Vec<Chapter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManifestItem {
    Archive(ArchiveEntry),
    Tankoubon {
        id: String,
        name: String,
        tags: String,
        summary: String,
        /// In reading order.
        members: Vec<ArchiveEntry>,
    },
    /// The item was deleted from the sharer's library.
    Unavailable {
        title: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareManifest {
    pub share_id: String,
    pub title: String,
    pub permissions: Permissions,
    pub items: Vec<ManifestItem>,
}

impl ShareManifest {
    /// Every archive entry, in manifest order, including tankoubon members.
    pub fn archives(&self) -> impl Iterator<Item = &ArchiveEntry> {
        self.items.iter().flat_map(|item| match item {
            ManifestItem::Archive(a) => std::slice::from_ref(a).iter(),
            ManifestItem::Tankoubon { members, .. } => members.iter(),
            ManifestItem::Unavailable { .. } => [].iter(),
        })
    }
}

/// A span of BLAKE3 chunks (1 KiB each), end exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkSpan {
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClaimKind {
    Import,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HelpState {
    Active,
    Paused,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HelpReason {
    Exhausted,
    Revoked,
    Expired,
    HelpingDisabled,
}

/// A helper as the sharer hands it to importers: enough to dial it without any lookup service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperAddr {
    pub endpoint_id: EndpointKey,
    pub relay_urls: Vec<String>,
    pub addrs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperStatus {
    pub state: HelpState,
    pub reason: Option<HelpReason>,
    /// Unix seconds when this state began.
    pub at: u64,
    /// Sharer archive ids no longer in the share.
    pub removed_archives: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum RefusalReason {
    #[error("not found")]
    NotFound,
    #[error("revoked")]
    Revoked,
    #[error("expired")]
    Expired,
    #[error("downloads used up")]
    Exhausted,
    #[error("permission denied")]
    PermissionDenied,
    #[error("address could not be verified")]
    AddressUnverifiable,
    #[error("too many attempts")]
    RateLimited,
    /// Own-share uploads are paused; `until` is unix seconds, absent for a manual pause.
    #[error("sharer paused uploads")]
    Paused { until: Option<u64> },
    #[error("unsupported protocol version")]
    UnsupportedVersion { engine: ShareEngine },
    #[error("internal error")]
    Internal,
}

impl RefusalReason {
    /// The stable code used in HTTP errors and the UI.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Revoked => "revoked",
            Self::Expired => "expired",
            Self::Exhausted => "exhausted",
            Self::PermissionDenied => "permission_denied",
            Self::AddressUnverifiable => "address_unverifiable",
            Self::RateLimited => "rate_limited",
            Self::Paused { .. } => "paused",
            Self::UnsupportedVersion { .. } => "unsupported_version",
            Self::Internal => "internal",
        }
    }
}

/// The first and only message a client writes on a stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    ResolveLocal {
        lookup_hash: [u8; 32],
    },
    Open {
        access_hash: [u8; 32],
    },
    Thumbnail {
        session: String,
        archive_id: String,
    },
    Claim {
        session: String,
        kind: ClaimKind,
    },
    Prepare {
        session: String,
        claim_id: String,
        archive_id: String,
    },
    Renew {
        claim_id: String,
        /// Cumulative bytes this claim has verified against the manifest, so the sharer counts
        /// what actually arrived rather than what it tried to send.
        verified_bytes: u64,
        /// This is the import's closing report: the sharer flushes the ratio now instead of
        /// waiting for its next threshold, so the last few megabytes are never lost.
        finished: bool,
    },
    Range {
        ticket: SignedTicket,
        blake3: Blake3Hash,
        spans: Vec<ChunkSpan>,
    },
    Outboard {
        ticket: SignedTicket,
        blake3: Blake3Hash,
    },
    /// `archives` are the sharer's archive ids the helper holds; `relay_urls` and `addrs` are
    /// where importers can dial it.
    HelperRegister {
        share_id: String,
        archives: Vec<String>,
        relay_urls: Vec<String>,
        addrs: Vec<String>,
    },
    HelperHeartbeat {
        share_id: String,
    },
    /// A helper stops helping: the sharer drops it now instead of waiting 15 minutes for it to
    /// age out, so a switched-off node stops being offered to importers at once.
    HelperLeave {
        share_id: String,
    },
    RendezvousPut {
        signed_packet: Vec<u8>,
    },
    RendezvousGet {
        lookup_pubkey: [u8; 32],
    },
}

/// The response header. `Thumbnail`, `Range` and `Outboard` are followed by `len` raw bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Found {
        share_id: String,
    },
    NotHere,
    Opened {
        session: String,
        manifest: ShareManifest,
        public_url: Option<String>,
        /// Whether this sharer lets other instances help deliver; the import dialog only offers
        /// "help deliver" when it does.
        allow_helpers: bool,
    },
    Bytes {
        content_type: Option<String>,
        len: u64,
    },
    Claimed {
        claim_id: String,
        manifest: ShareManifest,
        ticket: SignedTicket,
        helpers: Vec<HelperAddr>,
    },
    Prepared {
        blake3: Blake3Hash,
        size: u64,
    },
    /// A renewal: the fresh ticket plus the helpers active right now.
    Renewed {
        ticket: SignedTicket,
        helpers: Vec<HelperAddr>,
    },
    HelperStatus(HelperStatus),
    Ok,
    Packet {
        signed_packet: Vec<u8>,
    },
    Refused(RefusalReason),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> ArchiveEntry {
        ArchiveEntry {
            archive_id: id.into(),
            title: id.into(),
            tags: String::new(),
            summary: String::new(),
            pagecount: 1,
            filename: format!("{id}.zip"),
            size: 1,
            blake3: None,
            categories: Vec::new(),
            toc: vec![Chapter {
                page: 1,
                name: "cover".into(),
            }],
        }
    }

    #[test]
    fn manifest_archives_walks_tankoubon_members_in_order() {
        let manifest = ShareManifest {
            share_id: "s".into(),
            title: "t".into(),
            permissions: Permissions::ALL,
            items: vec![
                ManifestItem::Archive(entry("a")),
                ManifestItem::Unavailable { title: None },
                ManifestItem::Tankoubon {
                    id: "TANK_1".into(),
                    name: "n".into(),
                    tags: String::new(),
                    summary: String::new(),
                    members: vec![entry("b"), entry("c")],
                },
            ],
        };
        let ids: Vec<_> = manifest.archives().map(|a| a.archive_id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c"]);
    }

    #[test]
    fn older_and_newer_engines_are_answered_in_their_own_terms() {
        let current = ShareEngine::current();
        assert_eq!(current.protocol, SHARE_ENGINE_VERSION);
        assert_eq!(current.transport, SHARE_TRANSPORT);
        assert!(current.is_compatible());
        let newer = ShareEngine {
            protocol: SHARE_ENGINE_VERSION + 1,
            transport: "iroh 9.9.9".to_string(),
        };
        assert!(newer.is_compatible());
        assert_eq!(ShareEngine::answering(&newer), newer);
        let ancient = ShareEngine {
            protocol: MIN_SHARE_ENGINE_VERSION - 1,
            transport: SHARE_TRANSPORT.to_string(),
        };
        assert!(!ancient.is_compatible());
        assert_eq!(ShareEngine::answering(&ancient), current);
        assert_eq!(
            current.to_string(),
            format!("v{SHARE_ENGINE_VERSION} ({SHARE_TRANSPORT})")
        );
    }

    #[test]
    fn refusal_codes_are_stable() {
        assert_eq!(RefusalReason::Paused { until: None }.code(), "paused");
        assert_eq!(
            RefusalReason::AddressUnverifiable.code(),
            "address_unverifiable"
        );
    }
}

//! Domain types mirroring the legacy LANraragi Redis shape (constitution Principle I).
//!
//! Field names and key formats here were verified against `~/LANraragi`'s
//! `lib/LANraragi/{Utils/Database.pm,Model/{Category,Tankoubon,Stamp,Backup}.pm}`, not assumed
//! from `data-model.md` alone. Two corrections from that document, load-bearing for
//! `lanrurugi-storage`'s repository mappers:
//! - `Grouping` (Tankoubon) is a Redis **ZSET**, not a hash: metadata is packed as members
//!   `name_<v>`/`summary_<v>`/`tags_<v>`/`progress_<v>` at scores 0/-1/-2/-3, and archive IDs are
//!   members at positive scores (1..N) giving volume order.
//! - `ReadingProgress` is not a separate Redis key; it is just the `progress` (last-read page)
//!   and `lastreadtime` fields living directly on the `Archive` hash.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::ids::{ArchiveId, CategoryId, StampId, TankId};

/// A single trackable manga/comic work. Redis hash keyed directly by `id` (40 hex chars).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Archive {
    /// Primary key: either the legacy `SHA-1(first 512000 bytes)` or the new size-aware
    /// `SHA-1(first 512000 bytes ++ u64 BE file size)`. Both forms coexist (Principle I); which
    /// algorithm produced a given ID is not itself stored.
    pub id: ArchiveId,
    /// Original filename (without extension), decoded. Legacy field `name`.
    pub name: String,
    /// User- or plugin-set display title. Falls back to `name` if blank (legacy `build_json`
    /// behavior).
    pub title: String,
    /// Absolute path on disk. Legacy field `file`.
    pub file: String,
    /// `namespace:value` tags, in stored order, each carrying its own origin mark (see [`Tag`]).
    /// Flat rather than normalized, matching legacy storage's own shape; namespace parsing stays a
    /// read-time concern for `lanrurugi-search`.
    pub tags: TagList,
    pub summary: String,
    /// File size in bytes at last scan/update. Legacy field `arcsize`.
    pub arcsize: u64,
    pub pagecount: u32,
    /// "Unread"/new marker. Legacy field `isnew` (stored as the literal strings `"true"`/`"false"`).
    pub isnew: bool,
    /// Last-read page number (0 if never read). Legacy field `progress`.
    pub lastreadpage: u32,
    /// Unix timestamp of last read. Legacy field `lastreadtime`.
    pub lastreadtime: u64,
    /// Hash of the thumbnail image, used for thumbnail cache invalidation.
    pub thumbhash: Option<String>,
    /// Table of contents: page -> chapter name.
    pub toc: Vec<TocEntry>,
    /// IDs of `Stamp`s attached to this archive (legacy `stamps` field, JSON array of stamp keys).
    pub stamp_ids: Vec<StampId>,
    /// Unix timestamp of the last time an automatic `pagecount`/`arcsize` heal attempt
    /// (`lanrurugi_scanner::full_scan::heal_pagecounts`) failed for this archive — `None` means
    /// either never attempted or the most recent attempt succeeded. Prevents the heal scan from
    /// retrying the same permanently-broken archive on every run (a startup-scan-triggered retry
    /// loop) — set once a heal attempt fails, cleared only by a fresh catalogue of this exact
    /// archive ID (e.g. re-downloading and overwriting it), never by another heal attempt itself.
    #[serde(default)]
    pub heal_failed_at: Option<u64>,
    /// Unix seconds of the last time this archive replaced an older revision of itself
    /// (`always_overwrite`), with that revision's bookmarks, stamps and progress carried over.
    /// Read by the `is:updated` search; kept across whole-record rewrites.
    #[serde(default)]
    pub replaced_at: Option<u64>,
    /// Entry names (matching `archive_format::list_pages`'s own output, and `GET .../page`'s own
    /// `path` query param — e.g. `"page03.jpg"`) whose image bytes were found to be undecodable —
    /// the reader serves a placeholder image for these instead of retrying decode on every request
    /// or letting a corrupt byte stream reach the browser raw. Keyed by entry name (not a numeric
    /// page index) since that's exactly what both the detection site
    /// (`archives::generate_page_thumbnails`, which already iterates `list_pages`'s entry names)
    /// and the lookup site (`archives::fetch_page`, which only ever has the entry name from its
    /// own `path` param, never an index) naturally have on hand — avoids a second `list_pages` call
    /// on every page request just to translate an index back to a name. Empty for the overwhelming
    /// majority of archives that have no corrupt pages at all.
    #[serde(default)]
    pub corrupted_pages: Vec<String>,
    /// Whether a sidecar `.patch.zip` (`lanrurugi_scanner::patch`, issue #77's own follow-on
    /// design) currently exists next to this archive's own file — persisted here (rather than a
    /// live `Path::exists` check on every read) so the library grid can show a per-card badge
    /// without paying a filesystem stat for every archive on every page load. Kept in sync by
    /// every code path that writes or removes a patch file (`download_queue.rs`'s
    /// `keep_side_b`/`overwrite_queue_item`), not derived automatically — there is no filesystem
    /// watch on patch files themselves, only on watched archive extensions
    /// (`watcher::is_watched_archive_path` explicitly excludes them).
    #[serde(default)]
    pub has_patch: bool,
    /// Whether a duplicate-page scan found at least one group of duplicate pages for this
    /// archive that has not yet been removed. Written by the duplicate-page inspection and
    /// cleared/updated after a rewrite; searched by `has:duplicate-pages`.
    #[serde(default)]
    pub has_duplicate_pages: bool,
    /// BLAKE3 of the whole file, lowercase hex (027). `None` for archives catalogued before it
    /// existed, until the backfill job fills it in. Saving a record never clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
    /// The one source this archive is known to be downloadable from, in `source:` tag form (no
    /// scheme): the URL it was downloaded from, or the source its metadata plugin declared primary.
    /// Not a tag, so not shown or searched; "download again" prefers it over other `source:` tags,
    /// which a metadata plugin may add for other sites (and which may not work) (#302).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_source: Option<String>,
    /// How many pages the reader's list held when it saved `lastreadpage`; `None` when the writer
    /// did not say (an older client, the library's "mark as read"). When an unreadable patch's pages
    /// drop out, it tells which numbering a saved page is in — before or after (#302).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_pages: Option<u32>,
    /// The furthest page ever reached; it does not drop when a finished work is re-read from the
    /// start, and only "mark as unread" (progress 0) clears it. `lastreadpage` stays where to
    /// resume. Read through [`Archive::furthest`], which also covers a record saved before it.
    #[serde(default)]
    pub furthest_page: u32,
    /// How it came into the library (035); `None` for one catalogued before that was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::origin::ArchiveOrigin>,
    /// Set by the user so automatic sources (metadata plugins, batch scraping, a share's or a
    /// download's metadata) leave the title alone; a manual edit still changes it.
    #[serde(default)]
    pub title_locked: bool,
}

impl Archive {
    /// The furthest page reached — what "read", "finished" and every read percentage are judged by.
    pub fn furthest(&self) -> u32 {
        self.furthest_page.max(self.lastreadpage)
    }

    /// Container format, derived from the file extension (never stored, per legacy `build_json`).
    pub fn extension(&self) -> String {
        self.file
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    }

    /// The `date_added:<unix_seconds>` namespace's value out of `tags` — there's no dedicated
    /// Redis hash field for this (unlike `pagecount`/`lastreadtime`), so it has to be scanned out
    /// of the comma-separated tags string, same logic `lanrurugi_search::engine`'s own
    /// `date_added:YYYY-MM-DD` range-query handling already does inline against a raw `tags`
    /// string read straight from Redis (that call site keeps its own copy rather than adopting
    /// this method — it never has a full `Archive` in hand, just the bare tags string). Tolerates
    /// a malformed/missing value (`None`) rather than erroring.
    pub fn date_added(&self) -> Option<u64> {
        self.tags.iter().find_map(|t| {
            t.tag
                .trim()
                .strip_prefix("date_added:")
                .and_then(|v| v.trim().parse().ok())
        })
    }

    /// Gives the archive the `date_added:` every archive carries, when it has none: the file's
    /// modification time (the closest thing to "when it arrived" a record without one has), else
    /// now. The repository calls this on every write, so no path can store an archive without one.
    pub fn ensure_date_added(&mut self) {
        if self.tags.has_date_added() {
            return;
        }
        let since_epoch = |t: std::time::SystemTime| {
            t.duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .ok()
        };
        let secs = std::fs::metadata(&self.file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(since_epoch)
            .or_else(|| since_epoch(std::time::SystemTime::now()))
            .unwrap_or(0);
        self.tags
            .0
            .insert(0, Tag::automatic(format!("date_added:{secs}")));
    }
}

/// Tag namespaces the scanner itself writes: where the archive came from, when it was imported,
/// and when a plugin last scraped it. They are always automatic and always refused by the
/// eraser's "only" modes, so nothing may mark them manual.
pub const SYSTEM_TAG_NAMESPACES: [&str; 3] = ["date_added", "source", "timestamp"];

/// System namespaces an archive carries at most once: when it was added, and when a plugin last
/// scraped it. [`TagList`] enforces this itself, so no write path can leave two values behind.
pub const SINGLE_VALUED_NAMESPACES: [&str; 2] = ["date_added", "timestamp"];

/// The single-valued namespace `tag` sits in, lower-cased; `None` for any other tag.
fn single_valued_namespace(tag: &str) -> Option<String> {
    let (namespace, _) = tag.split_once(':')?;
    let namespace = namespace.trim().to_ascii_lowercase();
    SINGLE_VALUED_NAMESPACES
        .contains(&namespace.as_str())
        .then_some(namespace)
}

/// Keeps one tag per single-valued namespace, at the first one's position: the newest (largest)
/// number, the same choice the tag clean-up has always made for `date_added`. One with no value
/// (`date_added:`) is no value at all and is dropped.
fn keep_one_per_namespace(tags: Vec<Tag>) -> Vec<Tag> {
    let tags: Vec<Tag> = tags
        .into_iter()
        .filter(|tag| {
            single_valued_namespace(&tag.tag).is_none()
                || tag
                    .tag
                    .split_once(':')
                    .is_some_and(|(_, value)| !value.trim().is_empty())
        })
        .collect();
    let number = |tag: &Tag| {
        tag.tag
            .split_once(':')
            .and_then(|(_, value)| value.trim().parse::<u64>().ok())
    };
    let mut winners: std::collections::HashMap<String, Tag> = std::collections::HashMap::new();
    for tag in &tags {
        let Some(namespace) = single_valued_namespace(&tag.tag) else {
            continue;
        };
        match winners.get(&namespace) {
            Some(kept) if number(kept) >= number(tag) => {}
            _ => {
                winners.insert(namespace, tag.clone());
            }
        }
    }
    if winners.is_empty() {
        return tags;
    }
    tags.into_iter()
        .filter_map(|tag| match single_valued_namespace(&tag.tag) {
            Some(namespace) => winners.remove(&namespace),
            None => Some(tag),
        })
        .collect()
}

impl Grouping {
    /// When the tankoubon arrived: its creation time, else the timestamp its id was made from
    /// (`TANK_<unix seconds>`). What a `date_added` sort orders it by and what it shows as its
    /// `date_added:`.
    pub fn added_at(&self) -> Option<u64> {
        self.created_at.or_else(|| {
            self.tankid
                .as_str()
                .strip_prefix("TANK_")
                .and_then(|rest| rest.parse().ok())
        })
    }
}

/// `tags` (a comma string) without its [`SINGLE_VALUED_NAMESPACES`] tags. A tankoubon's own tags
/// carry neither: when it arrived is its creation time, and a `date_added:` copied in from a member
/// (an archive split into one, a shared one imported) only contradicted it.
pub fn without_single_valued_tags(tags: &str) -> String {
    if !tags
        .split(',')
        .any(|tag| single_valued_namespace(tag.trim()).is_some())
    {
        return tags.to_string();
    }
    tags.split(',')
        .filter(|tag| single_valued_namespace(tag.trim()).is_none())
        .collect::<Vec<_>>()
        .join(",")
}

/// Whether `tag` sits in one of [`SYSTEM_TAG_NAMESPACES`].
pub fn is_system_tag(tag: &str) -> bool {
    tag.split_once(':').is_some_and(|(namespace, _)| {
        SYSTEM_TAG_NAMESPACES.contains(&namespace.trim().to_ascii_lowercase().as_str())
    })
}

/// One tag of an archive, and where it came from.
///
/// `is_manual` is marked, not inferred: a person typing a tag sets it, and nothing else ever
/// does. A tag a metadata plugin contributes is automatic by construction, and so are the
/// scanning facts (`source:`, `date_added:`, `timestamp:`) nobody types. A record written before
/// this bookkeeping existed parses as all-automatic, which is exactly the intended reading of
/// "nobody marked it".
///
/// This is the per-record half of the tag model; the library-wide half (equivalence groups,
/// aliases, favourite marks — issues #356/#361/#405) keys on the `namespace:value` text and lives
/// in its own store, so the two never have to agree on a shape. New per-record facts belong here
/// as `#[serde(default)]` fields: a record written before the field existed still parses, and
/// nothing outside this module may depend on the exact set of fields (the HTTP API deliberately
/// keeps reporting `tags` as a comma string plus `manual_tags`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    /// The whole `namespace:value` string, as stored.
    pub tag: String,
    /// Typed by a person rather than contributed by a plugin or the scanner.
    #[serde(default)]
    pub is_manual: bool,
}

impl Tag {
    pub fn automatic(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            is_manual: false,
        }
    }

    pub fn manual(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            is_manual: true,
        }
    }
}

/// An archive's tags, each carrying its own mark, serialized to Redis as a JSON array.
///
/// Legacy LANraragi stored this field as one comma-separated string; [`TagList::from_stored`]
/// still reads that shape (every tag arriving as automatic), so an archive, sidecar or backup
/// written by an older version — or by the legacy system itself — loads unchanged.
///
/// Every way in keeps [`SINGLE_VALUED_NAMESPACES`] to one value; [`TagList::merge_from`] replaces
/// an existing one rather than adding a second. A `date_added:` is never removed, only replaced:
/// a list rewritten without one (an edit, a plugin's eraser) keeps the one it had, since when an
/// archive arrived is history, not a tag someone chose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct TagList(Vec<Tag>);

impl<'de> Deserialize<'de> for TagList {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<Tag>::deserialize(deserializer).map(Self::new)
    }
}

impl TagList {
    pub fn new(tags: Vec<Tag>) -> Self {
        Self(keep_one_per_namespace(tags))
    }

    /// Parse a comma-separated list (API input, LANraragi's stored shape). Every tag is automatic.
    pub fn parse(tags: &str) -> Self {
        Self::new(
            tags.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(Tag::automatic)
                .collect(),
        )
    }

    /// The tag names exactly as `raw` stores them, before the one-value rule: how the clean-up
    /// tells a stored record that still carries two `date_added:` values. Empty when unreadable.
    pub fn stored_names(raw: &str) -> Vec<String> {
        serde_json::from_str::<Vec<Tag>>(raw)
            .map(|tags| tags.into_iter().map(|t| t.tag).collect())
            .unwrap_or_default()
    }

    /// The stored field, which is the JSON array this version writes; an empty field is an empty
    /// list. The comma string LANraragi stored is converted once at start-up (033) and is an
    /// error here.
    pub fn try_from_stored(raw: &str) -> Result<Self, serde_json::Error> {
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(raw)
    }

    /// [`Self::try_from_stored`], an unreadable value logged and read as no tags.
    pub fn from_stored(raw: &str) -> Self {
        Self::try_from_stored(raw).unwrap_or_else(|e| {
            tracing::error!(error = %e, "unreadable stored tags; read as none");
            Self::default()
        })
    }

    /// The JSON array this version stores.
    pub fn to_stored(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "[]".to_string())
    }

    /// The legacy comma-separated rendering (API responses third-party clients read).
    pub fn as_string(&self) -> String {
        self.iter()
            .map(|t| t.tag.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Tag> {
        self.0.iter()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|t| t.tag.as_str())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, tag: &str) -> bool {
        self.0.iter().any(|t| t.tag == tag)
    }

    pub fn manual_names(&self) -> Vec<&str> {
        self.0
            .iter()
            .filter(|t| t.is_manual)
            .map(|t| t.tag.as_str())
            .collect()
    }

    /// Replace the whole list from the legacy shape, keeping the mark of every tag that survives
    /// — a save that only rewrites the tag string must not silently demote hand-typed tags.
    pub fn set_from(&mut self, tags: &str) {
        self.set_names(Self::parse(tags).0.into_iter().map(|t| t.tag).collect());
    }

    /// [`Self::set_from`] for tags already split, so a tag with a comma in it stays one tag. Blank
    /// entries are dropped and the rest trimmed.
    pub fn set_names(&mut self, names: Vec<String>) {
        let date_added = self.date_added_tag().cloned();
        let marks: std::collections::HashSet<String> = self
            .0
            .iter()
            .filter(|t| t.is_manual)
            .map(|t| t.tag.clone())
            .collect();
        self.0 = keep_one_per_namespace(
            names
                .into_iter()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .map(|name| Tag {
                    is_manual: marks.contains(&name),
                    tag: name,
                })
                .collect(),
        );
        self.restore_date_added(date_added);
    }

    /// Whether the list carries a `date_added:`.
    pub fn has_date_added(&self) -> bool {
        self.date_added_tag().is_some()
    }

    /// The `date_added:` tag, if the list has one.
    fn date_added_tag(&self) -> Option<&Tag> {
        self.0
            .iter()
            .find(|t| single_valued_namespace(&t.tag).as_deref() == Some("date_added"))
    }

    /// Puts back the `date_added:` a rewrite dropped, in front where the scanner writes it.
    fn restore_date_added(&mut self, previous: Option<Tag>) {
        if let Some(previous) = previous
            && self.date_added_tag().is_none()
        {
            self.0.insert(0, previous);
        }
    }

    /// Replace the whole list from the object shape, keeping the caller's marks as given.
    pub fn set_marks(&mut self, tags: Vec<Tag>) {
        let date_added = self.date_added_tag().cloned();
        self.0 = keep_one_per_namespace(tags);
        self.restore_date_added(date_added);
    }

    /// Append tags from the legacy shape as automatic ones, skipping any already present
    /// (legacy `set_tags(..., append=1)` semantics; a tag that is already manual stays manual).
    /// A single-valued tag (`date_added:`, `timestamp:`) replaces the one already there: running
    /// the timestamp plugin means "set the date", not "add another".
    pub fn merge_from(&mut self, tags: &str) {
        self.merge(Self::parse(tags).0);
    }

    /// [`Self::merge_from`] for tags already split, so a tag with a comma in it stays one tag.
    pub fn merge(&mut self, tags: Vec<Tag>) {
        for tag in keep_one_per_namespace(tags) {
            if let Some(namespace) = single_valued_namespace(&tag.tag)
                && let Some(existing) = self.0.iter_mut().find(|t| {
                    single_valued_namespace(&t.tag).as_deref() == Some(namespace.as_str())
                })
            {
                *existing = tag;
                continue;
            }
            if !self.contains(&tag.tag) {
                self.0.push(tag);
            }
        }
    }

    /// Sets the manual mark of every tag from an explicit set of names: a name in `marked` makes
    /// its tag manual, and every other tag — including ones the set does not mention — automatic.
    pub fn set_marks_of(&mut self, marked: &std::collections::HashSet<String>) {
        for tag in &mut self.0 {
            tag.is_manual = marked.contains(&tag.tag);
        }
    }

    /// Keeps only the tags the predicate accepts, marks included.
    pub fn retain<F: FnMut(&Tag) -> bool>(&mut self, mut keep: F) {
        let date_added = self.date_added_tag().cloned();
        self.0.retain(|tag| keep(tag));
        self.restore_date_added(date_added);
    }

    /// Drop every automatic tag, keeping the marked ones.
    pub fn retain_manual(&mut self) {
        self.retain(|t| t.is_manual);
    }

    /// Mark an existing tag as typed by a person (no-op when absent).
    pub fn mark_manual(&mut self, tag: &str) {
        if let Some(t) = self.0.iter_mut().find(|t| t.tag == tag) {
            t.is_manual = true;
        }
    }
}

impl std::fmt::Display for TagList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.as_string())
    }
}

impl From<&str> for TagList {
    fn from(tags: &str) -> Self {
        Self::parse(tags)
    }
}

impl From<String> for TagList {
    fn from(tags: String) -> Self {
        Self::parse(&tags)
    }
}

impl From<Vec<Tag>> for TagList {
    fn from(tags: Vec<Tag>) -> Self {
        Self::new(tags)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TocEntry {
    pub page: u32,
    pub name: String,
    /// Which page this chapter was on when it was added (031's [`PageIdentity`], the same shape
    /// bookmarks and stamps carry). Relocation uses it when a later revision moves the page; a
    /// missing anchor is simply not used, so pre-anchor records keep working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<PageIdentity>,
}

/// A saved grouping of archives. Redis hash keyed by `SET_<10-digit-unix-timestamp>` (14 chars).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub catid: CategoryId,
    pub name: String,
    /// If present, this is a dynamic/saved-search category (`archives` is not authoritative).
    pub search: Option<String>,
    /// Only meaningful for static categories (`search.is_none()`). Despite the field name and
    /// type, members are not restricted to real archive ids — legacy's own `add_to_category`
    /// (`Model::Category`) only checks `$redis->exists($id)`, a generic key-existence test that a
    /// `TANK_`-prefixed Tankoubon id satisfies just as well as an archive id, so legacy genuinely
    /// supports static categories containing Tankoubons. `ArchiveId` stays the field's type rather
    /// than introducing a dedicated archive-or-tank enum: it's a transparent `String` newtype with
    /// no validation of its own (see `ids.rs`'s own docs — the newtype exists to prevent
    /// *cross-signature* mixups, e.g. a `CategoryId` landing where an `ArchiveId` was expected, not
    /// to restrict what a given id conceptually refers to), so a `TankId`-shaped value inside it is
    /// not the type confusion that principle guards against.
    pub archives: Vec<ArchiveId>,
    pub pinned: bool,
    /// Whether an unauthenticated guest visitor (007-guest-restricted-access) can see archives
    /// belonging to this category. Absent on any category record predating that feature —
    /// defaults to `false` (see `CategoryRepository::get`'s own read-side handling).
    pub visible_to_guest: bool,
}

impl Category {
    pub fn is_dynamic(&self) -> bool {
        self.search.is_some()
    }
}

/// One entry in a Tankoubon's ordered chapter-name list. Separated from Grouping
/// so the JSON serialisation is always `[{id, name}]`, never a key-ordered `{id: name}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterNameEntry {
    pub id: String,
    pub name: String,
}

/// A Tankoubon (volume grouping). Redis **ZSET** keyed by `TANK_<10-digit-timestamp>` (15 chars) —
/// see module docs for the packed-metadata layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grouping {
    pub tankid: TankId,
    pub name: String,
    pub summary: String,
    pub tags: String,
    /// The tank's own reading-progress marker (a global page number spanning all archives, per
    /// legacy `translate_global_page`) — distinct from any single archive's `lastreadpage`.
    pub progress: u32,
    /// When this Tankoubon itself was last opened, independent of its members' own `lastreadtime`:
    /// reading a tank says nothing about reading one of its volumes standalone, and the library's
    /// "recently read" order ranks a tank by this value. `None` on records written before the field
    /// existed — the search side then falls back to the MAX `lastreadtime` across members, which is
    /// what it had to impute for every tank before this field existed.
    #[serde(default)]
    pub lastreadtime: Option<i64>,
    /// Ordered archive IDs (order is significant: volume order).
    pub archives: Vec<ArchiveId>,
    /// `true` once someone has explicitly picked a cover via `PUT /tankoubons/{id}/thumbnail`
    /// (the reader overview overlay's "set as cover" action). Additive beyond legacy (which has no
    /// such flag): while `false`, the tank's own cached cover thumbnail is kept in sync with its
    /// first member archive's cover whenever the archive list changes — matches the same "use the
    /// first volume's cover" default a freshly-generated thumbnail already has, just kept live
    /// instead of going stale the moment volume order changes. Once `true`, the cover is sticky
    /// across archive-list edits — *unless* `thumbnail_source_archive` itself stops being a member
    /// (see that field's own docs), which forces a reset back to auto-follow regardless of this
    /// flag; a manually-picked cover whose source page no longer exists in the tank at all isn't
    /// "sticky", it's stale.
    pub thumbnail_manual: bool,
    /// Which member archive `thumbnail_manual`'s cover was extracted from, and which of that
    /// archive's own local pages — both only meaningful while `thumbnail_manual` is `true`
    /// (`None` otherwise). Kept as a full "recipe" (archive *and* page), not just the archive,
    /// even though only the archive half is needed to answer "is the source still valid" — the
    /// page is what would let the exact same cover be regenerated later (cache invalidation, a
    /// thumbnail-format change, ...) without re-asking the user, and storing an incomplete recipe
    /// once it's already this cheap to store the real one isn't a savings worth making.
    ///
    /// Checked (against `archives`, and against the source archive's own *current* `pagecount` —
    /// deliberately not stored redundantly here, since it can change out from under a stale
    /// snapshot on a rescan) whenever the archive list changes: if the source archive is no longer
    /// a member, or its own page count has shrunk past the stored page, the manual cover is no
    /// longer valid for *this* Tankoubon and gets reset — back to auto-following the new first
    /// member's own cover if one remains, or cleared entirely (falling back to the placeholder) if
    /// the tank is now empty.
    pub thumbnail_source_archive: Option<ArchiveId>,
    pub thumbnail_source_page: Option<u32>,
    /// Per-member chapter names in archive order — an ordered list, not a map,
    /// so the JSON serialisation preserves the same order as the archives array.
    #[serde(default)]
    pub chapter_names: Vec<ChapterNameEntry>,
    /// Unix timestamp of creation (from `TANK_` ID prefix or explicit set).
    #[serde(default)]
    pub created_at: Option<u64>,
    /// Unix timestamp of last modification — refreshed on every PUT. Drives
    /// `date_added`/`timestamp` sort for Tankoubons so a recently-edited one
    /// surfaces to the top.
    #[serde(default)]
    pub updated_at: Option<u64>,
}

/// A user-placed annotation ("stamp") on a specific page of an archive. Redis hash keyed by
/// `STAMPS_<page>_<millisecond-timestamp>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stamp {
    pub stamp_id: StampId,
    pub content: String,
    pub position: String,
    pub archive_id: ArchiveId,
    /// User-picked icon shown in place of the default marker pin — either a literal emoji
    /// character, or a Font Awesome class name prefixed `fa:` (e.g. `fa:fa-heart`, disambiguating
    /// it from a literal emoji string at render time). Empty string (the zero value, so every
    /// pre-existing stamp created before this field existed round-trips as "no custom icon" without
    /// a migration) falls back to the default marker.
    #[serde(default)]
    pub icon: String,
    /// Optional selection rectangle a stamp can carry in addition to its plain `position` point —
    /// `"x,y,width,height,anchor,color"` (`x`/`y`/`width`/`height` percent of the page image,
    /// `anchor` one of 8 short codes for where the icon sits on the rect's own border — `tl`/`t`/
    /// `tr`/`r`/`br`/`b`/`bl`/`l` — and `color` a `#rrggbb` hex string for the rect's own outline).
    /// Empty string (same zero-value convention as `icon`) means this stamp is a plain point with
    /// no rectangle, which is how every stamp existed before this field was added.
    #[serde(default)]
    pub rect: String,
    /// Which page this stamp sits on, for following it to a later revision of the archive (031).
    /// `None` until recorded; relocation then reads the page from the old file instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<PageIdentity>,
}

/// What a bookmark or stamp records about the page it is on, so a later revision of the archive
/// can find that page again (031 / #435): the entry name, and for a page stored in the archive
/// itself its uncompressed size, SHA-1 and perceptual hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageIdentity {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Lower-case hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    /// Lower-case hex of the page's 64-bit perceptual hash, for finding it again after a re-encode
    /// at another resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phash: Option<String>,
}

impl Stamp {
    /// The page number a stamp belongs to is encoded in its own key (`STAMPS_<page>_<ts>`), not
    /// stored as a separate field, matching legacy `filter_stamps_by_page`.
    pub fn page(&self) -> Option<u32> {
        self.stamp_id
            .strip_prefix("STAMPS_")
            .and_then(|rest| rest.split('_').next())
            .and_then(|page| page.parse().ok())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionType {
    Metadata,
    Login,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionState {
    Disabled,
    Enabled,
    Running,
    Succeeded,
    Failed,
    TimedOut,
}

/// A metadata/login/download plugin, executed as a sandboxed Deno subprocess (Principle IV).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Extension {
    pub namespace: String,
    #[serde(rename = "type")]
    pub kind: ExtensionType,
    pub parameters: HashMap<String, String>,
    pub enabled: bool,
    /// Capability grants declared up front (e.g. allowed network hosts), passed to Deno as
    /// `--allow-net=<hosts>` etc. New in LANrurugi — legacy Perl plugins had no permission model.
    pub declared_permissions: Vec<String>,
}

#[cfg(test)]
mod tag_list_tests {
    use super::*;

    #[test]
    fn a_stored_list_keeps_the_newest_date_added_where_the_first_was() {
        let tags = TagList::parse("artist:a,date_added:100,female:b,date_added:300,Date_Added:200");
        assert_eq!(tags.as_string(), "artist:a,date_added:300,female:b");
    }

    #[test]
    fn the_json_shape_is_held_to_one_value_too() {
        let raw = r#"[{"tag":"timestamp:5","is_manual":false},{"tag":"timestamp:9"},{"tag":"x"}]"#;
        assert_eq!(TagList::from_stored(raw).as_string(), "timestamp:9,x");
        assert_eq!(
            TagList::stored_names(raw),
            vec!["timestamp:5", "timestamp:9", "x"]
        );
    }

    #[test]
    fn merging_a_date_replaces_the_one_already_there() {
        let mut tags = TagList::parse("date_added:300,artist:a");
        tags.merge_from("date_added:100,female:b");
        assert_eq!(tags.as_string(), "date_added:100,artist:a,female:b");
    }

    #[test]
    fn a_merged_list_keeps_a_comma_inside_one_tag() {
        let mut tags = TagList::parse("date_added:5");
        tags.merge(vec![
            Tag::automatic("parody:a, b"),
            Tag::automatic("date_added:9"),
        ]);
        assert_eq!(
            tags.names().collect::<Vec<_>>(),
            vec!["date_added:9", "parody:a, b"]
        );
    }

    #[test]
    fn date_added_is_replaced_but_never_removed() {
        let mut tags = TagList::parse("date_added:5,artist:a");
        tags.set_from("artist:b");
        assert_eq!(tags.as_string(), "date_added:5,artist:b");
        tags.set_from("artist:b,date_added:9");
        assert_eq!(tags.as_string(), "artist:b,date_added:9");
        tags.retain_manual();
        assert_eq!(tags.as_string(), "date_added:9");
        // An empty value is no date: dropped, and the stored one stays.
        tags.set_from("date_added:,artist:c");
        assert_eq!(tags.as_string(), "date_added:9,artist:c");
        assert_eq!(TagList::parse("date_added: ,x").as_string(), "x");
    }

    #[test]
    fn an_archive_without_a_date_gets_one() {
        let mut archive = Archive {
            id: ArchiveId("a".repeat(40)),
            name: "x".into(),
            title: "x".into(),
            file: "/nonexistent/x.zip".into(),
            tags: TagList::parse("artist:a"),
            summary: String::new(),
            arcsize: 1,
            pagecount: 1,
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
        };
        archive.ensure_date_added();
        assert!(archive.date_added().is_some_and(|secs| secs > 0));
        assert_eq!(
            archive
                .tags
                .names()
                .next()
                .map(|t| t.starts_with("date_added:")),
            Some(true)
        );
        let before = archive.tags.clone();
        archive.ensure_date_added();
        assert_eq!(archive.tags, before, "an existing date is never touched");
    }

    #[test]
    fn a_tankoubon_arrived_when_it_was_made() {
        let grouping = Grouping {
            tankid: TankId("TANK_1786092638".into()),
            name: "x".into(),
            summary: String::new(),
            tags: String::new(),
            progress: 0,
            lastreadtime: None,
            archives: vec![],
            thumbnail_manual: false,
            thumbnail_source_archive: None,
            thumbnail_source_page: None,
            chapter_names: vec![],
            created_at: None,
            updated_at: None,
        };
        assert_eq!(grouping.added_at(), Some(1786092638));
        let made = Grouping {
            created_at: Some(5),
            ..grouping
        };
        assert_eq!(made.added_at(), Some(5));
    }

    #[test]
    fn a_tankoubon_keeps_no_date_tags() {
        assert_eq!(
            without_single_valued_tags("artist:a,date_added:5,Timestamp:9,female:b"),
            "artist:a,female:b"
        );
        assert_eq!(without_single_valued_tags("artist:a"), "artist:a");
    }

    #[test]
    fn other_namespaces_still_hold_many_values() {
        let mut tags = TagList::parse("artist:a");
        tags.merge_from("artist:b,artist:a");
        assert_eq!(tags.as_string(), "artist:a,artist:b");
    }
}

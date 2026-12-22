//! Redis key names for the search index (logical DB `DB_SEARCH`), shared between `indexer`
//! (which writes them) and `engine` (which reads them) so the two can't drift apart on a key name.

/// Sorted set of `"<lowercased title>\x00<archive id>"` members, score 0 — legacy's own
/// alphabetical title index (`Utils/Database.pm::add_to_indexes`'s `LRR_TITLES` zset).
pub const TITLES_KEY: &str = "LRR_TITLES";

/// Sorted set of `"<natural sort key>\x00<id>"` members, score 0 — the order "sort by title"
/// walks: numbers by value, kana by gojūon ([`crate::sort_key`]).
pub const TITLES_SORT_KEY: &str = "LRR_TITLES_SORT";

/// Set of archive IDs with no tags at all.
pub const UNTAGGED_KEY: &str = "LRR_UNTAGGED";
/// Archives carrying at least one `source:` tag — `has:source`. Maintained next to
/// [`UNTAGGED_KEY`] for the same reason: `source:` is one of the *basic* namespaces, so it never
/// keeps an archive out of the untagged set, and asking "which archives do have a source" by
/// scanning every archive's `tags` field would be one round trip per archive on every search.
pub const SOURCE_TAGGED_KEY: &str = "LRR_SOURCE_TAGGED";
/// Set once [`SOURCE_TAGGED_KEY`] has been computed for this library (it may legitimately be
/// empty). Without it, "the set is empty" and "the set was never built" are indistinguishable, and
/// `backfill_source_tagged` would re-walk the whole library on every boot.
pub const SOURCE_TAGGED_READY_KEY: &str = "LRR_SOURCE_TAGGED_READY";

/// Sorted set of `"<folded lowercased title>\x00<archive id>"` members, score 0 — the canonical
/// title index used for matching. `TITLES_KEY` stays the original (display/sort) index; this one
/// is what `token_matches` scans so 简繁/新旧字体/kana folding is symmetric on index and query.
pub const TITLES_FOLDED_KEY: &str = "LRR_TITLES_FOLDED";

/// Sorted set of `"<folded lowercased summary>\x00<archive id>"` members, score 0 — the summary
/// index, scanned by `token_matches` exactly like `TITLES_FOLDED_KEY` so a bare term finds an
/// archive whose summary mentions it. Archives and Tankoubons with no summary have no member at
/// all (an empty one would only widen every scan without ever matching).
pub const SUMMARIES_FOLDED_KEY: &str = "LRR_SUMMARIES_FOLDED";

/// Fingerprint of the `FoldConfig`/rules used to build the folded indexes. If it doesn't match
/// the running config, the index is stale and must be rebuilt before searching.
pub const FOLD_FINGERPRINT_KEY: &str = "LRR_FOLD_FINGERPRINT";

/// Set of archive IDs still marked "new" (unread since being added).
pub const NEW_KEY: &str = "LRR_NEW";

/// Retired by spec 036: grouped searches work out their rows from the Tankoubons
/// (`crate::grouping`). Kept only so the 036 start-up upgrade can back it up and delete it.
pub const LEGACY_TANKGROUPED_KEY: &str = "LRR_TANKGROUPED";

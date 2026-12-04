# Data model: 不再兼容 LANraragi

## Keys removed by the upgrade

| Key (DB) | Type | Why it existed | NAS 2026-12-04 |
|---|---|---|---|
| `LRR_DUPLICATE_GROUPS` (config, db2) | hash `dupgp_<composite>` → JSON id list | LANraragi-shaped copy of the duplicate groups | 596 fields, ~109 KB |
| `LANRURUGI_BOOKMARKS_BACKUP_031` (db2) | hash | verbatim pre-031 bookmarks, for rolling back | absent |
| `LANRURUGI_BOOKMARK_NAMES_BACKUP_031` (db2) | hash | same, names | absent |
| `LANRURUGI_BOOKMARK_NAMES` (db2) | hash `"{id}:{page}"` → name | pre-031 bookmark names, folded into the records | 2 fields |
| `LANRURUGI_AUTO_TAGS` (db0) | hash id → auto tag string | pre-object-tags source of manual marks | absent |

## Record fields converted by the upgrade

**Archive `tags`** (db0, archive hash): comma string → JSON array of tag objects
(`TagList::to_stored`). Converted with `TagList::parse` plus the current rules
(`keep_one_per_namespace`, empty values dropped, `date_added` present). NAS: 11,020 of 11,020.

**Bookmark value** (`LANRURUGI_BOOKMARKS`, db2, field `"{archive_id}:{page}"`): bare timestamp →
`{"at", "name"?, "anchor"?}` with the name from `LANRURUGI_BOOKMARK_NAMES`. NAS: 17.

**Archive ID** (db0 key): `SHA-1(first 512000 bytes)` → `SHA-1(first 512000 bytes ++ u64 BE size)`.
Every reference moves with it: the archive hash key, category `archives` lists, tankoubon
`archives` lists and membership reverse indexes, stamps' `archive_id`, bookmark fields, the
thumbnail and page-fingerprint files, search indexes (rebuilt). NAS: 0.

## New key

| Key (DB) | Type | Meaning |
|---|---|---|
| `LANRURUGI_UPGRADE_033` (config, db2) | string, RFC 3339 time | The 033 upgrade (including the one-time legacy-ID check) completed; later starts skip it. |

## Upgrade report (log + activity record)

```text
snapshot: <file name>            # absent when nothing needed converting
tags_converted, tags_rules_applied (values merged or dropped by the rules)
bookmarks_converted, bookmark_names_folded
ids_checked, ids_rekeyed[(old,new)], ids_merged[(old,into)], files_unreadable[id]
keys_deleted[name]
elapsed_ms
```

## Runtime read rules after 033

- `TagList::from_stored`: JSON only. Anything else → error logged + diagnostics event, empty list,
  `Archive.tags_unreadable = true`; a repository write that would replace the `tags` field of such
  a record is refused.
- Bookmarks: record shape only.
- Archive IDs: opaque keys; the scanner computes `size_aware_id` only.

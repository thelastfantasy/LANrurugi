# Quickstart: validating 033

## 1. Upgrade on a copy of the NAS data (before release)

1. Take a full backup on the NAS (Settings → Backup, or the newest `snapshot-*.rdb` under
   `/mnt/apps/lanrurugi-beta/data/backups/`) and copy it to the development machine.
2. Start a throwaway Redis on a spare port with that RDB as its dump file; point a release build of
   the 033 branch at it with an empty test library directory (`serve --redis-url … --archive-dir
   <empty dir>`).
3. Expect, before the HTTP listener comes up:
   - a `pre-upgrade` snapshot written;
   - `tags_converted=11020`, `bookmarks_converted=17`, `bookmark_names_folded=2`;
   - `ids_checked=11020`, `files_unreadable=11020` (the files are not on this machine), `ids_rekeyed=0`;
   - `keys_deleted` lists `LRR_DUPLICATE_GROUPS` and `LANRURUGI_BOOKMARK_NAMES`;
   - `LANRURUGI_UPGRADE_033` set.
4. Compare with the source RDB (script `scripts/compare-upgrade-033.py`, written with the feature):
   for every archive, the parsed tag set (names + manual marks) of the old comma string under the
   current rules equals the new JSON; `progress`, `lastreadtime`, `isnew`, categories, tankoubons,
   stamps unchanged; every pre-031 bookmark has a record with the same page, time and name.
5. Restart: no snapshot, no writes (Redis `INFO commandstats` write counters unchanged across the
   upgrade step), start-up time back to normal.

## 2. Interrupted upgrade

Kill the server during step 3 (after the snapshot, mid-conversion), start again: the second run
converts only what is left and the comparison in step 4 still passes.

## 3. Legacy-ID rekey

`cargo test -p lanrurugi-server upgrade_033` covers it with a fixture library: two files, one record
keyed by its legacy ID with tags, progress, a category, a tankoubon membership, a stamp and a
bookmark; after the upgrade every reference points at the size-aware ID and the legacy key is gone.
A second fixture has the size-aware ID already taken by another record: the legacy record's manual
tags, progress and bookmarks end up on the surviving record.

## 4. Runtime

- Write `tags` = `"a,b"` into a test record directly: reading it logs an unreadable-tags error and a
  diagnostics event; editing the record's tags through the API is refused with an error; the raw
  value is still there.
- Run a duplicate scan: `LRR_DUPLICATE_GROUPS` does not reappear; the duplicates page lists groups.
- Upload a file and wait for processing in the UI: the frontend polls `/api/jobs/{id}`;
  `curl /api/minion/x` → 404.
- `lanrurugi-server --help`: no `migrate-tags`, no `rebuild-index`.

## 5. API documentation

`mise run docs-api` (or the generator's own task) succeeds with `docs/api/legacy-openapi.yaml`
deleted; the generated document has the same set of paths, and each formerly LANraragi-sourced
operation still has its summary, parameters and response schema.

## 6. On the NAS after beta.15

Same expectations as section 1 except `files_unreadable=0`, `ids_checked=11020`, `ids_rekeyed=0`;
record the upgrade duration against SC-002 (≤ 15 min) and the start-up time of the next restart.

# Tasks: 不再兼容 LANraragi

**Input**: Design documents from `/specs/033-drop-lanraragi-compat/`
**Prerequisites**: plan.md, spec.md, research.md, data-model.md, contracts/api-changes.md, quickstart.md

**Tests**: included — the spec's acceptance scenarios and quickstart §3–§4 name them, and the
upgrade's "no data loss" requirement is only credible with fixture tests.

## Format: `[ID] [P?] [Story] Description`

## Phase 1: Setup

- [x] T001 Commit the constitution 2.0.0 amendment already in the worktree (`.specify/memory/constitution.md`) together with this spec directory

## Phase 2: Foundational (blocks the user stories)

- [x] T002 Make `take_full_backup_in` public and accept the `pre-upgrade` reason in `crates/lanrurugi-api/src/snapshots.rs` (`is_known_backup_reason`), so the upgrade can snapshot before `AppState` exists
- [x] T003 Add `Archive.tags_unreadable: bool` and make `TagList::from_stored` JSON-only in `crates/lanrurugi-core/src/entities.rs`: a non-JSON value logs an error, returns an empty list, and the loader (`archive_from_fields` in `crates/lanrurugi-storage/src/repository.rs`) sets the flag; keep `TagList::parse` as the comma parser for API input and the upgrade
- [x] T004 Refuse, in `ArchiveRepository::update`/`update_then` (`crates/lanrurugi-storage/src/repository.rs`), a write that would replace the `tags` field of a record loaded with `tags_unreadable`; return a typed error the API maps to a 409-style message
- [x] T005 Report unreadable stored tags as a diagnostics event once per record (`crates/lanrurugi-core/src/entities.rs` tracing error carries the archive id so the existing tracing bridge records it)

**Checkpoint**: the runtime no longer parses comma tags; nothing converts them yet (do not ship between T003 and US1).

## Phase 3: User Story 1 — 升级到 beta.15 后库完好、旧格式一次转完 (P1) 🎯 MVP

**Goal**: start-up converts every old shape after a snapshot and before requests; idempotent.

**Independent Test**: quickstart §1–§3.

- [x] T006 [US1] Create `crates/lanrurugi-server/src/upgrade_033.rs`: `run(redis, archive_dir, thumb_dir, equivalence) -> Result<UpgradeReport>` — marker check (`LANRURUGI_UPGRADE_033`), read-only detection, snapshot via T002 when anything needs changing, conversions in order (keys → bookmarks → tags → ids → indexes), marker last; report logged and returned
- [x] T007 [US1] Tag conversion in `upgrade_033.rs`: for each non-JSON `tags` value from `ArchiveRepository::stored_tags`, under the record lock re-read, `TagList::parse` (+ `LANRURUGI_AUTO_TAGS` manual-mark rule when that hash exists, as in `tag_migration.rs`), write `to_stored()`; count values the rules merged or dropped
- [x] T008 [US1] Bookmark conversion: move the pre-031 shape handling from `BookmarksRepository::migrate_legacy` (`crates/lanrurugi-storage/src/bookmarks.rs`) into a storage-level `convert_pre031()` called by `upgrade_033.rs`, without writing `*_BACKUP_031`; fold names, then delete `LANRURUGI_BOOKMARK_NAMES`
- [x] T009 [US1] Compatibility keys: in `upgrade_033.rs`, when `LANRURUGI_DUP_GROUPS` is absent but `LRR_DUPLICATE_GROUPS` exists, rebuild group records from it first; then `DEL` `LRR_DUPLICATE_GROUPS`, `LANRURUGI_BOOKMARKS_BACKUP_031`, `LANRURUGI_BOOKMARK_NAMES_BACKUP_031`, `LANRURUGI_AUTO_TAGS`
- [x] T010 [US1] Legacy-ID check in `upgrade_033.rs`: `parallel_map` over every archive computing `size_aware_id`; unreadable files reported and left alone; differing IDs go to T011
- [x] T011 [US1] Extend `crates/lanrurugi-storage/src/rebuild.rs` reference updates with bookmarks (`LANRURUGI_BOOKMARKS` fields `"{old}:{page}"` → `"{new}:{page}"`) and best-effort renames of the thumbnail and page-fingerprint files; add the "new ID already taken" merge (manual tags, progress, bookmarks onto the survivor, delete the legacy record); call `rebuild_folded_indexes` after any rekey
- [x] T012 [US1] Wire `upgrade_033::run` into `serve` in `crates/lanrurugi-server/src/main.rs` in place of `bookmarks.migrate_legacy()`; failure aborts start-up; record the report as an activity entry once `AppState` exists
- [x] T013 [P] [US1] Tests in `crates/lanrurugi-server/src/upgrade_033.rs` (test Redis): comma tags (incl. duplicate `date_added`, empty values, manual marks via `LANRURUGI_AUTO_TAGS`) convert to the same parsed set; pre-031 bookmarks + names convert; keys deleted; marker set; second run writes nothing; interrupted run (partial conversion) completes
- [x] T014 [P] [US1] Tests in `crates/lanrurugi-storage/src/rebuild.rs`: legacy-keyed record with category, tankoubon, stamp and bookmark → all references moved; taken-ID merge keeps manual tags, progress and bookmarks
- [x] T015 [US1] `scripts/compare-upgrade-033.py`: compare an RDB-restored source Redis with the upgraded one (tag sets under current rules, progress, isnew, categories, tankoubons, stamps, bookmarks) and print mismatches
- [x] T016 [US1] Run quickstart §1–§2 against a copy of the NAS backup; record numbers and timings in this file's Implementation Record

## Phase 4: User Story 2 — 兼容专属的数据和代码消失 (P1)

**Goal**: no compatibility-only writes, read paths or tools remain.

**Independent Test**: quickstart §4 (first three bullets) and a grep for the removed names.

- [x] T017 [P] [US2] `crates/lanrurugi-api/src/duplicates/mod.rs`: stop writing `LRR_DUPLICATE_GROUPS` (remove `LEGACY_GROUPS_KEY`, `legacy_composite`), remove `GET /database/duplicates` (`get_duplicates`) and its route policy rows
- [x] T018 [P] [US2] Remove `BookmarksRepository::migrate_legacy`, the pre-031 value parsing in reads, and `BACKUP_HASH_KEY`/`NAMES_BACKUP_HASH_KEY` from `crates/lanrurugi-storage/src/bookmarks.rs` (conversion now lives in `convert_pre031`, T008); update its tests
- [x] T019 [P] [US2] Delete `crates/lanrurugi-storage/src/tag_migration.rs` and the `MigrateTags` subcommand (`migrate_tags`, `MigrateTagsArgs`) in `crates/lanrurugi-server/src/main.rs`
- [x] T020 [P] [US2] Delete `crates/lanrurugi-scanner/src/verify.rs` (no callers) and remove the `RebuildIndex` subcommand (`rebuild_index`, `RebuildIndexArgs`) from `crates/lanrurugi-server/src/main.rs` and `POST /database/rebuild-index` (`rebuild_index` handler, route, policy rows) from `crates/lanrurugi-api/src/database.rs`; keep `run_rebuild_sequence` for the LANraragi import
- [x] T021 [US2] Drop `legacy_id` from `crates/lanrurugi-storage/src/id.rs` if nothing but its own tests remains after T020; otherwise document its single remaining use
- [x] T022 [US2] Test: a record with comma `tags` written directly is read as empty + `tags_unreadable`, an API tag edit on it is refused, the raw value survives (`crates/lanrurugi-storage/src/repository.rs` tests)
- [x] T023 [US2] Grep gate: no `LRR_DUPLICATE_GROUPS`, `BACKUP_031`, `migrate_legacy_tags`, `legacy_id(` outside tests, `MigrateTags`, `RebuildIndex` left in `crates/` (except `upgrade_033.rs` key names)

## Phase 5: User Story 3 — 只从导出文件接手 LANraragi (P2)

**Goal**: import yields new shapes; docs describe only the import.

**Independent Test**: import the LANraragi fixture used by `crates/lanrurugi-backup` tests into an empty Redis; every record's `tags` starts with `[` and IDs are size-aware after the rebuild sequence.

- [x] T024 [US3] Verify (test in `crates/lanrurugi-backup/src/import_legacy.rs` or `crates/lanrurugi-api/src/database.rs`) that an import writes JSON tags; fix the writer if it stores the comma string
- [x] T025 [P] [US3] Rewrite the module docs of `crates/lanrurugi-storage/src/keys.rs` and `crates/lanrurugi-storage/src/bootstrap.rs` (no "Redis reused as-is from the legacy deployment")
- [x] T026 [P] [US3] `README.md` (能做什么 / 快速开始) and `docs/comparison-with-lanraragi.md`: only the export-file import; third-party client compatibility "not guaranteed"; no rollback to LANraragi
- [x] T027 [P] [US3] `docs/architecture.md`: start-up order gains the 033 upgrade; Redis section no longer "reused from LANraragi"; §5.11 storage-format rule points at constitution 2.0.0 (convert once at start-up, no compatibility read path)
- [x] T028 [P] [US3] `CLAUDE.md`: Stack paragraph ("Redis reused as-is"), 033 status entry, Phase 1 description wording

## Phase 6: User Story 4 — 接口由本项目自己定义 (P2)

**Goal**: own job-status endpoint; docs without the LANraragi layer.

**Independent Test**: quickstart §4 (upload + 404) and §5.

- [x] T029 [US4] Add `GET /jobs/{id}` (body per contracts/api-changes.md) and remove the three `/minion/*` routes in `crates/lanrurugi-api/src/jobs.rs`; update `crates/lanrurugi-api/policy/route_policy.csv`
- [x] T030 [US4] Frontend: `pollJob` → `/jobs/${jobId}` in `apps/frontend/src/api/client.ts`; delete unused `useDuplicates` in `apps/frontend/src/api/hooks.ts`; check unit tests mocking `/minion/`
- [x] T031 [US4] `scripts/legacy-openapi-to-sidecar.py`: move still-served, not-yet-overridden operations (+ referenced schemas) from `docs/api/legacy-openapi.yaml` into `docs/api/sidecar/core.yaml` with the prefix and security rewrites of `legacy.rs`; add `GET /api/jobs/{id}` to `docs/api/sidecar/jobs.yaml` and drop its `/minion` note
- [x] T032 [US4] Remove the legacy layer from `crates/lanrurugi-api-docgen` (`legacy.rs`, `--legacy`, legacy source in `merge.rs`, upstream-only reports) and delete `docs/api/legacy-openapi.yaml`; regenerate and diff the path set and per-operation summaries against the previous output

## Phase 7: Polish

- [x] T033 `mise run check-crate` for every touched crate, then the touched crates' tests (`test-crate`), `npx eslint` on touched frontend files, docs generation
- [x] T034 Commit message with `Changelog:` lines for the removed endpoints, "no direct LANraragi Redis takeover", and "cannot roll back to a pre-beta.15 build except from the pre-upgrade snapshot"
- [x] T035 Implementation Record in this file: what was verified (quickstart sections run, numbers), what was not, departures from plan.md

## Dependencies

- T002–T005 before US1 (T003 must never ship without T006–T012).
- US1 before US2's deletions T018/T019 (their logic moves into the upgrade first).
- US3 and US4 are independent of each other and of US2; T031 before T032.

## Parallel examples

- After T012: T017, T018, T019, T020 touch different files.
- T025–T028 (docs) in parallel with T029–T030.

## Implementation strategy

US1 is the MVP and the risk: build T006–T016 and validate on the NAS copy before deleting anything
in US2. Everything ships in one release (beta.15); there is no intermediate release.

## Implementation Record (2026-12-04)

**Verified**

- NAS data copy (quickstart §1): the NAS `database.rdb` of 2026-12-04 23:26 (read-only copy) loaded
  into a throwaway Redis; a dev build of this branch ran `serve` against it with an empty library.
  The upgrade wrote `snapshot-20261204T144441Z-pre-upgrade.rdb`, converted 11,030 tag fields
  (1,365 values merged or dropped by the current rules), 19 recycle-bin entries, 17 bookmarks and 2
  names, deleted the compatibility keys and set `LANRURUGI_UPGRADE_033`, in about 3.5 s.
  `scripts/compare-upgrade-033.py` against an untouched copy: 11,030 archives, 17 bookmarks, 0
  problems (tag sets equal to what the runtime showed for the comma strings; every other field,
  category and tankoubon unchanged). A second start logged nothing from the upgrade and wrote no
  second snapshot.
- Tests: `upgrade_033` (2: convert once and keep every value incl. manual marks, a LANraragi-ID
  record re-keyed with its bookmark, an interrupted run finishing the rest; a failed snapshot
  changes nothing), `lanrurugi-storage` (166, incl. `convert_pre031`, the re-key test with a
  bookmark, the unreadable-tags refusal), `lanrurugi-api-docgen` (49), `check-crate` on every
  touched crate; ESLint on the touched frontend files.
- API docs: regenerated without the LANraragi file; same 269 paths / 345 operations, every formerly
  LANraragi-sourced operation's summary, description, parameters, request body, responses, tags and
  operationId identical except the three `/api/minion/:jobid` mentions; all 48 tag descriptions
  kept; one schema (`RegistryMetadata`) dropped, which nothing referenced.

**Not verified**

- The legacy-ID check on real files: the NAS copy ran without the library (all 11,030 files
  unreadable, left untouched as designed); the NAS itself was checked read-only earlier (0 legacy
  IDs). The time to read 11,030 × 512 KB on the NAS (SC-002) is measured on the beta.15 upgrade.
- `lanrurugi-api` / `lanrurugi-server` full test suites (left to CI, per the project's rule on heavy
  local runs); the frontend Playwright smoke.

**Departures from plan.md / research.md**

- T009: when `LANRURUGI_DUP_GROUPS` is absent, `LRR_DUPLICATE_GROUPS` is deleted rather than turned
  into group records first; it carries member lists only (no decisions), and the next duplicate scan
  rebuilds the groups. The NAS has both keys with the same 596 groups.
- T011: a LANraragi-ID record whose new ID another record already has is left as it is and reported
  (`ids_taken`), as `rekey_all` already did, instead of merging the two; thumbnails and page
  fingerprints are not renamed on re-key (both are regenerated on demand).
- T005 is folded into T003: the error-level log carrying the archive id is what reaches the
  diagnostics capture.
- Any edit of a record whose stored `tags` is unreadable is refused, not only a tags edit: every
  write also fills a missing `date_added`, which writes `tags`.
- `lanrurugi-bench` measured `rebuild-index`; both sides now time `POST /api/shinobu/rescan`.

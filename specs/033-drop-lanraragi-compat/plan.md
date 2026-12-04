# Implementation Plan: 不再兼容 LANraragi

**Branch**: `feat/033-drop-lanraragi-compat` | **Date**: 2026-12-04 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `/specs/033-drop-lanraragi-compat/spec.md`

## Summary

One release (beta.15) removes everything that existed only for LANraragi compatibility. A new
start-up step converts what an existing library still holds in old shapes — comma-string tags
(all 11,020 records on the NAS), pre-031 bookmarks, compatibility-only keys, and any archive still
keyed by LANraragi's ID algorithm — after writing a full snapshot, before the server takes
requests; afterwards the runtime reads only the new shapes. The `/minion/*` job endpoints move to
`/api/jobs/{id}`, the LANraragi-shaped duplicates endpoint and the `rebuild-index` /
`migrate-tags` tools go, and the API docs stop reading LANraragi's OpenAPI file. Decisions are in
[research.md](research.md).

## Technical Context

**Language/Version**: Rust (workspace edition as in `Cargo.toml`), TypeScript (React 19 frontend)

**Primary Dependencies**: existing only — deadpool-redis, tokio, rayon via `lanrurugi_core::concurrency`, `lanrurugi-api-docgen`

**Storage**: Redis db0 (archives), db2 (config: bookmarks, duplicate groups, upgrade marker), db3 (search); snapshot files under `<data>/backups/`

**Testing**: `mise run test-one` / `test-crate` for the touched crates (Redis-backed tests use the test Redis on 16380); vitest for the frontend job polling; the quickstart's NAS-copy run

**Target Platform**: Linux container (NAS), native packages

**Project Type**: web service + SPA (one Cargo workspace, `apps/frontend`)

**Performance Goals**: first upgrade on the NAS ≤ 15 min (snapshot + 11,020 tag rewrites + one read of 11,020 × 512 KB); later starts: one `EXISTS`

**Constraints**: no data loss (snapshot before any write; idempotent; per-record locks); file hashing on the capped shared pool; finish before the scanner starts

**Scale/Scope**: 11,020 archives, 17 bookmarks, 596 duplicate groups on the NAS

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| Principle (2.0.0) | Check | Result |
|---|---|---|
| I. User Data Continuity | Conversion at start-up before requests, after a full snapshot; idempotent; runtime reads only new shapes; compatibility-only keys and read paths removed; LANraragi import kept as the only way in | Pass |
| II. API Contract Ownership | Removed endpoints listed in [contracts/api-changes.md](contracts/api-changes.md) and the release notes; OpenAPI sidecar updated with `GET /api/jobs/{id}`; LANraragi OpenAPI file dropped | Pass |
| III. Resource-conscious | Legacy-ID hashing through `parallel_map` (capped shared pool, off the reactor); record writes through the per-record lock (`rewrite_stored_tags` pattern), no whole-record replace | Pass |
| IV. Plugins | Untouched | n/a |
| V. Secrets | Snapshot files stay in the existing backup directory | Pass |
| VI. Phased scope | `LRR_TITLES`, `toc`, response field shapes explicitly left out (#444, spec) | Pass |
| VII. Frontend | One URL change in `pollJob`, removal of an unused hook; no UI change | Pass |
| Workflow: migration ships with the feature | The conversion is part of this feature, not a manual step | Pass |
| Workflow: breaking changes signed off | Spec "背景"/Assumptions and FR-016 | Pass |

Post-design re-check: unchanged — no new store, no new dependency, no new public behaviour beyond
the API changes listed.

## Project Structure

### Documentation (this feature)

```text
specs/033-drop-lanraragi-compat/
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/api-changes.md
├── checklists/requirements.md
└── tasks.md            # /speckit-tasks
```

### Source Code (repository root)

```text
crates/lanrurugi-server/src/
├── upgrade_033.rs        # NEW: detect → snapshot → convert → mark; report
├── main.rs               # serve: replace migrate_legacy() with upgrade_033::run; drop MigrateTags/RebuildIndex
crates/lanrurugi-core/src/entities.rs        # TagList::from_stored JSON-only; Archive.tags_unreadable
crates/lanrurugi-storage/src/
├── repository.rs         # refuse writing tags over an unreadable value
├── bookmarks.rs          # legacy shape → upgrade_033; no *_BACKUP_031
├── rebuild.rs            # rekey_all kept (import + upgrade); references gain bookmarks/files
├── tag_migration.rs      # folded into upgrade_033 (deleted)
├── keys.rs, bootstrap.rs # wording: no direct LANraragi takeover
crates/lanrurugi-scanner/src/verify.rs       # deleted (dead code)
crates/lanrurugi-api/src/
├── duplicates/mod.rs     # no LRR_DUPLICATE_GROUPS, no GET /database/duplicates
├── jobs.rs               # GET /jobs/{id}; /minion/* removed
├── database.rs           # POST /database/rebuild-index removed; run_rebuild_sequence kept for import
├── snapshots.rs          # take_full_backup_in pub; "pre-upgrade" reason
├── policy/route_policy.csv
crates/lanrurugi-api-docgen/src/{legacy.rs,merge.rs,main.rs}  # legacy layer removed
docs/api/legacy-openapi.yaml                 # deleted
docs/api/sidecar/{core.yaml (NEW, generated once), jobs.yaml}
scripts/legacy-openapi-to-sidecar.py         # NEW, one-off
scripts/compare-upgrade-033.py               # NEW, validation
apps/frontend/src/api/{client.ts,hooks.ts}   # pollJob → /jobs/{id}; useDuplicates removed
README.md, CLAUDE.md, docs/{architecture.md,comparison-with-lanraragi.md}, docs/dev/*
```

**Structure Decision**: the upgrade lives in `lanrurugi-server` because it runs inside `serve`'s
start-up before `AppState` exists and needs the scanner's ID function, the snapshot code and the
search indexer together; the storage crate keeps only shape-agnostic primitives
(`rewrite_stored_tags`, `rename_id`, `rekey` references).

## Complexity Tracking

None — no constitution violations to justify.

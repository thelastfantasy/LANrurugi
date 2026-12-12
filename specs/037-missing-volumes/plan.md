# Implementation Plan: 查缺卷（Missing Volume Analysis）

**Branch**: `037-missing-volumes` | **Date**: 2026-12-12 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `specs/037-missing-volumes/spec.md`

## Summary

A new batch-drawer operation sends the selected archives (Tankoubons expanded to their members) to a
background job. The job (1) fetches any web pages named in the user's hint through the existing
outbound fetch policy and reduces them to text, (2) asks the model, in chunks, which series each title
belongs to and which volume it is, (3) checks and repairs that answer so every archive lands in
exactly one place, (4) computes owned and missing volumes itself, and (5) asks the model once more,
per series, how far the series goes (from the hint, the pages, or a marked guess) and why. The result
sits on the job record; the drawer polls it, renders one card per series plus a non-series card, and
can stop the job. Nothing is written to any record.

## Technical Context

**Language/Version**: Rust 2024 (workspace toolchain), TypeScript 5 / React 19

**Primary Dependencies**: existing only — `lanrurugi-llm` (`CallSpec`, `FeatureId`, JSON chat),
`crate::repair::json_chat_checked`, `plugin_wizard::fetch` (outbound fetch policy), `lanrurugi_core::jobs`

**Storage**: none new. Reads archives and Tankoubons through their repositories; the result lives only
on the in-process job record.

**Testing**: unit tests in the new module (gap arithmetic, answer validation/repair, HTML-to-text,
URL extraction, chunking); Vitest not required for the drawer view.

**Target Platform**: the existing `lanrurugi-server` binary and web frontend.

**Project Type**: web application (Rust API + React frontend)

**Performance Goals**: ≤ 60 s end to end for ≤ 50 titles (SC-001); chunks of ≤ 80 titles run at most
3 at a time.

**Constraints**: selection ≤ 300 archives after expansion; ≤ 3 URLs; ≤ 20,000 characters of text per
page; model never browses; zero writes (SC-006); one analysis at a time (a new one stops the old).

**Scale/Scope**: one backend module (~3 files), one frontend view, prompts, i18n.

## Constitution Check

| Principle | Status |
|---|---|
| I. Data continuity | No stored shape changes; read-only feature. ✅ |
| II. API contract | New endpoints `POST /archives/missing-volumes` and `/stop`, documented by handler doc comments picked up by `lanrurugi-api-docgen`. Additive. ✅ |
| III. Resources / record writes | No record writes. Model calls are async; chunk calls bounded to 3 concurrent. No CPU-heavy work. ✅ |
| IV. Plugins | Not involved. ✅ |
| V. Secrets & network | Provider key stays server-side (`lanrurugi-llm`). User URLs fetched server-side through the existing policy: private/loopback addresses refused, hosts limited to those the user typed, capped size, redirect trail checked per hop. ✅ |
| VI. Phase scope | Independent addition; no Phase 2 dependency. ✅ |
| VII. Frontend | New view in its own file; layout via stylesheet classes; user-visible verification by the user (UI). ✅ |
| VIII. Resource owners | Model calls only via `lanrurugi-llm`; HTTP only via `plugin_wizard::fetch` (already counted in the baseline, no new client); Redis only via repositories. No new key literals. ✅ |

Re-checked after Phase 1: unchanged.

## Project Structure

### Documentation (this feature)

```text
specs/037-missing-volumes/
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/missing-volumes.md
└── tasks.md
```

### Source Code (repository root)

```text
crates/lanrurugi-llm/src/usage.rs                 # FeatureId::MISSING_VOLUMES
crates/lanrurugi-api/src/missing_volumes/
├── mod.rs        # routes, job lifecycle (start/stop), selection expansion
├── analyze.rs    # chunked classification, validation/repair, gap arithmetic, series review
└── page_text.rs  # URL extraction from the hint, HTML → text (fragment-aware), fetch via policy
crates/lanrurugi-api/src/plugin_wizard/fetch.rs   # visibility widened to pub(crate)
crates/lanrurugi-api/src/llm_prompts.rs           # the two prompts
crates/lanrurugi-api/src/lib.rs                   # router mount

apps/frontend/src/pages/Library/BatchOperations.tsx       # "missing" operation + hint textarea
apps/frontend/src/pages/Library/MissingVolumeResults.tsx  # result cards
apps/frontend/src/api/types.ts                            # result types
apps/frontend/src/index.css (or Library stylesheet)       # card layout classes
apps/frontend/src/i18n/locales/{zh,zh_Hant,en,ja}.json    # strings
```

**Structure Decision**: one self-contained API module mirroring `version_chains.rs` (job + stop + poll),
reusing the plugin wizard's fetch policy instead of a second fetcher.

## Complexity Tracking

None.

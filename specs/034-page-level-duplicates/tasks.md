# Tasks: 页级重复检测

**Input**: [plan.md](plan.md), [spec.md](spec.md), [research.md](research.md), [data-model.md](data-model.md), [contracts/api-changes.md](contracts/api-changes.md)

## Phase 1: Setup

- [x] T001 Confirm the reported pair's page-level evidence on the development library with the existing compare endpoint (result recorded in spec.md 背景)

## Phase 2: Foundational

- [x] T002 [P] Append `method`, `pages_matched`, `coverage_a`, `coverage_b`, `contains` to `PairEvidence` and `containment` to `GroupRecord`, all `#[serde(default)]`, in crates/lanrurugi-api/src/duplicates/model.rs
- [x] T003 [P] Add `ScanPhase::Fingerprints` and `ScanPhase::Verify` in crates/lanrurugi-api/src/duplicates/scan.rs
- [x] T004 Make `chain_marker` tolerate members without a cover hash in crates/lanrurugi-api/src/duplicates/detect.rs

## Phase 3: User Story 1 — deep scan finds content duplicates (P1)

**Independent test**: deep scan on the development library groups `d4f1e602…` with `34eb0c0a…`, evidence shows pages matched and coverage.

- [x] T005 [US1] Pure functions in crates/lanrurugi-api/src/duplicates/deep.rs: sample positions (6 × 3 pages), identical-page candidates (size+CRC32, ≥3 shared, common pages over 8 archives ignored), sampled-hash candidates (8-band pigeonhole, distance ≤ 6, ≥2 hits, oversized buckets skipped), banded alignment DP over `Option<u64>`, verdict (duplicate / containment / none) per FR-005/FR-006
- [x] T006 [US1] Unit tests for T005 in crates/lanrurugi-api/src/duplicates/deep.rs (offset tolerance, front-matter-only overlap rejected, small archives skipped, containment, common-page suppression)
- [x] T007 [US1] I/O in deep.rs: per-archive layer-1 and sampled phash through `FingerprintStore` on the shared capped pool in batches with cancellation; full-page phash for verified pairs; books/encrypted/unreadable counted
- [x] T008 [US1] `build_groups` takes page-level pair evidence as extra edges (bypassing metadata gates and the volume guard; rejects still apply) in crates/lanrurugi-api/src/duplicates/detect.rs
- [x] T009 [US1] `ScanParams.mode`, job params, `run_scan` deep stage between covers and grouping, progress for both phases, group algorithm `pages-v1` in crates/lanrurugi-api/src/duplicates/mod.rs
- [x] T010 [US1] Group view passes the new pair fields through in crates/lanrurugi-api/src/duplicates/mod.rs
- [x] T011 [P] [US1] Frontend types and `useScanDuplicates({threshold, mode})` in apps/frontend/src/api/types.ts and apps/frontend/src/api/hooks.ts
- [x] T012 [US1] Deep-scan checkbox, phase labels, evidence line ("命中 N 页 · 覆盖 X%") in apps/frontend/src/pages/Duplicates.tsx, strings in the four locale files

## Phase 4: User Story 2 — containment (P1)

- [x] T013 [US2] Containment pairs become their own groups (`containment: true`), never merged into duplicate groups, in crates/lanrurugi-api/src/duplicates/deep.rs and detect.rs
- [x] T014 [US2] Skip AI review for containment groups in crates/lanrurugi-api/src/duplicates/mod.rs
- [x] T015 [US2] Containment badge naming which archive contains which, no delete/recommend actions, in apps/frontend/src/pages/Duplicates.tsx

## Phase 5: User Story 3 — fast rescans (P2)

- [x] T016 [US3] Count decoded pages per scan (fingerprint and verify phases) and log them, so a second scan's zero is visible, in crates/lanrurugi-api/src/duplicates/deep.rs

## Phase 6: User Story 4 — decisions survive regrouping (P2)

- [x] T017 [US4] `prune` carries keep/discard decisions from stale group records to new groups by archive id (latest `updated_at` wins) in crates/lanrurugi-api/src/duplicates/scan.rs, with a unit test on the pure merge function

## Phase 6b: Matching quality found during validation

- [x] T023 Fix `Picture::decode` reading a still hash whose hex starts with `a` as an animation in crates/lanrurugi-api/src/page_relocate.rs
- [x] T024 `distinct_matches` (7–12 bits, mutual nearest, margin 5) in crates/lanrurugi-imgcompare/src/alignment.rs, used by the smart comparison and the deep scan
- [x] T025 Normalized picture hash (content box + equalize) beside the plain one, nearer of the two compared: alignment.rs, imgcompare `fp2` cache, `Picture::Still { plain, normalized }`, `ensure_phash` current-form check, deep.rs `Pic`
- [x] T026 Re-anchor marks without the normalized hash once (`LANRURUGI_PAGE_ANCHORS_034`) in crates/lanrurugi-api/src/page_identity_jobs.rs
- [x] T027 Smart-compare padded side drawn into its matched region (lower-resolution scans) in apps/frontend/src/pages/DuplicateCompare/CropPad.tsx
- [x] T028 Member-title filter and per-group evidence block on the duplicates page; shared `MemberTitleFilter` with the AI tankoubon drawer

## Phase 7: Polish

- [x] T018 [P] OpenAPI sidecar: `mode` parameter, new pair/group fields, new phases in docs/api/sidecar/
- [x] T019 [P] docs/architecture.md duplicate-scan flow, README feature bullet (zh/en/ja), docs/comparison-with-lanraragi.md if it describes duplicate detection
- [x] T020 `mise run check-crate -- lanrurugi-api`, `mise run test-one -- lanrurugi-api duplicates`, frontend eslint and touched vitest files
- [x] T021 Development-library deep scan: record each new page-level and containment group's manual verdict and the decode counts of a first and second run (SC-002, SC-003) in the Implementation Record below
- [x] T022 CLAUDE.md feature list entry for 034

## Dependencies

T002–T004 before everything else. US1 (T005–T012) before US2 (T013–T015, it extends the same verdict and grouping). US3 and US4 are independent of US2. T021 needs a rebuilt dev container.

## Implementation Record

Verified on the development library (414 archives with a file, 21 skipped as books or unreadable), 2026-12-05.

**Unit tests**: `lanrurugi-imgcompare` 42, `lanrurugi-scanner` fingerprints 5, `lanrurugi-api` duplicates 37 /
page_relocate 22 / page_identity 1 — all pass. Frontend: eslint clean on the touched files; `tagFormat`-style
unit tests for the new UI were not added (the evidence block and filter are display only).

**Deep scan, final code (T021, SC-001/002/003)**:

| run | candidates | duplicates | containment | decoded (samples / verify) | page phases |
|---|---|---|---|---|---|
| first after the hash change | 70 | 14 | 11 | 6,889 / 7,194 | 20.4 min (every stored hash was in the old form) |
| second | 62 | 14 | 11 | 36 / 0 | 1.5 s |

The 36 pages decoded on every run fail to decode at all, so nothing is stored for them and they are asked
again; the candidate count differs between runs (70 → 62) without changing a single result.

- The reported pair (`d4f1e602…` / `34eb0c0a…`): one duplicate group, 155 pages matched, 97 % / 96 %.
  The smart comparison of the same pair now aligns 159 pages (was 146); only-in-A pages 1, 5, 162, only-in-B
  page 1 (page 1 is the differing cover).
- Every page-level group reviewed by hand (titles seen locally, not recorded here): 14 duplicate groups, all
  the same work (re-downloads, ±1–2 page scans, original vs translation, two translation groups, nhentai vs
  DL); 11 containment pairs, all an anthology (総集編 1-3 / 4-6 / 7-9) holding one of its chapters. Single
  chapters of one series (e.g. 4 vs 5) were not grouped. After the user's review, containment pairs are
  grouped per containing archive (one card for 総集編【4-6】 with chapters 4, 5 and both copies of 6): 4 groups.
- Bookmark/stamp re-anchoring (T026): `page_anchors` job anchored 159 of 163 marks (2 skipped: their page is no
  longer readable); `LANRURUGI_PAGE_ANCHORS_034` set, `LANRURUGI_PAGE_ANCHORS_031` deleted; anchors now carry
  `<plain>/<normalized>`.

**Defects found and fixed during validation**

- 16-bit sample bands only guaranteed ≤ 3-bit matches; the reported pair's pages sit 4–7 bits apart, so it was
  never a candidate. Now seven 9–10-bit bands (≤ 6 guaranteed, buckets small enough for 10,000 books).
- `Picture::decode` (031) read any still hash whose hex begins with `a` (1 page in 16) as a malformed
  animation, so those pages had no picture for relocation or comparison.
- The smart comparison's padded side was drawn at its own pixel size, so a lower-resolution scan sat in a
  corner of the other side's frame.
- A scan started within a minute of boot logged a spurious "restarting an interrupted duplicate scan".

**Departures from plan.md**

- Cover-grouped pairs are not candidates for page verification (FR-003 amended): decoding every member of
  hundreds of cover groups costs more than the evidence is worth.
- Alignment is unbanded (FR-004 amended) so a chapter inside an anthology aligns; MIN_COVERAGE 50 %, not 60 %
  (research.md R3).
- Pages also match at 7–12 bits when mutually nearest with a 5-bit lead (`distinct_matches`), and every still
  page carries a second, normalized hash (research.md R7) — both found necessary on real data.

**Not verified**: NAS scale (≈ 11,000 archives) — sample bucket sizes, first-run time, memory; the new
duplicates-page UI (filter, evidence block, containment note, smart-compare scaling) awaits the user's look.

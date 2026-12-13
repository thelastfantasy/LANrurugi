# Tasks: 查缺卷（Missing Volume Analysis）

**Input**: Design documents from `specs/037-missing-volumes/`
**Prerequisites**: plan.md, spec.md, research.md, data-model.md, contracts/missing-volumes.md

Unit tests are included for the pure logic (gap rules, validation, HTML reduction), per the project's
habit of testing that logic in-module.

## Phase 1: Setup

- [x] T001 Add `FeatureId::MISSING_VOLUMES` (`"missing_volumes"`) and list it in `ALL` in `crates/lanrurugi-llm/src/usage.rs`; add its label `settings.resources.feature.missing_volumes` to `apps/frontend/src/i18n/locales/{zh,zh_Hant,en,ja}.json`
- [x] T002 Widen `fetch_with_policy`, `FetchPolicy`, `FetchResult`, `FetchError`, `Refusal` and `MAX_READ_BYTES` from `pub(super)` to `pub(crate)` in `crates/lanrurugi-api/src/plugin_wizard/fetch.rs` (and the module itself in `crates/lanrurugi-api/src/plugin_wizard/mod.rs`)
- [x] T003 Create `crates/lanrurugi-api/src/missing_volumes/{mod.rs,analyze.rs,page_text.rs}` and mount `missing_volumes::router()` in `crates/lanrurugi-api/src/lib.rs`

## Phase 2: Foundational

- [x] T004 Report types (`MissingVolumeReport`, `SeriesGroup`, `VolumeEntry`, `ArchiveRef`, `MissingRange`, `Latest`, `PageSource`) with serde `snake_case` in `crates/lanrurugi-api/src/missing_volumes/analyze.rs`
- [x] T005 Gap arithmetic `missing_ranges(owned, latest)` per data-model "Gap rules", with unit tests, in `crates/lanrurugi-api/src/missing_volumes/analyze.rs`

## Phase 3: User Story 1 — 选中一批档案，看缺哪几卷 (P1) 🎯 MVP

**Independent test**: quickstart 1, 2, 6, 7.

- [x] T006 [US1] Selection expansion in `mod.rs`: Tankoubon ids → member archives, dedupe, load title + `artist:`/`group:`/`series:`/`parody:` tags (≤ 3 each), collect missing ids into `skipped`; enforce 1–300 and hint ≤ 4,000 chars (`400`)
- [x] T007 [US1] Step A prompt `missing_volumes_classify_system()` in `crates/lanrurugi-api/src/llm_prompts.rs`
- [x] T008 [US1] Step A in `analyze.rs`: sort by normalised title, chunk ≤ 80, ≤ 3 chunks concurrently, `json_chat_checked` with validation (every id once, no unknown ids); unclassified fallback; merge series by normalised key; build `volumes`/`extras`/`standalone`; unit tests for validation and fallback/merge
- [x] T009 [US1] Job lifecycle in `mod.rs` mirroring `version_chains.rs`: `POST /archives/missing-volumes` (503 when no provider key; stops a running analysis), `POST /archives/missing-volumes/stop`, phases + progress, cancel token in every `CallSpec`, finish with the report or fail (`"stopped"`)
- [x] T010 [P] [US1] Frontend types `MissingVolumeReport` etc. in `apps/frontend/src/api/types.ts`
- [x] T011 [US1] `useBatchActions`: `analyzeMissingVolumes(hint)` / `stopMissingVolumes()` + `missing` state, polling like `checkVersionChains`, in `apps/frontend/src/pages/Library/BatchOperations.tsx`
- [x] T012 [US1] Operation entry 「查缺卷」 with hint textarea, start / stop buttons in `BatchOperations.tsx`
- [x] T013 [US1] `MissingVolumeResults.tsx` in `apps/frontend/src/pages/Library/`: one card per series (name, confidence, owned volumes with archive links opening in a new tab, missing ranges marked gap / tail / guessed, extras, reason, latest source), a 「非系列作品」 card, page-source list; styles as classes in the Library stylesheet
- [x] T014 [US1] i18n strings for the operation and results in `apps/frontend/src/i18n/locales/{zh,zh_Hant,en,ja}.json`

## Phase 4: User Story 2 — 提示补充信息 (P2)

**Independent test**: quickstart 3.

- [x] T015 [US2] Step B prompt `missing_volumes_review_system(lang)` in `llm_prompts.rs`
- [x] T016 [US2] Step B in `analyze.rs`: one call over series (name, owned volumes, extras) + hint + page texts; validation (each series once, source rules); apply `latest`, `confidence`, `reason`; on failure keep groups with `confidence: low`, empty reason; recompute `missing` with `latest`; unit test for applying answers

## Phase 5: User Story 3 — 网页参考 (P3)

**Independent test**: quickstart 4, 5.

- [x] T017 [US3] `extract_urls(hint)` (≤ 3, stops at whitespace / full-width punctuation) with tests, in `page_text.rs`
- [x] T018 [US3] `html_to_text(html, fragment)` (drop script/style/noscript/head, block tags → newlines, strip tags, decode entities, collapse blanks, start at `id=fragment`) with tests, in `page_text.rs`
- [x] T019 [US3] `fetch_pages(urls, cancel)` via `fetch_with_policy` under `FetchPolicy::new(None, urls, [])`; 20,000-char cap; `PageSource` statuses; wire into the job's `pages` phase and step B input

## Phase 6: Polish

- [x] T020 README 「能做什么」 bullet and `docs/comparison-with-lanraragi.md` if it lists AI batch features
- [x] T021 `mise run check-crate -- lanrurugi-llm lanrurugi-api`, targeted eslint, `mise run fmt`
- [x] T022 Implementation Record in this file: what was and was not verified

## Dependencies

T001–T003 → T004–T005 → US1 (T006–T014) → US2 (T015–T016) → US3 (T017–T019) → Polish.
US2 and US3 extend step B and the job; each is testable on its own once US1 exists.

## Parallel opportunities

T010 alongside T006–T009; T017/T018 alongside T015/T016.

## Implementation strategy

US1 alone is a usable MVP (interval gaps, non-series group). US2 adds tail gaps from a hint; US3 adds
pages.

## Implementation Record (2026-12-12)

Built as planned, with these departures:

- **One analysis at a time, server-wide**, like `version_chains`: a new start stops the running one.
- **Step A keeps a failed-validation answer.** `json_chat_checked` discards the repaired answer when it
  still fails validation; `ask_checked` keeps the last parsed one so a single missing id costs that
  archive (→ `unclassified`), not the whole chunk. A chunk whose answer never parses also lands as
  `unclassified`; only provider-level failures (not configured, auth, balance, rate limit, network,
  timeout, stopped) fail the job.
- **Selection order**: candidates are sorted by `series_key(title)` before chunking.
- **Page text cap** is 20,000 characters (spec Assumptions updated).
- `plugin_wizard::fetch` items widened to `pub(crate)`; its HTTP client is the one already counted in
  the resource baseline, so no new `http-client` site.

Verified:

- `mise run check-crate -- lanrurugi-llm lanrurugi-api` and `mise run clippy` (all targets, so the new
  unit tests compile) pass with no warnings and an unchanged resource baseline.
- eslint on the changed frontend files.

Not verified (left to the user, per the project's no-heavy-runs rule and UI sign-off rule):

- The unit tests were compiled but not run (`mise run test-crate -- lanrurugi-api`).
- `npx tsc -b` (the pre-commit hook runs it).
- No live run against a model: quickstart scenarios 1–7 need a rebuilt dev container with an AI key.
- The drawer's look on desktop and phone width.

### Follow-up (same day, after the first live runs)

- Hint pages failed with HTTP 429 from Wikipedia: pages are now requested with an honest
  `LANrurugi/<version>` User-Agent and retried once after 3 s on 429/503; a refused page's own words
  are kept in `detail`.
- `decode_entities_into` sliced a `&str` 12 bytes after `&`, panicking on Japanese text; the job was
  then left `active` forever. Fixed (byte-wise search), and the analysis now runs in its own task so a
  panic fails the job (`internal_error`).
- Long pages keep bibliography lines (ISBN / 発売 / 刊行, then 巻 / Vol) instead of the first 20,000
  characters only.
- Omnibus archives (第01-05巻) carry `volume_to` and count every volume they hold.
- Step B became a tool conversation (`analyze::Research`): the model may open pages linked from the
  hint's pages, never a URL it composed; 8 pages per analysis.
- Verified live against the dev container (11 archives of one franchise): with the article URL, and
  with only the author's article URL — the model followed the link to the article and placed all four
  series correctly (18 / 5 / 5 / 1 volumes, gaps 2–5, 7–9, 12–18).
- Web search (drawer switch, on by default): the model gets `web_search` / `fetch_page` function
  tools backed by DeepSeek's Search and Fetch APIs (`lanrurugi_llm::web`); fetch_page still only opens
  hint / search-result / linked URLs; 5 searches and 8 pages per analysis. Off, pages are read by this
  server as before. Verified live with an empty hint: 4 searches, 1 page, all four series correct.
- `lanrurugi-llm`: tool calls return `ToolChatTurn { response, reasoning }`; only this feature passes
  the reasoning back (other callers unchanged). `CallSpec.effort` (default `DEFAULT_EFFORT` = High,
  DeepSeek's documented default) is sent as top-level `reasoning_effort`; the old
  `thinking.reasoning_effort: low` was not read by the API. Classification runs at Low. Model name is
  now `deepseek-flash` (`deepseek-v4-flash` is DeepSeek's retired alias for the same model).

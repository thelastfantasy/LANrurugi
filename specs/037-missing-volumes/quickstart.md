# Quickstart: 查缺卷

Prerequisites: an AI provider key configured (Settings → AI), a library with a numbered series.

1. **Interval gaps (US1)** — select volumes 1, 2, 3, 5 of one series plus two unrelated archives,
   open the selection drawer → batch → 「查缺卷」, start. Expect one series card owning 1–3 and 5,
   missing `4` (gap), and a 「非系列作品」 card with the two others. Every selected archive appears
   once.
2. **Duplicate versions (US1-3)** — add a second copy of volume 2 (another translation). Expect volume
   2 listed once with two archives; still only `4` missing.
3. **Hint (US2)** — hint 「<series> 最新卷出到了 8 卷」. Expect tail `6–8`, certain, latest source
   「来自提示」.
4. **Page (US3)** — hint with a Wikipedia URL ending in a `#書誌情報`-style anchor. Expect the page
   listed as fetched, latest volume taken from it with the URL shown.
5. **Refused page (US3-3)** — hint with `http://127.0.0.1/…`. Expect the analysis to finish and the
   page listed as refused.
6. **Stop** — start a large selection and press stop. Expect the job to end as stopped and no result.
7. **Read-only (SC-006)** — compare `GET /api/archives/{id}/metadata` of a selected archive before and
   after; identical.

Automated: `mise run test-crate -- lanrurugi-api` runs the module's unit tests (gap rules, answer
validation and repair fallback, HTML-to-text with fragments, URL extraction, chunk merge).

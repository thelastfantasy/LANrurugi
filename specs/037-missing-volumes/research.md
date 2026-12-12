# Research: 查缺卷

## 1. Who does the arithmetic

- **Decision**: the model recognises (series membership, volume number, extras such as 番外/総集編, the
  latest volume implied by the hint or a page); the server computes owned volumes and gaps.
- **Rationale**: counting gaps is deterministic and easy to get wrong in free text; doing it locally
  makes SC-003 depend only on recognition, and lets chunked answers be merged without asking the model
  to reconcile partial groups.
- **Alternatives**: one call that returns finished groups with missing volumes — rejected: breaks as
  soon as the selection needs more than one call, and model arithmetic over long lists is unreliable.

## 2. Two model steps

- **Decision**: step A classifies titles in chunks of ≤ 80 (sorted by normalised title so a series
  rarely straddles a boundary; groups with the same series key merge afterwards). Step B is one call
  over the merged series (name, owned volume numbers, extras) plus the hint and page texts, returning
  per series: latest volume (or null), its source (`hint` / `page:<n>` / `title` / `guess`), confidence
  and a short reason in the UI language.
- **Rationale**: step A's input is titles only and parallelisable; step B is the only place hint and
  page text are needed, so they are sent once rather than with every chunk.
- **Alternatives**: hint/pages in every chunk — multiplies tokens by the chunk count for no benefit.

## 3. Keeping every archive

- **Decision**: step A answers with short index ids (`a1`…). Validation (via `json_chat_checked`, one
  repair round) requires each id exactly once and no unknown id. If the repaired answer still misses
  ids, those archives go to the non-series group flagged `unclassified`; duplicates keep their first
  placement.
- **Rationale**: FR-004/FR-014, same pattern as the grouping review's verdict validation.

## 4. Fetching hint URLs

- **Decision**: extract `http(s)://` URLs from the hint (stop at whitespace and full-width
  punctuation), at most 3, and fetch each with `plugin_wizard::fetch::fetch_with_policy` under
  `FetchPolicy::new(None, urls, [])`: only the typed hosts, private/loopback addresses refused,
  per-hop redirect check, 2 MiB read cap. HTML is reduced to text locally: drop
  `script`/`style`/`noscript`/`head`, turn block tags into line breaks, strip remaining tags, decode
  common and numeric entities, collapse blank runs. When the URL has a `#fragment`, text starts at the
  element whose `id` equals the percent-decoded fragment (Wikipedia section anchors), falling back to
  the whole page. Text is capped at 20,000 characters (flagged truncated).
- **Rationale**: FR-008/FR-009 ask for the existing outbound policy; the wizard's fetcher is that
  policy and the only HTTP owner outside `lanrurugi-egress`/`lanrurugi-llm` already allowed. No HTML
  parser is in the dependency tree; the reduction needed for a prompt is small and testable.
- **Changed from spec assumption**: 50,000 → 20,000 characters per page, to keep three pages within a
  reasonable prompt; recorded in spec Assumptions.

## 4b. Following links (added after the first live run)

- **Decision**: step B is a tool conversation. Every page read is shown with its number, text and up
  to 80 links (volume-list-looking links first); the model may call `fetch_page` on a URL from the
  hint or from any page's link list, at most 8 pages per analysis. Any other URL is refused without
  traffic and listed in the report as `not_linked`.
- **Rationale**: volume lists often live on a sub-page (「〇〇の単行本一覧」, a publisher page). Letting the
  model only choose among links already seen — never compose an address — keeps a page's text from
  steering it into sending library titles anywhere.

## 5. Running it

- **Decision**: a background job like `version_chains.rs` — `POST /archives/missing-volumes` returns
  `{ job }`, progress and the final result are on `GET /jobs/{id}`, `POST /archives/missing-volumes/stop`
  cancels. One analysis at a time: a new start stops the running one. The `CancellationToken` is passed
  into every `CallSpec` so a stop also aborts in-flight model calls.
- **Rationale**: a long synchronous request would be cut by reverse proxies (Cloudflare: 100 s); the
  job pattern and its frontend polling already exist.

## 6. Archive facts sent to the model

- **Decision**: per archive only the title plus `artist:`, `group:`, `series:`/`parody:` tag values (at
  most 3 each). Tankoubon ids in the selection are replaced by their member archives.
- **Rationale**: FR-015 (minimum necessary); creator and series tags disambiguate same-named series.

## 7. Volume numbers

- **Decision**: the model returns `volume` as a number when the title has a sequence position
  (Vol.3, 第三巻, ③, 上/中/下 → 1/2/3, 前編/後編 → 1/2) and a `label` echoing how the title writes it;
  `extra: true` for 番外/総集編/特装版 that are not a sequence position. Gaps are computed over integer
  volumes from 1 to max(owned, latest); fractional volumes are listed as owned but do not open gaps.
  Gaps between owned volumes (and before the first) are `gap`; volumes after the highest owned one up
  to `latest` are `tail`, `certain` only when the latest source is hint, page or title.

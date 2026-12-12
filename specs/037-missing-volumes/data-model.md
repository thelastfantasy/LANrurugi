# Data Model: 查缺卷

Nothing is persisted. These are the shapes of one analysis, held on the job record.

## Request

| Field | Type | Rule |
|---|---|---|
| `ids` | string[] | archive or Tankoubon ids; Tankoubons expand to members; duplicates dropped; 1–300 after expansion |
| `hint` | string? | ≤ 4,000 characters; URLs in it are fetched (≤ 3) |
| `lang` | string? | UI language code for the model's reasons; default `zh` |

## Result (`MissingVolumeReport`, the job's `result`)

| Field | Type | Notes |
|---|---|---|
| `series` | `SeriesGroup[]` | ordered by series name |
| `standalone` | `ArchiveRef[]` | non-series works; includes `unclassified` ones |
| `pages` | `PageSource[]` | one per URL found in the hint |
| `skipped` | string[] | ids that no longer exist |
| `total` | number | archives analysed |

### SeriesGroup

| Field | Type | Notes |
|---|---|---|
| `name` | string | series name as the model normalised it |
| `volumes` | `{ volume: number, label?: string, archives: ArchiveRef[] }[]` | ascending; one entry per volume, several archives when versions repeat |
| `extras` | `ArchiveRef & { note?: string }`[] | 番外 / 総集編 / unnumbered members |
| `missing` | `{ from: number, to: number, kind: "gap" \| "tail", certain: boolean }[]` | computed locally; ranges are inclusive |
| `latest` | `{ volume: number, source: "hint" \| "page" \| "title" \| "guess", url?: string } \| null` | from step B |
| `confidence` | `"high" \| "medium" \| "low"` | from step B; `low` when step B failed |
| `reason` | string | step B's explanation in `lang`; empty when step B failed |

### ArchiveRef

`{ id: string, title: string, unclassified?: boolean }`

### PageSource

`{ url: string, status: "ok" | "truncated" | "failed" | "refused", detail?: string, chars: number }`

## Model answers (internal)

- **Step A** — `{ items: [{ id: "a1", series: string | null, volume: number | null, label?: string,
  extra?: boolean }] }`. Valid when every input id appears exactly once and no other id appears.
- **Step B** — `{ series: [{ id: "s1", latest: number | null, source: "hint" | "page" | "title" |
  "guess" | null, page?: number, confidence: "high" | "medium" | "low", reason: string }] }`. Valid when
  every series id appears once; `source` required when `latest` is set; `page` required for `page`.

## Gap rules

- Integer volumes owned: `O`; upper bound `U = max(max(O), latest?)`.
- Every integer `1..=U` not in `O` is missing; consecutive ones form one range.
- Ranges below `max(O)` are `gap` (`certain: true`); ranges above `max(O)` are `tail`, `certain` iff
  `latest.source ∈ {hint, page, title}`.
- A series with no integer volume (only extras or fractions) has no `missing`.

# API changes (033)

All under `/api`. Breaking changes are listed in the beta.15 release notes (FR-016).

## Added

### `GET /api/jobs/{id}`

The state of one tracked job, for a caller waiting on it. Same body `/api/minion/{id}` returned, so
the frontend's `waitForJob` loop only changes its URL.

```json
{ "task": "regen_thumbnails", "state": "active", "notes": null, "error": null }
```

- `state`: `inactive` (queued) · `active` · `finished` · `failed`.
- `notes`: the job's result value once finished (any JSON), else `null`.
- `error`: the failure message when `failed`, else `null`.
- `404` `{"error": ..., "operation": "job_status"}` when the id is not tracked.

Route policy: same subjects as `GET /api/jobs` (admin session, admin token).

## Removed

| Endpoint | Replacement |
|---|---|
| `GET /api/minion/{id}` | `GET /api/jobs/{id}` |
| `GET /api/minion/{id}/detail` | `GET /api/jobs` (list) or `GET /api/jobs/{id}` |
| `POST /api/minion/{name}/queue` | none: each job has its own trigger endpoint |
| `GET /api/database/duplicates` (LANraragi-shaped groups from `LRR_DUPLICATE_GROUPS`) | `GET /api/database/duplicates/groups` |
| `POST /api/database/rebuild-index` | none: the only case it served (LANraragi IDs) is converted by the 033 upgrade and by the LANraragi import itself |

## Unchanged on purpose

Response field shapes of the remaining endpoints (for example the comma-joined `tags` string in
archive metadata). Principle II now allows changing them, but this feature does not.

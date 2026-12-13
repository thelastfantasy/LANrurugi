# Contract: missing-volume analysis

Both routes require a session or an admin token (default `/api/*` POST policy); guests have no POST.

## `POST /api/archives/missing-volumes`

Request body: see data-model `Request`.

- `200` `{ "operation": "missing_volumes", "success": 1, "job": "<job id>" }` — a running analysis is
  stopped first.
- `400` `{ "success": 0, "error": ... }` — empty selection, more than 300 archives after expansion, or
  hint longer than 4,000 characters.
- `503` — no AI provider configured (checked before the job starts).

Progress: `GET /api/jobs/{job}` — `progress` 0..1; phases `pages`, `classify`, `review`.
Outcome: the job finishes with `result` = `MissingVolumeReport`, or fails with an error message (model
unavailable, stopped). A stopped job fails with `"stopped"`.

## `POST /api/archives/missing-volumes/stop`

`200` `{ "operation": "missing_volumes_stop", "success": 1, "stopped": bool }`.

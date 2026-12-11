---
paths:
  - "crates/**/*.rs"
---

# External resources go through their owners (constitution Principle VIII)

Full rules and review checklist: `docs/dev/resource-access.md`.

- Do not take a Redis connection, run `redis::cmd`/`redis::pipe`, or spell a Redis key (`"LRR_…"`, `"LANRURUGI_…"`, `"TANK_…"`, `"INDEX_…"`) outside `lanrurugi-storage`, `lanrurugi-search` and `lanrurugi-library`. Add a method to the owning repository instead; key names live in the `keys` modules.
- Do not write, delete, rename or create files/directories in the library or a cache except through `lanrurugi_storage::fsutil` or the owning cache module.
- Do not spawn processes, build `reqwest` clients or call `PluginPool` directly; use the owning crate (`lanrurugi-plugin`/`-book`/`*-ipc`, `lanrurugi-egress`/`-llm`, `api::plugins`).
- `mise run clippy` counts every violation per file against `scripts/resource-access/baseline.toml`: a new one fails; fixing one means running `mise run resource-baseline`. Never raise the baseline without a `Resource-Baseline-Raise: <reason>` line in the commit message.
- An owner module opts out with `#![allow(clippy::disallowed_methods, reason = "resource-owner: <rule>")]` registered in `scripts/resource-access/owners.toml`; a one-off exception is `#[expect(clippy::disallowed_methods, reason = "resource-exception: <rule>: <why>")]` and still counts.

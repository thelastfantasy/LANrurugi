---
paths:
  - "crates/lanrurugi-api/**/*.rs"
  - "crates/lanrurugi-scanner/**/*.rs"
  - "crates/lanrurugi-backup/**/*.rs"
  - "crates/lanrurugi-library/**/*.rs"
  - "crates/lanrurugi-search/**/*.rs"
  - "crates/lanrurugi-storage/**/*.rs"
  - "crates/lanrurugi-share/**/*.rs"
  - "crates/lanrurugi-server/**/*.rs"
---

# Archive and Tankoubon lifecycles have one owner: `state.lifecycle` (`lanrurugi-library`)

Full rules and review checklist: `docs/dev/library-lifecycle.md`.

- Change archives and Tankoubons only through `Library`: `update_archive(_then)`, `put_archive`, `delete_archive`, `rekey_archive`, `set_new`, `update_tank(_then)`, `put_tank`, `delete_tank`, `reindex`. It writes the record and rewrites the search indexes from the whole record under the same lock.
- Never write search indexes by hand and never keep a derived list that can be computed when read (`LRR_TANKGROUPED` was removed for exactly this; grouped rows come from `lanrurugi_search::grouping::TankView`).
- A `then` callback runs under the record's lock: never call `Library` methods for the same record from inside it (they take that lock).
- Slow work (plugins, network, LLM, rendering) happens before the call, never inside the change closure.
- A new kind of derived data goes into `derived.rs` (derive + apply) and `reconcile.rs`, and into the list in the doc.

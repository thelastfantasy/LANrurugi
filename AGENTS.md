# AGENTS.md

Instructions for coding agents working in this repository. `CLAUDE.md` holds the full project
context; the rules every agent must follow live in `docs/dev/`, read the relevant one before that
kind of change:

- `docs/dev/abstraction.md` — 共享流程要抽象化，发现已有抽象就扩展并复用；档案/单行本读写必须由抽象本身留下活动记录。
- `docs/dev/architecture.md` — keeping `docs/architecture.md` (processes, storage, data structures,
  main flows) in step with the code; read `docs/architecture.md` to orient.
- `docs/dev/commits.md` — commit message format. Messages become the release notes the app shows,
  and lefthook's `commit-msg` hook rejects a malformed one.
- `docs/dev/data-writes.md` — how stored records are changed.
- `docs/dev/labels.md` — labels on every issue and PR.
- `docs/dev/release.md` — the release order.

Never bypass the git hooks (`--no-verify`, `core.hooksPath` overrides or similar). Reply to the user
in Chinese.

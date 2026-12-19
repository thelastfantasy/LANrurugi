[简体中文](./README.md) | English | [日本語](./README.ja.md)

# LANrurugi

[![CI](https://github.com/thelastfantasy/LANrurugi/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/thelastfantasy/LANrurugi/actions/workflows/ci.yml)
[![CodeQL](https://github.com/thelastfantasy/LANrurugi/actions/workflows/codeql.yml/badge.svg?branch=dev)](https://github.com/thelastfantasy/LANrurugi/actions/workflows/codeql.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

[Homepage](https://lrrg.dev) · [Live demo](https://demo.lrrg.dev) · [Docs](https://docs.lrrg.dev) · [API](https://api.lrrg.dev) · [Plugin SDK](https://sdk.lrrg.dev)

A self-hosted manga / doujinshi library manager. Rust backend, React frontend, a from-scratch rewrite of
[LANraragi](https://github.com/Difegue/LANraragi).

## Relationship to LANraragi

To move from LANraragi, export a backup JSON there, mount the same manga directory, and import it under
Settings → Backup & Restore → Import from LANraragi; the tag syntax is the same. LANrurugi does not read or
write LANraragi's Redis, and its HTTP API is not guaranteed to stay compatible with LANraragi's (clients
written for LANraragi may need changes); data moves from LANraragi to LANrurugi, not back. The rewrite is
about speed and reliability: Rust + Tokio lets CPU-bound paths (thumbnails, OCR, image comparison) use
every core, and moving downloads out of the plugin sandbox into the host process is what makes byte-level
progress and per-domain rate limits possible. For the item-by-item comparison (including deliberate
differences), see [docs/comparison-with-lanraragi.md](./docs/comparison-with-lanraragi.md).

## What it does

- **Library and reading**: categories, tags, reading progress, full-text and tag search; shelf / grid / list
  views, 14 UI languages. Duplicate detection compares covers by default; a deep scan also compares the pages,
  finding the same book behind a different cover or a re-compressed copy, and marks an anthology and the chapter
  it contains as containment rather than duplicates.
- **Plugins**: metadata, download and login plugins run in Deno subprocesses with per-namespace permissions;
  the AI wizard can generate new ones for a site.
- **Downloads**: byte-level progress, pause / resume, per-domain concurrency and rate limits, and a queue that says how long
  each download spent queueing, transferring and ingesting; subscriptions that discover new releases, apply your rules,
  and queue them after a preview.
- **Sharing**: send an archive or a tankoubon to someone who reads it in the browser, downloads it, or imports
  it into their own instance — direct, hole-punched, or relayed, with no third-party service involved.
- **In-page translation**: OCR → erase the original text → typeset the translation, on a cloud API or a local
  model, with per-volume font caching.
- **E-books**: PDF, EPUB, MOBI/AZW3, DjVu, FB2 and TXT are catalogued and read like any archive.
- **Recycle bin and safety password**: deletes go to the bin first, with a configurable retention window
  and size cap; restoring brings back tags, categories, bookmarks and reading progress. Permanent delete
  and emptying the bin need a separate four-digit safety password (lockout after repeated failures),
  resettable with the login password or from the CLI. A permanent delete leaves no trace beyond the
  activity log.
- **Backups and a deletion safety net**: scheduled RDB snapshots and JSON exports, driven by cron
  expressions (down to seconds) in the instance's own timezone; the list shows what each file contains,
  lets you add a note and pin one against cleanup. Every delete records a ledger first, so an archive record
  removed without passing through the recycle bin (a database clean, for one) can be restored from the
  recycle bin page with its tags, summary and reading progress (categories and bookmarks come back from a
  snapshot), and a cleanup touching more than a quarter of the library asks for confirmation first.
- **Resource monitor**: a live panel in Settings that samples only while it is open and stops the
  moment it closes — server and plugin-process CPU/memory, the cgroup's anon/file/slab and memory PSI,
  the real process tree, local model usage, queue phase timings and Redis counters on one screen. Every
  number carries its window and source, and an unreadable one shows `—` rather than 0. Feedback bundles can
  carry the same snapshot (`resources.json`, scrubbed); debug builds label their processes `(debug)`.
- **Native packages**: Linux (x86_64 / aarch64), macOS (Apple Silicon) — FreeBSD — one-line install (`curl -fsSL https://lrrg.dev/install.sh | sh`) with a built-in install check, no container.

## Quick start

```sh
docker run -d --name lanrurugi -p 3000:3000 \
  -v /path/to/manga:/home/koyomi/lanrurugi/content \
  -v /path/to/thumb:/home/koyomi/lanrurugi/thumb \
  -v /path/to/cache:/home/koyomi/lanrurugi/cache \
  -v /path/to/database:/home/koyomi/lanrurugi/database \
  ghcr.io/thelastfantasy/lanrurugi:beta
```

Open `http://<host>:3000`. The image bundles Redis, so no separate database container is needed; a fuller
compose file (NAS panels, reverse proxy, migrating from LANraragi) is in the
[docs](https://docs.lrrg.dev/en/guide/install/).

<!-- `:latest` is only pushed by a final release and does not exist before 1.0, hence `:beta` above for now. Switch it back at the 1.0 release; see docs/dev/release.md. -->
Three image channels: `:latest` follows final releases (available once 1.0 ships), `:beta` follows pre-releases,
and `:edge` follows the head of the `dev` branch (it can break — don't point a real library at it).

> **The default admin password is `kamimamita`** (same as LANraragi). Change it in Settings right after the
> first login, and don't expose a default-password instance outside your LAN.

## Documentation

- User guide: <https://docs.lrrg.dev/en/>
- API reference: <https://api.lrrg.dev/> — OpenAPI generated from the server's routes
- Plugin SDK: <https://sdk.lrrg.dev/>
- For AI tools: <https://lrrg.dev/llms.txt>

## Contributing

See [CONTRIBUTING.md](./CONTRIBUTING.md) (Chinese) for the pinned toolchain, build/test commands and the checks
a change must pass. Design documents live under `specs/`, one `spec.md` / `plan.md` / `tasks.md` per feature.

## Changelog

Every `v*` tag produces a bilingual release note from the commit history, also shown by the in-app
upgrade notice: [Releases](https://github.com/thelastfantasy/LANrurugi/releases).

## License

Licensed under either of [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE), at your option.

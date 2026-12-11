---
title: Configuration (environment variables)
description: LANrurugi's command-line arguments, the environment variables behind them, and their defaults.
---

LANrurugi has two kinds of configuration, and keeping them apart saves confusion:

- **Deploy-time** — listen address, directories, a handful of deployment switches. These are `serve`
  command-line flags, each with an environment variable of the same name.
- **Runtime** — library behaviour, sharing, OCR, the AI key and so on. These live in the **settings
  page**, are stored in Redis, take effect immediately, and are not environment variables.

This page covers only the first kind. Precedence is **command line > environment > default**.

The native packages write these into `lanrurugi.env` (the service unit reads it — see
[Native install](../install-native/)); Docker passes them with `-e` or Compose's `environment`. Note
that the image's command already carries `--bind [::]:3000`, and a command-line flag beats an
environment variable, so **`LANRURUGI_BIND` does not work in Docker** — see [Install](../install/)
for how to change the port.

## Server and network

| Variable | Default | Notes |
| --- | --- | --- |
| `LANRURUGI_BIND`<br>`--bind` | `[::]:3000` | Listen address, one whole `address:port`. `[::]` is a dual-stack socket (IPv4 and IPv6); a host without IPv6 falls back to `0.0.0.0` |
| `LANRURUGI_REDIS_URL`<br>`--redis-url` | `redis://127.0.0.1:6379` | `host:port` only, no database index — the five logical databases are chosen by the server itself |
| `LANRURUGI_TELEMETRY_URL`<br>`--telemetry-url` | unset | Sink for the anonymous heartbeat (once a day while running, plus once more on an upgrade that day: random install id, version, architecture, OS and install channel); unset means release builds send to the project's own `https://hb.lrrg.dev/v1/hb` and debug builds send nothing |
| `LANRURUGI_NO_TELEMETRY`<br>`--no-telemetry` | `false` | Refuses the heartbeat even when the variable above is set |

## Directories

| Variable | Default | Notes |
| --- | --- | --- |
| `LANRURUGI_LIBRARY_PATH`<br>`--library-path` | `./library` | The library; may point straight at LANraragi's `content` |
| `LANRURUGI_THUMB_DIR`<br>`--thumb-dir` | `./thumb` | Thumbnail cache |
| `LANRURUGI_CACHE_DIR`<br>`--cache-dir` | `cache` next to the thumbnail directory | Data that can always be rebuilt: page fingerprints now, search indexes later, one subdirectory per feature. Safe to delete at any time and needs no backup, but mount it in a container deployment — otherwise it is rebuilt after every recreate (a first deep duplicate scan takes tens of minutes on a large library). New in beta.15 |
| `LANRURUGI_ACTIVITY_DIR` | `activity` under the thumbnail directory | Cold archive for activity records: entries past the retention window are written to `activity-YYYY-MM.jsonl.gz` (one per month) and then deleted from Redis. The window is set on the Activity page (default 30 days); unset keeps the archive next to the thumbnails |
| `LANRURUGI_DATA_DIR` | unset | Puts thumbnails, the cache, the Redis database, models, logs and the activity archive under one directory, so the container needs a single volume; it also overrides the per-path variables above (see below) |
| `LANRURUGI_TEMP_DIR`<br>`--temp-dir` | `./temp` | Upload staging, transcoding and render cache (the cache is bounded by `tempmaxsize`); a share import's partial files also live here, bounded only by free disk space. In a container, mount it from the host: otherwise large files land in the container's writable layer and an import's progress is lost when the container is recreated |
| `LANRURUGI_LOG_DIRECTORY`<br>`--log-dir` | `./log` | The categorised logs behind Settings → Logs |
| `LANRURUGI_PLUGINS_DIR`<br>`--plugins-dir` | `./plugins` | Plugin `.ts` files, namespaced by subdirectory |
| `LANRURUGI_STATIC_DIR`<br>`--static-dir` | unset | Built frontend. Unset serves the API only (the frontend runs from Vite's dev server during development) |
| `LANRURUGI_DOCS_DIR`<br>`--docs-dir` | unset | The documentation site, including the plugin SDK reference, served under `/docs` |

The native packages and the Docker image fill the last two themselves; set them only for your own
packaging or to relocate the files.

`LANRURUGI_DATA_DIR` is the container's "one directory for everything this instance keeps" switch:
with `/data`, thumbnails live in `/data/thumb`, the cache in `/data/cache`, Redis data in `/data/database` (the entrypoint
passes `--dir` to `redis-server`), models in `/data/models`, logs in `/data/log` and archived activity in `/data/activity`, so the compose
file only needs

```yaml
volumes:
  - ./data/manga:/home/koyomi/lanrurugi/content
  - ./data/lanrurugi:/data
environment:
  - LANRURUGI_DATA_DIR=/data
```

Setting it also makes the entrypoint **override** `LANRURUGI_THUMB_DIR`, `LANRURUGI_CACHE_DIR`,
`LANRURUGI_LOG_DIRECTORY`, `LANRURUGI_TEMP_DIR` and `LANRURUGI_ACTIVITY_DIR` with subdirectories of
`/data` (including the image's baked-in defaults), so never set those alongside it — they would be
overwritten, which is deliberate: half an instance following the new directory while the other half
stays on an old path is worse than not being able to override a single path.

**Unset, every path keeps exactly its previous default**, so existing deployments need no change (to switch one to a single directory, follow the [upgrade steps on the install page](../install/#moving-an-existing-deployment-to-one-data-directory-lanrurugi_data_dir): stop the container and move the data first);
mounting each path separately (thumbnails on the HDD, the database on an SSD) still works too.

### Filenames inside the library

Every archive LANrurugi writes is named after its content:
`<library>/<first two id chars>/<id>.<ext>`, with a `<id>.json` sidecar recording the original
filename, title and size (used to rebuild after a lost database). A download, upload or share
import therefore succeeds regardless of how long its filename is; the title comes from the original
filename with release markers such as `[中国翻訳]`/`[DL版]` stripped, and you can still edit `title`
on the edit page.

Your own files are never renamed: any catalogued archive that is not at `ab/{id}.ext` — one that
predates the upgrade, or one you later drop in over SMB, rsync or a plain copy — is moved into
`<library>/_byname/` together with its relative path on the next scan. Archives under `_byname/` are
addressed by filename and browse, read, search and download as before; `.patch.zip` files travel
with their archive. If the destination already holds a file, the move is skipped and reported
(`skipped_occupied`) rather than overwriting anything.

The library root is therefore LANrurugi's own; do not point other tools at the old paths directly
(paths under `_byname/` are stable and safe to point at).

### Logs

Logs go to **both stderr and files** by default, split by category into `general`, `shinobu`,
`plugins`, `redis` and `http` (the five files behind Settings → Logs); in the image they land in the
mounted `/log` directory.

Files roll over, so they do not grow for the life of the instance:

| Variable | Default | Meaning |
| --- | --- | --- |
| `LANRURUGI_LOG_MAX_FILE_MB` | `16` | Roll as soon as one file passes this size, without waiting for the next day |
| `LANRURUGI_LOG_MAX_FILES` | `3` | Files kept per category, including the one currently being written |

Both are also editable in **Settings → Background workers**; a saved change applies to the next
rollover, with no restart. Precedence: Settings, then the environment variables, then the built-in
defaults (the environment is a deploy-time default only).

The log directory has to live inside **something that survives the container**. The image writes to
`/log` by default (`LANRURUGI_LOG_DIRECTORY=/log` in the Dockerfile), so compose has to give it a
volume — mounting `./data/log:/log` is the simplest option. Alternatively point
`LANRURUGI_LOG_DIRECTORY` at a directory inside an existing mount (for example
`/home/koyomi/lanrurugi/database/log`): no extra mount point, at the cost of mixing logs into the
Redis data volume. Only logs left in the container's writable layer are lost on every
upgrade/recreate — a plain stop/start keeps them.

`general.log` is the active file; when the day changes (local time) or the size cap is crossed it is
renamed to `general-20251105.log`, or `general-20251105-2.log` if the same day rolls twice, and the
oldest files beyond the limit are deleted. Each category therefore keeps at most
`LANRURUGI_LOG_MAX_FILES` files, so all five together stay under
`5 × LOG_MAX_FILES × LOG_MAX_FILE_MB` (about 240 MB by default).

### Library scanning

| Variable | Default | Meaning |
| --- | --- | --- |
| `LANRURUGI_SCAN_CONCURRENCY` | half the cores (minimum 2) | How many archives the first full scan processes at once |

Scanning is CPU-heavy (decompress, hash, thumbnail). Too much concurrency saturates the machine and
makes the web UI unusable — the old default was `cores × 4` (48 parallel tasks on 12 cores), which
made a single page load take tens of seconds.

Lower it when the library is large and you want to keep using the instance while it scans:

```yaml
environment:
  - LANRURUGI_SCAN_CONCURRENCY=2
```

The scan uses its **own Redis connection pools**, sized from the concurrency above, so even a very
high setting cannot make an API request wait behind it for a connection — the other half of why
pages used to take tens of seconds.

The scan also **yields when the instance is busy**. It stops taking new work when either:

- a request arrived within the last 3 seconds, or
- the kernel reports I/O or CPU stalls — read from Linux's PSI (`/proc/pressure/{io,cpu}`), so a ZFS
  scrub, a backup or a neighbour container competing for the disks makes it back off too. Systems
  without PSI only use the request signal.

It never stops completely: **2 archives per minute get through regardless** (a fixed floor rate,
not a timeout). This can be turned off in Settings → "Background workers" → "Idle-time scanning".

## Deployment switches

| Variable | Default | Notes |
| --- | --- | --- |
| `LANRURUGI_FORCE_SECURE_COOKIES`<br>`--force-secure-cookies` | `false` | Adds `Secure` to both auth cookies. Turn it on only once HTTPS is in place, or a browser drops the cookies and login stops working |
| `LANRURUGI_DISABLE_UPDATE_CHECK`<br>`--disable-update-check` | `false` | Suppresses the frontend's new-version check |
| `LANRURUGI_DISABLE_FIRST_RUN_WIZARD`<br>`--disable-first-run-wizard` | `false` | The wizard never opens on its own and the settings page stops offering it. Accepts `1`/`0`, `yes`/`no`, `on`/`off`, `true`/`false` |
| `LANRURUGI_NO_WATCH`<br>`--no-watch` | `false` | Do not watch the library at startup (it can still be started later via `/shinobu/restart`) |
| `LANRURUGI_DENO_BIN`<br>`--deno-bin` | `deno` | Deno executable for plugin subprocesses; resolved from `PATH` by default |

## Optional components

The native packages already point at the files in their own directory, and so does the Docker image;
set these only to use a different copy.

| Variable | Notes |
| --- | --- |
| `LANRURUGI_PDFIUM_LIB` | PDFium shared library (a file, or a directory containing it) |
| `ORT_DYLIB_PATH` | ONNX Runtime shared library, used by OCR, erasing, translation and recommendations |
| `LANRURUGI_MANGA_OCR_MODEL_DIR` | Text-recognition model directory |
| `LANRURUGI_INPAINT_MODEL_DIR` | Erasing (inpainting) model directory |
| `LANRURUGI_BUBBLE_SEG_MODEL_DIR` | Speech-bubble segmentation model; without it translation erases text with rectangles |
| `LANRURUGI_GEOIP_DB_PATH` | GeoLite2-City database, default `/var/lib/GeoIP/GeoLite2-City.mmdb`. A missing file only means activity entries carry no geo data |

## Resources and external services

| Variable | Default | Notes |
| --- | --- | --- |
| `LANRURUGI_BOOK_MAX_WORKERS` | 30% of cores (at least 1) | Number of e-book render subprocesses. Each is a whole process holding PDFium/DjVu state, so a memory-constrained host may want fewer |
| `LANRURUGI_GITHUB_TOKEN` | unset | Only used to raise the GitHub API rate limit during the version check (60 requests/hour anonymously) |
| `DEEPSEEK_API_KEY` | unset | Fallback when no key is set in the settings page, handy for injecting one from Compose |

## Everything else

`LANRURUGI_TRACKER_DSN`, `LANRURUGI_TRACES_SAMPLE_RATE` and `LANRURUGI_SOURCEMAPS_DIR` cover error
reporting and stack-trace symbolication; they matter only when collecting diagnostics for a bug
report against the project.

The remaining `LANRURUGI_*` variables (`LANRURUGI_TELEMETRY_*`, `LANRURUGI_SHARE_NODE_DATA`,
`LANRURUGI_PLUGIN_CONVERTER_BIND` and friends) serve the project's own infrastructure components and
never need setting on a normal deployment; `LANRURUGI_TEST_*` and `TEST_REAL_*` only matter when
running the test suite.

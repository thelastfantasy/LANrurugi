---
title: Native install (Linux / macOS / FreeBSD)
description: Run LANrurugi directly on Linux, an Apple Silicon Mac or FreeBSD, without containers.
---

Besides the [Docker image](../install/), every release ships native packages for:

| Package | Systems |
| --- | --- |
| `lanrurugi-<version>-linux-x86_64.tar.gz` | 64-bit Linux with glibc 2.35 or newer (Debian 12, Ubuntu 22.04, Fedora 36, Arch, …) |
| `lanrurugi-<version>-linux-aarch64.tar.gz` | ARM64 Linux, same baseline (e.g. Raspberry Pi 5, ARM servers) |
| `lanrurugi-<version>-macos-arm64.tar.gz` | Apple Silicon Macs, macOS 13 or newer |
| `lanrurugi-<version>-freebsd-x86_64.tar.gz` | FreeBSD 14 |

> The FreeBSD package was paused from 1.0.0-beta.9 to 1.0.0-beta.22 (FreeBSD's package branches had no
> `onnxruntime` for a while) and is back from 1.0.0-beta.23.

Download them from the GitHub [Releases](https://github.com/thelastfantasy/LANrurugi/releases) page;
`SHA256SUMS` lists every file's checksum.

On Windows, use Docker Desktop.

## One-line install (recommended)

```sh
curl -fsSL https://lrrg.dev/install.sh | sh
```

The script:

1. picks the package for your system and architecture and verifies its checksum;
2. installs the dependencies with your package manager (Redis, Deno, DjVuLibre, fonts; on Debian,
   Ubuntu and Fedora, Deno is downloaded into the program folder instead);
3. unpacks to `/opt/lanrurugi/<version>` with `/opt/lanrurugi/current` pointing at it (macOS:
   `~/.local/opt/lanrurugi`);
4. installs and starts the service and Redis, with data in `/var/lib/lanrurugi` (macOS: `~/LANrurugi`);
5. runs the install check and tells you which address to open.

It asks once before installing dependencies. Options go after `sh -s --`:

```sh
curl -fsSL https://lrrg.dev/install.sh | sh -s -- --library /srv/manga --port 8080 --yes
```

| Option | Effect |
| --- | --- |
| `--library <dir>` | library folder (default `<data-dir>/content`; first install only) |
| `--port <port>` | listening port (default 3000; first install only) |
| `--data-dir <dir>`, `--prefix <dir>` | data folder, program folder |
| `--with-models` | also download the page translation models (a few hundred MB) |
| `--version <version>` | install a specific version (default: the newest, betas included) |
| `--no-deps`, `--no-service` | skip dependencies; unpack only, no service |
| `--yes` | install dependencies without asking |

**Upgrading**: run the same command again. Data, settings and downloaded models carry over; the
previous version stays under `/opt/lanrurugi/` for a rollback.

## Install check

```sh
/opt/lanrurugi/current/bin/lanrurugi-server doctor
```

It lists, item by item, whether the database is reachable, the data directories, the listening port,
and every optional component (plugins, PDF, DjVu, translation models, fonts, certificates). Anything
missing comes with the command that installs it on this machine. It exits with 1 when a required
item fails. To check with the service's own settings, load them first:

```sh
sudo sh -c 'set -a; . /var/lib/lanrurugi/lanrurugi.env; /opt/lanrurugi/current/bin/lanrurugi-server doctor'
```

## Manual install

Without the script, follow these steps.

### 1. Install the prerequisites

The database server, plugin runtime, DjVu tools and fonts come from your system's package manager
and are not in the package:

| | Debian / Ubuntu | Fedora | Arch | macOS (Homebrew) | FreeBSD |
| --- | --- | --- | --- | --- | --- |
| Redis 7.4 or newer | `apt install redis-server` ¹ | `dnf install redis` ² | `pacman -S redis` | `brew install redis` | `pkg install redis` |
| Deno (plugins) | [install script](https://deno.com) | [install script](https://deno.com) | `pacman -S deno` | `brew install deno` | `pkg install deno` |
| DjVu books | `apt install djvulibre-bin` | `dnf install djvulibre` | `pacman -S djvulibre` | `brew install djvulibre` | `pkg install djvulibre` |
| CJK fonts (text books) | `apt install fonts-noto-cjk` | `dnf install google-noto-serif-cjk-fonts google-noto-sans-cjk-fonts` | `pacman -S noto-fonts-cjk` | built in | `pkg install noto-serif-sc noto-sans-sc noto-serif-jp noto-sans-jp` |
| Colour emoji font (text books) | `apt install fonts-noto-color-emoji` | `dnf install google-noto-color-emoji-fonts` | `pacman -S noto-fonts-emoji` | built in | `pkg install noto-emoji` |
| Archive codecs | built in | built in | built in | `brew install xz lz4 zstd` | `pkg install lz4 zstd` |
| PDF books | bundled | bundled | bundled | bundled | `pkg install pdfium` |
| OCR, translation, recommendations | bundled | bundled | bundled | bundled | `pkg install onnxruntime` |
| CA certificates (HTTPS) | `apt install ca-certificates` ³ | built in | built in | built in | `pkg install ca_root_nss` |

¹ Debian 12 ships Redis 7.0, which is fine for a new library; reusing data from a Docker deployment
needs 7.4 or newer (use the redis.io repository).
² Recent Fedora installs Valkey, a Redis-compatible server. It is fine for a new library but cannot
open data files written by Redis 7.4.
³ Minimal systems (slim containers, VMs) may lack them. It still runs without: when no system
certificates are found, HTTPS falls back to the Mozilla roots built into the binary, which the startup
log reports as `tls_roots=bundled`. System certificates follow your OS's updates and also trust any
certificate you add yourself.

### 2. Unpack and start

```sh
tar -xzf lanrurugi-<version>-<platform>.tar.gz
cd lanrurugi-<version>-<platform>
redis-server --daemonize yes      # or enable your system's Redis service
./bin/lanrurugi-server serve \
  --library-path ~/manga \
  --thumb-dir ~/.local/share/lanrurugi/thumb \
  --cache-dir ~/.local/share/lanrurugi/cache \
  --temp-dir ~/.local/share/lanrurugi/temp \
  --log-dir ~/.local/share/lanrurugi/log
```

Then open `http://<your machine>:3000`. The first-run wizard changes the default password, takes the
API key for the AI features and can import a LANraragi backup.

The web interface, plugins, documentation, bundled libraries and models are found relative to the
program itself, so the package works wherever you unpack it. It connects to
`redis://127.0.0.1:6379` by default; change that with `--redis-url` or `LANRURUGI_REDIS_URL`.

It listens on `[::]:3000` by default — one dual-stack socket, IPv4 and IPv6 alike (falling back to
`0.0.0.0` on a host without IPv6). Change that with `--bind` or `LANRURUGI_BIND`; the value is a whole
`address:port`: `0.0.0.0:8080` for all IPv4 interfaces, `127.0.0.1:3000` for loopback alone behind a
reverse proxy. A bare port is not accepted.

### 3. Translation models (optional)

```sh
./fetch-models.sh                  # text recognition and removal, several hundred MB
./fetch-models.sh --with-bubbles   # also builds the speech-bubble model (needs uv)
```

The library and reader work without them; without the bubble model, translation erases text with
rectangles.

### 4. Run as a service

```sh
sudo ./install-service.sh /var/lib/lanrurugi   # Linux (systemd), FreeBSD (rc.d)
./install-service.sh ~/LANrurugi                # macOS (launchd, current user)
```

The script creates the data directories and `lanrurugi.env` (library location, Redis URL, port),
installs the service definition for your system and prints the command that starts it. To change the
listen address, edit `LANRURUGI_BIND` in that file and restart the service. Add `--print` to see the
generated definition without installing it.

## Moving from a Docker deployment

Reuse the container's mounted directories: `content` as the library, `thumb` as the
thumbnail directory and `cache` as the cache directory (optional — it is rebuilt if missing). Give the `database` directory to a Redis 7.4+ configured like
`service/redis.conf.example` (its `dir` pointing there, port 16379), and set `LANRURUGI_REDIS_URL` to
`redis://127.0.0.1:16379`.

## Features by platform

| Feature | Linux | macOS | FreeBSD |
| --- | --- | --- | --- |
| Library, reader, search, archives | ✓ | ✓ | ✓ |
| PDF / DjVu / EPUB / MOBI / FB2 / TXT | ✓ | ✓ | ✓ (PDF needs the `pdfium` package) |
| Plugins, downloads, subscriptions | ✓ | ✓ | ✓ |
| Recommendations, OCR, in-page translation | ✓ | ✓ (CPU) | ✓ (CPU; needs the `onnxruntime` package) |
| GPU-accelerated inference | ✓ (as in the Docker image) | — | — |

When an optional component is missing the server still starts; its start-up log prints
`optional components` and `some features are unavailable on this system`, naming what is missing and
which features it affects, and those features report the reason when used.

## Platforms not supported yet

- **Windows**: use Docker Desktop.
- **Intel Macs, other BSDs, musl distributions (e.g. Alpine)**: no packages; musl distributions can
  use the Docker image.
- **HarmonyOS / OpenHarmony**: not supported. Apps there run in a sandbox with no supported way to keep
  a server running in the background, and none of Redis, Deno, PDFium or ONNX Runtime has a HarmonyOS
  build. The realistic route is a separate HarmonyOS reader app that connects to an existing
  LANrurugi server, rather than running the server on the device.

# syntax=docker/dockerfile:1
#
# Multi-stage build per constitution Technology Stack Constraints: Debian bookworm-slim runtime
# (glibc, required by the official Deno distribution — Principle IV), a pinned-version Deno binary
# copied in (never `curl | sh`), fonts-noto-cjk and fonts-noto-color-emoji bundled for correct CJK and emoji text rasterization, and a
# release build of the single `lanrurugi-server` binary serving the built frontend as static assets
# (Principle III — one deployable).

ARG RUST_VERSION=1.100.0
ARG NODE_VERSION=26.13.0
ARG DENO_VERSION=2.9.8
ARG PNPM_VERSION=12.16.1
ARG REDIS_VERSION=8.2.1
# GPU EP integration (issue #103) — this project's own `Dockerfile.dev` already made this same
# choice for the dev image; production defaults to the plain CPU-only image (unchanged behavior,
# ~430MB smaller, no NVIDIA Container Toolkit/driver prerequisite on the host) and opts into the
# NVIDIA CUDA variant only via `--build-arg LANRURUGI_RUNTIME_BASE=runtime-base-gpu` (selects the
# `runtime-base-gpu` stage below instead of `runtime-base-cpu` — Docker's `FROM ${ARG}` syntax can
# only select between whole named stages, not branch on a boolean inside a single stage, hence the
# two full candidate stages rather than one conditionally-configured one). Either way, the CUDA
# execution provider itself is always attempted-then-CPU-fallback at the *code* level
# (`build_session_with_gpu_fallback` in `lanrurugi-ocr`/`lanrurugi-inpaint`) — this ARG only
# controls whether the CUDA runtime libraries and ORT's CUDA provider plugin are even present in
# the image for that code to find; the GPU variant still runs fine on a host with no GPU at all
# (`ep::CUDA::default().is_available()` returns `Ok(false)`, same CPU fallback path either way),
# it's just needlessly larger for that case.
ARG LANRURUGI_RUNTIME_BASE=runtime-base-cpu

FROM rust:${RUST_VERSION}-slim-bookworm AS rust-builder
WORKDIR /build
# cmake + libclang-dev build `libarchive2-sys` (bundles libarchive's C source, built via CMake,
# bindgen needs libclang — see `crates/lanrurugi-scanner/src/archive_format.rs`); the zlib1g-dev/
# libbz2-dev/liblzma-dev/libzstd-dev/liblz4-dev/libxml2-dev/libacl1-dev set are what libarchive
# itself links against (matches `Dockerfile.build`'s dev image, which needs the same set).
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config \
        libssl-dev \
        make \
        gcc \
        g++ \
        cmake \
        libclang-dev \
        zlib1g-dev \
        libbz2-dev \
        liblzma-dev \
        libzstd-dev \
        liblz4-dev \
        libxml2-dev \
        libopenjp2-7-dev \
        libacl1-dev \
        nasm \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The chapter preset codes the frontend and `lanrurugi-core::toc_codes` share.
COPY apps/frontend/src/lib/toc-codes.json ./apps/frontend/src/lib/toc-codes.json
# `[patch.crates-io]` points at these forked crates (022), so cargo refuses to resolve the
# workspace without them (`patch location ... does not contain packages matching`).
COPY vendor ./vendor
# Both build-time values are declared here rather than at the top of the stage: the git sha changes
# every commit, and an `ARG` invalidates every layer after it — placed above the `apt-get` they
# forced a full toolchain-dependency reinstall on every cached rebuild (2026-11-01).
ARG LANRURUGI_GIT_SHA=unknown
# The maintainer's own tracker DSN for diagnostics forwarding (specs/018). Empty by default: an
# image built without it never forwards anything, and an instance that configures its own DSN in
# the settings always wins over this. CI passes it from a repository secret.
ARG LANRURUGI_TRACKER_DSN=
# The `release` a tracker groups by; a release build passes `lanrurugi@1.2.0`, a local build leaves
# it empty and the binary falls back to its git SHA.
ARG LANRURUGI_RELEASE=
ENV LANRURUGI_GIT_SHA=${LANRURUGI_GIT_SHA}
ENV LANRURUGI_RELEASE=${LANRURUGI_RELEASE}
ENV LANRURUGI_TRACKER_DSN=${LANRURUGI_TRACKER_DSN}
# Every binary the server spawns at runtime, not just the ones on the main paths: leaving
# `lanrurugi-embed-worker` and `lanrurugi-gpu-worker` out here is what shipped beta.1/beta.2 images
# where recommendations, AI grouping and local translation silently did nothing (the spawn fails
# with `BinaryNotFound`, the call sites swallow it, and the UI shows an empty list rather than an
# error). `scripts/check-image-binaries.sh` now fails a PR that lets the two lists drift apart
# again, and release.yml runs the built image once to confirm all four are executable.
RUN cargo build --release -p lanrurugi-server -p lanrurugi-book-worker \
    -p lanrurugi-embed-worker -p lanrurugi-gpu-worker -p lanrurugi-egress
# The API reference document, generated from the crate source already copied above. Built here
# rather than in the docs stage because the generator is Rust: it parses the API crate's route
# registrations, which is exactly the source this stage has. `docs/api/` (the vendored upstream
# document and the hand-written sidecar) is the generator's other input, so it is copied in too.
COPY docs/api ./docs/api
RUN cargo run --release -p lanrurugi-api-docgen -- --output /build/openapi.json
# Third-party notices (scripts/third-party-licenses.mjs): the crate list, plus every crate's license
# and NOTICE files copied out under /licenses-src/<original path>, so the Node stage that writes the
# file needs neither cargo nor the whole registry.
RUN cargo metadata --format-version 1 --locked > /build/cargo-metadata.json \
    && grep -o '"manifest_path":"[^"]*"' /build/cargo-metadata.json | sed 's/^"manifest_path":"//; s#/Cargo.toml"$##' \
    | sort -u | while read -r dir; do \
        for f in "$dir"/[Ll][Ii][Cc][Ee][Nn][CcSs][Ee]* "$dir"/[Cc][Oo][Pp][Yy][Ii][Nn][Gg]* "$dir"/[Nn][Oo][Tt][Ii][Cc][Ee]*; do \
            [ -f "$f" ] && mkdir -p "/licenses-src$dir" && cp "$f" "/licenses-src$dir/"; \
        done; \
        if [ -d "$dir/LICENSES" ]; then mkdir -p "/licenses-src$dir" && cp -R "$dir/LICENSES" "/licenses-src$dir/"; fi; \
    done; mkdir -p /licenses-src

FROM node:${NODE_VERSION}-slim AS frontend-builder
ARG PNPM_VERSION
WORKDIR /build
# `node:*-slim` stopped bundling `corepack` (unbundled from Node itself in v25), so the old
# `corepack enable && corepack prepare pnpm@…` failed the whole image build with a bare
# "corepack: not found" (2026-11-02). npm is still in the image; install pnpm directly.
RUN npm install -g pnpm@${PNPM_VERSION} --no-fund --no-audit
COPY pnpm-workspace.yaml pnpm-lock.yaml ./
COPY apps/frontend ./apps/frontend
# `apps/docs-site/package.json` is copied even though this stage never builds the docs: it is a member of
# the pnpm workspace (`pnpm-workspace.yaml`), and pnpm's `--frozen-lockfile` check needs every
# workspace member's manifest present to resolve the workspace at all.
COPY apps/docs-site/package.json ./apps/docs-site/package.json
RUN pnpm install --frozen-lockfile --filter lanrurugi-frontend
RUN pnpm --filter lanrurugi-frontend run build

FROM frontend-builder AS third-party-licenses
COPY scripts/third-party-licenses.mjs ./scripts/
COPY LICENSE-MIT LICENSE-APACHE ./
COPY --from=rust-builder /build/cargo-metadata.json /build/cargo-metadata.json
COPY --from=rust-builder /licenses-src /licenses-src
RUN node scripts/third-party-licenses.mjs --out /build/THIRD_PARTY_LICENSES.txt \
    --cargo-metadata /build/cargo-metadata.json --path-map /=/licenses-src

# Official Deno "bin" image variant exists specifically to be copied from in multi-stage builds —
# a pinned tag, never `latest` and never an unverified installer script (Principle IV). It's just
# the `/deno` binary with no shell (nothing else `RUN`s in this stage), so `docs-builder` below
# copies it into a real shell-having image rather than trying to `RUN deno doc` here directly.
FROM docker.io/denoland/deno:bin-${DENO_VERSION} AS deno-bin

# Source of the bundled `redis-server`/`redis-cli` binaries for the `runtime` stage below — the
# official image's own `-bookworm` variant (Debian/glibc, not `-alpine`/musl, to link cleanly
# against the same runtime's glibc) at the exact version Redis data in this project has already
# been written with (`7.4.9`; Debian bookworm's own `apt` package is a much older `7.0.15`, which
# cannot read the newer on-disk RDB/AOF format version 7.4.9 writes — verified the hard way, not
# a hypothetical: pointing this project's real recovered data at a 7.0.15 binary failed outright
# with "Can't handle RDB format version 12").
FROM docker.io/library/redis:${REDIS_VERSION}-bookworm AS redis-bin

# Plugin-authoring SDK reference (`mise run plugin-sdk-docs`'s own build-time equivalent) — built
# fresh from this exact image's own copy of the source `.ts` files, never copied in from a
# developer's possibly-stale local `target/plugin-sdk-docs/` (gitignored, never committed). Same
# runtime dependency set as the `runtime` stage below since it's the identical `deno` binary, just
# used here to generate a static site instead of dispatching plugin calls.
# Phase 2 on-page manga translation (specs/004-ocr-manga-translation T004): fetches the
# Apache-2.0 `manga-ocr` recognition model in its own stage so the ~460MB download is cached
# independently of the Rust/frontend builds and never re-runs when only code changes. Detection
# models are not fetched here — `oar-ocr` manages those itself (research.md §1).
# 7-Zip (`7zz`) to join and extract multi-part or password-protected downloads (039), which
# libarchive cannot read. Version and checksums are pinned in scripts/fetch-7zip.sh.
FROM debian:bookworm-slim AS sevenzip
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl xz-utils \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/fetch-7zip.sh /tmp/fetch-7zip.sh
RUN sh /tmp/fetch-7zip.sh "${TARGETARCH:-amd64}" /opt/7zip

# PDFium (Chromium's PDF engine) for `lanrurugi-book-worker`, which loads it at runtime from
# `LANRURUGI_PDFIUM_LIB`. Version and checksums are pinned in scripts/fetch-pdfium.sh.
FROM debian:bookworm-slim AS pdfium
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/fetch-pdfium.sh /tmp/fetch-pdfium.sh
RUN sh /tmp/fetch-pdfium.sh "${TARGETARCH:-amd64}" /opt/pdfium

# ONNX Runtime CPU for the embedding, OCR and inpaint models (`ort`'s `load-dynamic`). Version and
# checksums are pinned in scripts/fetch-onnxruntime.sh, which the native packages use too: upstream's
# release URLs answer 404 since 2026-11, and a mirror is only safe with the checksum check.
FROM debian:bookworm-slim AS onnxruntime
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/fetch-onnxruntime.sh /tmp/fetch-onnxruntime.sh
RUN sh /tmp/fetch-onnxruntime.sh "${TARGETARCH:-amd64}" /opt/onnxruntime

FROM debian:bookworm-slim AS ocr-model
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY scripts/fetch-ocr-model.sh ./
RUN chmod +x fetch-ocr-model.sh && ./fetch-ocr-model.sh /models/manga-ocr

# `lanrurugi-inpaint`'s LaMa model, same own-stage-for-caching reasoning as `ocr-model` above (a
# ~200MB download that shouldn't re-run on every code change). Missing this stage's output is not
# fatal at runtime — `TranslationRuntime::get()` degrades to the pre-inpainting flat-fill/outline-
# stroke compositing when the model directory isn't found — but it IS bundled into the default
# image here, same as the OCR model, so a fresh deployment gets the improved compositing without
# any extra manual step.
FROM debian:bookworm-slim AS inpaint-model
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY scripts/fetch-inpaint-model.sh ./
RUN chmod +x fetch-inpaint-model.sh && ./fetch-inpaint-model.sh /models/inpaint

# `lanrurugi-ocr::bubble_segment`'s YOLO11n-seg model — unlike `ocr-model`/`inpaint-model` above,
# this one isn't a plain download: the upstream repo only publishes Ultralytics `.pt` weights, so
# `fetch-bubble-seg-model.sh` converts to ONNX itself via a throwaway `uv`-managed Python venv (see
# that script's own docs on why, and on what's actually pinned/reproducible about this step versus
# a plain checksummed download). `uv`'s official installer needs no system Python-dev package.
# Missing this stage's output is not fatal at runtime, same as `inpaint-model` — `inpainter` (when
# itself available) just falls back to plain rectangular erasure instead of a bubble's real outline.
FROM debian:bookworm-slim AS bubble-seg-model
# `ultralytics` imports `cv2`, and the `opencv-python` wheel it pulls links libGL/libxcb even though
# the export never opens a window: without these the script died at import with
# "libxcb.so.1: cannot open shared object file" (2026-11-02).
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        libgl1 \
        libglib2.0-0 \
        libxcb1 \
    && rm -rf /var/lib/apt/lists/*
RUN curl -LsSf https://astral.sh/uv/install.sh | sh
ENV PATH="/root/.local/bin:${PATH}"
WORKDIR /build
COPY scripts/fetch-bubble-seg-model.sh ./
RUN chmod +x fetch-bubble-seg-model.sh && ./fetch-bubble-seg-model.sh /models/bubble-seg

# The documentation site, built with `base: /docs/` — the sub-path `LANRURUGI_DOCS_DIR` already
# mounts, so a self-hoster reads the whole site (guides, plugin SDK reference, API reference) from
# their own instance with no internet access. The runtime image receives only `dist/`: Node, pnpm
# and Deno are build-time here, exactly as they are for the frontend stage.
# The telemetry dashboard (`telemetry/ui`, Svelte + Vite). Its own stage rather than part of
# `frontend-builder`: separate package, separate lockfile, and the application image never needs it.
FROM node:${NODE_VERSION}-slim AS telemetry-ui
WORKDIR /ui
COPY telemetry/ui/package.json telemetry/ui/package-lock.json ./
RUN npm ci --no-fund --no-audit
COPY telemetry/ui ./
RUN npm run build

FROM node:${NODE_VERSION}-slim AS docs-builder
ARG PNPM_VERSION
# Same corepack removal as `frontend-builder` above.
RUN npm install -g pnpm@${PNPM_VERSION} --no-fund --no-audit
# Deno is needed only for `deno doc`; copied from the pinned `bin` variant image rather than
# installed (Principle IV — a pinned tag, never an unverified installer).
COPY --from=deno-bin /deno /usr/local/bin/deno
WORKDIR /build
COPY pnpm-workspace.yaml pnpm-lock.yaml ./
COPY apps/frontend/package.json ./apps/frontend/package.json
COPY apps/docs-site/package.json ./apps/docs-site/package.json
RUN pnpm install --frozen-lockfile --filter lanrurugi-docs
COPY apps/docs-site ./apps/docs-site
# `astro.config.mjs` reads the workspace version out of this manifest (the header's version picker
# shows it), so the stage needs the one file, not the workspace it describes. Without it the whole
# image build died on `ENOENT: no such file or directory, open '/build/Cargo.toml'`.
COPY Cargo.toml ./Cargo.toml
# The API reference's tag names and translations live with the project docs, not the site.
COPY docs/api ./docs/api
COPY scripts/normalize-sdk-doc-json.mjs ./scripts/normalize-sdk-doc-json.mjs
# Plugin SDK sources, including `plugins/legacy-globals.d.ts` — without it `deno doc` silently drops
# every host-args type and `PluginErrorException` from the output (see `mise run docs-sdk`'s comment).
COPY crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts crates/lanrurugi-plugin/dispatcher/dispatcher.ts ./sdk-src/
COPY plugins/legacy-globals.d.ts ./sdk-src/
# `prepare-static-assets.mjs` copies this into the site's `public/`, so the docs stage needs it — the
# rest of the frontend is not part of this stage (and `.dockerignore` keeps its build output out).
COPY apps/frontend/public/favicon.svg ./apps/frontend/public/favicon.svg
# Generated by the Rust stage from the same revision, never copied in from a developer's local
# `apps/docs-site/public/` (gitignored, and possibly stale relative to this build's own source).
COPY --from=rust-builder /build/openapi.json ./apps/docs-site/public/openapi.json
# The three deliverables are built separately and then *composed* under one `/docs` tree here, which
# is the opposite of how they are published: three Cloudflare Pages projects, each serving one of
# these directories at a domain root. Composing them in the image is what keeps `/docs/sdk/` and
# `/docs/swagger/` working for offline NAS reading without teaching the docs site's own build about
# either sibling (it reaches the SDK through `DOCS_SDK_URL`, which is `/docs/sdk/` for this mount).
RUN deno doc --html --name="LANrurugi Plugin SDK" --output=./apps/docs-site/dist-sdk \
        sdk-src/plugin-sdk.ts sdk-src/dispatcher.ts sdk-src/legacy-globals.d.ts \
 && deno doc --json sdk-src/plugin-sdk.ts sdk-src/dispatcher.ts sdk-src/legacy-globals.d.ts \
      | node scripts/normalize-sdk-doc-json.mjs . > ./apps/docs-site/dist-sdk/plugin-sdk.json \
 && SDK_DOCS_URL=/docs/ node apps/docs-site/scripts/theme-sdk.mjs ./apps/docs-site/dist-sdk \
 && pnpm --filter lanrurugi-docs run build:swagger \
 && DOCS_BASE=/docs/ DOCS_SDK_URL=/docs/sdk/ pnpm --filter lanrurugi-docs run build \
 && mkdir -p /build/docs \
 && cp -a ./apps/docs-site/dist/. /build/docs/ \
 && cp -a ./apps/docs-site/dist-sdk /build/docs/sdk \
 && cp -a ./apps/docs-site/dist-swagger /build/docs/swagger

FROM debian:bookworm-slim AS runtime
# Set by BuildKit per target platform; picks the matching prebuilt ONNX Runtime and geoipupdate.
ARG TARGETARCH
# Reading archives (incl. RAR5/7z/LZH) needs no external program: libarchive is linked in statically
# (see `crates/lanrurugi-scanner/src/archive_format.rs` + `Dockerfile.build`). The one exception is
# 039's joining/extracting of multi-part or encrypted downloads, done by the bundled 7-Zip (`7zz`,
# from the `sevenzip` stage). The old `unrar-free` stays gone: its getopt CLI never accepted the
# RARLAB `lb`/`p -inul` flags the previous shell-out used.
#
# `redis-server`/`redis-cli` are bundled into this same image/container, matching legacy
# LANraragi's own real single-container deployment convention (verified against
# tools/Documentation/installing-lanraragi/docker.md: one `difegue/lanraragi` container, three
# bind mounts under `/home/koyomi/lanraragi/{content,thumb,database}` — no separate Redis
# container in their own documented `docker run`/`docker-compose.yml` examples) — not a
# split-into-two-services topology. Copied from the `redis-bin` stage above (not installed via
# `apt`) — see that stage's own doc comment for why (Debian bookworm's own package is a much
# older, on-disk-format-incompatible 7.0.15).
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
        fonts-noto-cjk \
        fonts-noto-color-emoji \
        djvulibre-bin \
        libstdc++6 \
        zlib1g \
        libbz2-1.0 \
        liblzma5 \
        libzstd1 \
        liblz4-1 \
        libxml2 \
        libopenjp2-7 \
        libacl1 \
        libssl3 \
    && rm -rf /var/lib/apt/lists/*

# 039: 7-Zip on the PATH (`lanrurugi-unpack` finds `7zz` there), with its license.
COPY --from=sevenzip /opt/7zip/7zz /usr/local/bin/7zz
COPY --from=sevenzip /opt/7zip/License.txt /usr/local/share/doc/7zip/License.txt

COPY --from=deno-bin /deno /usr/local/bin/deno
COPY --from=redis-bin /usr/local/bin/redis-server /usr/local/bin/redis-cli /usr/local/bin/
# Their license texts, taken from the same upstream tags as the pinned versions above: bump
# packaging/licenses/ together with REDIS_VERSION / DENO_VERSION.
COPY packaging/licenses/redis /usr/local/share/doc/redis
COPY packaging/licenses/deno /usr/local/share/doc/deno
COPY --from=rust-builder /build/target/release/lanrurugi-server /usr/local/bin/lanrurugi-server
# LD_PRELOAD shim for the Deno plugin dispatcher (see `lanrurugi-egress`); the pool looks for it
# next to the server binary.
COPY --from=rust-builder /build/target/release/liblanrurugi_egress.so /usr/local/bin/liblanrurugi_egress.so
COPY --from=rust-builder /build/target/release/lanrurugi-book-worker /usr/local/bin/lanrurugi-book-worker
# Spawned on demand next to the server (`embed_worker_client` / `gpu_worker_client` look for them in
# the running executable's own directory) — see the `cargo build` comment above.
COPY --from=rust-builder /build/target/release/lanrurugi-embed-worker /usr/local/bin/lanrurugi-embed-worker
COPY --from=rust-builder /build/target/release/lanrurugi-gpu-worker /usr/local/bin/lanrurugi-gpu-worker
# E-book support: the worker subprocess sits next to `lanrurugi-server` (the client looks for it
# there), PDFium beside it with its BSD license and third-party notices; DjVuLibre's tools come from
# apt (`djvulibre-bin`) and are run as separate programs (GPL, not linked).
COPY --from=pdfium /opt/pdfium/lib/libpdfium.so /usr/local/lib/libpdfium.so
COPY --from=pdfium /opt/pdfium/LICENSE /usr/local/share/doc/pdfium/LICENSE
COPY --from=pdfium /opt/pdfium/licenses /usr/local/share/doc/pdfium/licenses
ENV LANRURUGI_PDFIUM_LIB=/usr/local/lib/libpdfium.so

# MaxMind's own `geoipupdate` CLI — not in Debian bookworm's apt repos at all (confirmed: neither
# the base repo nor `bookworm-backports` carries it), so this installs the official `.deb` release
# directly from GitHub, the same "official upstream release artifact, not a distro repackage"
# pattern this Dockerfile already uses for `redis-server`/ONNX Runtime above. Pinned to a specific
# version (not "latest") for reproducible builds — bump deliberately, not silently on every
# rebuild. `docker-entrypoint.sh` runs this at container start (best-effort, skipped without
# LANRURUGI_GEOIP_ACCOUNT_ID/LANRURUGI_GEOIP_LICENSE_KEY) to fetch/refresh the GeoLite2-City
# database `lanrurugi_api::geoip` reads — installing the CLI here is required either way; the
# database itself is never baked into the image (MaxMind's license forbids redistributing it, and
# it needs a free MaxMind account's own credentials to fetch at all).
ARG GEOIPUPDATE_VERSION=8.0.0
RUN curl -fsSL -o /tmp/geoipupdate.deb \
        https://github.com/maxmind/geoipupdate/releases/download/v${GEOIPUPDATE_VERSION}/geoipupdate_${GEOIPUPDATE_VERSION}_linux_${TARGETARCH:-amd64}.deb \
    && dpkg -i /tmp/geoipupdate.deb \
    && rm -f /tmp/geoipupdate.deb

# ONNX Runtime CPU (`libonnxruntime.so` and its soname links), loaded at run time via `ort`'s
# `load-dynamic`; fetched and verified in the `onnxruntime` stage above.
COPY --from=onnxruntime /opt/onnxruntime/lib/ /usr/local/lib/
COPY --from=onnxruntime /opt/onnxruntime/LICENSE /opt/onnxruntime/ThirdPartyNotices.txt /usr/local/share/doc/onnxruntime/
RUN ldconfig
# `manga-ocr` recognition model — matches `lanrurugi-ocr::model_discovery`'s container candidate
# path, so no env var is needed in the default image.
COPY --from=ocr-model /models/manga-ocr /app/models/manga-ocr
# LaMa inpainting model — matches `lanrurugi-inpaint::model_discovery`'s container candidate path.
COPY --from=inpaint-model /models/inpaint /app/models/inpaint
# Bubble segmentation model — matches `lanrurugi-ocr::bubble_segment::model_discovery`'s container
# candidate path.
COPY --from=bubble-seg-model /models/bubble-seg /app/models/bubble-seg
COPY --from=frontend-builder /build/apps/frontend/dist /usr/local/share/lanrurugi/frontend
COPY LICENSE-MIT LICENSE-APACHE /usr/local/share/doc/lanrurugi/
COPY --from=third-party-licenses /build/THIRD_PARTY_LICENSES.txt /usr/local/share/doc/lanrurugi/
# Source maps for diagnostics symbolication (specs/018, research.md §7). They are built (hidden, so
# no `sourceMappingURL` is served) and deliberately moved out of the static tree: the static handler
# must never serve them, and nothing ships them to a user — the server resolves a frame against its
# own release's maps and puts only the resolved line in a bundle.
RUN mkdir -p /usr/local/share/lanrurugi/sourcemaps/${LANRURUGI_GIT_SHA} \
    && mv /usr/local/share/lanrurugi/frontend/assets/*.map \
          /usr/local/share/lanrurugi/sourcemaps/${LANRURUGI_GIT_SHA}/ 2>/dev/null || true
# Bakes in whatever converted `.ts` plugins live in the repo's `./plugins/` at build time.
# `discover_namespaces` in `lanrurugi-api::plugins` recursively scans this directory (e.g.
# `plugins/metadata/ehentai.ts` → namespace-path `metadata/ehentai`), so category subfolders and
# the `custom/` upload destination are both picked up. This is the *default*; it's still a plain
# directory under `LANRURUGI_PLUGINS_DIR`, so a deployment can override it with
# `-v host/path:/plugins` + `-e LANRURUGI_PLUGINS_DIR=/plugins` to use a different set without
# rebuilding the image.
COPY plugins /usr/local/share/lanrurugi/plugins
# The documentation, served at `/docs` (`build_app`'s own docs): the guides and per-group API
# reference at `/docs`, the Swagger UI over the same document at `/docs/swagger`, and the
# plugin-authoring SDK reference at `/docs/sdk` — all built with `base: /docs/` for this mount.
# Not needed by the instance itself to function (unlike the frontend/plugins above), which is why a
# missing build here only costs the reader the offline copy.
COPY --from=docs-builder /build/docs /usr/local/share/lanrurugi/docs

# Bundled Redis's own config (see redis.conf's doc comment) + the supervisor script that starts
# both processes in this one container (see scripts/docker-entrypoint.sh's own doc comment for why
# it's a plain trap-based wrapper rather than a real init system like legacy's s6-overlay).
COPY redis.conf /etc/lanrurugi/redis.conf
COPY scripts/docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod +x /usr/local/bin/docker-entrypoint.sh \
    && mkdir -p /home/koyomi/lanrurugi/content /home/koyomi/lanrurugi/thumb /home/koyomi/lanrurugi/cache /home/koyomi/lanrurugi/database \
    && mkdir -p /var/lib/GeoIP

ENV LANRURUGI_STATIC_DIR=/usr/local/share/lanrurugi/frontend
# Where the per-release source maps live; read only by the diagnostics symboliser.
ENV LANRURUGI_SOURCEMAPS_DIR=/usr/local/share/lanrurugi/sourcemaps
ENV LANRURUGI_PLUGINS_DIR=/usr/local/share/lanrurugi/plugins
ENV LANRURUGI_DOCS_DIR=/usr/local/share/lanrurugi/docs
# Legacy-mirrored paths (`/home/koyomi/lanraragi/{content,thumb}` with the project name swapped —
# see redis.conf's own `dir` for the `database` counterpart) — not this binary's own bare
# `./library`/`./thumb` CLI defaults (see crates/lanrurugi-server/src/main.rs), which are meant
# for non-Docker/bare-metal use where no such convention applies.
ENV LANRURUGI_LIBRARY_PATH=/home/koyomi/lanrurugi/content
ENV LANRURUGI_THUMB_DIR=/home/koyomi/lanrurugi/thumb
# Rebuildable derived data (page fingerprints, search indexes); mount it so a recreate keeps it.
ENV LANRURUGI_CACHE_DIR=/home/koyomi/lanrurugi/cache
# The mounted `/temp` volume is otherwise dead weight: `--temp-dir` defaults to `./temp` under the
# working directory, i.e. the container's own writable layer, which a container recreate discards —
# taking the resize/animation conversion cache (and upload staging) with it.
ENV LANRURUGI_TEMP_DIR=/temp
# Same for the `/log` volume: `--log-dir` defaults to `./log`, and a container recreate would take
# the category log files with it. Naming it here keeps the mount and the process in agreement even
# if the image's working directory ever changes.
ENV LANRURUGI_LOG_DIRECTORY=/log
ENV LANRURUGI_REDIS_URL=redis://127.0.0.1:16379
# The dashboard bundle `telemetry-ingest` serves at `/`; unset in a normal deployment, which never
# runs that subcommand at all.
COPY --from=telemetry-ui /ui/dist /usr/local/share/lanrurugi/telemetry
ENV LANRURUGI_TELEMETRY_UI_DIR=/usr/local/share/lanrurugi/telemetry
# No telemetry ENV here on purpose: the heartbeat's endpoint is a constant in
# `lanrurugi_api::heartbeat` so the image and the native packages report identically. Disabling is
# per-instance (`--no-telemetry` / `LANRURUGI_NO_TELEMETRY=1`), not per-packaging.
# Which registry this image came from: `ghcr` or `dockerhub`. Both serve identical bytes, so it
# cannot be derived at runtime — the workflow stamps it in, building the same layers twice (every
# Rust layer is a cache hit; only this metadata differs). Deliberately the last instruction in the
# stage so that stays true.
ARG LANRURUGI_BUILD_CHANNEL=unknown
ENV LANRURUGI_BUILD_CHANNEL=$LANRURUGI_BUILD_CHANNEL
# Which release line this image follows for updates: `stable` (published as `latest`) or `beta`
# (published as `beta`). Baked in like the channel, because the running container cannot see which
# tag it was pulled by — without it `docker pull …:beta` would sit on the stable update track.
ARG LANRURUGI_RELEASE_TRACK=stable
ENV LANRURUGI_RELEASE_TRACK=$LANRURUGI_RELEASE_TRACK
EXPOSE 3000
# Sharing (017): iroh QUIC between instances; `share_udp_port`. Publishing it as host 443/udp is
# recommended so the traffic sits on the HTTP/3 port.
EXPOSE 11204/udp
ENTRYPOINT ["docker-entrypoint.sh"]
CMD ["serve", "--bind", "[::]:3000"]

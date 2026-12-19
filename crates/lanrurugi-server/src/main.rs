use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_api::storage_warnings::{self, StorageWarning};
use lanrurugi_api::{AppState, AuthConfig, LibraryPaths, Repositories};
use lanrurugi_core::jobs::JobRegistry;
use lanrurugi_plugin::pool::PluginPool;
use lanrurugi_scanner::handle::ScannerHandle;
use lanrurugi_server::{app, telemetry};
use lanrurugi_storage::bootstrap::bootstrap;
use lanrurugi_storage::redis::RedisDbs;

/// Default `redis_url` for every subcommand that takes one — the standard local Redis default
/// port, matching legacy's own out-of-the-box deployment assumption.
const DEFAULT_REDIS_URL: &str = "redis://127.0.0.1:6379";

/// Bumped whenever the one-time reader-recommendation-cache backfill (issue #70) needs to run
/// again for every existing instance — e.g. a future change to what gets embedded/cached that
/// isn't itself a precision-tier change (which already has its own trigger in
/// `settings::put_settings`). A pre-existing library's archives never re-trigger
/// `recommend_precompute::precompute_one` on their own (nothing about them changes after this
/// feature ships), so without this backfill they'd simply never get a cached recommendation entry.
const CURRENT_RECOMMEND_BACKFILL_VERSION: u32 = 1;

/// LANrurugi: a Rust + React rewrite of LANraragi. One binary, three modes (constitution
/// Principle III) — no separate watcher/worker processes.
#[derive(Parser)]
#[command(name = "lanrurugi", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the Axum server (HTTP API + static frontend + in-process scanner/plugin pool).
    Serve(ServeArgs),
    /// Run the concurrency/throughput benchmark against a synthetic library (User Story 8 — not
    /// yet implemented).
    Bench(BenchArgs),
    /// Check a native install: database, data directories, port and every optional component, with
    /// the command that installs each missing one.
    Doctor(lanrurugi_server::cli::doctor::DoctorArgs),
    /// Census the library's page formats and report the ones nothing can display (a format no
    /// mainstream browser renders *and* this server cannot decode).
    Formats(lanrurugi_server::cli::formats::FormatsArgs),
    /// Measure the tankoubon-grouping pipeline against the recorded grouping labels (precision
    /// and recall), optionally comparing a candidate settings file.
    EvalGrouping(lanrurugi_server::cli::eval_grouping::EvalGroupingArgs),
    /// Run a sharing rendezvous/relay node for other instances, with no library and no Redis.
    ShareNode(lanrurugi_server::cli::share_node::ShareNodeArgs),
    /// List full backups, or restore the whole database from one without the HTTP server running.
    Snapshots(lanrurugi_server::cli::snapshots::SnapshotsArgs),
    /// Clear the safety password (`specs/019`) and any verification lockout. For an operator who
    /// cannot log in; never accepts a password argument.
    ResetSafetyPassword(ResetSafetyPasswordArgs),
    /// Run the anonymous-heartbeat sink (the other end of `--telemetry-url`), against its own
    /// Redis and behind a Cloudflare Tunnel. One instance serves every deployment of the project;
    /// it is not part of a normal installation.
    TelemetryIngest(lanrurugi_server::cli::telemetry_ingest::TelemetryIngestArgs),
    /// Internal: runs one batch job for `serve` in its own process, reading the task from stdin
    /// (`lanrurugi_api::job_worker`). Not meant to be started by hand.
    #[command(hide = true)]
    JobWorker,
    /// Internal: resolves a heap-profile report's frames to function names
    /// (`LANRURUGI_HEAP_PROFILE`). Started by `serve` itself so the symbol tables never load into
    /// the server's own memory.
    HeapSymbolize { input: PathBuf, output: PathBuf },
}

#[derive(clap::Args)]
struct ServeArgs {
    /// Bare `redis://host:port` (no database index — LANrurugi selects across the five legacy
    /// logical databases itself, see `lanrurugi_storage::redis`).
    #[arg(
        long,
        env = "LANRURUGI_REDIS_URL",
        default_value = DEFAULT_REDIS_URL
    )]
    redis_url: String,

    /// Path to the archive library folder, matching the legacy deployment's existing folder
    /// (Principle I — no destructive migration).
    #[arg(long, env = "LANRURUGI_LIBRARY_PATH", default_value = "./library")]
    library_path: PathBuf,

    /// Thumbnail cache directory. Matches legacy's `thumbdir` config default of `./thumb`
    /// (verified: `Model/Config.pm::get_thumbdir`).
    #[arg(long, env = "LANRURUGI_THUMB_DIR", default_value = "./thumb")]
    thumb_dir: PathBuf,

    /// Data derived from the library and the database that can always be rebuilt (page
    /// fingerprints, search indexes): one subdirectory per feature, safe to delete. Unset, it is
    /// `cache` next to the thumbnail directory, so an install whose settings predate it still
    /// keeps it inside its data directory.
    #[arg(long, env = "LANRURUGI_CACHE_DIR")]
    cache_dir: Option<PathBuf>,

    /// Staging directory for uploads and other transient files.
    #[arg(long, env = "LANRURUGI_TEMP_DIR", default_value = "./temp")]
    temp_dir: PathBuf,

    /// Directory of installed plugin `.ts` files, one per namespace (constitution Principle IV).
    #[arg(long, env = "LANRURUGI_PLUGINS_DIR", default_value = "./plugins")]
    plugins_dir: PathBuf,

    /// Deno binary to invoke for plugin subprocesses. Defaults to resolving `deno` on `PATH`.
    #[arg(long, env = "LANRURUGI_DENO_BIN", default_value = "deno")]
    deno_bin: String,

    /// Address to bind the HTTP server to. `[::]` listens on IPv4 and IPv6 alike (see `listen`).
    #[arg(long, env = "LANRURUGI_BIND", default_value = "[::]:3000")]
    bind: String,

    /// Suppresses the frontend's GitHub-releases update check (007-guest-restricted-access —
    /// replaces the removed `devmode` Settings-page toggle, which had zero server-side behavior of
    /// its own; this is the one real effect it controlled). A deploy-time flag rather than a
    /// runtime setting since it's an operational concern, not something a guest/security-adjacent
    /// setting should expose to whoever can reach the Settings page.
    #[arg(long, env = "LANRURUGI_DISABLE_UPDATE_CHECK", default_value_t = false)]
    disable_update_check: bool,

    /// Anonymous startup heartbeat: one request per installation per day, carrying a random
    /// install id, the version and the architecture — never a library path, a file name, a user or
    /// an address (the sink derives the country from the connection itself). Off unless
    /// `--telemetry-url` names a sink, so a build from source never phones home.
    #[arg(long, env = "LANRURUGI_TELEMETRY_URL")]
    telemetry_url: Option<String>,

    /// Refuses the heartbeat above even when `--telemetry-url` is set. Same deploy-time-flag
    /// reasoning as `--disable-update-check`, and the same `Boolish` parser so `=1` works.
    #[arg(
        long,
        env = "LANRURUGI_NO_TELEMETRY",
        default_value_t = false,
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    no_telemetry: bool,

    /// Disables the first-run wizard entirely: it never auto-opens, and the Settings page stops
    /// offering to run it. Same deploy-time-flag reasoning as `--disable-update-check` above.
    ///
    /// Deliberately uses [`clap::builder::BoolishValueParser`] rather than the plain `bool` parser
    /// the neighbouring flags use: that one accepts *only* the literals `true`/`false`, so the
    /// obvious `LANRURUGI_DISABLE_FIRST_RUN_WIZARD=1` — how most people write a Docker boolean —
    /// would be a hard startup error rather than a disabled wizard. This accepts `1`/`0`,
    /// `yes`/`no`, `on`/`off` and `true`/`false`, case-insensitively. An *empty* value is still an
    /// error (clap reports "a value is required for '--disable-first-run-wizard'"), not "unset",
    /// so a compose passthrough must default the value rather than to the empty string.
    #[arg(
        long,
        env = "LANRURUGI_DISABLE_FIRST_RUN_WIZARD",
        default_value_t = false,
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    disable_first_run_wizard: bool,

    /// Appends `; Secure` to both auth cookies (JWT access token + refresh token) — only enable
    /// this once actually deployed behind HTTPS (a browser silently drops a `Secure` cookie over
    /// plain HTTP, breaking login entirely for local dev if left on by default). Not inferred
    /// from `X-Forwarded-Proto`: this app has no trusted-proxy allowlist to validate that header
    /// against, so trusting it here would let a request forge its way past a security-relevant
    /// cookie flag.
    #[arg(long, env = "LANRURUGI_FORCE_SECURE_COOKIES", default_value_t = false)]
    force_secure_cookies: bool,

    /// Disables the file watcher on startup (it can still be started later via `/shinobu/restart`).
    #[arg(long, env = "LANRURUGI_NO_WATCH", default_value_t = false)]
    no_watch: bool,

    /// Built frontend directory (`frontend/dist`) to serve as static assets + SPA shell. Unset by
    /// default for local dev (where Vite's own dev server handles the frontend instead); the
    /// Docker image sets this to the frontend it bundled at build time.
    #[arg(long, env = "LANRURUGI_STATIC_DIR")]
    static_dir: Option<PathBuf>,

    /// Pre-generated plugin-authoring SDK reference (`deno doc --html` output) to serve under
    /// `/docs`. Unset by default for local dev (run `mise run plugin-sdk-docs` and point this at
    /// `target/plugin-sdk-docs` to try it locally); the Docker image sets this to the copy it
    /// built fresh at image-build time.
    #[arg(long, env = "LANRURUGI_DOCS_DIR")]
    docs_dir: Option<PathBuf>,

    /// Directory for the categorized log files the Settings → Logs page reads (matches legacy's
    /// own default location, `Utils/Logging.pm::get_logdir`: a `log/` folder next to the app).
    #[arg(long, env = "LANRURUGI_LOG_DIRECTORY", default_value = "./log")]
    log_dir: PathBuf,
}

#[derive(clap::Args)]
struct ResetSafetyPasswordArgs {
    #[arg(
        long,
        env = "LANRURUGI_REDIS_URL",
        default_value = DEFAULT_REDIS_URL
    )]
    redis_url: String,
}

#[derive(clap::Args)]
struct BenchArgs {
    /// Base URL of an already-running legacy LANraragi instance to compare against (see
    /// `quickstart.md` §8 — standing up the legacy system itself is out of scope for this CLI).
    #[arg(long)]
    legacy_url: String,

    #[arg(long)]
    legacy_api_key: Option<String>,

    /// Must point at an empty/scratch Redis instance, matching `rebuild-index`'s own
    /// `--redis-url` expectation.
    #[arg(
        long,
        env = "LANRURUGI_BENCH_REDIS_URL",
        default_value = DEFAULT_REDIS_URL
    )]
    redis_url: String,

    #[arg(long, default_value = "./bench-library")]
    library_dir: PathBuf,

    /// SC-008's target scale; pass a smaller value for a fast local run.
    #[arg(long, default_value_t = 100_000)]
    library_scale: usize,

    #[arg(long, default_value_t = 20)]
    pages_per_archive: usize,

    #[arg(long, default_value = "unspecified")]
    hardware_description: String,

    #[arg(long, default_value = "Synthetic")]
    title_needle: String,

    #[arg(long, default_value_t = 20)]
    interactive_load_iterations: usize,
}

/// mimalloc rather than the platform allocator: glibc kept most of a long-running server's freed
/// memory in per-thread arenas it could not return, and a compiled-in choice covers every
/// packaging at once, unlike `MALLOC_ARENA_MAX`. Built with mimalloc's `override`, so the C
/// libraries' own `malloc` calls land here as well.
#[global_allocator]
static GLOBAL: lanrurugi_api::resources::memory::TrackedMimalloc =
    lanrurugi_api::resources::memory::TrackedMimalloc;

fn main() -> anyhow::Result<()> {
    lanrurugi_api::resources::heap_profile::enable_from_env();
    lanrurugi_api::resources::memory::disable_huge_pages();
    lanrurugi_api::resources::memory::return_memory_promptly();
    // Before any thread exists (it sets environment variables): a native package finds its own
    // frontend, plugins, libraries and models next to the executable.
    let from_install_prefix = lanrurugi_server::install_layout::apply();
    // One runtime thread per core, at most 8: requests are I/O-bound and the CPU-heavy work runs on
    // its own capped pools, while every runtime thread keeps the stack it touched (about 1 MB
    // each), so 32 of them on a big machine held tens of MB for nothing.
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        // The default 2 MiB overflowed in a debug build while a finished download was catalogued
        // (start_download → ingest → catalogue_new_archive); unused stack is only reserved, not used.
        .thread_stack_size(8 * 1024 * 1024)
        // Each runtime thread hands back its own unused memory when it goes idle and before it
        // exits (a blocking-pool thread leaves after 10 s idle); no other thread can do it for it.
        .on_thread_park(lanrurugi_api::resources::memory::release_thread_memory_throttled)
        .on_thread_stop(|| lanrurugi_api::resources::memory::release_thread_memory(true))
        .build()?
        .block_on(run(from_install_prefix))
}

async fn run(from_install_prefix: Vec<(&'static str, PathBuf)>) -> anyhow::Result<()> {
    // The deployment's own start time, before any work: forwarded feedback and error events report
    // it (and the resulting uptime) as part of this instance's identity.
    lanrurugi_api::version::mark_started();
    // Register the JPEG XL decoder with `image` once at process start. Every production decode
    // path already goes through `lanrurugi_scanner::image_decode`, but this keeps any future direct
    // `image::open`/`ImageReader` use (or a dependency's own call) JXL-aware too.
    lanrurugi_scanner::image_decode::register_image_decoders();
    let cli = Cli::parse();
    match &cli.command {
        Command::Serve(args) => {
            // Before the subscriber: the tracing bridge only captures once a client exists.
            lanrurugi_api::diagnostics::init_server_capture();
            telemetry::init(Some(&args.log_dir));
            lanrurugi_api::resources::heap_profile::start(&args.log_dir);
        }
        // The report is the output: no log lines in front of it.
        Command::Doctor(_) => {}
        _ => telemetry::init(None),
    }
    for (variable, path) in &from_install_prefix {
        tracing::info!(variable, path = %path.display(), "location resolved from the install prefix");
    }

    match cli.command {
        Command::Serve(args) => {
            lanrurugi_server::capabilities::log_summary(&args.deno_bin);
            serve(args).await
        }
        Command::Doctor(args) => lanrurugi_server::cli::doctor::run(args).await,
        Command::ResetSafetyPassword(args) => reset_safety_password(args).await,
        Command::EvalGrouping(args) => lanrurugi_server::cli::eval_grouping::run(args).await,
        Command::ShareNode(args) => lanrurugi_server::cli::share_node::run(args).await,
        Command::Snapshots(args) => lanrurugi_server::cli::snapshots::run(args).await,
        Command::TelemetryIngest(args) => lanrurugi_server::cli::telemetry_ingest::run(args).await,
        Command::JobWorker => std::process::exit(lanrurugi_api::job_worker::child_main().await),
        Command::HeapSymbolize { input, output } => Ok(
            lanrurugi_api::resources::heap_profile::symbolize_report(&input, &output)?,
        ),
        Command::Formats(args) => {
            tokio::task::spawn_blocking(move || lanrurugi_server::cli::formats::run(args)).await?
        }
        Command::Bench(args) => {
            lanrurugi_server::cli::bench::run(lanrurugi_server::cli::bench::BenchArgs {
                legacy_url: args.legacy_url,
                legacy_api_key: args.legacy_api_key,
                redis_url: args.redis_url,
                library_dir: args.library_dir,
                library_scale: args.library_scale,
                pages_per_archive: args.pages_per_archive,
                hardware_description: args.hardware_description,
                title_needle: args.title_needle,
                interactive_load_iterations: args.interactive_load_iterations,
            })
            .await
        }
    }
}

/// 034 moved the page fingerprints (031) from `<thumb>/fingerprints` to `<cache>/fingerprints`.
/// Carries an existing store over once — a rename, or a copy when the two are different mounts —
/// and removes the old directory; nothing reads the old place afterwards. Failure only costs the
/// fingerprints being computed again.
fn move_fingerprints_to_cache(thumb_dir: &Path, cache_dir: &Path) {
    let old = thumb_dir.join("fingerprints");
    if !old.is_dir() {
        return;
    }
    let new = cache_dir.join("fingerprints");
    let moved = if new.exists() {
        Ok(())
    } else {
        std::fs::rename(&old, &new).or_else(|_| copy_tree(&old, &new))
    };
    match moved.and_then(|()| {
        if old.exists() {
            std::fs::remove_dir_all(&old)
        } else {
            Ok(())
        }
    }) {
        Ok(()) => {
            tracing::info!(from = %old.display(), to = %new.display(), "page fingerprints moved to the cache directory")
        }
        Err(e) => {
            tracing::warn!(from = %old.display(), error = %e, "could not move the page fingerprints; they will be computed again")
        }
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

async fn serve(args: ServeArgs) -> anyhow::Result<()> {
    let cache_dir = args.cache_dir.clone().unwrap_or_else(|| {
        let data = args.thumb_dir.parent().unwrap_or(Path::new("."));
        data.join("cache")
    });
    std::fs::create_dir_all(&args.library_path)?;
    std::fs::create_dir_all(&args.thumb_dir)?;
    std::fs::create_dir_all(&cache_dir)?;
    std::fs::create_dir_all(&args.temp_dir)?;
    move_fingerprints_to_cache(&args.thumb_dir, &cache_dir);
    lanrurugi_scanner::fingerprints::set_cache_dir(&cache_dir);
    // Repackaged downloads (patched archives, tankoubon zips) are cached here so a resumed
    // download can be answered with a range; keeping them under the instance's own temp directory
    // keeps them inside `tempmaxsize` accounting and the usual cleanup.
    lanrurugi_api::archives::set_repack_dir(args.temp_dir.join("download-cache"));
    // Rendered e-book pages and inspection results live with the other conversion caches.
    lanrurugi_book::configure(lanrurugi_book::BookConfig {
        cache_dir: args.temp_dir.join("book"),
        ..Default::default()
    });
    std::fs::create_dir_all(&args.plugins_dir)?;

    // `dispatcher.ts` (`crates/lanrurugi-plugin/dispatcher/dispatcher.ts`) builds a `file://` URL
    // by string-concatenating this path directly (`import(\`file://${pluginsDir}/${namespace}.ts\`)`)
    // — a relative path there produces an invalid URL Deno's own `import()` rejects outright
    // (`file://./plugins/login/nhentai.ts` — confirmed live: every download/login-type plugin
    // failed to load, silently, whenever this arg was left at its own relative default `./plugins`
    // instead of being overridden with an absolute path, as every real deployment/dev-container
    // path already does — see `--plugins-dir`'s own CLI doc comment). Canonicalizing once here,
    // right after the directory is guaranteed to exist, fixes it at the source for every caller
    // (including the Rust side's own `plugins_dir.join(...)` in `lanrurugi-plugin::pool::Worker`)
    // rather than requiring every invocation of this binary to remember to pass an absolute path.
    let plugins_dir = std::fs::canonicalize(&args.plugins_dir)?;

    // A plugin's write grant is scoped to `<library>/_byname` (see `lanrurugi_plugin::permissions`),
    // so the library has to be known before the first worker spawns.
    lanrurugi_plugin::set_library_dir(&args.library_path);
    lanrurugi_plugin::set_scratch_dir(&args.temp_dir);

    let dispatcher_path = args.temp_dir.join("dispatcher.ts");
    std::fs::write(&dispatcher_path, lanrurugi_plugin::DISPATCHER_SCRIPT)?;
    std::fs::write(
        args.temp_dir.join("plugin-sdk.ts"),
        lanrurugi_plugin::PLUGIN_SDK_SCRIPT,
    )?;
    let plugins = Arc::new(PluginPool::new(
        args.deno_bin,
        dispatcher_path,
        plugins_dir.clone(),
    ));

    let redis = RedisDbs::connect(&args.redis_url)?;
    // 032: batch jobs run in a `job-worker` child that connects to the same Redis.
    lanrurugi_api::job_worker::set_launch(lanrurugi_api::job_worker::Launch {
        redis_url: args.redis_url.clone(),
    });
    // Log rotation limits live in Settings; the writer installed above consults them on its next
    // rollover, so this has to happen before the first one. Failures leave the environment
    // defaults in place — logging must never be the reason the server refuses to start.
    telemetry::configure_from_settings(&redis).await;
    bootstrap(&redis, &args.library_path).await?;
    // Detached and best-effort: an unreachable sink must never delay or fail a startup.
    let heartbeat_options = lanrurugi_api::heartbeat::Options {
        url: args.telemetry_url.clone(),
        disabled: args.no_telemetry,
    };
    lanrurugi_api::heartbeat::log_status(&heartbeat_options);
    lanrurugi_api::heartbeat::spawn(redis.clone(), heartbeat_options);
    if lanrurugi_server::mounts::in_container() {
        let redis_dir = bundled_redis_dir(&redis, &args.redis_url).await;
        let mut kept = vec![
            (
                args.library_path.as_path(),
                "the library starts empty and files added to it are lost when the container is recreated",
                StorageWarning::LibraryUnmounted,
            ),
            (
                args.thumb_dir.as_path(),
                "thumbnails are regenerated after every container recreate",
                StorageWarning::ThumbnailsUnmounted,
            ),
            (
                cache_dir.as_path(),
                "page fingerprints and indexes are rebuilt after every container recreate",
                StorageWarning::CacheUnmounted,
            ),
        ];
        if let Some(dir) = &redis_dir {
            kept.push((
                dir.as_path(),
                "the database (settings, tags, categories, reading progress) is lost when the container is recreated",
                StorageWarning::DatabaseUnmounted,
            ));
        }
        for warning in lanrurugi_server::mounts::warn_unmounted(&kept) {
            storage_warnings::report(warning);
        }
    }
    // Until the administrator answers, an unmounted cache directory gets no fingerprint work.
    storage_warnings::hold_cache_work_if_unmounted(&redis.config).await;

    // Auto-persist DEEPSEEK_API_KEY to Redis: if the env var is set but the config hash's
    // `llm_api_key` is empty/absent, write it now so the Settings page always shows the
    // (password-masked) value rather than an empty field (the user's constraint: "检查到环境
    // 变量的key就自动写入redis"). A user can still clear it and save to overwrite the env
    // var copy — this is a one-time seed, not an every-startup enforced sync.
    {
        let mut conn = redis.config.get().await?;
        let stored: Option<String> = conn
            .hget(lanrurugi_storage::keys::CONFIG_KEY, "llm_api_key")
            .await
            .ok()
            .flatten();
        if stored.as_ref().map(|s| s.trim().is_empty()).unwrap_or(true)
            && let Ok(env_key) = std::env::var("DEEPSEEK_API_KEY")
            && !env_key.trim().is_empty()
        {
            let _: () = conn
                .hset(lanrurugi_storage::keys::CONFIG_KEY, "llm_api_key", &env_key)
                .await?;
            tracing::info!("llm_api_key auto-persisted from DEEPSEEK_API_KEY env var");
        }
    }

    let repos = Repositories::new(&redis);
    let scanner = ScannerHandle::new();
    let jobs = JobRegistry::new();
    // Shared with `scanner.start(...)` below (same `Arc`, not two independent locks) so the
    // download-ingest path (`AppState::lock_filename`) and the watcher's own consumer loop
    // (`pipeline::run`) are mutually exclusive over the same filename — see
    // `lanrurugi_core::filename_lock`'s own docs for the corruption bug this fixes.
    let filename_locks = lanrurugi_core::filename_lock::FilenameLocks::new();

    let plugin_options = Arc::new(
        lanrurugi_storage::plugin_options::PluginOptionsRepository::new(redis.config.clone()),
    );
    let download_queue = Arc::new(
        lanrurugi_storage::download_queue::DownloadQueueRepository::new(redis.config.clone()),
    );
    let subscriptions = Arc::new(
        lanrurugi_storage::subscriptions::SubscriptionRepository::new(redis.config.clone()),
    );
    match download_queue.backfill_created_at().await {
        Ok(0) => {}
        Ok(n) => tracing::info!(
            count = n,
            "download queue: backfilled created_at for stale items"
        ),
        Err(e) => tracing::warn!(error = %e, "download queue: created_at backfill skipped"),
    }
    // Issue #67: same "run it every startup, cheap no-op once already backfilled" pattern as
    // `download_queue.backfill_created_at()` right above — a deploy that already had
    // Categories/Tankoubons before this reverse index existed would otherwise stay permanently
    // unindexed until someone thought to run a manual `rebuild-index`. `backfill_reverse_indexes`
    // itself is safe to call unconditionally on every boot (each `save()` diffs against whatever's
    // already indexed and only writes what's missing — see that function's own docs).
    if let Err(e) =
        lanrurugi_storage::rebuild::backfill_reverse_indexes(&repos.categories, &repos.groupings)
            .await
    {
        tracing::warn!(error = %e, "archive-to-category/tankoubon reverse-index backfill skipped");
    }
    // Same one-time, self-healing shape: a library that predates `has:source` has no
    // `LRR_SOURCE_TAGGED` set, and without this the filter would read as "nothing has a source"
    // (and `-has:source` as "everything is missing one") until every archive is edited by hand.
    match lanrurugi_search::indexer::backfill_source_tagged(&repos.archives, &redis.search).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(count = n, "has:source index built"),
        Err(e) => tracing::warn!(error = %e, "has:source index backfill skipped"),
    }
    // The source → revision-chain index is derived from the stored chains, so rebuilding it on every
    // start covers libraries that predate it and repairs any drift.
    {
        let archives = repos.archives.clone();
        tokio::spawn(async move {
            match archives.rebuild_revision_index().await {
                Ok(0) => {}
                Ok(n) => tracing::info!(chains = n, "revision source index rebuilt"),
                Err(e) => tracing::warn!(error = %e, "revision source index rebuild skipped"),
            }
        });
    }
    let recommend_cache = Arc::new(
        lanrurugi_storage::recommend_cache::RecommendCacheRepository::new(redis.config.clone()),
    );
    // Recommendations no longer keep a per-archive Top-N table; a build that still wrote one
    // leaves ~83 MiB of dead lists in Redis, so drop them once before serving.
    match recommend_cache.drop_topn_lists().await {
        Ok(0) => {}
        Ok(n) => tracing::info!(keys = n, "recommendation Top-N lists dropped"),
        Err(e) => tracing::warn!(error = %e, "could not drop the old recommendation Top-N lists"),
    }
    let ignored_group_suggestions = Arc::new(
        lanrurugi_storage::ignored_group_suggestions::IgnoredGroupSuggestionsRepository::new(
            redis.config.clone(),
        ),
    );
    let bookmarks = Arc::new(lanrurugi_storage::bookmarks::BookmarksRepository::new(
        redis.config.clone(),
    ));
    // 033 (constitution 2.0.0): LANraragi-era shapes still in the library are converted once, after a
    // snapshot, before anything reads them. A failure is fatal: the runtime reads only new shapes.
    let backup = lanrurugi_server::pre_upgrade::PreUpgradeBackup::new(&redis, &args.library_path);
    let upgrade = lanrurugi_server::upgrade_033::run(&redis, &args.library_path, &backup).await?;
    // Chapters stored as a `{page: name}` object become the entry array, then preset labels become
    // codes; each once, after a snapshot (see those modules).
    lanrurugi_server::upgrade_toc_array::run(&redis, &backup).await?;
    lanrurugi_server::upgrade_toc_codes::run(&redis, &backup).await?;
    // 036: the grouped search's old row set goes, after a backup, reporting what it had hidden.
    let upgrade_036 = lanrurugi_server::upgrade_036::run(&redis, &backup).await?;
    // A comma stopped separating search terms: saved searches get spaces instead, once.
    lanrurugi_server::upgrade_search_commas::run(&redis, &backup).await?;
    let refresh_tokens = Arc::new(
        lanrurugi_storage::refresh_tokens::RefreshTokenRepository::new(redis.config.clone()),
    );
    let api_tokens = Arc::new(lanrurugi_storage::api_tokens::ApiTokenRepository::new(
        redis.config.clone(),
    ));
    // The activity log's cold archive. Inside the thumbnail directory on purpose: it is the one
    // data directory every existing deployment already mounts, so the archive survives a container
    // replacement. (`thumb/../activity` did not: with `database`, `thumb`, `cache` and `log` each
    // bind-mounted separately, the parent is the container's writable layer.) `LANRURUGI_DATA_DIR`
    // still wins in the entrypoint, which sets this variable to `<DATA_DIR>/activity` directly.
    let activity_dir = std::env::var("LANRURUGI_ACTIVITY_DIR")
        .ok()
        .filter(|dir| !dir.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| args.thumb_dir.join("activity"));
    std::fs::create_dir_all(&activity_dir)?;
    let activity = Arc::new(
        lanrurugi_storage::activity::ActivityRepository::new(redis.config.clone())
            .with_archive_dir(activity_dir.clone()),
    );
    let activity_dedup = Arc::new(lanrurugi_storage::activity_dedup::ActivityDedupGate::new(
        redis.config.clone(),
    ));
    let import_snapshots = Arc::new(
        lanrurugi_backup::import_snapshot::ImportSnapshotRepository::new(redis.config.clone()),
    );
    // Same "run it every startup, cheap no-op once already backfilled" pattern as
    // `backfill_reverse_indexes` above — `outcome` didn't always exist on `ActivityEntry`, so an
    // instance with pre-existing activity history has entries `append` never indexed by outcome at
    // write time (see `backfill_outcome_index`'s own docs for the live-confirmed symptom: filtering
    // by outcome returned zero results despite unfiltered `GET /activity` showing plenty of
    // entries).
    match activity.backfill_outcome_index().await {
        Ok(n) => tracing::info!(count = n, "activity: backfilled outcome index"),
        Err(e) => tracing::warn!(error = %e, "activity: outcome-index backfill skipped"),
    }
    // Ingest entries that replaced older revisions before `archive.replace` existed: retyped once.
    {
        let activity = activity.clone();
        tokio::spawn(async move {
            let ttl = activity.retention_secs().await.unwrap_or(None);
            match activity.backfill_replace_type(ttl).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(moved = n, "activity: replacement entries retyped"),
                Err(e) => tracing::warn!(error = %e, "activity: replacement retype skipped"),
            }
        });
    }

    // Constructed *before* the watcher/startup-scan below (which used to run first) so both can
    // be given a live `AppState` clone — needed to run every "自动运行"/enabled metadata plugin on
    // each newly-discovered archive, matching legacy's own `Shinobu.pm::add_new_file`, which does
    // exactly this right after cataloguing a genuinely new file (verified against source; the
    // watcher's own *rekey* path, `update_filemap_entry`, deliberately does not — see
    // `pipeline::run`'s own docs). This mechanism was entirely missing from this port until now.
    // The channel's sender lives on `AppState` itself (`new_archive_tx`) so every other call site
    // that starts/restarts the watcher or a full scan (`shinobu.rs`, the LANraragi import's rebuild)
    // can hand this same long-lived consumer a clone, instead of each spawning its own.
    let (new_archive_tx, mut new_archive_rx) =
        tokio::sync::mpsc::unbounded_channel::<lanrurugi_scanner::events::IngestEvent>();
    // Reader recommendation engine: the embedding model now lives in its own
    // `lanrurugi-embed-worker` subprocess (`lanrurugi_api::embed_worker_client`'s own doc comment
    // covers why — keeping it out of this process is what got `lanrurugi-server`'s own idle RSS
    // back under budget), spawned on demand by the first real `embed()` call rather than
    // downloaded/loaded here at startup. The models dir sits next to the thumb dir
    // (`<lanrurugi>/models` — both compose files mount `./data/models` there); the worker itself
    // calls `lanrurugi_recommend::model_download::acquire_models` against it on its own first
    // spawn, same ETag-cached download this startup task used to run inline.
    let models_dir = args
        .thumb_dir
        .parent()
        .unwrap_or(&args.thumb_dir)
        .join("models");
    let recommender = Arc::new(lanrurugi_api::recommend::RecommendService::new(models_dir));
    tokio::spawn(recommender.embed_worker_client().run_idle_reaper());

    // Eager, not lazy-on-first-request — a malformed checked-in policy/model file (see
    // `authz::route_enforcer`'s own docs on why that `expect` is the right call there) should
    // fail server boot outright, not the first real request that happens to hit `require_session`.
    lanrurugi_api::authz::Authz::get().await;

    let equivalence = std::sync::Arc::new(lanrurugi_search::Equivalence::default());
    let state = AppState {
        restore_gate: lanrurugi_core::restore_gate::RestoreGate::new(),
        lifecycle: std::sync::Arc::new(lanrurugi_library::Library::new(
            &redis,
            equivalence.clone(),
        )),
        equivalence,
        redis: redis.clone(),
        repos: repos.clone(),
        jobs: jobs.clone(),
        auth: AuthConfig {
            force_secure_cookies: args.force_secure_cookies,
        },
        disable_update_check: args.disable_update_check,
        disable_first_run_wizard: args.disable_first_run_wizard,
        library: LibraryPaths {
            archive_dir: args.library_path.clone(),
            thumb_dir: args.thumb_dir.clone(),
            cache_dir: cache_dir.clone(),
            temp_dir: args.temp_dir,
            log_dir: Some(args.log_dir),
        },
        scanner: scanner.clone(),
        plugins,
        plugins_dir,
        // One source fetch serves every concurrent caller asking for the same discovery (see
        // `subscriptions::runner::fetch_listing`); eight in flight is plenty for a handful of
        // previews and an hourly check, and bounds what a burst can do to a source.
        discovery_singleflight: Arc::new(lanrurugi_core::singleflight::Singleflight::new(8)),
        download_managers: Default::default(),
        // Separate pools (#330), each handing freed heap back once its burst is over.
        thumbnail_singleflight: Arc::new(
            lanrurugi_core::singleflight::Singleflight::new(
                lanrurugi_core::concurrency::thumbnail_concurrency(),
            )
            .release_heap_when_idle(),
        ),
        page_singleflight: Arc::new(
            lanrurugi_core::singleflight::Singleflight::new(
                lanrurugi_core::concurrency::page_concurrency(),
            )
            .release_heap_when_idle(),
        ),
        plugin_options,
        plugin_options_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        download_queue,
        subscriptions,
        subscriptions_in_flight: Default::default(),
        recommend_cache,
        ignored_group_suggestions,
        bookmarks,
        recommender: recommender.clone(),
        new_archive_tx: new_archive_tx.clone(),
        download_cancellations: Default::default(),
        pending_generate_requests: Default::default(),
        split_progress_tx: Default::default(),
        duplicate_delete_progress_tx: Default::default(),
        translation_runtime: Default::default(),
        translation_scheduler: Default::default(),
        translation_telemetry: Default::default(),
        filename_locks: filename_locks.clone(),
        download_queue_tx: Some(tokio::sync::broadcast::channel(64).0),
        subscription_check_tx: Some(tokio::sync::broadcast::channel(64).0),
        grouping: Default::default(),
        refresh_tokens,
        api_tokens,
        api_token_last_touch: Default::default(),
        activity,
        activity_dedup,
        import_snapshots,
    };

    if let Some(report) = upgrade_036 {
        lanrurugi_api::activity::record_automatic(
            &state,
            "library",
            lanrurugi_storage::activity::action_types::LIBRARY_UPGRADE_036,
            lanrurugi_storage::activity::ActivityTarget {
                id: None,
                label: Some(report.backup_file.clone()),
                kind: Some("database".to_string()),
            },
            lanrurugi_storage::activity::Outcome::Success,
            serde_json::to_value(&report).ok(),
            None,
        )
        .await;
    }

    if let Some(report) = upgrade.filter(|r| r.snapshot.is_some()) {
        lanrurugi_api::activity::record_manual(
            &state,
            None,
            lanrurugi_storage::activity::action_types::DATABASE_UPGRADE,
            lanrurugi_storage::activity::ActivityTarget {
                id: None,
                label: report.snapshot.clone(),
                kind: Some("database".to_string()),
            },
            lanrurugi_storage::activity::Outcome::Success,
            None,
            serde_json::to_value(&report).ok(),
        )
        .await;
    }

    // Fingerprints of archives the library no longer has: deleted while another cache directory was
    // in use (the container's own, before the volume was mounted again). Not while fingerprint work
    // is held: the directory in use then is the throwaway one.
    if !storage_warnings::cache_work_held() {
        let archives = repos.archives.clone();
        let cache_dir = cache_dir.clone();
        tokio::spawn(async move {
            let Ok(ids) = archives.list_ids().await else {
                return;
            };
            let keep: std::collections::HashSet<String> =
                ids.iter().map(|id| id.as_str().to_string()).collect();
            let (removed, removed_reports) = tokio::task::spawn_blocking(move || {
                let settle = std::time::Duration::from_secs(3600);
                (
                    lanrurugi_scanner::fingerprints::FingerprintStore::new(&cache_dir)
                        .prune(&keep, settle),
                    lanrurugi_api::duplicate_pages::prune_cache(&cache_dir, &keep, settle),
                )
            })
            .await
            .unwrap_or((0, 0));
            if removed > 0 {
                tracing::info!(
                    removed,
                    "removed page fingerprints of archives no longer in the library"
                );
            }
            if removed_reports > 0 {
                tracing::info!(
                    removed = removed_reports,
                    "removed duplicate-page reports of archives no longer in the library"
                );
            }
        });
    }

    // 031: every bookmark and stamp records which page it is on, once; reads archive files, so it
    // runs in the background and shows on the Jobs page.
    {
        let state = state.clone();
        tokio::spawn(async move {
            lanrurugi_api::page_identity_jobs::anchor_marks_once(&state).await;
        });
    }
    // Every archive has a `date_added:`; records from before that rule get theirs here.
    {
        let state = state.clone();
        tokio::spawn(async move {
            lanrurugi_api::settings::drop_retired_fields(&state).await;
            lanrurugi_api::archives::fill_missing_date_added(&state).await;
            lanrurugi_api::tankoubons::clean_tankoubon_date_tags(&state).await;
        });
    }
    // 031: `is:updated` for replacements made before archives recorded them.
    {
        let state = state.clone();
        tokio::spawn(async move {
            lanrurugi_api::revision_carryover::backfill_replaced_at(&state).await;
        });
    }
    // Log rotation needs the configured timezone without asking Redis on every write.
    lanrurugi_api::settings::read_timezone(&state).await;
    // 035: origins for archives catalogued before they were recorded, once — run by the activity
    // housekeeping task below, ahead of the cleanup that deletes the scanner records it reads.

    // #302: archives downloaded before `primary_source` existed get it from the download registry.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let marked = lanrurugi_api::download_sources::backfill_primary_sources(&state).await;
            if marked > 0 {
                tracing::info!(
                    marked,
                    "primary sources backfilled from the download registry"
                );
            }
        });
    }

    // specs/019: finish any delete interrupted by a crash, then enforce the bin's bounds once before
    // serving; failures are logged, never fatal.
    {
        let repaired = lanrurugi_api::recycle::reconcile(&state).await;
        if repaired > 0 {
            tracing::info!(repaired, "finished interrupted recycle-bin operations");
        }
        let report = lanrurugi_api::recycle::sweep(&state).await;
        if report.expired + report.over_capacity > 0 {
            tracing::info!(
                expired = report.expired,
                over_capacity = report.over_capacity,
                "recycle bin swept at startup"
            );
        }
        if report.journal_purged + report.snapshots_removed > 0 {
            tracing::info!(
                journal_purged = report.journal_purged,
                snapshots_removed = report.snapshots_removed,
                "deletion safety net swept at startup"
            );
        }
    }
    // specs/028: the configurable snapshot schedule, on its own five-second tick — the crontab it
    // evaluates has second granularity. The task is spawned (not awaited) so a first-run full backup
    // of a large library never delays the server from accepting connections, and an interval's
    // first tick is immediate — which is also the catch-up after downtime (see
    // `snapshots::schedule_tick`). Settings are re-read on every tick, so a saved change applies
    // within seconds instead of at the next restart.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                lanrurugi_api::snapshots::schedule_tick(&state).await;
            }
        });
    }
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60 * 60));
            interval.tick().await; // consume the immediate first tick; startup already swept
            loop {
                interval.tick().await;
                // Retention only — snapshot *generation* lives on the five-second schedule tick above.
                lanrurugi_api::recycle::sweep(&state).await;
            }
        });
    }

    {
        // Partial uploads abandoned for a day (a closed tab, a reload mid-transfer).
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60 * 60));
            loop {
                interval.tick().await;
                lanrurugi_api::upload::sweep_expired_sessions(&state).await;
            }
        });
    }

    {
        // Activity retention: a server that never restarts would otherwise never archive anything
        // older than its window, so the boot sweep above is backed by a periodic one. The tick is
        // short and the sweep's own marker enforces "at most once a day", which keeps a restart
        // storm from re-walking the index on every boot.
        let activity = state.activity.clone();
        let activity_dir = activity_dir.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(6 * 60 * 60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await; // consume the immediate first tick; startup already swept
            loop {
                interval.tick().await;
                match activity
                    .sweep_if_due(
                        Some(&activity_dir),
                        lanrurugi_storage::activity::SWEEP_INTERVAL_SECS,
                    )
                    .await
                {
                    Ok(Some(sweep)) if sweep.archived > 0 || sweep.pruned > 0 => tracing::info!(
                        archived = sweep.archived,
                        pruned = sweep.pruned,
                        dir = %activity_dir.display(),
                        "activity retention sweep"
                    ),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "activity log retention sweep failed"),
                }
            }
        });
    }

    {
        // The library check once a day too: a server that never restarts would otherwise only
        // check its derived data after the start-up scan (spec 036).
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(24 * 60 * 60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await; // the start-up scan runs the first one
            loop {
                interval.tick().await;
                run_library_check(&state).await;
            }
        });
    }

    // Error telemetry: one background writer, so an envelope never costs a request a Redis round
    // trip (specs/018, research.md §1/§5).
    lanrurugi_api::diagnostics::start_writer(state.clone());
    lanrurugi_api::diagnostics::attach_capture_state(state.clone());
    // AI-agent monitoring is opt-in by deployment: no key, no tracer, no spans.
    let tracer_state = state.clone();
    tokio::spawn(async move {
        lanrurugi_api::diagnostics::report::install_llm_tracer(&tracer_state).await;
    });

    // A queue item left `Starting`/`Downloading` when the process last exited has no chance of
    // ever completing on its own — `JobRegistry` (the in-process progress tracker its `job_id`
    // pointed at) is purely in-memory and was just recreated empty above, so that job is gone for
    // good, but the persisted queue item's own `state` survived unchanged in Redis. Without this,
    // such an item is stuck showing "Starting…" forever (`useJobs()` never finds its `job_id`
    // again) with no retry affordance.
    //
    // Same treatment for a `pending_filename_conflict` whose staged `temp_path` no longer exists —
    // `temp_dir` isn't a persistent volume, so a full container recreate (not just a process
    // restart) wipes it, but the queue item's `pending_filename_conflict` field survived unchanged
    // in Redis just like `state` does above. Left uncorrected, the frontend keeps offering
    // Overwrite/Rename/AI-Compare for bytes that are already gone, and every one of those actions
    // fails with a confusing "file not found" instead of a clear "please retry the download".
    // Distinct from `sweep_stale_pending_renames` (spawned further below on an hourly timer): that
    // sweep is age-based (`PENDING_RENAME_MAX_AGE`, 24h) and only reclaims files that are still
    // *present but old*, so it never notices a file that's simply *missing outright* — exactly
    // this restart/recreate case. Run synchronously here, before `build_app`/accepting connections,
    // rather than as a spawned background job — it's a handful of Redis round trips and stat calls
    // at most, and every item should already be in its corrected state by the time the frontend's
    // first poll lands.
    // 020: a crash between staging a copy and renaming it into its bucket leaves a dot-prefixed
    // file in the library root that no scan will ever pick up. The copy lives for one call, so
    // anything hours old is dead weight rather than an in-flight ingest.
    let swept_ingest = lanrurugi_api::download_manager::ingest::sweep_stale_ingest_copies(
        &state.library.archive_dir,
        std::time::Duration::from_secs(6 * 60 * 60),
    )
    .await;
    if swept_ingest > 0 {
        tracing::info!(removed = swept_ingest, "removed abandoned ingestion copies");
    }

    match state.download_queue.list_all().await {
        Ok(items) => {
            for mut item in items {
                if matches!(
                    item.state,
                    lanrurugi_storage::download_queue::DownloadQueueState::Starting
                        | lanrurugi_storage::download_queue::DownloadQueueState::Waiting
                        | lanrurugi_storage::download_queue::DownloadQueueState::Downloading
                ) {
                    item.state = lanrurugi_storage::download_queue::DownloadQueueState::Error;
                    item.error = Some(lanrurugi_core::queue_error::QueueError::StaleAfterRestart);
                    if let Err(e) = state.download_queue.update(&item).await {
                        tracing::warn!(
                            item_id = %item.id,
                            error = %e,
                            "failed to mark a restart-orphaned download queue item as errored"
                        );
                    }
                    continue;
                }
                if let Some(conflict) = item.pending_filename_conflict.clone() {
                    let temp_path_exists = tokio::fs::try_exists(&conflict.temp_path)
                        .await
                        .unwrap_or(false);
                    if temp_path_exists {
                        // The bytes are still here, and since 020 the destination no longer
                        // depends on the name: ingest them under their own id instead of leaving
                        // the row asking the user a question whose answer stopped mattering.
                        let item_id = item.id.clone();
                        let outcome =
                            lanrurugi_api::download_manager::ingest::adopt_pending_conflict(
                                &state, &conflict,
                            )
                            .await;
                        // Cleared only on success: on failure `adopt_pending_conflict` puts the
                        // bytes back at `temp_path`, and keeping the field is what lets the next
                        // start try again.
                        match outcome {
                            Ok(archive_id) => {
                                tracing::info!(
                                    item_id = %item_id,
                                    archive_id = %archive_id,
                                    "catalogued a pre-hash-layout download that was waiting for a filename decision"
                                );
                                item.pending_filename_conflict = None;
                                item.state =
                                    lanrurugi_storage::download_queue::DownloadQueueState::Done;
                                item.archive_ids = Some(vec![archive_id]);
                                item.error = None;
                            }
                            Err(error) => {
                                tracing::warn!(
                                    item_id = %item_id,
                                    "could not catalogue a pre-hash-layout download that was waiting for a filename decision"
                                );
                                item.state =
                                    lanrurugi_storage::download_queue::DownloadQueueState::Error;
                                item.error = Some(error);
                            }
                        }
                        if let Err(e) = state.download_queue.update(&item).await {
                            tracing::warn!(
                                item_id = %item_id,
                                error = %e,
                                "failed to save a catalogued pre-hash-layout download"
                            );
                        }
                        continue;
                    }

                    tracing::info!(
                        item_id = %item.id,
                        temp_path = %conflict.temp_path,
                        "clearing pending filename conflict whose staged file vanished across a restart"
                    );
                    item.pending_filename_conflict = None;
                    item.state = lanrurugi_storage::download_queue::DownloadQueueState::Error;
                    item.error = Some(lanrurugi_core::queue_error::QueueError::StaleAfterRestart);
                    if let Err(e) = state.download_queue.update(&item).await {
                        tracing::warn!(
                            item_id = %item.id,
                            error = %e,
                            "failed to clear a restart-orphaned pending filename conflict"
                        );
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "failed to list download queue for restart-orphan cleanup");
        }
    }

    // Resolves any `archives.rs::rename_archive` left mid-flight by a crash — before the generic
    // zombie repair below, since this one knows exactly which old/new path pair was in progress
    // (no guessing from `archive.name`, which may itself not have been saved yet).
    resolve_pending_renames(&state).await;

    // Same "converge any crash-intermediate state before accepting connections" reasoning as the
    // queue-orphan cleanup above — archive records whose `file` is empty/points at temp/vanished
    // get repaired or dropped so hash-based dedup stops matching ghost bytes.
    repair_zombie_archives(&state).await;

    // An ingest a crash interrupted can no longer finish its metadata run: publish it now (with
    // whatever tags it has) rather than leave it hidden. Before the download queue resumes, so a
    // resumed ingest's own marker is not swept away.
    lanrurugi_api::visibility::clear_all_pending(&state).await;

    // One-time reader-recommendation-cache rebuilds, covering two independent reasons a cache can
    // be stale against a pre-existing library: (a) the archive was never cached at all (issue
    // #70 — its archives never trigger `precompute_one` on their own, since nothing about them
    // changes after this feature ships), and (b) the title-normalization rules changed, so every
    // persisted vector was computed from text this build would no longer produce. Both are folded
    // into one task so they can't queue two full rebuilds against each other.
    //
    // No "wait for the model to finish loading" poll here — `lanrurugi-embed-worker` (see
    // `lanrurugi_api::embed_worker_client`'s own doc comment) is spawned on demand by
    // `spawn_full_precompute_job`'s first `embed()` call, not pre-loaded at startup. Guarded the
    // same way a precision-tier change is (`settings::put_settings`): skip if a rebuild is already
    // queued/active, so this startup check racing a user's own tier change doesn't double-queue
    // one. Version markers are only advanced once the job actually finishes — an interrupted
    // rebuild (process restarted mid-run) is retried on the next startup rather than silently
    // skipped, since `spawn_full_precompute_job`'s own generation-tagged resumability means a
    // retry is cheap (already-current entries are skipped).
    {
        let state = state.clone();
        tokio::spawn(async move {
            let rule_revision = lanrurugi_api::recommend_precompute::NORMALIZE_RULE_REVISION;
            let stored_revision = state
                .recommend_cache
                .get_normalizer_version()
                .await
                .unwrap_or(0);
            let stored_backfill = state
                .recommend_cache
                .get_backfill_version()
                .await
                .unwrap_or(0);

            let normalizer_stale = stored_revision < rule_revision;
            if !normalizer_stale && stored_backfill >= CURRENT_RECOMMEND_BACKFILL_VERSION {
                return;
            }

            let already_running =
                state
                    .jobs
                    .by_name("recommend_precompute")
                    .await
                    .iter()
                    .any(|j| {
                        matches!(
                            j.state,
                            lanrurugi_core::jobs::JobState::Queued
                                | lanrurugi_core::jobs::JobState::Active
                        )
                    });
            if already_running {
                return;
            }

            if normalizer_stale {
                // The vectors are derived data computed from the old normalization rules, and the
                // rebuild's own reuse check compares raw titles — which a rule change never
                // touches — so they have to go, or the change would be inert against an existing
                // library.
                match state.recommend_cache.purge_vectors().await {
                    Ok(removed) => tracing::info!(
                        removed,
                        from = stored_revision,
                        to = rule_revision,
                        "recommend_precompute: title normalization changed, re-embedding every archive"
                    ),
                    Err(e) => {
                        tracing::warn!(error = %e, "failed to purge recommend-cache vectors, leaving them in place");
                        return;
                    }
                }
            }

            let reason = if normalizer_stale {
                "re-embed after title normalization change"
            } else {
                "first-time recommendation cache backfill"
            };
            let job_id =
                lanrurugi_api::recommend_precompute::spawn_full_precompute_job(&state, reason)
                    .await;
            // Poll the job's own status (no completion channel exists on `JobRegistry`) so the
            // version markers are only written once the rebuild actually finished — see this
            // block's own doc comment above for why a partial/interrupted run must not advance
            // them.
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let Some(job) = state.jobs.get(&job_id).await else {
                    break;
                };
                match job.state {
                    lanrurugi_core::jobs::JobState::Finished => {
                        if normalizer_stale
                            && let Err(e) = state
                                .recommend_cache
                                .put_normalizer_version(rule_revision)
                                .await
                        {
                            tracing::warn!(error = %e, "failed to persist recommend-cache normalizer version");
                        }
                        if let Err(e) = state
                            .recommend_cache
                            .put_backfill_version(CURRENT_RECOMMEND_BACKFILL_VERSION)
                            .await
                        {
                            tracing::warn!(error = %e, "failed to persist recommend-cache backfill version");
                        }
                        break;
                    }
                    lanrurugi_core::jobs::JobState::Failed => break,
                    _ => continue,
                }
            }
        });
    }

    {
        let state = state.clone();
        tokio::spawn(async move {
            while let Some(event) = new_archive_rx.recv().await {
                match event {
                    lanrurugi_scanner::events::IngestEvent::Catalogued { id } => {
                        // Deliberately no per-file activity record: a first scan catalogues
                        // thousands of files, and one "the scanner found this" row per file
                        // (plus the autorun row that linked back to it) was more than half of
                        // everything the log ever held. An arrival that matters writes its own
                        // richer record — upload and download both do — and the archive's own
                        // `origin` already says `scan`. Existing rows of that shape are removed
                        // once at startup (`ActivityRepository::drop_scanner_ingest_noise`).
                        //
                        // Recommendation-cache precompute for the final, plugin-enriched title
                        // happens inside this call itself (once, after every enabled plugin has
                        // run) — see its own doc comment.
                        lanrurugi_api::plugins::run_enabled_metadata_plugins_on_archive(
                            &state, &id, None, false,
                        )
                        .await;

                        lanrurugi_api::archive_split::maybe_auto_analyze(state.clone(), id.clone())
                            .await;
                    }
                    lanrurugi_scanner::events::IngestEvent::Failed { path, reason } => {
                        let label = path
                            .as_deref()
                            .and_then(|p| std::path::Path::new(p).file_name())
                            .map(|name| name.to_string_lossy().to_string())
                            .or_else(|| path.clone())
                            .unwrap_or_else(|| "unknown".to_string());
                        lanrurugi_api::activity::record_archive_ingest(
                            &state,
                            lanrurugi_api::activity::IngestActor::Automatic("scanner"),
                            "scanner",
                            &label,
                            lanrurugi_storage::activity::Outcome::Failure { reason },
                            None,
                            serde_json::json!({ "path": path }),
                        )
                        .await;
                    }
                }
            }
        });
    }

    // Every 10 minutes — detect queue items still `Downloading`/`Starting` whose job is gone
    // (e.g. Redis timed out during the state-update right after ingest failed — see
    // `update_queue_item_state`'s own retry logic). The startup-time check above catches items
    // orphaned by a restart; this sweep catches items orphaned by a transient Redis blip during
    // the current uptime.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(10 * 60));
            loop {
                interval.tick().await;
                let started = std::time::Instant::now();
                sweep_stale_queue_items(&state).await;
                // One check-in per run: the tracker's Monitors page plots these, and a monitor that
                // stops checking in is the only way an in-process timer can report its own death.
                lanrurugi_api::diagnostics::cron::check_in(
                    "lanrurugi-queue-sweep",
                    "ok",
                    started.elapsed(),
                    10,
                );
            }
        });
    }

    // Subscriptions (issue #55). One scheduler owns every start, which is what keeps "is this
    // subscription already running?" a local question instead of cross-task coordination — see
    // `subscriptions::scheduler`. Its own tick is independent of any subscription's interval: it is
    // the resolution at which "due" is noticed, not how often anything actually runs.
    {
        let state = state.clone();
        tokio::spawn(async move {
            lanrurugi_api::subscriptions::runner::scheduler_loop(state).await;
        });
    }

    // Automatic updates: archives the user marked are checked for a newer revision on schedule.
    {
        let state = state.clone();
        tokio::spawn(async move {
            lanrurugi_api::auto_update::scheduler_loop(state).await;
        });
    }

    // Which interface plugin downloads leave through, restored before anything can download.
    lanrurugi_api::settings::apply_outbound_interface(&state).await;

    // Sharing (017): the instance's iroh endpoint, the helper heartbeats and the hourly knock-record
    // republisher. A bind
    // failure (the UDP port taken, say) leaves sharing off and logged; the rest of the server runs.
    {
        let state = state.clone();
        tokio::spawn(async move {
            match lanrurugi_api::share_net::start_services(&state.share_host()).await {
                Ok(()) => {
                    // Once per process: the endpoint this call just created is what a resumed
                    // import dials through.
                    lanrurugi_api::share_imports::resume_interrupted_imports(&state).await;
                }
                Err(e) => tracing::warn!(error = %e, "sharing endpoint could not start"),
            }
            // A share pinned to a tunnel interface starts as soon as that interface exists.
            lanrurugi_api::share_net::spawn_interface_watch(state.share_host());
        });
    }

    // Every 15 minutes — enforce the `tempmaxsize` setting against the reader's WebP resize cache
    // (`temp_dir/resize_page/`) and rendered e-book pages (`temp_dir/book/`), the unbounded
    // self-regenerating content under `temp_dir`. A
    // finer interval than the pending-rename sweep since this cache can grow continuously under
    // heavy reading traffic, not just accumulate from occasional abandoned conflicts.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(15 * 60));
            loop {
                interval.tick().await;
                let started = std::time::Instant::now();
                lanrurugi_api::download_manager::ingest::sweep_resize_cache_size(&state).await;
                lanrurugi_api::diagnostics::cron::check_in(
                    "lanrurugi-resize-cache-sweep",
                    "ok",
                    started.elapsed(),
                    15,
                );
            }
        });
    }

    // Jobs record the process's allocated bytes at start, peak and end; the peak needs a reading
    // while they run. Twice a second, and only a lock check when no job is active.
    lanrurugi_core::jobs::set_memory_gauge(lanrurugi_api::resources::memory::in_use_bytes);
    lanrurugi_core::concurrency::set_thread_release_hook(|| {
        lanrurugi_api::resources::memory::release_thread_memory(true)
    });
    lanrurugi_core::jobs::set_job_end_hook(|| {
        lanrurugi_api::resources::memory::release_free_memory();
        lanrurugi_core::concurrency::release_pool_threads();
    });
    // And now and then regardless: memory freed outside a job (a large request, a reader burst)
    // is otherwise held the same way.
    tokio::spawn(async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(300));
        tick.tick().await;
        loop {
            tick.tick().await;
            lanrurugi_api::resources::memory::release_free_memory();
        }
    });
    {
        let plugins = state.plugins.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                tick.tick().await;
                plugins
                    .stop_idle_workers(lanrurugi_plugin::pool::IDLE_WORKER_TIMEOUT)
                    .await;
            }
        });
    }
    {
        let jobs = state.jobs.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));
            loop {
                interval.tick().await;
                jobs.sample_memory().await;
            }
        });
    }

    // Every 5 minutes — drop Phase 2 translation look-ahead sessions with nothing left in flight
    // (`specs/004-ocr-manga-translation` T039/FR-015). The scheduler itself is driven by the
    // reader's own page requests (`translation_pipeline::TranslationScheduler::on_reader_at`,
    // called from `GET /archives/{id}/page/{page}/translation` on every cache miss) rather than by
    // a periodic scan — a look-ahead window only means anything relative to where a reader
    // actually is. This task exists purely so an abandoned session's state doesn't accumulate for
    // the process's whole uptime. A shorter interval than the other sweeps because a session entry
    // is tiny and readers open archives far more often than downloads go stale.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5 * 60));
            loop {
                interval.tick().await;
                let started = std::time::Instant::now();
                lanrurugi_api::translation_pipeline::sweep_finished_translation_sessions(&state)
                    .await;
                lanrurugi_api::diagnostics::cron::check_in(
                    "lanrurugi-translation-session-sweep",
                    "ok",
                    started.elapsed(),
                    5,
                );
            }
        });
    }

    if !args.no_watch {
        let config = lanrurugi_scanner::handle::ScannerConfig {
            archive_dir: args.library_path.clone(),
            thumb_dir: args.thumb_dir.clone(),
            // The scanner's own pools, never `redis.{config,search}` — issue #206.
            pools: redis.scanner.clone(),
            equivalence: state.equivalence.clone(),
            new_archive_tx: Some(new_archive_tx.clone()),
            locks: filename_locks.clone(),
            jobs: jobs.clone(),
            restore_gate: Some(state.restore_gate.clone()),
        };
        // No catch-up here: the startup scan below covers what is already on disk.
        if let Err(e) = scanner.start(config, false).await {
            tracing::warn!(error = %e, "failed to start file watcher");
        }
    }

    // A cold start's `library_path` may already contain files the notify-based watcher above will
    // never see on its own (it reacts to events from now on), so one `full_scan` walk runs on boot,
    // as LANraragi's Shinobu does. Path-only: already-tracked archives are not re-hashed. A background
    // job, so a large library does not delay accepting connections.
    {
        let job_id = jobs.create("startup_scan").await;
        let jobs = jobs.clone();
        let redis = redis.clone();
        let library_path = args.library_path.clone();
        let thumb_dir = args.thumb_dir.clone();
        let new_archive_tx = new_archive_tx.clone();
        let equivalence = state.equivalence.clone();
        let restore_gate = state.restore_gate.clone();
        let state = state.clone();
        tokio::spawn(async move {
            jobs.mark_active(&job_id).await;
            let scan_summary = lanrurugi_scanner::full_scan::full_scan(
                &library_path,
                &redis.scanner,
                equivalence.clone(),
                &thumb_dir,
                &jobs,
                &job_id,
                Some(new_archive_tx),
                Some(&restore_gate),
            )
            .await;
            if scan_summary.aborted {
                jobs.fail(
                    &job_id,
                    lanrurugi_core::restore_gate::RESTORE_ABORTED_MESSAGE,
                )
                .await;
                return;
            }
            tracing::info!(
                scanned = scan_summary.scanned,
                already_known = scan_summary.already_known,
                newly_catalogued = scan_summary.catalogued,
                errors = scan_summary.errors,
                "startup scan complete"
            );
            let diagnostics = scan_summary.diagnostics_json();
            lanrurugi_core::memory::release_free_heap_soon("startup scan finished");
            // Same pools as the scan above — this is background work, not a request.
            let heal_summary = lanrurugi_scanner::full_scan::heal_pagecounts(
                &lanrurugi_library::Library::with_pools(
                    redis.scanner.archive.clone(),
                    redis.scanner.search.clone(),
                    state.equivalence.clone(),
                ),
            )
            .await;
            // Every derived set checked against the records (spec 036): drift is rewritten one
            // record at a time and reported. It is also the rebuild a folding-rule change needs —
            // a stale fingerprint just means every index entry disagrees — so it runs after the
            // scan above, which may have catalogued archives it should include.
            let search_index_rebuild = run_library_check(&state).await;
            jobs.finish(
                &job_id,
                serde_json::json!({
                    "scanned": scan_summary.scanned,
                    "already_known": scan_summary.already_known,
                    "newly_catalogued": scan_summary.catalogued,
                    "errors": scan_summary.errors,
                    "scanned_files": scan_summary.scanned,
                    "records_total": scan_summary.records_total,
                    "overlap_percent": scan_summary.overlap_percent,
                    "library_source": scan_summary.library_source,
                    "library_source_known": scan_summary.library_source_known,
                    "diagnostics": diagnostics,
                    "search_index_rebuild": search_index_rebuild,
                    "pagecount_heal": {
                        "checked": heal_summary.checked,
                        "healed": heal_summary.healed,
                        "failed": heal_summary.failed,
                        "skipped_known_failed": heal_summary.skipped_known_failed,
                        "details": heal_summary.details,
                    },
                }),
            )
            .await;
        });
    }

    // Old links to archives replaced before the successor store existed: recovered from the log.
    tokio::spawn(lanrurugi_api::successors::backfill_once(state.clone()));

    // Activity log housekeeping: drop the per-file scanner records an older build wrote, then
    // enforce the retention window (the primary key's TTL cannot reach the shared indexes, so
    // without this sweep they would point at expired records forever). Both are batched and
    // idempotent; running them in the background keeps startup snappy.
    {
        let activity = state.activity.clone();
        let activity_dir = activity_dir.clone();
        let state = state.clone();
        tokio::spawn(async move {
            // The origin backfill reads scanner ingest records for an archive's origin and date;
            // the cleanup deletes them, so it runs only once the backfill is through.
            if lanrurugi_api::origin::backfill_once(state).await {
                match activity.drop_scanner_ingest_noise().await {
                    Ok(0) => {}
                    Ok(n) => {
                        tracing::info!(records = n, "dropped scanner per-file activity records")
                    }
                    Err(e) => tracing::warn!(error = %e, "activity log cleanup skipped"),
                }
            }
            match activity
                .sweep_if_due(
                    Some(&activity_dir),
                    lanrurugi_storage::activity::SWEEP_INTERVAL_SECS,
                )
                .await
            {
                Ok(Some(sweep)) if sweep.archived == 0 && sweep.pruned == 0 => {}
                Ok(Some(sweep)) => tracing::info!(
                    archived = sweep.archived,
                    pruned = sweep.pruned,
                    dir = %activity_dir.display(),
                    "activity retention sweep"
                ),
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "activity log retention sweep failed"),
            }
        });
    }

    let shutdown_state = state.clone();
    // #332: the memory tier sets both image pools' limits (it logs them).
    lanrurugi_api::memory_mode::apply(&state).await;
    lanrurugi_core::memory::log_snapshot("startup");
    // A duplicate scan a restart cut short starts again on its own, a minute in so it does not
    // compete with the startup library scan for the disk.
    {
        let state = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            lanrurugi_api::duplicates::scan::resume_interrupted(&state).await;
        });
    }
    let app = app::build_app(state, args.static_dir, args.docs_dir);
    let listener = match args.bind.parse::<std::net::SocketAddr>() {
        Ok(addr) => tokio::net::TcpListener::from_std(lanrurugi_server::listen::bind(addr)?)?,
        // A host name such as `localhost:3000`.
        Err(_) => tokio::net::TcpListener::bind(&args.bind).await?,
    };
    tracing::info!(bind = %listener.local_addr()?, "lanrurugi serve listening");
    // `with_connect_info` — needed so `middleware::auth`'s API-token last-used-IP extraction can
    // fall back to the raw peer address when `X-Forwarded-For` is absent (a direct connection,
    // not behind a reverse proxy). See that extraction helper's own docs on why this is
    // display-only, never a security decision.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(shutdown_state))
    .await?;
    Ok(())
}

/// Runs when the process is asked to stop. The only work that has to happen here is telling the
/// peers this node currently helps to stop counting on it: everything else is either durable in
/// Redis already or rebuilt on the next start. `docker stop` sends SIGKILL after ten seconds, so
/// the leave path has its own bounded budget.
async fn shutdown_signal(state: AppState) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            // The handler could not be installed; the process still stops on ctrl_c.
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    tracing::info!("stopping");
    lanrurugi_api::share_net::helper::leave_all(&state.share_host()).await;
}

/// `lanrurugi rebuild-index` (User Story 6, T077): runs the same two-step repair
/// (`lanrurugi_storage::rebuild::rekey_all` + `lanrurugi_scanner::full_scan::full_scan`) as
/// Marks queue items still in `Starting`/`Downloading` whose `job_id` points to nothing alive
/// as `Error(StaleAfterRestart)` — catches items orphaned by a transient Redis failure during
/// the state-update right after ingest (where `update_queue_item_state`'s own retry already
/// covers the common sub-second case; this sweep is the backstop for the rare multi-second blip).
async fn sweep_stale_queue_items(state: &AppState) {
    let items = match state.download_queue.list_all().await {
        Ok(items) => items,
        Err(e) => {
            tracing::warn!(error = %e, "sweep_stale_queue_items: failed to list queue");
            return;
        }
    };
    for mut item in items {
        if !matches!(
            item.state,
            lanrurugi_storage::download_queue::DownloadQueueState::Starting
                | lanrurugi_storage::download_queue::DownloadQueueState::Waiting
                | lanrurugi_storage::download_queue::DownloadQueueState::Downloading
        ) {
            continue;
        }
        // Only mark as stale when the job is genuinely gone: no `job_id` at all, or a tracked job
        // that's already reached a terminal state (`Finished`/`Failed` — `is_terminal()`). NOT
        // simply "isn't `Active` yet" — a freshly-`start_one`'d item is written to Redis as
        // `Starting` synchronously, *before* `plugins::start_download`'s spawned task has gotten
        // around to calling `jobs.mark_active()`, so a real, normal new download sits at
        // `JobState::Queued` (not yet `Active`) for a brief window. The previous "not Active"
        // check treated that completely normal window as orphaned — this sweep runs every 10
        // minutes on a fixed schedule (including once immediately at startup), so on the rare
        // tick that happens to land in that window, a real, healthy, just-started download got
        // killed before it ever got to transfer a single byte, with no progress bar ever having a
        // chance to render and the Stop button already 409-ing since the item was no longer in a
        // stoppable state — confirmed live, 2026-08-25.
        let genuinely_gone = match &item.job_id {
            Some(jid) => state
                .jobs
                .get(jid)
                .await
                .map(|j| j.state.is_terminal())
                .unwrap_or(true),
            None => true,
        };
        if !genuinely_gone {
            continue;
        }
        tracing::info!(
            item_id = %item.id,
            "sweep: marking orphaned queue item as stale (job no longer active)"
        );
        item.state = lanrurugi_storage::download_queue::DownloadQueueState::Error;
        item.error = Some(lanrurugi_core::queue_error::QueueError::StaleAfterRestart);
        if let Err(e) = state.download_queue.update(&item).await {
            tracing::warn!(item_id = %item.id, error = %e, "sweep: failed to update stale item");
        }
    }
}

/// Startup counterpart to `archives.rs::rename_archive`'s `PENDING_RENAME_KEY` journal (see that
/// key's own docs) — finishes or discards whatever rename was mid-flight when the process last
/// stopped, using the exact old/new path pair the journal recorded rather than guessing. Three
/// possible disk states for a given entry, each with an unambiguous resolution:
/// - `new_path` exists, `old_path` doesn't: the disk rename completed but the DB save didn't —
///   apply it now (same field updates `rename_archive` itself would have made).
/// - `old_path` exists, `new_path` doesn't: the crash happened *before* the disk rename ran —
///   nothing to finish; just clear the journal entry.
/// - Neither exists (or the archive record itself is already gone): unrecoverable from this
///   entry alone — clear it and let `repair_zombie_archives` (which runs right after this) apply
///   its own broader "does an `archive_dir` file match this record's `name`" fallback.
async fn resolve_pending_renames(state: &AppState) {
    let mut conn = match state.redis.config.get().await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "resolve_pending_renames: failed to reach redis");
            return;
        }
    };
    let entries: std::collections::HashMap<String, String> = conn
        .hgetall(lanrurugi_storage::keys::PENDING_RENAME_KEY)
        .await
        .unwrap_or_default();
    if entries.is_empty() {
        return;
    }

    for (archive_id, paths) in entries {
        let Some((old_path, new_path)) = paths.split_once('\n') else {
            tracing::warn!(%archive_id, "resolve_pending_renames: malformed journal entry, discarding");
            let _: Result<(), _> = conn
                .hdel(lanrurugi_storage::keys::PENDING_RENAME_KEY, &archive_id)
                .await;
            continue;
        };
        let id = lanrurugi_core::ids::ArchiveId(archive_id.clone());
        let new_exists = tokio::fs::try_exists(new_path).await.unwrap_or(false);
        let old_exists = tokio::fs::try_exists(old_path).await.unwrap_or(false);

        if new_exists {
            let renamed = state
                .lifecycle
                .update_archive(&id, |archive| {
                    archive.file = new_path.to_string();
                    if let Some(new_name) = std::path::Path::new(new_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                    {
                        archive.name = new_name.to_string();
                    }
                })
                .await;
            match renamed {
                Err(e) => {
                    tracing::warn!(%archive_id, error = %e, "resolve_pending_renames: failed to save recovered rename, will retry next startup");
                    continue;
                }
                Ok(None) => {}
                Ok(Some(_)) => {
                    let _: Result<(), _> = conn
                        .hdel(lanrurugi_storage::keys::FILEMAP_KEY, old_path)
                        .await;
                    let _: Result<(), _> = conn
                        .hset(
                            lanrurugi_storage::keys::FILEMAP_KEY,
                            new_path,
                            archive_id.as_str(),
                        )
                        .await;
                    tracing::info!(%archive_id, old_path, new_path, "resolve_pending_renames: completed a rename interrupted by restart");
                }
            }
        } else if old_exists {
            tracing::info!(%archive_id, old_path, new_path, "resolve_pending_renames: disk rename never ran, discarding stale journal entry");
        } else {
            tracing::warn!(%archive_id, old_path, new_path, "resolve_pending_renames: neither old nor new path exists, deferring to repair_zombie_archives");
        }
        let _: Result<(), _> = conn
            .hdel(lanrurugi_storage::keys::PENDING_RENAME_KEY, &archive_id)
            .await;
    }
}

/// The data directory of a Redis running in this same container (a loopback URL), if it says.
async fn bundled_redis_dir(redis: &RedisDbs, url: &str) -> Option<PathBuf> {
    if !["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|host| url.contains(host))
    {
        return None;
    }
    let mut conn = redis.config.get().await.ok()?;
    let reply: Vec<String> = deadpool_redis::redis::cmd("CONFIG")
        .arg("GET")
        .arg("dir")
        .query_async(&mut conn)
        .await
        .ok()?;
    reply.into_iter().nth(1).map(PathBuf::from)
}

/// Startup zombie-archive repair: converges every record whose `file` is empty (born under
/// `defer_file_path` and the fixup never ran — crash window), points into `temp_dir` (old-style
/// zombie), or simply doesn't exist on disk anymore. Repair first (an archive-dir file matching
/// the record's `name` exists → point `file` at it); otherwise delete the record + its search
/// index so a hash-based dedup stops matching a record whose bytes are gone. A real on-disk file
/// left behind either way gets re-catalogued by the watcher/startup scan — data isn't lost, the
/// record just gets a fresh, correct one.
async fn repair_zombie_archives(state: &AppState) {
    let archives = match state.repos.archives.list_all().await {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(error = %e, "repair_zombie_archives: failed to list archives");
            return;
        }
    };
    let temp_dir = state.library.temp_dir.to_string_lossy().to_string();
    let in_temp = |file: &str| file.starts_with(&temp_dir) || file.starts_with("./temp");
    let mut checked = Vec::with_capacity(archives.len());
    for archive in archives {
        let file_exists = !archive.file.is_empty()
            && tokio::fs::try_exists(std::path::Path::new(&archive.file))
                .await
                .unwrap_or(false);
        checked.push((archive, file_exists));
    }
    // Every library file missing at once is an unmounted or moved library, not a set of zombies:
    // the records (tags, categories, progress) are kept for when the files come back.
    let mut library_files = checked
        .iter()
        .filter(|(archive, _)| !archive.file.is_empty() && !in_temp(&archive.file));
    let library_missing =
        library_files.clone().next().is_some() && library_files.all(|(_, exists)| !exists);
    let mut kept = 0usize;
    for (mut archive, file_exists) in checked {
        let stale = archive.file.is_empty() || in_temp(&archive.file) || !file_exists;
        if !stale {
            // The file is back: the restored-missing exemption has done its job.
            if lanrurugi_api::deletions::is_restored_missing(state, archive.id.as_str()).await {
                lanrurugi_api::deletions::clear_restored_missing(state, archive.id.as_str()).await;
            }
            continue;
        }
        // #{specs/028}: a record restored from the deletion journal is waiting for its file to come
        // back (a not-yet-remounted library, a wrong mount that got fixed). Deleting it here would
        // undo the restore before the operator can act, so it is exempt for the journal's window.
        if lanrurugi_api::deletions::is_restored_missing(state, archive.id.as_str()).await {
            kept += 1;
            continue;
        }

        // Repair attempt: the record's `name` is the real destination-facing filename — if a
        // file of exactly that name sits in `archive_dir`, that's almost certainly this
        // archive's own bytes (the crash-after-rename case).
        let candidate = state.library.archive_dir.join(&archive.name);
        if tokio::fs::try_exists(&candidate).await.unwrap_or(false) {
            tracing::info!(
                id = %archive.id,
                file = %candidate.to_string_lossy(),
                "repairing zombie archive: file path now points at archive_dir match"
            );
            let old_file = std::mem::take(&mut archive.file);
            archive.file = candidate.to_string_lossy().to_string();
            if let Err(e) = state
                .lifecycle
                .update_archive(&archive.id, |a| a.file = archive.file.clone())
                .await
            {
                tracing::warn!(id = %archive.id, error = %e, "failed to save repaired archive file path");
                continue;
            }
            if !old_file.is_empty()
                && let Ok(mut conn) = state.redis.config.get().await
            {
                use deadpool_redis::redis::AsyncCommands;
                use lanrurugi_storage::keys::FILEMAP_KEY;
                let _: Result<(), _> = conn.hdel(FILEMAP_KEY, &old_file).await;
                let _: Result<(), _> = conn
                    .hset(FILEMAP_KEY, &archive.file, archive.id.as_str())
                    .await;
            }
            continue;
        }

        if library_missing && !archive.file.is_empty() && !in_temp(&archive.file) {
            kept += 1;
            continue;
        }

        // Not repairable — drop the record and its search index. The bytes (if any survive
        // under a name we can't derive) will be re-catalogued by the watcher/startup scan.
        tracing::info!(
            id = %archive.id,
            name = %archive.name,
            file = %archive.file,
            "deleting zombie archive record whose file is gone"
        );
        if let Err(e) = state.lifecycle.delete_archive(&archive.id).await {
            tracing::warn!(id = %archive.id, error = %e, "failed to delete zombie archive record");
        }
        // The record is gone, so nothing can ever ask for its thumbnail again; keeping the entry
        // would just leave the id blacklisted for a future import that reuses it.
        lanrurugi_api::thumbnail_failures::clear_archive(state, archive.id.as_str()).await;
        if !archive.file.is_empty()
            && let Ok(mut conn) = state.redis.config.get().await
        {
            use deadpool_redis::redis::AsyncCommands;
            use lanrurugi_storage::keys::FILEMAP_KEY;
            let _: Result<(), _> = conn.hdel(FILEMAP_KEY, &archive.file).await;
        }
    }
    if kept > 0 {
        storage_warnings::report(StorageWarning::LibraryMissing);
        tracing::warn!(
            records = kept,
            library = %state.library.archive_dir.display(),
            "none of the library's archive files exist — is the library volume mounted? \
             Keeping the archive records instead of deleting them"
        );
    }
}

/// `POST /database/rebuild-index`, synchronously to completion rather than as a background job —
/// appropriate for a one-shot CLI invocation (e.g. run once after upgrading from legacy, or from
/// a maintenance cron, without needing an HTTP client to poll a job ID).
/// `reset-safety-password`: clears the safety password and every lockout key without needing a
/// login. Never prints or accepts the secret itself.
async fn reset_safety_password(args: ResetSafetyPasswordArgs) -> anyhow::Result<()> {
    let redis = lanrurugi_storage::redis::RedisDbs::connect(&args.redis_url)?;
    let mut conn = redis.config.get().await?;
    let _: () = conn
        .hdel(
            lanrurugi_storage::keys::CONFIG_KEY,
            &[
                lanrurugi_storage::keys::SAFETY_PASSWORD_HASH_FIELD,
                lanrurugi_storage::keys::SAFETY_PASSWORD_SET_AT_FIELD,
            ][..],
        )
        .await?;

    // `SCAN`, never `KEYS`: a production config DB can hold far more than this app's own keys.
    let mut cursor = 0u64;
    let mut removed = 0usize;
    loop {
        let (next, keys): (u64, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg("LANRURUGI_SAFETY_*")
            .arg("COUNT")
            .arg(200u64)
            .query_async(&mut conn)
            .await?;
        if !keys.is_empty() {
            let _: () = conn.del(keys.as_slice()).await?;
            removed += keys.len();
        }
        cursor = next;
        if cursor == 0 {
            break;
        }
    }

    println!(
        "safety password cleared ({removed} lockout key(s) removed); set a new one in Settings"
    );
    Ok(())
}

/// The library check (spec 036): every derived set against the records, drift rewritten and
/// reported — a clean pass is one info line; drift is a warning (a telemetry event) and an
/// activity record. Run after the start-up scan and once a day after that.
async fn run_library_check(state: &AppState) -> serde_json::Value {
    match state.lifecycle.reconcile().await {
        Ok(report) => {
            let json = serde_json::to_value(&report).unwrap_or_default();
            if report.is_clean() {
                tracing::info!(
                    archives = report.archives_checked,
                    tanks = report.tanks_checked,
                    elapsed_ms = report.elapsed_ms,
                    "library check: derived data matches the records"
                );
            } else {
                tracing::warn!(
                    report = %json,
                    "library check: derived data disagreed with the records and was rewritten"
                );
                lanrurugi_api::activity::record_automatic(
                    state,
                    "library",
                    lanrurugi_storage::activity::action_types::LIBRARY_RECONCILE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: None,
                        label: None,
                        kind: Some("database".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Success,
                    Some(json.clone()),
                    None,
                )
                .await;
            }
            lanrurugi_core::memory::release_free_heap_soon("library check finished");
            json
        }
        Err(e) => {
            tracing::error!(error = %e, "library check failed");
            serde_json::json!({ "error": e.to_string() })
        }
    }
}

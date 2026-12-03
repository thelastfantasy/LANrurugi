//! Bridges CPU-bound `rayon` work into async code via `tokio::task::spawn_blocking`, per
//! constitution Principle III / research.md §5. No CPU-bound work (hashing, image decode/resize)
//! may run directly inside an `async fn` body on a Tokio worker thread — this is the only sanctioned
//! way to cross that boundary.

use tokio::task::JoinError;

#[derive(Debug, thiserror::Error)]
pub enum BlockingTaskError {
    #[error("blocking task panicked or was cancelled: {0}")]
    Join(#[from] JoinError),
}

/// Runs `f` on Tokio's blocking-thread pool, off the async reactor, so callers proceed
/// concurrently while `f` (typically a rayon parallel-iterator/scope call) runs.
pub async fn run_blocking<F, T>(f: F) -> Result<T, BlockingTaskError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(Into::into)
}

/// Thread budget for CPU-bound `rayon` work — roughly 30% of available cores, matching
/// `lanrurugi-api::recommend_precompute::precompute_worker_budget`'s own formula (duplicated here
/// per that crate's own doc comment, since this crate can't depend on `lanrurugi-api`). Callers
/// whose `work` closure blocks on an external, effectively single-threaded resource (e.g. `parallel_map`
/// below, when `work` is a GPU-worker IPC round trip) especially need this: without a cap, rayon's
/// uncapped global pool (one thread per core) spins up one OS thread per item that all sit blocked
/// waiting on that same serial resource, starving the host's other threads — including the server's
/// own Tokio runtime workers — of CPU scheduling time (issue #103: this starved `/health` itself
/// during concurrent translation).
fn worker_budget() -> usize {
    (std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        * 3
        / 10)
        .max(1)
}

/// How many reader pages may be decoded and converted at once (`LANRURUGI_PAGE_CONCURRENCY`
/// overrides it).
///
/// A memory bound, not a CPU one: each in-flight page holds its decoded image (3 bytes per pixel
/// — 8–12 MB for a normal page, far more for a 3000×4000 scan) plus the encoder's own buffers, so
/// "one per core" turns a 64-core host into 64 simultaneous page decodes. Eight is already more
/// than the reader's own prefetch window needs, and the singleflight in front of this collapses
/// duplicate keys anyway. The running limit can change later (low-memory mode, #332); this is
/// the starting point.
pub fn page_concurrency() -> usize {
    env_override("LANRURUGI_PAGE_CONCURRENCY").unwrap_or_else(|| cores().min(8))
}

/// How many cover/page thumbnails may be generated at once (`LANRURUGI_THUMBNAIL_CONCURRENCY`
/// overrides it).
///
/// Its own pool, not the reader's (#330): a homepage asks for hundreds of covers in one second,
/// and sharing one limit with pages let those take every slot a page being read needed. A
/// thumbnail is decoded at a reduced scale where the format allows, so a few at a time keep up.
pub fn thumbnail_concurrency() -> usize {
    env_override("LANRURUGI_THUMBNAIL_CONCURRENCY").unwrap_or_else(|| cores().min(4))
}

fn cores() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

/// A positive integer from `name`, if set to one.
fn env_override(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()?
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|&n| n > 0)
}

/// How many archives a library scan ingests at once.
///
/// `available_parallelism() * 4` was the old default and the wrong one: ingest is CPU-bound
/// (decode, hash, thumbnail), so four tasks per core saturate the machine and starve the HTTP
/// handlers sharing the process — a 1.1 TB library made `/api/info` take ~60 s on a 12-core box
/// (issue #206). Half the cores leaves the API real headroom; `LANRURUGI_SCAN_CONCURRENCY`
/// overrides it outright. Also sizes the scanner's own Redis pools, so the two cannot disagree.
pub fn scan_concurrency() -> usize {
    if let Ok(raw) = std::env::var("LANRURUGI_SCAN_CONCURRENCY")
        && let Ok(parsed) = raw.trim().parse::<usize>()
        && parsed > 0
    {
        return parsed;
    }
    (std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        / 2)
    .max(2)
}

/// Hands back the memory the calling thread holds unused. Set once by the server, whose allocator
/// keeps freed pages with the thread that used them; unset (tests, tools) means nothing runs.
static THREAD_RELEASE: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

pub fn set_thread_release_hook(hook: fn()) {
    let _ = THREAD_RELEASE.set(hook);
}

/// Runs the release hook on the calling thread, if one is set — for a pool's `exit_handler`.
pub fn release_this_thread() {
    if let Some(hook) = THREAD_RELEASE.get() {
        hook();
    }
}

static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();

/// The one capped pool every batch in this workspace runs on. Built once (spawning a thread pool
/// per call, which is what this replaced, paid thread-create/teardown on every batch).
fn pool() -> &'static rayon::ThreadPool {
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(worker_budget())
            .build()
            .expect("rayon pool build")
    })
}

/// Asks every thread of the shared pool to release what it holds, without waiting: a thread busy
/// with another batch does it when that batch ends. A pool never built has nothing to release.
pub fn release_pool_threads() {
    if THREAD_RELEASE.get().is_some()
        && let Some(pool) = POOL.get()
    {
        pool.spawn_broadcast(|_| release_this_thread());
    }
}

/// Runs `work` inside that shared capped pool — for a caller that needs `rayon` over a slice it
/// already owns instead of [`parallel_map`]'s owned-`Vec` shape. Anything CPU-bound and parallel
/// must go through here (or `parallel_map`), never rayon's uncapped global pool.
pub fn with_thread_pool<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    pool().install(work)
}

/// Runs a rayon parallel operation over `items`, off the async reactor, on a pool capped to
/// `worker_budget()` threads (not rayon's uncapped global pool — see that function's doc comment
/// for why).  `work` executes once per item; results are collected in input order.
pub async fn parallel_map<T, R, F>(items: Vec<T>, work: F) -> Result<Vec<R>, BlockingTaskError>
where
    T: Send + 'static,
    R: Send + 'static,
    F: Fn(T) -> R + Send + Sync + 'static,
{
    run_blocking(move || {
        use rayon::prelude::*;
        with_thread_pool(|| items.into_par_iter().map(work).collect())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn parallel_map_preserves_order() {
        let input: Vec<u32> = (0..1000).collect();
        let result = parallel_map(input.clone(), |x| x * 2).await.unwrap();
        let expected: Vec<u32> = input.into_iter().map(|x| x * 2).collect();
        assert_eq!(result, expected);
    }

    #[tokio::test]
    async fn run_blocking_does_not_block_concurrent_tasks() {
        use std::time::Duration;

        let blocking = run_blocking(|| {
            std::thread::sleep(Duration::from_millis(200));
            42
        });
        let fast = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            "fast task finished first"
        };

        let (blocking_result, fast_result) = tokio::join!(blocking, fast);
        assert_eq!(blocking_result.unwrap(), 42);
        assert_eq!(fast_result, "fast task finished first");
    }
}

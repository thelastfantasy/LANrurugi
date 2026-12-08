//! Sampled heap profile: which code holds the program's live memory. The "in use" total says how
//! much; this says where, so a slow rise can be traced to the code that keeps it.
//!
//! Off unless `LANRURUGI_HEAP_PROFILE` is set, when [`TrackedMimalloc`](super::memory::TrackedMimalloc)
//! samples about one allocation per [`DEFAULT_INTERVAL`] bytes allocated (exponentially spaced, so
//! a repeating allocation pattern cannot line up with the samples), records its call stack, and
//! forgets it again when it is freed. Each sample stands for `size / (1 - e^(-size / interval))`
//! bytes, tcmalloc's estimator. While off, an allocation costs one relaxed load.
//!
//! [`start`] writes a report to the log directory every [`DUMP_EVERY`]; two reports taken apart
//! show what grew in between.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Average bytes allocated between two samples.
pub const DEFAULT_INTERVAL: u64 = 512 * 1024;
const DUMP_EVERY: Duration = Duration::from_secs(15 * 60);
const KEEP_REPORTS: usize = 48;
const MAX_FRAMES: usize = 48;
const SHARDS: usize = 64;
/// Frames shown per stack once the allocator's own are skipped.
const SHOWN_FRAMES: usize = 14;

static ENABLED: AtomicBool = AtomicBool::new(false);
static INTERVAL: AtomicU64 = AtomicU64::new(DEFAULT_INTERVAL);

struct Sample {
    stack: u64,
    weight: u64,
}

/// Live samples by address, sharded so frees on different threads rarely meet on one lock.
static LIVE: [Mutex<Option<HashMap<usize, Sample>>>; SHARDS] = [const { Mutex::new(None) }; SHARDS];
/// Instruction pointers of each distinct stack, by its hash.
static STACKS: Mutex<Option<HashMap<u64, Vec<usize>>>> = Mutex::new(None);

thread_local! {
    /// Set while this thread is inside the profiler: its own allocations are not sampled, and a
    /// free cannot re-enter a shard lock the thread already holds.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// Bytes left before this thread's next sample.
    static UNTIL_SAMPLE: Cell<i64> = const { Cell::new(0) };
    static RNG: Cell<u64> = const { Cell::new(0) };
}

/// Turns sampling on; `interval` is the average gap in bytes.
pub fn enable(interval: u64) {
    INTERVAL.store(interval.max(1), Ordering::Relaxed);
    ENABLED.store(true, Ordering::Release);
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[inline]
pub fn on_alloc(ptr: *mut u8, size: usize) {
    if ENABLED.load(Ordering::Relaxed) {
        sample_alloc(ptr as usize, size);
    }
}

#[inline]
pub fn on_free(ptr: *mut u8) {
    if ENABLED.load(Ordering::Relaxed) {
        forget(ptr as usize);
    }
}

fn shard(addr: usize) -> &'static Mutex<Option<HashMap<usize, Sample>>> {
    // Allocations are at least 8-byte aligned, so the low bits carry nothing.
    &LIVE[(addr >> 4).wrapping_mul(0x9E37_79B9) % SHARDS]
}

/// Runs `f` unless this thread is already inside the profiler (or its thread-locals are gone).
fn guarded(f: impl FnOnce()) {
    let _ = BUSY.try_with(|busy| {
        if busy.get() {
            return;
        }
        busy.set(true);
        f();
        busy.set(false);
    });
}

fn next_interval() -> i64 {
    next_interval_with(INTERVAL.load(Ordering::Relaxed) as f64)
}

fn next_interval_with(mean: f64) -> i64 {
    let random = RNG
        .try_with(|rng| {
            let mut x = rng.get();
            if x == 0 {
                x = (rng as *const Cell<u64> as usize as u64) ^ 0x2545_F491_4F6C_DD1D;
            }
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            rng.set(x);
            x
        })
        .unwrap_or(1);
    // Uniform in (0, 1], then exponentially distributed with the configured mean.
    let unit = ((random >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
    (-unit.ln() * mean).max(1.0) as i64
}

#[cold]
fn sample_alloc(addr: usize, size: usize) {
    guarded(|| {
        let due = UNTIL_SAMPLE
            .try_with(|left| {
                let remaining = left.get() - size as i64;
                if remaining > 0 {
                    left.set(remaining);
                    false
                } else {
                    left.set(next_interval());
                    true
                }
            })
            .unwrap_or(false);
        if due {
            record(addr, size);
        }
    });
}

fn weight(size: usize) -> u64 {
    weight_with(size, INTERVAL.load(Ordering::Relaxed) as f64)
}

fn weight_with(size: usize, interval: f64) -> u64 {
    let size = size as f64;
    let probability = 1.0 - (-size / interval).exp();
    if probability <= 0.0 {
        return interval as u64;
    }
    (size / probability) as u64
}

fn record(addr: usize, size: usize) {
    let mut frames = [0usize; MAX_FRAMES];
    let mut depth = 0;
    // SAFETY: called with this thread's `BUSY` set, so the tracer's own allocations are not traced
    // in turn; the unsynchronized variant only skips a lock this process does not need here.
    unsafe {
        backtrace::trace_unsynchronized(|frame| {
            frames[depth] = frame.ip() as usize;
            depth += 1;
            depth < MAX_FRAMES
        });
    }
    let frames = &frames[..depth];
    let stack = frames.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, ip| {
        (hash ^ *ip as u64).wrapping_mul(0x0000_0100_0000_01b3)
    });
    {
        let mut stacks = STACKS.lock().unwrap_or_else(|e| e.into_inner());
        stacks
            .get_or_insert_with(HashMap::new)
            .entry(stack)
            .or_insert_with(|| frames.to_vec());
    }
    let mut live = shard(addr).lock().unwrap_or_else(|e| e.into_inner());
    live.get_or_insert_with(HashMap::new).insert(
        addr,
        Sample {
            stack,
            weight: weight(size),
        },
    );
}

fn forget(addr: usize) {
    guarded(|| {
        let mut live = shard(addr).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = live.as_mut() {
            map.remove(&addr);
        }
    });
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HeapReport {
    pub taken_at: String,
    pub interval_bytes: u64,
    /// The allocator's exact count of live bytes, to judge how much the samples account for.
    pub in_use_bytes: Option<u64>,
    /// Live bytes when sampling started: memory allocated before then is not in any sample.
    pub in_use_at_start_bytes: Option<u64>,
    /// What the live samples add up to.
    pub sampled_bytes: u64,
    pub stacks: Vec<HeapStack>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HeapStack {
    pub bytes: u64,
    pub samples: u64,
    /// Innermost first. As written by the server these are `file+0xoffset`; `heap-symbolize`
    /// turns them into function names and drops the allocator's own frames.
    pub frames: Vec<String>,
}

static IN_USE_AT_START: AtomicU64 = AtomicU64::new(u64::MAX);

/// Executable mappings of this process: (start, end, file offset, path).
fn executable_mappings() -> Vec<(usize, usize, usize, String)> {
    let Ok(maps) = std::fs::read_to_string("/proc/self/maps") else {
        return Vec::new();
    };
    maps.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let range = fields.next()?;
            let perms = fields.next()?;
            let offset = usize::from_str_radix(fields.next()?, 16).ok()?;
            let path = fields.nth(2)?.to_string();
            if !perms.contains('x') || !path.starts_with('/') {
                return None;
            }
            let (start, end) = range.split_once('-')?;
            Some((
                usize::from_str_radix(start, 16).ok()?,
                usize::from_str_radix(end, 16).ok()?,
                offset,
                path,
            ))
        })
        .collect()
}

/// Live samples grouped by call stack, largest first, frames as `file+0xoffset`; `None` while
/// sampling is off. Names are resolved in another process ([`symbolize_report`]): resolving them
/// here would load the symbol tables into this heap and stay there, inflating what is measured.
pub fn report(top: usize) -> Option<HeapReport> {
    if !is_enabled() {
        return None;
    }
    let mut result = None;
    guarded(|| {
        let mut by_stack: HashMap<u64, (u64, u64)> = HashMap::new();
        for shard in &LIVE {
            let live = shard.lock().unwrap_or_else(|e| e.into_inner());
            for sample in live.iter().flat_map(|map| map.values()) {
                let entry = by_stack.entry(sample.stack).or_default();
                entry.0 += sample.weight;
                entry.1 += 1;
            }
        }
        let sampled_bytes = by_stack.values().map(|(bytes, _)| bytes).sum();
        let mut ranked: Vec<(u64, u64, u64)> = by_stack
            .into_iter()
            .map(|(id, (bytes, samples))| (id, bytes, samples))
            .collect();
        ranked.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        ranked.truncate(top);
        let mappings = executable_mappings();
        let locate = |ip: usize| {
            mappings
                .iter()
                .find(|(start, end, _, _)| (*start..*end).contains(&ip))
                .map_or_else(
                    || format!("{ip:#x}"),
                    |(start, _, offset, path)| format!("{path}+{:#x}", ip - start + offset),
                )
        };
        let stacks_guard = STACKS.lock().unwrap_or_else(|e| e.into_inner());
        let stacks = ranked
            .into_iter()
            .map(|(id, bytes, samples)| HeapStack {
                bytes,
                samples,
                frames: stacks_guard
                    .as_ref()
                    .and_then(|stacks| stacks.get(&id))
                    .map(|frames| frames.iter().map(|ip| locate(*ip)).collect())
                    .unwrap_or_default(),
            })
            .collect();
        drop(stacks_guard);
        let at_start = IN_USE_AT_START.load(Ordering::Relaxed);
        result = Some(HeapReport {
            taken_at: jiff::Timestamp::now().to_string(),
            interval_bytes: INTERVAL.load(Ordering::Relaxed),
            in_use_bytes: super::memory::in_use_bytes(),
            in_use_at_start_bytes: (at_start != u64::MAX).then_some(at_start),
            sampled_bytes,
            stacks,
        });
    });
    result
}

/// Whether a frame belongs to the profiler or the allocator rather than to the code that asked.
fn is_profiler_frame(name: &str) -> bool {
    name.contains("heap_profile")
        || name.contains("TrackedMimalloc")
        || name.contains("__rust_alloc")
        || name.contains("__rust_realloc")
        || name.contains("__rdl_")
        || name.starts_with("__rustc::")
}

/// Generic container and allocation code: true but uninformative as the first frame shown.
fn is_container_frame(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "alloc::",
        "<alloc::",
        "core::",
        "<core::",
        "hashbrown::",
        "<hashbrown::",
        "std::collections::",
        "<std::collections::",
        "<T as alloc::",
    ];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Resolves `file+0xoffset` frames written by another run of this same program against this
/// process's own mappings of those files.
fn resolve_frames(frames: &[String]) -> Vec<String> {
    let mappings = executable_mappings();
    let names: Vec<String> = frames
        .iter()
        .map(|frame| {
            let Some((path, offset)) = frame.rsplit_once("+0x") else {
                return frame.clone();
            };
            let Ok(offset) = usize::from_str_radix(offset, 16) else {
                return frame.clone();
            };
            let Some(ip) = mappings
                .iter()
                .find_map(|(start, end, map_offset, map_path)| {
                    (map_path == path
                        && (*map_offset..*map_offset + (end - start)).contains(&offset))
                    .then(|| start + offset - map_offset)
                })
            else {
                return frame.clone();
            };
            let mut name = None;
            backtrace::resolve(ip as *mut std::ffi::c_void, |symbol| {
                if name.is_none() {
                    name = symbol.name().map(|n| format!("{n:#}"));
                }
            });
            name.unwrap_or_else(|| frame.clone())
        })
        .collect();
    let after_profiler = names
        .iter()
        .rposition(|n| is_profiler_frame(n))
        .map_or(0, |i| i + 1);
    let first = names[after_profiler..]
        .iter()
        .position(|n| !is_container_frame(n))
        .map_or(after_profiler, |i| after_profiler + i);
    names.into_iter().skip(first).take(SHOWN_FRAMES).collect()
}

/// The `heap-symbolize` subcommand: rewrites a report's frames as function names. Run as its own
/// process so the symbol tables it loads never sit in the server's heap.
pub fn symbolize_report(input: &Path, output: &Path) -> std::io::Result<()> {
    let mut report: HeapReport = serde_json::from_slice(&std::fs::read(input)?)?;
    for stack in &mut report.stacks {
        stack.frames = resolve_frames(&stack.frames);
    }
    std::fs::write(output, serde_json::to_vec_pretty(&report)?)
}

/// Turns sampling on when `LANRURUGI_HEAP_PROFILE` is set (`1`, or the average sampling gap in
/// KiB). Call first thing in `main`, so the startup's own allocations are sampled too.
pub fn enable_from_env() {
    let Ok(value) = std::env::var("LANRURUGI_HEAP_PROFILE") else {
        return;
    };
    let interval = match value.trim() {
        "" | "0" | "false" | "off" => return,
        "1" | "true" | "on" => DEFAULT_INTERVAL,
        kib => kib
            .parse::<u64>()
            .map_or(DEFAULT_INTERVAL, |k| k.max(1) * 1024),
    };
    IN_USE_AT_START.store(
        super::memory::in_use_bytes().unwrap_or(0),
        Ordering::Relaxed,
    );
    enable(interval);
}

/// When sampling is on, writes a report into `log_dir` every [`DUMP_EVERY`]
/// (`LANRURUGI_HEAP_PROFILE_EVERY_SECS` overrides it).
pub fn start(log_dir: &Path) {
    if !is_enabled() {
        return;
    }
    let every = std::env::var("LANRURUGI_HEAP_PROFILE_EVERY_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(DUMP_EVERY, |secs| Duration::from_secs(secs.max(10)));
    let dir = log_dir.join("heap-profile");
    tracing::warn!(
        dir = %dir.display(),
        interval_kib = INTERVAL.load(Ordering::Relaxed) / 1024,
        every_secs = every.as_secs(),
        "heap profiling is on (LANRURUGI_HEAP_PROFILE)"
    );
    std::thread::Builder::new()
        .name("heap-profile".into())
        .spawn(move || loop {
            std::thread::sleep(every);
            if let Err(e) = write_report(&dir) {
                tracing::warn!(error = %e, "could not write the heap profile");
            }
        })
        .ok();
}

/// Writes the current report as `heap-<time>.json` (names resolved by a `heap-symbolize` child; the
/// unresolved `.raw.json` is kept if that fails), keeping the newest [`KEEP_REPORTS`].
pub fn write_report(dir: &Path) -> std::io::Result<Option<PathBuf>> {
    let Some(report) = report(60) else {
        return Ok(None);
    };
    std::fs::create_dir_all(dir)?;
    let stamp = jiff::Timestamp::now().strftime("%Y%m%d-%H%M%S");
    let raw = dir.join(format!("heap-{stamp}.raw.json"));
    let named = dir.join(format!("heap-{stamp}.json"));
    std::fs::write(&raw, serde_json::to_vec_pretty(&report)?)?;
    let symbolized = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .arg("heap-symbolize")
            .arg(&raw)
            .arg(&named)
            .stdin(std::process::Stdio::null())
            .status()
    });
    match symbolized {
        Ok(status) if status.success() => {
            let _ = std::fs::remove_file(&raw);
        }
        Ok(status) => tracing::warn!(%status, "heap-symbolize failed; the raw report is kept"),
        Err(e) => {
            tracing::warn!(error = %e, "could not start heap-symbolize; the raw report is kept")
        }
    }
    let mut old: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    old.sort();
    let excess = old.len().saturating_sub(KEEP_REPORTS);
    for path in old.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
    Ok(Some(named))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_allocation_always_weighs_its_size() {
        let size = 64 * DEFAULT_INTERVAL as usize;
        assert_eq!(weight_with(size, DEFAULT_INTERVAL as f64), size as u64);
    }

    #[test]
    fn small_allocations_average_to_their_total() {
        // Sampling a stream of 1 KiB allocations: the samples' weights must add up to about the
        // bytes allocated, which is what makes a report's totals comparable to "in use".
        let interval = 64.0 * 1024.0;
        let mut until = 0i64;
        let mut estimated = 0u64;
        let size = 1024usize;
        let count = 200_000;
        for _ in 0..count {
            until -= size as i64;
            if until <= 0 {
                until = next_interval_with(interval);
                estimated += weight_with(size, interval);
            }
        }
        let actual = (size * count) as f64;
        let error = (estimated as f64 - actual).abs() / actual;
        assert!(error < 0.1, "estimated {estimated}, actual {actual}");
    }
}

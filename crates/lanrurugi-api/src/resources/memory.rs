//! The server process's own memory, split two ways: what the allocator says is in use versus held
//! free, and where the resident set lives (`/proc/self/smaps`). Read on request only — see
//! [`ServerMemory`] — and never on the sampler's tick.

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::resources::heap_profile;
use crate::resources::model::{AllocatorStats, MemoryRegions, ServerMemory};

/// Bytes the program holds through [`TrackedMimalloc`]. Zero means the binary uses another global
/// allocator (tests, tools), and the glibc readings apply instead.
static IN_USE: AtomicU64 = AtomicU64::new(0);

/// mimalloc, plus a running count of live bytes: mimalloc itself only reports what it has committed,
/// which cannot tell memory in use from memory it is keeping for reuse. `lanrurugi-server` installs
/// this as its `#[global_allocator]`.
pub struct TrackedMimalloc;

// SAFETY: every call is forwarded unchanged to `MiMalloc`; the counter never affects the pointers.
unsafe impl GlobalAlloc for TrackedMimalloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { mimalloc::MiMalloc.alloc(layout) };
        if !ptr.is_null() {
            IN_USE.fetch_add(layout.size() as u64, Ordering::Relaxed);
            heap_profile::on_alloc(ptr, layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { mimalloc::MiMalloc.alloc_zeroed(layout) };
        if !ptr.is_null() {
            IN_USE.fetch_add(layout.size() as u64, Ordering::Relaxed);
            heap_profile::on_alloc(ptr, layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // Before the memory goes back: another thread could otherwise be handed the same address
        // and have its own sample forgotten here.
        heap_profile::on_free(ptr);
        unsafe { mimalloc::MiMalloc.dealloc(ptr, layout) };
        IN_USE.fetch_sub(layout.size() as u64, Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        heap_profile::on_free(ptr);
        let new = unsafe { mimalloc::MiMalloc.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            IN_USE.fetch_add(new_size as u64, Ordering::Relaxed);
            IN_USE.fetch_sub(layout.size() as u64, Ordering::Relaxed);
            heap_profile::on_alloc(new, new_size);
        }
        new
    }
}

/// Opts this process out of transparent huge pages. With THP on (always on TrueNAS, for one), most
/// of the heap sat in 2 MiB pages that mimalloc's 64 KiB purges could not return, so freed memory
/// stayed resident. Call first thing in `main`; pages already huge stay as they are.
pub fn disable_huge_pages() {
    #[cfg(target_os = "linux")]
    // SAFETY: `PR_SET_THP_DISABLE` only sets a flag on this process's memory descriptor.
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}

/// `mi_option_purge_delay` (index 15 in mimalloc 3's `mi_option_t`; the Rust bindings name only the
/// v2 options, which number it the same).
const MI_OPTION_PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;

/// Makes mimalloc return a freed page to the system as soon as it is free, instead of after a
/// delay that is only acted on when a later free happens to look. Measured on the dev build: a
/// thumbnail regeneration left ~300 MB resident but unused that neither the job's end nor a forced
/// collect could reach, because the pages sat with the blocking-pool threads that did the work.
pub fn return_memory_promptly() {
    if mimalloc_active() {
        // SAFETY: sets one of mimalloc's own runtime options; no pointers involved.
        unsafe { libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DELAY, 0) };
    }
}

/// Hands memory the allocator holds but nothing uses back to the system, now. mimalloc returns
/// freed pages only after a delay, and only when a later page free happens to look; an idle server
/// after a large job (2 GB at its peak, 404 MB still held an hour later) never gets that far.
pub fn release_free_memory() {
    if mimalloc_active() {
        // SAFETY: takes no pointers; mimalloc is the global allocator when this runs.
        unsafe { libmimalloc_sys::mi_collect(true) };
    }
}

/// Hands back what *the calling thread* holds unused. mimalloc keeps freed pages with the thread
/// that used them, and no other thread's collect reaches those; so each thread is asked to do it
/// itself — when it goes idle, before it exits, and on the shared pool after a job.
pub fn release_thread_memory(force: bool) {
    if mimalloc_active() {
        // SAFETY: takes no pointers; acts on the calling thread's own heap.
        unsafe { libmimalloc_sys::mi_collect(force) };
    }
}

/// [`release_thread_memory`] at most once a second per thread, for hooks that fire on every idle
/// moment (a busy runtime worker parks many times a second).
pub fn release_thread_memory_throttled() {
    use std::cell::Cell;
    use std::time::{Duration, Instant};
    thread_local!(static LAST: Cell<Option<Instant>> = const { Cell::new(None) });
    let now = Instant::now();
    let due = LAST.with(|last| {
        let due = last
            .get()
            .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(1));
        if due {
            last.set(Some(now));
        }
        due
    });
    if due {
        release_thread_memory(false);
    }
}

/// Bytes the program currently has allocated, when the server's counting allocator is installed.
pub fn in_use_bytes() -> Option<u64> {
    mimalloc_active().then(|| IN_USE.load(Ordering::Relaxed))
}

fn mimalloc_active() -> bool {
    IN_USE.load(Ordering::Relaxed) > 0
}

/// Smallest reservation counted as a thread's stack rather than its signal stack.
const THREAD_STACK_MIN_BYTES: u64 = 256 * 1024;

/// glibc gives every arena but the main one a heap of this size, aligned to it (`HEAP_MAX_SIZE` on
/// 64-bit), which is what makes those heaps recognisable in `smaps`.
const ARENA_HEAP_BYTES: u64 = 64 * 1024 * 1024;

pub fn read(at: i64) -> ServerMemory {
    let (allocator, allocator_unavailable) = match allocator_stats() {
        Ok(stats) => (Some(stats), None),
        Err(reason) => (None, Some(reason)),
    };
    let (regions, regions_unavailable) = match read_regions() {
        Ok(regions) => (Some(regions), None),
        Err(reason) => (None, Some(reason)),
    };
    let mut allocator = allocator;
    if let (Some(stats), Some(regions)) = (allocator.as_mut(), regions.as_ref())
        && stats.name == "mimalloc"
    {
        // mimalloc's commit counter does not fall when it purges, so it overstates what is held;
        // the resident size of its own regions does not. `in_use_bytes` counts the program's own
        // allocations only, so what is left holds the C libraries' (they allocate through mimalloc
        // too) along with mimalloc's free pages. Thread stacks are not part of it.
        let allocator_resident = if regions.allocator_bytes > 0 {
            regions.allocator_bytes
        } else {
            regions.heap_bytes + regions.arena_bytes + regions.other_anon_bytes
        };
        stats.free_bytes = allocator_resident.saturating_sub(stats.in_use_bytes);
    }
    ServerMemory {
        at,
        rss_bytes: resident_bytes(),
        allocator,
        allocator_unavailable,
        regions,
        regions_unavailable,
        // Filled in by the route, which has the app state these need.
        structures: Vec::new(),
        job_kinds: Vec::new(),
    }
}

fn resident_bytes() -> Option<u64> {
    crate::resources::portable::process_memory(std::process::id()).map(|(rss, _)| rss)
}

fn read_regions() -> Result<MemoryRegions, String> {
    let text = std::fs::read_to_string("/proc/self/smaps")
        .map_err(|error| format!("smaps_unreadable: {error}"))?;
    let exe = std::fs::read_link("/proc/self/exe")
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(classify_smaps(&text, &exe, !mimalloc_active()))
}

/// Sorts every mapping's `Rss:` into one bucket. Pure, so it is tested against real kernel text.
/// `glibc_arenas` says whether 64 MiB-aligned anonymous regions are glibc arena heaps; under
/// mimalloc they are its own segments and count as other anonymous memory.
pub fn classify_smaps(text: &str, exe: &str, glibc_arenas: bool) -> MemoryRegions {
    let exe = exe.trim_end_matches(" (deleted)");
    let mut regions = MemoryRegions::default();
    let mut current: Option<(u64, u64, String)> = None;
    // A thread's stack is mapped read-write right above a one-page inaccessible guard; the
    // previous header says whether this mapping is one.
    let mut previous: Option<Header> = None;
    let mut is_thread_stack = false;
    for line in text.lines() {
        if let Some(header) = parse_header_full(line) {
            is_thread_stack = header.path.is_empty()
                && header.perms.starts_with("rw")
                && previous.as_ref().is_some_and(|guard| {
                    guard.path.is_empty()
                        && guard.perms.starts_with("---")
                        && guard.end == header.start
                        && guard.end - guard.start <= 64 * 1024
                });
            current = Some((header.start, header.end - header.start, header.path.clone()));
            previous = Some(header);
            continue;
        }
        let Some(rest) = line.strip_prefix("Rss:") else {
            continue;
        };
        let Some((start, size, path)) = current.as_ref() else {
            continue;
        };
        let rss = rest
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
            * 1024;
        let path = path.trim_end_matches(" (deleted)");
        if path.contains("onnxruntime") {
            regions.model_runtime_loaded = true;
        }
        regions.total_bytes += rss;
        match path {
            "[heap]" => regions.heap_bytes += rss,
            "[stack]" => regions.stack_bytes += rss,
            _ if path.starts_with("[anon:mimalloc") => regions.allocator_bytes += rss,
            "" if is_thread_stack => {
                regions.thread_stack_bytes += rss;
                // Every Rust thread also has a small signal stack behind its own guard page; only a
                // real stack (megabytes reserved) counts as a thread.
                if *size >= THREAD_STACK_MIN_BYTES {
                    regions.thread_stacks += 1;
                }
            }
            "" if glibc_arenas && start % ARENA_HEAP_BYTES == 0 && *size <= ARENA_HEAP_BYTES => {
                regions.arena_bytes += rss;
                regions.arena_regions += 1;
            }
            "" => regions.other_anon_bytes += rss,
            _ if path.starts_with('[') => regions.other_anon_bytes += rss,
            _ if !exe.is_empty() && path == exe => regions.binary_bytes += rss,
            _ if path.contains(".so") => regions.library_bytes += rss,
            _ => regions.other_file_bytes += rss,
        }
    }
    regions
}

/// One mapping's header line: `start-end perms offset dev inode [path]`.
struct Header {
    start: u64,
    end: u64,
    perms: String,
    path: String,
}

/// `None` for the field lines that follow a header.
fn parse_header_full(line: &str) -> Option<Header> {
    let mut fields = line.split_whitespace();
    let (start, end) = fields.next()?.split_once('-')?;
    let start = u64::from_str_radix(start, 16).ok()?;
    let end = u64::from_str_radix(end, 16).ok()?.max(start);
    let perms = fields.next()?.to_string();
    let path = fields.skip(3).collect::<Vec<_>>().join(" ");
    Some(Header {
        start,
        end,
        perms,
        path,
    })
}

/// Number of `<heap nr=…>` elements in `malloc_info`'s XML: one per arena.
pub fn count_arenas(xml: &str) -> u64 {
    xml.matches("<heap nr=").count() as u64
}

/// The arena cap glibc applies: `MALLOC_ARENA_MAX`, else the `glibc.malloc.arena_max` tunable, else
/// eight per core on 64-bit. The flag says whether it was configured.
pub fn arena_limit(
    env_max: Option<&str>,
    tunables: Option<&str>,
    cores: usize,
) -> (Option<u64>, bool) {
    let configured = env_max
        .and_then(|value| value.trim().parse::<u64>().ok())
        .or_else(|| {
            tunables?.split(':').find_map(|pair| {
                pair.strip_prefix("glibc.malloc.arena_max=")?
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
        })
        .filter(|limit| *limit > 0);
    match configured {
        Some(limit) => (Some(limit), true),
        None => ((cores > 0).then(|| cores as u64 * 8), false),
    }
}

fn allocator_stats() -> Result<AllocatorStats, String> {
    if mimalloc_active() {
        Ok(mimalloc_stats())
    } else {
        system_allocator_stats()
    }
}

fn mimalloc_stats() -> AllocatorStats {
    let mut commit = 0usize;
    let mut ignored = [0usize; 7];
    let [elapsed, user, system, rss, peak_rss, peak_commit, faults] = &mut ignored;
    // SAFETY: every out-pointer is a valid `usize` for the duration of the call.
    unsafe {
        libmimalloc_sys::mi_process_info(
            elapsed,
            user,
            system,
            rss,
            peak_rss,
            &mut commit,
            peak_commit,
            faults,
        )
    };
    let in_use = IN_USE.load(Ordering::Relaxed);
    AllocatorStats {
        name: "mimalloc".to_string(),
        in_use_bytes: in_use,
        // Committed but not handed out. Replaced in `read` by the resident figure when `smaps` is
        // readable, since this counter stays high after mimalloc returns memory.
        free_bytes: (commit as u64).saturating_sub(in_use),
        mmapped_bytes: 0,
        releasable_top_bytes: 0,
        arenas: None,
        arena_limit: None,
        arena_limit_configured: false,
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn system_allocator_stats() -> Result<AllocatorStats, String> {
    // SAFETY: `mallinfo2` only reads the allocator's own counters.
    let info = unsafe { libc::mallinfo2() };
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let (arena_limit, arena_limit_configured) = arena_limit(
        std::env::var("MALLOC_ARENA_MAX").ok().as_deref(),
        std::env::var("GLIBC_TUNABLES").ok().as_deref(),
        cores,
    );
    Ok(AllocatorStats {
        name: "glibc".to_string(),
        in_use_bytes: (info.uordblks + info.hblkhd) as u64,
        free_bytes: info.fordblks as u64,
        mmapped_bytes: info.hblkhd as u64,
        releasable_top_bytes: info.keepcost as u64,
        arenas: malloc_info_xml().map(|xml| count_arenas(&xml)),
        arena_limit,
        arena_limit_configured,
    })
}

/// `malloc_info`'s XML report, written into an in-memory stream.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn malloc_info_xml() -> Option<String> {
    let mut buffer: *mut libc::c_char = std::ptr::null_mut();
    let mut length: libc::size_t = 0;
    // SAFETY: `open_memstream` owns `buffer` until `fclose`, after which it is ours to read and free;
    // `length` is the number of bytes written.
    unsafe {
        let stream = libc::open_memstream(&mut buffer, &mut length);
        if stream.is_null() {
            return None;
        }
        let ok = libc::malloc_info(0, stream) == 0;
        libc::fclose(stream);
        let text = (ok && !buffer.is_null()).then(|| {
            String::from_utf8_lossy(std::slice::from_raw_parts(buffer.cast::<u8>(), length))
                .into_owned()
        });
        libc::free(buffer.cast());
        text
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn system_allocator_stats() -> Result<AllocatorStats, String> {
    Err("unsupported_allocator".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from a real `/proc/<pid>/smaps` of lanrurugi-server: the main heap, one 64 MiB-aligned
    // arena heap with its reserved remainder, a thread stack, the binary and a library.
    const SMAPS: &str = "\
55d0a7dc1000-55d0a7e00000 r--p 00000000 00:3a 1234                       /usr/local/bin/lanrurugi-server
Size:                252 kB
Rss:                 200 kB
55d0a9000000-55d0a9400000 rw-p 00000000 00:00 0                          [heap]
Size:               4096 kB
Rss:                3000 kB
7fc5c4000000-7fc5c7ff0000 rw-p 00000000 00:00 0
Size:              65472 kB
Rss:               61068 kB
7fc5c7ff0000-7fc5c8000000 ---p 00000000 00:00 0
Size:                 64 kB
Rss:                   0 kB
7fc5c8100000-7fc5c8301000 rw-p 00000000 00:00 0
Size:               2052 kB
Rss:                  40 kB
7fc5d8000000-7fc5d8100000 r-xp 00000000 00:3a 99                         /usr/lib/x86_64-linux-gnu/libc.so.6
Size:               1024 kB
Rss:                 900 kB
7ffda7340000-7ffda7362000 rw-p 00000000 00:00 0                          [stack]
Size:                136 kB
Rss:                  24 kB
";

    #[test]
    fn smaps_rss_is_split_by_mapping_kind() {
        let regions = classify_smaps(SMAPS, "/usr/local/bin/lanrurugi-server", true);
        assert_eq!(regions.binary_bytes, 200 * 1024);
        assert_eq!(regions.heap_bytes, 3000 * 1024);
        assert_eq!(regions.arena_bytes, 61068 * 1024);
        assert_eq!(
            regions.arena_regions, 1,
            "the reserved remainder is not aligned"
        );
        assert_eq!(regions.other_anon_bytes, 40 * 1024);
        assert_eq!(regions.library_bytes, 900 * 1024);
        assert_eq!(regions.stack_bytes, 24 * 1024);
        assert_eq!(
            regions.total_bytes,
            (200 + 3000 + 61068 + 40 + 900 + 24) * 1024
        );
        assert!(!regions.model_runtime_loaded);
    }

    #[test]
    fn mimalloc_regions_and_thread_stacks_get_their_own_buckets() {
        let text = "\
7f0000000000-7f0040000000 rw-p 00000000 00:00 0 [anon:mimalloc]
Rss:              5000 kB
7f1000000000-7f1000001000 ---p 00000000 00:00 0
Rss:                 0 kB
7f1000001000-7f1000801000 rw-p 00000000 00:00 0
Rss:               900 kB
7f1100000000-7f1100001000 ---p 00000000 00:00 0
Rss:                 0 kB
7f1100001000-7f1100006000 rw-p 00000000 00:00 0
Rss:                 8 kB
7f2000000000-7f2000300000 rw-p 00000000 00:00 0
Rss:               300 kB
";
        let regions = classify_smaps(text, "", false);
        assert_eq!(regions.allocator_bytes, 5000 * 1024);
        // The small region after the second guard is that thread's signal stack: its bytes count,
        // it is not another thread.
        assert_eq!(regions.thread_stack_bytes, (900 + 8) * 1024);
        assert_eq!(regions.thread_stacks, 1);
        assert_eq!(regions.other_anon_bytes, 300 * 1024);
    }

    #[test]
    fn under_mimalloc_aligned_regions_are_not_called_arenas() {
        let regions = classify_smaps(SMAPS, "/usr/local/bin/lanrurugi-server", false);
        assert_eq!(regions.arena_bytes, 0);
        assert_eq!(regions.arena_regions, 0);
        assert_eq!(regions.other_anon_bytes, (61068 + 40) * 1024);
    }

    #[test]
    fn a_replaced_binary_still_counts_as_the_binary() {
        let text = "\
55d0a7dc1000-55d0a7e00000 r--p 00000000 00:3a 1234 /usr/local/bin/lanrurugi-server (deleted)
Rss:                 8 kB
";
        let regions = classify_smaps(text, "/usr/local/bin/lanrurugi-server (deleted)", true);
        assert_eq!(regions.binary_bytes, 8 * 1024);
    }

    #[test]
    fn a_mapped_onnx_runtime_is_reported() {
        let text = "\
7f0000000000-7f0000100000 r-xp 00000000 00:3a 5 /opt/onnxruntime/lib/libonnxruntime.so.1.22.0
Rss:                 16 kB
";
        let regions = classify_smaps(text, "", true);
        assert!(regions.model_runtime_loaded);
        assert_eq!(regions.library_bytes, 16 * 1024);
    }

    #[test]
    fn arenas_are_counted_from_malloc_info() {
        let xml = r#"<malloc version="1"><heap nr="0"><sizes></sizes></heap><heap nr="1"></heap><total type="fast"/></malloc>"#;
        assert_eq!(count_arenas(xml), 2);
    }

    #[test]
    fn the_arena_limit_prefers_configuration_over_the_per_core_default() {
        assert_eq!(arena_limit(None, None, 12), (Some(96), false));
        assert_eq!(arena_limit(Some("2"), None, 12), (Some(2), true));
        assert_eq!(
            arena_limit(
                None,
                Some("glibc.malloc.tcache_count=0:glibc.malloc.arena_max=4"),
                12
            ),
            (Some(4), true)
        );
        assert_eq!(arena_limit(Some("junk"), None, 12), (Some(96), false));
        assert_eq!(arena_limit(None, None, 0), (None, false));
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn this_process_reports_its_allocator_and_regions() {
        let memory = read(0);
        assert!(memory.allocator.is_some());
        let regions = memory.regions.expect("smaps");
        assert!(regions.total_bytes > 0);
        // Built with mimalloc's `override`, even a test binary's `malloc` is mimalloc: its regions
        // are where the memory is, and glibc's own counters stay near zero.
        assert!(
            regions.allocator_bytes > 0,
            "malloc is not served by mimalloc"
        );
    }
}

//! The server process's own memory, split two ways: what the allocator says is in use versus held
//! free, and where the resident set lives (`/proc/self/smaps`). Read on request only — see
//! [`ServerMemory`] — and never on the sampler's tick.

use crate::resources::model::{AllocatorStats, MemoryRegions, ServerMemory, TrimResult};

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
    ServerMemory {
        at,
        rss_bytes: resident_bytes(),
        allocator,
        allocator_unavailable,
        regions,
        regions_unavailable,
    }
}

/// Asks the allocator to hand its free pages back to the kernel, and reports the resident set either
/// side of it. Blocking: glibc walks every arena under its lock.
pub fn trim(at: i64) -> TrimResult {
    let rss_before_bytes = resident_bytes();
    let (released, unavailable) = match release_free_memory() {
        Ok(released) => (released, None),
        Err(reason) => (false, Some(reason)),
    };
    let memory = read(at);
    TrimResult {
        rss_before_bytes,
        rss_after_bytes: memory.rss_bytes,
        released,
        unavailable,
        memory,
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
    Ok(classify_smaps(&text, &exe))
}

/// Sorts every mapping's `Rss:` into one bucket. Pure, so it is tested against real kernel text.
pub fn classify_smaps(text: &str, exe: &str) -> MemoryRegions {
    let exe = exe.trim_end_matches(" (deleted)");
    let mut regions = MemoryRegions::default();
    let mut current: Option<(u64, u64, String)> = None;
    for line in text.lines() {
        if let Some(header) = parse_header(line) {
            current = Some(header);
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
            "" if start % ARENA_HEAP_BYTES == 0 && *size <= ARENA_HEAP_BYTES => {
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

/// `start-end perms offset dev inode [path]` → `(start, size, path)`; `None` for the field lines.
fn parse_header(line: &str) -> Option<(u64, u64, String)> {
    let mut fields = line.split_whitespace();
    let (start, end) = fields.next()?.split_once('-')?;
    let start = u64::from_str_radix(start, 16).ok()?;
    let end = u64::from_str_radix(end, 16).ok()?;
    let path = fields.skip(4).collect::<Vec<_>>().join(" ");
    Some((start, end.saturating_sub(start), path))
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

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn allocator_stats() -> Result<AllocatorStats, String> {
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

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn release_free_memory() -> Result<bool, String> {
    // SAFETY: `malloc_trim` takes the arena locks itself; it only returns pages that hold no data.
    Ok(unsafe { libc::malloc_trim(0) } == 1)
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn allocator_stats() -> Result<AllocatorStats, String> {
    Err("unsupported_allocator".to_string())
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn release_free_memory() -> Result<bool, String> {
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
        let regions = classify_smaps(SMAPS, "/usr/local/bin/lanrurugi-server");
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
    fn a_replaced_binary_still_counts_as_the_binary() {
        let text = "\
55d0a7dc1000-55d0a7e00000 r--p 00000000 00:3a 1234 /usr/local/bin/lanrurugi-server (deleted)
Rss:                 8 kB
";
        let regions = classify_smaps(text, "/usr/local/bin/lanrurugi-server (deleted)");
        assert_eq!(regions.binary_bytes, 8 * 1024);
    }

    #[test]
    fn a_mapped_onnx_runtime_is_reported() {
        let text = "\
7f0000000000-7f0000100000 r-xp 00000000 00:3a 5 /opt/onnxruntime/lib/libonnxruntime.so.1.22.0
Rss:                 16 kB
";
        let regions = classify_smaps(text, "");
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
        let allocator = memory.allocator.expect("glibc stats");
        assert!(allocator.in_use_bytes > 0);
        assert!(allocator.arenas.is_some_and(|n| n >= 1));
        assert!(memory.regions.expect("smaps").total_bytes > 0);
    }
}

//! Stamped JSON caches for per-archive analysis reports, stored under the cache directory.
//!
//! Each entry is keyed by archive id, and carries the cache version plus the archive file's
//! length and mtime so that a replaced archive recomputes its report.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::fingerprints::archive_stamp;

static CACHE_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    v: u32,
    file_len: u64,
    mtime_ns: u64,
    report: T,
}

pub struct StampedJsonCache {
    root: PathBuf,
}

impl StampedJsonCache {
    pub fn new(cache_dir: &Path, subdir: &str) -> Self {
        Self {
            root: cache_dir.join(subdir),
        }
    }

    fn path_for(&self, id: &str) -> PathBuf {
        let shard = &id[..2.min(id.len())];
        self.root.join(shard).join(format!("{id}.json"))
    }

    pub fn load<T: DeserializeOwned>(&self, id: &str, archive: &Path, version: u32) -> Option<T> {
        let (file_len, mtime_ns) = archive_stamp(archive).ok()?;
        let bytes = std::fs::read(self.path_for(id)).ok()?;
        let stored: Envelope<T> = serde_json::from_slice(&bytes).ok()?;
        if stored.v != version || stored.file_len != file_len || stored.mtime_ns != mtime_ns {
            return None;
        }
        Some(stored.report)
    }

    pub fn save<T: Serialize>(&self, id: &str, archive: &Path, version: u32, report: &T) {
        let result = (|| -> std::io::Result<()> {
            let (file_len, mtime_ns) =
                archive_stamp(archive).map_err(|e| std::io::Error::other(e.to_string()))?;
            let envelope = Envelope {
                v: version,
                file_len,
                mtime_ns,
                report,
            };
            let bytes =
                serde_json::to_vec(&envelope).map_err(|e| std::io::Error::other(e.to_string()))?;
            let path = self.path_for(id);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let seq = CACHE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
            if let Err(e) = std::fs::write(&tmp, bytes) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            if let Err(e) = std::fs::rename(&tmp, &path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            Ok(())
        })();
        if let Err(e) = result {
            tracing::warn!(archive = %id, error = %e, "could not save stamped cache entry");
        }
    }

    pub fn remove(&self, id: &str) {
        let path = self.path_for(id);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), error = %e, "could not remove stamped cache entry");
        }
    }

    pub fn prune(&self, keep: &HashSet<String>, settle: Duration) -> usize {
        let Ok(shards) = std::fs::read_dir(&self.root) else {
            return 0;
        };
        let mut removed = 0;
        for shard in shards.flatten() {
            let Ok(files) = std::fs::read_dir(shard.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                let Some(id) = path
                    .extension()
                    .filter(|e| *e == "json")
                    .and_then(|_| path.file_stem())
                    .and_then(|s| s.to_str())
                else {
                    continue;
                };
                let recent = file
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_none_or(|age| age < settle);
                if !keep.contains(id) && !recent && std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
    }
}

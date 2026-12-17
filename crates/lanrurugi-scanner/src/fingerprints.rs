//! Per-page fingerprints, computed once and shared by every feature that asks "is this the same
//! page" (031: relocation now; similar-image search, page-level duplicate checks and merged-archive
//! member replacement later).
//!
//! Three layers per original entry: name + uncompressed size + CRC32 straight from the archive's
//! directory (no decompression), then SHA-1 and a 64-bit perceptual hash, each computed the first
//! time someone needs it and kept. One JSON file per archive under `<cache_dir>/fingerprints/`, so
//! nothing stays resident and reading one archive's fingerprints reads only that file. A file whose
//! recorded length/mtime no longer match the archive is treated as absent. Patch pages are never
//! recorded: they are not the archive's own bytes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::archive_format::{self, ArchiveFormatError};
use crate::picture::{from_hex, to_hex};

type Result<T> = std::result::Result<T, ArchiveFormatError>;

/// Bumped when the page names a file records would come out differently: 3 decodes an archive's
/// non-UTF-8 names with one encoding for the whole archive, preferring the CJK code pages.
/// New optional per-page fields (such as `image`) stay on version 3 so older caches are kept and
/// filled in lazily by `ensure_picture`.
const VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageFingerprint {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crc32: Option<u32>,
    /// Lower-case hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    /// The page's picture fingerprint, in whatever text form the caller's hasher produces (see
    /// [`FingerprintStore::ensure_phash`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phash: Option<String>,
    /// Display facts about the decoded page (resolution, format, colour, sharpness), stored next to
    /// its picture fingerprint so every image inspection shares one decode and one cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<PageImageInfo>,
    /// Whether decoding this page for `image` was already attempted. A page that fails to decode
    /// stays checked with `image: None`, so repeated reads do not decode it again.
    #[serde(default, skip_serializing_if = "is_false")]
    pub image_checked: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// What a page's image looks like when opened in an image viewer. Every field is optional because
/// an exotic or unreadable page must still be catalogued; `sharpness` is `None` for animations and
/// images that could not be decoded, and is the Laplacian variance on a normalized thumbnail (a
/// relative quality score, higher is crisper).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageImageInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpi_x: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpi_y: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_like: Option<bool>,
}

impl PageImageInfo {
    pub fn empty() -> Self {
        Self {
            width: None,
            height: None,
            format: None,
            color_space: None,
            bit_depth: None,
            sharpness: None,
            noise: None,
            contrast: None,
            dpi_x: None,
            dpi_y: None,
            scan_like: None,
        }
    }
}

/// A page's picture fingerprint together with the display facts computed from the same decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagePicture {
    pub phash: String,
    pub image: PageImageInfo,
}

impl PageFingerprint {
    pub fn sha1_bytes(&self) -> Option<[u8; 20]> {
        self.sha1.as_deref().and_then(from_hex)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveFingerprints {
    v: u32,
    file_len: u64,
    mtime_ns: u64,
    /// Original entries in page order.
    pub pages: Vec<PageFingerprint>,
}

impl ArchiveFingerprints {
    pub fn page(&self, name: &str) -> Option<&PageFingerprint> {
        self.pages.iter().find(|p| p.name == name)
    }
}

static CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Records the instance's cache directory for [`FingerprintStore::configured`]; set once at start.
pub fn set_cache_dir(dir: &Path) {
    let _ = CACHE_DIR.set(dir.to_path_buf());
}

static PAUSED: AtomicBool = AtomicBool::new(false);

/// Holds back fingerprint work nobody asked for (ingest's first layer, the background jobs) while
/// the cache directory is not mounted and the administrator has not said to go ahead: what is
/// computed there would be lost on the next container recreate.
pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::Relaxed);
}

pub fn paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

/// Where the fingerprint files live; cheap to construct.
#[derive(Debug, Clone)]
pub struct FingerprintStore {
    root: PathBuf,
}

impl FingerprintStore {
    /// The store under the instance's cache directory (`LANRURUGI_CACHE_DIR`).
    pub fn new(cache_dir: &Path) -> Self {
        Self {
            root: cache_dir.join("fingerprints"),
        }
    }

    /// The store under the cache directory [`set_cache_dir`] recorded, for code that is not handed
    /// the instance's paths (the scanner's ingest); `None` before it is set (tests, tools).
    pub fn configured() -> Option<Self> {
        if paused() {
            return None;
        }
        CACHE_DIR.get().map(|dir| Self::new(dir))
    }

    fn path_for(&self, id: &str) -> PathBuf {
        let shard = &id[0..2.min(id.len())];
        self.root.join(shard).join(format!("{id}.json"))
    }

    /// The stored fingerprints, if they were taken from the archive file as it is now.
    pub fn load(&self, id: &str, archive: &Path) -> Option<ArchiveFingerprints> {
        let (file_len, mtime_ns) = archive_stamp(archive).ok()?;
        let raw = std::fs::read(self.path_for(id)).ok()?;
        let stored: ArchiveFingerprints = serde_json::from_slice(&raw).ok()?;
        (stored.v == VERSION && stored.file_len == file_len && stored.mtime_ns == mtime_ns)
            .then_some(stored)
    }

    /// The stored fingerprints, or the first layer read from the archive's directory and saved.
    pub fn layer1(&self, id: &str, archive: &Path) -> Result<ArchiveFingerprints> {
        if let Some(stored) = self.load(id, archive) {
            return Ok(stored);
        }
        let (file_len, mtime_ns) = archive_stamp(archive)?;
        let pages = archive_format::page_directory(archive)?
            .into_iter()
            .map(|e| PageFingerprint {
                name: e.name,
                size: e.size,
                crc32: e.crc32,
                sha1: None,
                phash: None,
                image: None,
                image_checked: false,
            })
            .collect();
        let fresh = ArchiveFingerprints {
            v: VERSION,
            file_len,
            mtime_ns,
            pages,
        };
        self.save(id, archive, &fresh)?;
        Ok(fresh)
    }

    /// SHA-1 of each named entry, hashing only those not already recorded, in one pass. Names not
    /// in the archive, and a book's pages, are absent from the result.
    pub fn ensure_sha1(
        &self,
        id: &str,
        archive: &Path,
        names: &[String],
    ) -> Result<HashMap<String, [u8; 20]>> {
        let mut fp = self.layer1(id, archive)?;
        let missing: Vec<String> = names
            .iter()
            .filter(|n| fp.page(n).is_some_and(|p| p.sha1.is_none()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let hashes = archive_format::hash_entries(archive, &missing)?;
            let by_name: HashMap<&str, [u8; 20]> = missing
                .iter()
                .zip(hashes)
                .filter_map(|(n, h)| Some((n.as_str(), h?)))
                .collect();
            for page in &mut fp.pages {
                if let Some(hash) = by_name.get(page.name.as_str()) {
                    page.sha1 = Some(to_hex(hash));
                }
            }
            self.save(id, archive, &fp)?;
        }
        Ok(names
            .iter()
            .filter_map(|n| Some((n.clone(), fp.page(n)?.sha1_bytes()?)))
            .collect())
    }

    /// Picture fingerprint of each named entry, computing only those not already recorded in a
    /// form `current` accepts. `hash` turns a page's bytes into its text form (the caller owns the
    /// image hashing and its encoding); a page it returns `None` for keeps what it had (or stays
    /// absent from the result), and is asked again next time.
    pub fn ensure_phash<C, H>(
        &self,
        id: &str,
        archive: &Path,
        names: &[String],
        current: C,
        hash: H,
    ) -> Result<HashMap<String, String>>
    where
        C: Fn(&str) -> bool,
        H: Fn(&[u8]) -> Option<String>,
    {
        let mut fp = self.layer1(id, archive)?;
        let missing: Vec<String> = names
            .iter()
            .filter(|n| {
                fp.page(n)
                    .is_some_and(|p| !p.phash.as_deref().is_some_and(&current))
            })
            .cloned()
            .collect();
        if !missing.is_empty() && !archive_format::is_book(archive) {
            let mut computed: HashMap<String, String> = HashMap::new();
            archive_format::read_entries_batched(archive, &missing, 16, |batch| {
                for (index, bytes) in batch {
                    if let Some(h) = hash(&bytes) {
                        computed.insert(missing[index].clone(), h);
                    }
                }
                Ok(())
            })?;
            for page in &mut fp.pages {
                if let Some(h) = computed.get(&page.name) {
                    page.phash = Some(h.clone());
                }
            }
            self.save(id, archive, &fp)?;
        }
        Ok(names
            .iter()
            .filter_map(|n| Some((n.clone(), fp.page(n)?.phash.clone()?)))
            .collect())
    }

    /// Picture fingerprint and display information (resolution, format, colour space, sharpness)
    /// of each named entry. `compute` decodes a page once and returns both, so a missing phash and
    /// missing image facts cost a single decode; pages whose phash is current but whose image facts
    /// were never recorded are asked for once and then kept beside the hash.
    pub fn ensure_picture<C, H>(
        &self,
        id: &str,
        archive: &Path,
        names: &[String],
        current: C,
        compute: H,
    ) -> Result<HashMap<String, PagePicture>>
    where
        C: Fn(&str) -> bool,
        H: Fn(&[u8]) -> Option<PagePicture>,
    {
        let mut fp = self.layer1(id, archive)?;
        let missing: Vec<String> = names
            .iter()
            .filter(|n| {
                fp.page(n).is_some_and(|p| {
                    if p.image_checked && p.image.is_none() {
                        return false;
                    }
                    !(p.phash.as_deref().is_some_and(&current) && p.image.is_some())
                })
            })
            .cloned()
            .collect();
        if !missing.is_empty() && !archive_format::is_book(archive) {
            let mut computed: HashMap<String, PagePicture> = HashMap::new();
            archive_format::read_entries_batched(archive, &missing, 16, |batch| {
                for (index, bytes) in batch {
                    if let Some(picture) = compute(&bytes) {
                        computed.insert(missing[index].clone(), picture);
                    }
                }
                Ok(())
            })?;
            let attempted: std::collections::HashSet<&str> =
                missing.iter().map(String::as_str).collect();
            for page in &mut fp.pages {
                if let Some(picture) = computed.get(&page.name) {
                    page.phash = Some(picture.phash.clone());
                    page.image = Some(picture.image.clone());
                    page.image_checked = true;
                } else if attempted.contains(page.name.as_str()) {
                    page.image_checked = true;
                }
            }
            self.save(id, archive, &fp)?;
        }
        Ok(names
            .iter()
            .filter_map(|n| {
                let page = fp.page(n)?;
                Some((
                    n.clone(),
                    PagePicture {
                        phash: page.phash.clone()?,
                        image: page.image.clone().unwrap_or_else(PageImageInfo::empty),
                    },
                ))
            })
            .collect())
    }

    /// Removes the fingerprints of every archive not in `keep`: ones deleted while another cache
    /// directory was in use (an unmounted container's), or left by a crash between a deletion and
    /// its cleanup. A file written within `settle` is left alone: `keep` may have been read before
    /// a concurrent ingest added the archive it belongs to. Returns how many files were removed.
    pub fn prune(
        &self,
        keep: &std::collections::HashSet<String>,
        settle: std::time::Duration,
    ) -> usize {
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

    /// Drops an archive's fingerprints; absent is fine.
    pub fn remove(&self, id: &str) {
        let path = self.path_for(id);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), error = %e, "could not remove page fingerprints");
        }
    }

    /// Writes `fp`, keeping any hash another writer recorded for the same file in the meantime.
    /// Unlocked on purpose: every field is a pure function of the entry's bytes, so the worst a
    /// lost race costs is computing one hash again later.
    fn save(&self, id: &str, archive: &Path, fp: &ArchiveFingerprints) -> Result<()> {
        let mut merged = fp.clone();
        if let Some(existing) = self.load(id, archive)
            && existing.file_len == fp.file_len
            && existing.mtime_ns == fp.mtime_ns
        {
            let old: HashMap<&str, &PageFingerprint> = existing
                .pages
                .iter()
                .map(|p| (p.name.as_str(), p))
                .collect();
            for page in &mut merged.pages {
                if let Some(prev) = old.get(page.name.as_str()) {
                    page.sha1 = page.sha1.take().or_else(|| prev.sha1.clone());
                    page.phash = page.phash.take().or_else(|| prev.phash.clone());
                    page.image = page.image.take().or_else(|| prev.image.clone());
                    page.image_checked |= prev.image_checked;
                }
            }
        }
        let path = self.path_for(id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec(&merged)
            .map_err(|e| ArchiveFormatError::Io(std::io::Error::other(e)))?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// `(length, mtime in ns)` of the archive file; part of the cache stamp for derived reports.
pub fn archive_stamp(archive: &Path) -> Result<(u64, u64)> {
    let meta = std::fs::metadata(archive)?;
    let mtime = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    Ok((meta.len(), mtime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn zip_with(dir: &Path, name: &str, pages: &[(&str, &str)]) -> PathBuf {
        let path = dir.join(name);
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for (entry, content) in pages {
            writer.start_file(*entry, options).unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        path
    }

    #[test]
    fn layer1_records_sizes_without_hashes_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let archive = zip_with(dir.path(), "a.zip", &[("2.jpg", "bb"), ("1.jpg", "a")]);
        let store = FingerprintStore::new(dir.path());
        let fp = store.layer1("abcdef", &archive).unwrap();
        assert_eq!(
            fp.pages
                .iter()
                .map(|p| (p.name.as_str(), p.size))
                .collect::<Vec<_>>(),
            vec![("1.jpg", Some(1)), ("2.jpg", Some(2))]
        );
        assert!(fp
            .pages
            .iter()
            .all(|p| p.sha1.is_none() && p.phash.is_none()));
        assert_eq!(store.load("abcdef", &archive), Some(fp));
    }

    #[test]
    fn failed_picture_decode_is_remembered_and_not_retried() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let archive = zip_with(dir.path(), "a.zip", &[("1.jpg", "bad"), ("2.jpg", "ok")]);
        let store = FingerprintStore::new(dir.path());
        let names = vec!["1.jpg".to_string(), "2.jpg".to_string()];
        let calls = AtomicUsize::new(0);
        let compute = |bytes: &[u8]| {
            calls.fetch_add(1, Ordering::Relaxed);
            (bytes == b"ok").then(|| PagePicture {
                phash: "0000000000000001".to_string(),
                image: PageImageInfo::empty(),
            })
        };
        let first = store
            .ensure_picture("abcdef", &archive, &names, |_| true, compute)
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(first.contains_key("2.jpg"));
        assert!(!first.contains_key("1.jpg"));
        let second = store
            .ensure_picture(
                "abcdef",
                &archive,
                &names,
                |phash| phash == "0000000000000001",
                compute,
            )
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2, "both pages are cached");
        assert!(second.contains_key("2.jpg"));
        let stored = store.load("abcdef", &archive).unwrap();
        let bad = stored.page("1.jpg").unwrap();
        assert!(bad.image_checked);
        assert!(bad.phash.is_none());
        assert!(stored.page("2.jpg").unwrap().image_checked);
    }

    #[test]
    fn stale_picture_format_is_recomputed_after_success() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let archive = zip_with(dir.path(), "a.zip", &[("1.jpg", "ok")]);
        let store = FingerprintStore::new(dir.path());
        let names = vec!["1.jpg".to_string()];
        let calls = AtomicUsize::new(0);
        let compute = |_bytes: &[u8]| {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(PagePicture {
                phash: "0000000000000001".to_string(),
                image: PageImageInfo::empty(),
            })
        };
        store
            .ensure_picture("abcdef", &archive, &names, |_| true, compute)
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(
            store
                .load("abcdef", &archive)
                .unwrap()
                .page("1.jpg")
                .unwrap()
                .image_checked
        );

        let second = store
            .ensure_picture(
                "abcdef",
                &archive,
                &names,
                |phash| phash == "0000000000000002",
                compute,
            )
            .unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "a stale hash format must be recomputed even when the page was decoded before"
        );
        assert_eq!(second.get("1.jpg").unwrap().phash, "0000000000000001");
    }

    #[test]
    fn sha1_is_computed_once_and_kept() {
        use sha1::{Digest, Sha1};
        let dir = tempfile::tempdir().unwrap();
        let archive = zip_with(dir.path(), "a.zip", &[("1.jpg", "a"), ("2.jpg", "b")]);
        let store = FingerprintStore::new(dir.path());
        let want = vec!["2.jpg".to_string()];
        let got = store.ensure_sha1("abcdef", &archive, &want).unwrap();
        let expected: [u8; 20] = Sha1::digest(b"b").into();
        assert_eq!(got.get("2.jpg"), Some(&expected));
        let stored = store.load("abcdef", &archive).unwrap();
        assert_eq!(stored.page("2.jpg").unwrap().sha1_bytes(), Some(expected));
        assert_eq!(stored.page("1.jpg").unwrap().sha1, None);

        // A later phash write keeps the SHA-1 already on disk.
        store
            .ensure_phash(
                "abcdef",
                &archive,
                &["1.jpg".to_string()],
                |_| true,
                |_| Some("0707070707070707".to_string()),
            )
            .unwrap();
        let stored = store.load("abcdef", &archive).unwrap();
        assert_eq!(stored.page("2.jpg").unwrap().sha1_bytes(), Some(expected));
        assert_eq!(
            stored.page("1.jpg").unwrap().phash.as_deref(),
            Some("0707070707070707")
        );
    }

    #[test]
    fn a_changed_archive_file_invalidates_its_fingerprints() {
        let dir = tempfile::tempdir().unwrap();
        let archive = zip_with(dir.path(), "a.zip", &[("1.jpg", "a")]);
        let store = FingerprintStore::new(dir.path());
        store
            .ensure_sha1("abcdef", &archive, &["1.jpg".to_string()])
            .unwrap();
        zip_with(dir.path(), "a.zip", &[("1.jpg", "changed"), ("2.jpg", "b")]);
        assert_eq!(store.load("abcdef", &archive), None);
        let fresh = store.layer1("abcdef", &archive).unwrap();
        assert_eq!(fresh.pages.len(), 2);
        assert!(fresh.pages.iter().all(|p| p.sha1.is_none()));
    }

    #[test]
    fn prune_removes_only_archives_no_longer_in_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let archive = zip_with(dir.path(), "a.zip", &[("1.jpg", "a")]);
        let store = FingerprintStore::new(dir.path());
        store.layer1("abcdef", &archive).unwrap();
        store.layer1("abgone", &archive).unwrap();
        let keep: std::collections::HashSet<String> = ["abcdef".to_string()].into();
        // Just written: left alone until it settles.
        assert_eq!(store.prune(&keep, std::time::Duration::from_secs(3600)), 0);
        assert_eq!(store.prune(&keep, std::time::Duration::ZERO), 1);
        assert!(store.load("abcdef", &archive).is_some());
        assert_eq!(store.load("abgone", &archive), None);
        assert_eq!(store.prune(&keep, std::time::Duration::ZERO), 0);
    }

    #[test]
    fn remove_deletes_the_file_and_tolerates_absence() {
        let dir = tempfile::tempdir().unwrap();
        let archive = zip_with(dir.path(), "a.zip", &[("1.jpg", "a")]);
        let store = FingerprintStore::new(dir.path());
        store.layer1("abcdef", &archive).unwrap();
        store.remove("abcdef");
        assert_eq!(store.load("abcdef", &archive), None);
        store.remove("abcdef");
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(from_hex::<2>(&to_hex(&[0x0a, 0xff])), Some([0x0a, 0xff]));
        assert_eq!(from_hex::<2>("zz00"), None);
        assert_eq!(from_hex::<2>("00"), None);
    }
}

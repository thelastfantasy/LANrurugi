//! Archive-format handling (research.md §3). Extraction goes through **libarchive** via the
//! `libarchive2-sys` FFI bindings — exactly what legacy LANraragi uses (`Archive::Libarchive` with
//! `support_filter_all` / `support_format_all`, i.e. format auto-detect, no extension branching).
//! One backend reads ZIP/CBZ/EPUB, RAR/CBR (incl. RAR5), 7z/CB7, LZH/LHA, tar… etc., so there's no
//! per-format shell-out (the old `unrar`/`7z` process spawn) and no extension→tool dispatch table.
//!
//! This also fixes a real bug the old shell-out had: the runtime image ships `unrar-free`, whose
//! getopt-style CLI doesn't accept the RARLAB `unrar lb` / `unrar p -inul` syntax the old code
//! used — so RAR/CBR listing and single-entry extraction were silently broken in production.
//! libarchive reads RAR5 itself (free, DFSG), so `unrar-free` is no longer needed at all.
//!
//! `libarchive2-sys` bundles the full libarchive C source and builds it as a static library via
//! CMake (build dep: `cmake` + `libclang-dev` for bindgen — in `Dockerfile.build`, not the runtime
//! image, which links libarchive statically). Page listing follows legacy `get_filelist`'s
//! image-extension filter (verified: `Utils/Generic.pm::is_image`), with natural sort but without
//! legacy's cover/credit-page reordering nicety (a deliberate Phase 1 simplification — pagecount
//! and ordering-by-name are what FR-002/FR-005 actually depend on).
//!
//! Entry names go through [`decode_archive_name`], which is why [`RawArchiveReader`] talks to
//! `libarchive2_sys` directly instead of using the (otherwise more convenient) `libarchive2` safe
//! wrapper crate: that crate's `Entry::pathname()` tries `archive_entry_pathname_utf8()` and, on
//! failure, falls back to lossy-UTF-8-decoding the raw bytes — turning any non-UTF-8-flagged
//! legacy CJK zip entry (Shift-JIS/EUC-JP/Big5/GBK/EUC-KR — common from older Japanese/Chinese/
//! Korean-locale zip tools that never set the ZIP general-purpose UTF-8 flag) into permanent
//! mojibake: once lossy-decoded to U+FFFD replacement characters, the original bytes are gone, so
//! no later step can recover the real name. `libarchive2::Entry`'s inner pointer is `pub(crate)`,
//! so there's no way to reach the raw (pre-lossy-conversion) bytes through that crate at all —
//! [`RawArchiveReader`] reads `archive_entry_pathname()`'s bytes straight from the FFI layer
//! before any lossy conversion happens, so `decode_archive_name` still has real bytes to work
//! with. (Tried first: asking libarchive itself to convert via `hdrcharset=<charset>` — but that
//! goes through the system's iconv/locale data, which a minimal container image typically doesn't
//! ship for CJK charsets; verified this actually fails at runtime with "Pathname cannot be
//! converted from CP932 to current locale" in this project's own `lanrurugi-dev` image, which
//! only has `C`/`C.utf8`/`POSIX` locales installed. `chardetng`+`encoding_rs` decode purely in
//! Rust, so they don't depend on the deployment environment having any particular locale data.)
//!
//! Separately, [`Utf8LocaleGuard`] reproduces `libarchive2::locale::UTF8LocaleGuard` (Unix-only —
//! this project only ships a Linux Docker image): libarchive validates UTF-8-flagged entry names
//! against the process's *current* `LC_CTYPE` inside `archive_read_next_header` itself, before
//! this module's own code ever sees the entry, and a bare `C`/`POSIX` locale (the default for a
//! process that hasn't called `setlocale`, which is exactly the Rust runtime's starting state)
//! makes that validation reject perfectly valid UTF-8 names with "Pathname cannot be converted
//! from UTF-8 to current locale" — an entirely separate failure mode from the CJK mojibake this
//! module otherwise fixes, caught by this module's own test suite once real non-ASCII fixtures
//! were added.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::Path;
use std::ptr;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ArchiveFormatError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("libarchive error: {0}")]
    Libarchive(String),
    #[error("unsupported archive extension: {0:?}")]
    UnsupportedExtension(String),
    #[error("entry {0:?} not found in archive")]
    EntryNotFound(String),
    #[error("ugoira error: {0}")]
    Ugoira(String),
    #[error(transparent)]
    Book(#[from] lanrurugi_book::BookError),
}

impl ArchiveFormatError {
    /// Whether re-reading the same file later could plausibly succeed.
    ///
    /// This is the container half of [`crate::thumbnail::ThumbnailError::is_permanent`]'s policy
    /// (see that method's own doc comment for what the caller does with it): a corrupt, truncated,
    /// encrypted or unsupported container is a property of the bytes on disk and stays broken no
    /// matter how often it is retried, whereas a momentary I/O failure says nothing about the file.
    /// Deliberately per *error kind*, never per format — a broken CBZ and a broken EPUB take the
    /// same path.
    pub fn is_permanent(&self) -> bool {
        match self {
            // The file was momentarily unreadable (permissions, an unmounted share, EIO): retrying
            // later is exactly what fixes this.
            ArchiveFormatError::Io(_) => false,
            // libarchive could not parse the container at all — truncated, corrupt, or carrying a
            // passphrase. Re-opening the same bytes cannot change that.
            ArchiveFormatError::Libarchive(_) => true,
            // Catalogued but not readable as an archive (a `.txt` alongside images, an extension
            // this build's libarchive has no codec for).
            ArchiveFormatError::UnsupportedExtension(_) => true,
            // The requested entry does not exist: a page index past the end of a fixed page list.
            ArchiveFormatError::EntryNotFound(_) => true,
            // A .ugoira whose frames or animation.json cannot be read is broken on disk, not
            // momentarily unreadable.
            ArchiveFormatError::Ugoira(_) => true,
            ArchiveFormatError::Book(e) => e.is_permanent(),
        }
    }
}

type Result<T> = std::result::Result<T, ArchiveFormatError>;

const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "gif", "bmp", "jpeg", "jfif", "webp", "avif", "heif", "heic", "jxl",
];

/// Extensions libarchive is asked to open. Kept as an allowlist (rather than handing libarchive
/// every file) so a non-archive upload comes back as a clean `UnsupportedExtension` instead of a
/// opaque libarchive parse error. Only codecs the bundled libarchive is built with (zlib, bzip2,
/// xz/lzma, lz4 — not zstd).
const ARCHIVE_EXTENSIONS: &[&str] = &[
    "zip", "cbz", "rar", "cbr", "7z", "cb7", "lzh", "lha", "tar", "cbt", "gz", "bz2", "xz", "lzma",
    // Pixiv's animated format. A ZIP, but listed here only so the scanner accepts it; its page
    // list and page bytes are produced by `crate::ugoira`, never by libarchive.
    "ugoira",
];

fn is_image_name(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .map(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn is_supported_archive(path: &Path) -> bool {
    ARCHIVE_EXTENSIONS.contains(&extension_of(path).as_str())
}

/// The extension a container's leading bytes imply, when this build can open it.
///
/// A download arrives named by whatever the site sent; when that name has no extension the file
/// used to be refused outright ("unsupported archive extension"). The bytes still say what it is,
/// so the caller can name it before the format dispatch runs.
pub fn sniff_extension(head: &[u8]) -> Option<&'static str> {
    let extension = if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        // A zip; an EPUB is one too, and its own extension is what tells them apart.
        "zip"
    } else if head.starts_with(b"Rar!\x1a\x07") {
        "rar"
    } else if head.starts_with(b"7z\xbc\xaf\x27\x1c") {
        "7z"
    } else if head.starts_with(b"\x1f\x8b") {
        "gz"
    } else if head.starts_with(b"BZh") {
        "bz2"
    } else if head.starts_with(b"\xfd7zXZ\x00") {
        "xz"
    } else if head.len() >= 68 && &head[60..68] == b"BOOKMOBI" {
        "mobi"
    } else if head.starts_with(b"%PDF-") {
        "pdf"
    } else if head.starts_with(b"AT&TFORM") {
        "djvu"
    } else if head.len() > 262 && &head[257..262] == b"ustar" {
        "tar"
    } else {
        return None;
    };
    Some(extension)
}

/// Whether files with this (lowercase) extension can be catalogued at all: an archive libarchive
/// reads, or an e-book.
pub fn is_supported_extension(ext: &str) -> bool {
    ARCHIVE_EXTENSIONS.contains(&ext) || lanrurugi_book::BookFormat::from_extension(ext).is_some()
}

/// E-books (PDF, EPUB, MOBI/AZW3, DjVu, FB2, TXT) are not libarchive containers: each function
/// below hands them to `lanrurugi_book`, which lists one synthetic entry per page (`0001.jpg`,
/// `0002.webp`, …) and produces that page's image.
pub fn is_book(path: &Path) -> bool {
    lanrurugi_book::BookFormat::from_path_extension(path).is_some()
}

pub fn is_pdf(path: &Path) -> bool {
    extension_of(path) == "pdf"
}

fn book_page_names(path: &Path) -> Result<Vec<String>> {
    let info = lanrurugi_book::inspect(path)?;
    let count = info.pages.len();
    Ok(info
        .pages
        .iter()
        .enumerate()
        .map(|(i, source)| lanrurugi_book::page_entry_name(i, count, *source))
        .collect())
}

fn book_read_page(path: &Path, entry_name: &str) -> Result<Vec<u8>> {
    let index = lanrurugi_book::parse_page_entry_name(entry_name)
        .ok_or_else(|| ArchiveFormatError::EntryNotFound(entry_name.to_string()))?;
    match lanrurugi_book::read_page(path, index) {
        Err(lanrurugi_book::BookError::PageOutOfRange(_)) => {
            Err(ArchiveFormatError::EntryNotFound(entry_name.to_string()))
        }
        other => Ok(other?),
    }
}

/// Decodes a raw archive-entry filename byte string, trying UTF-8 first (the overwhelming common
/// case — modern zip tools set the UTF-8 flag, and every other format libarchive reads stores
/// names as UTF-8 natively) before falling back to CJK legacy-encoding detection.
///
/// `chardetng` (Mozilla/Firefox's charset detector) covers exactly the encoding families a
/// mismatched CJK-locale zip tool could have used — Shift-JIS/EUC-JP (Japanese), Big5 (Traditional
/// Chinese), GBK/GB18030 (Simplified Chinese), EUC-KR (Korean) — so no manual byte-range
/// pre-filtering is needed to cover the "other encoding" cases the user asked about. Confidence on
/// short strings (a filename, not a whole document) is inherently lower than on long text, but
/// `decode()`'s own `had_errors` flag still catches a wrong guess: an encoding that produces
/// invalid sequences from these bytes reports `had_errors=true`, so this only trusts the guess
/// when the decode actually succeeded cleanly. If even that fails, lossy-UTF-8 is the last resort
/// (matches the previous, pre-this-fix behavior exactly, so nothing regresses versus before).
fn decode_archive_name(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(raw, true);
    let guessed = detector.guess(None, Utf8Detection::Deny);
    let (decoded, _, had_errors) = guessed.decode(raw);
    if !had_errors {
        return decoded.into_owned();
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// Decodes one archive's entry names with a single encoding guessed from all of its non-UTF-8 names
/// together. Guessing name by name went wrong on short names: a Shift-JIS `表紙` (four bytes) read as
/// Windows-1252, a GBK `封面` as Shift-JIS. One archive's names come from one tool, in one encoding,
/// and together they give the detector enough text. A name the guess cannot decode cleanly falls back
/// to [`decode_archive_name`].
struct NameDecoder {
    encoding: Option<&'static encoding_rs::Encoding>,
}

impl NameDecoder {
    fn from_names<'a>(raws: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let legacy: Vec<&[u8]> = raws
            .into_iter()
            .filter(|raw| std::str::from_utf8(raw).is_err())
            .collect();
        if legacy.is_empty() {
            return Self { encoding: None };
        }
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
        for raw in &legacy {
            detector.feed(raw, false);
            detector.feed(b"\n", false);
        }
        detector.feed(&[], true);
        let guessed = detector.guess(None, Utf8Detection::Deny);
        let decodes_cleanly = |encoding: &'static encoding_rs::Encoding| {
            legacy
                .iter()
                .all(|raw| !encoding.decode_without_bom_handling(raw).1)
        };
        // Two short ideographs in GBK are also two valid Hangul syllables in EUC-KR; Korean is only
        // believed with enough text, since this library's old zips are Japanese or Chinese.
        let non_ascii: usize = legacy
            .iter()
            .map(|raw| raw.iter().filter(|b| !b.is_ascii()).count())
            .sum();
        let trusted = LEGACY_ZIP_ENCODINGS.contains(&guessed)
            && (guessed != encoding_rs::EUC_KR || non_ascii >= 32);
        if trusted && decodes_cleanly(guessed) {
            return Self {
                encoding: Some(guessed),
            };
        }
        // Too little text for the detector (`01.jpg`, `02.jpg`, `表紙.jpg`): pick the CJK Windows
        // code page whose reading looks most like real names; on a tie the earlier one wins.
        let mut best: Option<(i64, &'static encoding_rs::Encoding)> = None;
        for &encoding in LEGACY_ZIP_ENCODINGS {
            if !decodes_cleanly(encoding) {
                continue;
            }
            let score: i64 = legacy
                .iter()
                .map(|raw| plausibility(&encoding.decode_without_bom_handling(raw).0))
                .sum();
            if best.is_none_or(|(top, _)| score > top) {
                best = Some((score, encoding));
            }
        }
        let encoding = match best {
            Some((_, encoding)) => Some(encoding),
            None => decodes_cleanly(guessed).then_some(guessed),
        };
        Self { encoding }
    }

    fn decode(&self, raw: &[u8]) -> String {
        if let Ok(name) = std::str::from_utf8(raw) {
            return name.to_string();
        }
        match self.encoding {
            Some(encoding) => encoding.decode_without_bom_handling(raw).0.into_owned(),
            None => decode_archive_name(raw),
        }
    }
}

/// The code pages old Japanese, Chinese and Korean Windows zip tools wrote names in, in tie-break
/// order.
const LEGACY_ZIP_ENCODINGS: &[&encoding_rs::Encoding] = &[
    encoding_rs::SHIFT_JIS,
    encoding_rs::GBK,
    encoding_rs::BIG5,
    encoding_rs::EUC_KR,
];

/// How much a decoded name looks like real text: kana counts most, ideographs, Hangul and
/// half-width kana count, characters no real page name carries (private use, Cyrillic, Greek, box
/// drawing) count against it.
fn plausibility(name: &str) -> i64 {
    name.chars()
        .map(|c| match c as u32 {
            0x3040..=0x30FF => 2,
            0x4E00..=0x9FFF | 0xAC00..=0xD7A3 | 0xFF61..=0xFF9F => 1,
            0xE000..=0xF8FF | 0x0370..=0x04FF | 0x2500..=0x257F => -2,
            _ => 0,
        })
        .sum()
}

/// [`NameDecoder`] for a libarchive walk: built from a separate pass over the headers the first time
/// a non-UTF-8 name turns up, so an all-UTF-8 archive (nearly all of them) pays nothing for it.
struct ArchiveNames<'a> {
    path: &'a Path,
    decoder: Option<NameDecoder>,
}

impl<'a> ArchiveNames<'a> {
    fn new(path: &'a Path) -> Self {
        Self {
            path,
            decoder: None,
        }
    }

    fn decode(&mut self, raw: &[u8]) -> String {
        if let Ok(name) = std::str::from_utf8(raw) {
            return name.to_string();
        }
        let path = self.path;
        self.decoder
            .get_or_insert_with(|| libarchive_name_decoder(path))
            .decode(raw)
    }
}

/// Every entry name of the archive at `path`, through libarchive, as one [`NameDecoder`]. Cached by
/// the file's identity: the archive is walked once however many calls read its names.
fn libarchive_name_decoder(path: &Path) -> NameDecoder {
    type Key = (std::path::PathBuf, u64, Option<std::time::SystemTime>);
    static CACHE: std::sync::Mutex<Vec<(Key, Option<&'static encoding_rs::Encoding>)>> =
        std::sync::Mutex::new(Vec::new());
    let meta = std::fs::metadata(path).ok();
    let key: Key = (
        path.to_path_buf(),
        meta.as_ref().map_or(0, |m| m.len()),
        meta.and_then(|m| m.modified().ok()),
    );
    if let Some((_, encoding)) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(cached, _)| *cached == key)
    {
        return NameDecoder {
            encoding: *encoding,
        };
    }
    let mut raws = Vec::new();
    if let Ok(mut archive) = RawArchiveReader::open(path) {
        while let Ok(Some(entry)) = archive.next_entry() {
            raws.push(entry.name_bytes);
            if archive.skip_data().is_err() {
                break;
            }
        }
    }
    let decoder = NameDecoder::from_names(raws.iter().map(Vec::as_slice));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 64 {
        cache.remove(0);
    }
    cache.push((key, decoder.encoding));
    decoder
}

/// Minimal read-only libarchive wrapper that, unlike `libarchive2::ReadArchive`/`Entry`, exposes
/// each entry's *raw* pathname bytes rather than an already-UTF-8-converted (and, on failure,
/// already-lossy-mangled) `String` — needed so [`decode_archive_name`] gets a real shot at the
/// original bytes. `libarchive2::Entry`'s inner pointer is `pub(crate)`, so there's no way to get
/// this via the safe wrapper; this duplicates just the handful of calls `list_pages`/`read_entry`/
/// `find_entry_by_suffix` actually need, directly against `libarchive2_sys`.
struct RawArchiveReader {
    handle: *mut libarchive2_sys::archive,
    /// Uncompressed size the archive's own header reports for the entry [`Self::next_entry`] last
    /// returned, or `0` when the format doesn't say. Only used to pre-size
    /// [`Self::read_data_to_vec`]'s buffer — without a hint a multi-megabyte page grows through
    /// every doubling step, copying the whole thing at each one.
    entry_size: u64,
}

struct RawEntry {
    is_regular_file: bool,
    name_bytes: Vec<u8>,
}

impl RawArchiveReader {
    fn open(path: &Path) -> Result<Self> {
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| ArchiveFormatError::Libarchive("path contains a NUL byte".to_string()))?;
        unsafe {
            let handle = libarchive2_sys::archive_read_new();
            if handle.is_null() {
                return Err(ArchiveFormatError::Libarchive(
                    "archive_read_new returned null".to_string(),
                ));
            }
            libarchive2_sys::archive_read_support_filter_all(handle);
            libarchive2_sys::archive_read_support_format_all(handle);
            let ret = libarchive2_sys::archive_read_open_filename(handle, c_path.as_ptr(), 10240);
            if ret < libarchive2_sys::ARCHIVE_OK as i32 {
                let msg = Self::error_string(handle);
                libarchive2_sys::archive_read_free(handle);
                return Err(ArchiveFormatError::Libarchive(msg));
            }
            Ok(Self {
                handle,
                entry_size: 0,
            })
        }
    }

    unsafe fn error_string(handle: *mut libarchive2_sys::archive) -> String {
        unsafe {
            let ptr = libarchive2_sys::archive_error_string(handle);
            if ptr.is_null() {
                "unknown libarchive error".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    /// Advances to the next entry, returning its file-type flag and raw (possibly non-UTF-8)
    /// pathname bytes. `None` at end of archive.
    fn next_entry(&mut self) -> Result<Option<RawEntry>> {
        let _locale_guard = Utf8LocaleGuard::new();
        unsafe {
            let mut entry: *mut libarchive2_sys::archive_entry = ptr::null_mut();
            let ret = libarchive2_sys::archive_read_next_header(self.handle, &mut entry);
            if ret == libarchive2_sys::ARCHIVE_EOF as i32 {
                return Ok(None);
            }
            if ret < libarchive2_sys::ARCHIVE_OK as i32 {
                return Err(ArchiveFormatError::Libarchive(Self::error_string(
                    self.handle,
                )));
            }
            let mode = libarchive2_sys::archive_entry_filetype(entry);
            const S_IFMT: u32 = 0o170000;
            const S_IFREG: u32 = 0o100000;
            let is_regular_file = (mode as u32 & S_IFMT) == S_IFREG;

            // `archive_entry_size` is -1 when the format can't report one; treat every
            // non-positive or implausible value as "no hint" rather than trusting it.
            let reported = libarchive2_sys::archive_entry_size(entry);
            self.entry_size = if reported > 0 { reported as u64 } else { 0 };

            let name_ptr: *const c_char = libarchive2_sys::archive_entry_pathname(entry);
            let name_bytes = if name_ptr.is_null() {
                Vec::new()
            } else {
                CStr::from_ptr(name_ptr).to_bytes().to_vec()
            };
            Ok(Some(RawEntry {
                is_regular_file,
                name_bytes,
            }))
        }
    }

    fn read_data_to_vec(&mut self) -> Result<Vec<u8>> {
        // The header's own size is a hint, not a promise (a lying/malicious header must not turn
        // into a huge up-front allocation), so it is only trusted up to a sane ceiling.
        const MAX_PREALLOC: u64 = 256 * 1024 * 1024;
        let hint = if self.entry_size <= MAX_PREALLOC {
            self.entry_size as usize
        } else {
            0
        };
        let mut data = Vec::with_capacity(hint);
        self.read_data_into(&mut data, usize::MAX)?;
        Ok(data)
    }

    /// Appends the current entry's data to `data` until it holds at least `limit` bytes or the
    /// entry ends; returns whether it ended. Calling it again continues where it stopped.
    fn read_data_into(&mut self, data: &mut Vec<u8>, limit: usize) -> Result<bool> {
        let mut buf = [0u8; 8192];
        while data.len() < limit {
            let n = unsafe {
                libarchive2_sys::archive_read_data(
                    self.handle,
                    buf.as_mut_ptr() as *mut std::os::raw::c_void,
                    buf.len(),
                )
            };
            if n < 0 {
                return Err(ArchiveFormatError::Libarchive(unsafe {
                    Self::error_string(self.handle)
                }));
            }
            if n == 0 {
                return Ok(true);
            }
            data.extend_from_slice(&buf[..n as usize]);
        }
        Ok(false)
    }

    fn skip_data(&mut self) -> Result<()> {
        unsafe {
            let ret = libarchive2_sys::archive_read_data_skip(self.handle);
            if ret < libarchive2_sys::ARCHIVE_OK as i32 {
                return Err(ArchiveFormatError::Libarchive(Self::error_string(
                    self.handle,
                )));
            }
        }
        Ok(())
    }
}

impl Drop for RawArchiveReader {
    fn drop(&mut self) {
        unsafe {
            libarchive2_sys::archive_read_free(self.handle);
        }
    }
}

/// Temporarily swaps the calling thread's `LC_CTYPE` to a UTF-8 locale for the duration of a
/// libarchive call. Without this, `archive_read_next_header` itself refuses UTF-8-flagged
/// non-ASCII entry names under the bare `C`/`POSIX` locale libarchive otherwise starts in
/// ("Pathname cannot be converted from UTF-8 to current locale") — this is libarchive's own
/// internal validation, independent of and prior to anything [`decode_archive_name`] does.
///
/// Tries `"C.utf8"` by name explicitly, rather than `libarchive2::locale::UTF8LocaleGuard`'s own
/// approach of asking `newlocale` for `""` (meaning "whatever `LANG`/`LC_CTYPE` says") — a
/// container that never sets those environment variables at all (verified: this project's own
/// `lanrurugi-dev` image, and very plausibly the deployed runtime image too, since nothing in
/// this repo's `Dockerfile` sets `LANG`) still resolves `""` successfully, just to `POSIX`
/// (`newlocale` doesn't fail just because the requested locale isn't UTF-8), which doesn't fix
/// anything. Naming `"C.utf8"` directly resolves correctly regardless of the environment. Falls
/// back to leaving the locale untouched (rather than erroring) if even that name is unavailable,
/// so archives with only ASCII/already-correct names still work everywhere; the difference only
/// matters for the CJK/non-ASCII cases this module exists to fix in the first place.
struct Utf8LocaleGuard {
    saved: libc::locale_t,
    new_locale: libc::locale_t,
}

impl Utf8LocaleGuard {
    fn new() -> Self {
        unsafe {
            let new_locale = libc::newlocale(
                libc::LC_CTYPE_MASK,
                c"C.utf8".as_ptr(),
                std::ptr::null_mut(),
            );
            let saved = if !new_locale.is_null() {
                libc::uselocale(new_locale)
            } else {
                std::ptr::null_mut()
            };
            Self { saved, new_locale }
        }
    }
}

impl Drop for Utf8LocaleGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.new_locale.is_null() {
                libc::uselocale(self.saved);
                libc::freelocale(self.new_locale);
            }
        }
    }
}

/// Natural sort key: splits into alternating non-digit/digit runs so `page2` sorts before
/// `page10` (legacy's `expand` helper does the equivalent zero-padding trick).
fn natural_key(s: &str) -> Vec<(String, u64)> {
    let mut key = Vec::new();
    let mut chars = s.chars().peekable();
    while chars.peek().is_some() {
        let is_digit_run = chars.peek().unwrap().is_ascii_digit();
        let mut run = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() == is_digit_run {
                run.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if is_digit_run {
            key.push((String::new(), run.parse().unwrap_or(0)));
        } else {
            key.push((run, 0));
        }
    }
    key
}

/// Lists image entry names inside the archive, in natural-sorted (page) order. Works for every
/// format libarchive understands (zip/cbz/epub, rar/cbr incl. RAR5, 7z/cb7, lzh/lha, tar…).
pub fn list_pages(path: &Path) -> Result<Vec<String>> {
    if is_book(path) {
        return book_page_names(path);
    }
    // A .ugoira is a ZIP of animation frames, not a stack of pages: report the one synthetic page
    // that [`crate::ugoira::compose`] knows how to produce.
    if crate::ugoira::is_ugoira_path(path) {
        return Ok(vec![crate::ugoira::PAGE_NAME.to_string()]);
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }
    if zip_random_access_eligible(path)
        && let Some(zip) = ZipIndex::open(path)
    {
        let mut names: Vec<String> = zip
            .entries
            .into_iter()
            .filter(|entry| entry.is_regular_file && is_image_name(&entry.name))
            .map(|entry| entry.name)
            .collect();
        names.sort_by_key(|n| natural_key(n));
        return Ok(names);
    }
    let mut archive = RawArchiveReader::open(path)?;
    let mut archive_names = ArchiveNames::new(path);
    let mut names = Vec::new();
    while let Some(entry) = archive.next_entry()? {
        // Only regular files with image extensions are pages; skip directories/macros.
        if entry.is_regular_file {
            let name = archive_names.decode(&entry.name_bytes);
            if is_image_name(&name) {
                names.push(name);
            }
        }
        archive.skip_data()?;
    }
    names.sort_by_key(|n| natural_key(n));
    Ok(names)
}

/// One entry's own identity within an archive's real internal structure — every entry
/// (files *and* directories, including empty ones), not just the image-extension subset
/// [`list_pages`] returns. Backs the comparison UI's own "what's actually inside this archive"
/// tree view (issue #77's own follow-on design: "有时候里面也可能有txt或torrent文件啥的" — a real
/// download can bundle a readme/torrent alongside the actual manga pages, and the UI wants to show
/// that real structure, not just a page count).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntryInfo {
    /// Full path within the archive (may contain `/` for a nested entry) — the raw, already
    /// [`decode_archive_name`]-recovered name, same as every other entry-name-returning function
    /// in this module.
    pub name: String,
    /// `false` for a directory entry (including an empty one, which has no other way to appear in
    /// this list at all — it contributes no file entries of its own). A directory's own `name`
    /// still ends up here so the frontend's tree view has something to anchor an empty folder to.
    pub is_regular_file: bool,
    /// `true` only for a regular file whose extension [`is_image_name`] recognizes — the same
    /// "is this actually a page" test [`list_pages`] applies, surfaced per-entry here instead of
    /// as a separate filtered list, so the frontend can render "this one's a page" (vs. a stray
    /// non-image file) inline in one combined tree rather than cross-referencing two lists.
    pub is_page: bool,
}

/// Lists every entry in the archive — files and directories, in whatever order libarchive itself
/// enumerates them (not natural-sorted, unlike [`list_pages`]; the frontend's own tree view
/// imposes its own path-based ordering when rendering). A cheap header-only walk (`skip_data` on
/// every entry) — no file bytes are ever read into memory.
pub fn list_all_entries(path: &Path) -> Result<Vec<ArchiveEntryInfo>> {
    if is_book(path) {
        return Ok(book_page_names(path)?
            .into_iter()
            .map(|name| ArchiveEntryInfo {
                name,
                is_regular_file: true,
                is_page: true,
            })
            .collect());
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }
    if zip_random_access_eligible(path)
        && let Some(zip) = ZipIndex::open(path)
    {
        return Ok(zip
            .entries
            .into_iter()
            .map(|entry| ArchiveEntryInfo {
                is_page: entry.is_regular_file && is_image_name(&entry.name),
                name: entry.name,
                is_regular_file: entry.is_regular_file,
            })
            .collect());
    }
    let mut archive = RawArchiveReader::open(path)?;
    let mut archive_names = ArchiveNames::new(path);
    let mut entries = Vec::new();
    while let Some(entry) = archive.next_entry()? {
        let name = archive_names.decode(&entry.name_bytes);
        let is_page = entry.is_regular_file && is_image_name(&name);
        entries.push(ArchiveEntryInfo {
            name,
            is_regular_file: entry.is_regular_file,
            is_page,
        });
        archive.skip_data()?;
    }
    Ok(entries)
}

/// Extensions this module can read through `zip`'s central directory instead of libarchive's
/// forward stream. Only the ZIP family: RAR/7z have no comparable random access, and a book's
/// "entries" are synthesised rather than stored.
fn zip_random_access_eligible(path: &Path) -> bool {
    matches!(extension_of(path).as_str(), "zip" | "cbz")
}

/// Caps an up-front capacity hint from the zip header, same reasoning as
/// [`RawArchiveReader::read_data_to_vec`]'s own cap: a lying header must not become a huge
/// allocation.
const MAX_ZIP_ENTRY_PREALLOC: u64 = 256 * 1024 * 1024;

/// One entry, by name, through the zip central directory: a seek plus that entry's own
/// decompression, instead of walking every entry before it.
///
/// `None` whenever this file/name can't be served that way — not actually a zip, a name whose
/// encoding `zip` decoded differently from [`decode_archive_name`] (non-UTF-8 entry names are
/// exactly the case this module's own decoder exists for), an encrypted or unsupported method, a
/// header this crate rejects. The caller then falls back to the forward scan, so the bytes and the
/// errors are unchanged wherever the fast path can't prove it agrees.
fn read_entry_via_zip(path: &Path, entry_name: &str) -> Option<Vec<u8>> {
    ZipIndex::open(path)?.read(entry_name, None).ok().flatten()
}

/// [`read_entries`] via the central directory, in the caller's order. Same fallback contract as
/// [`read_entry_via_zip`]: `None` means "use the forward scan instead".
fn read_entries_via_zip(path: &Path, entry_names: &[String]) -> Option<Vec<Option<Vec<u8>>>> {
    let mut zip = ZipIndex::open(path)?;
    let mut out = Vec::with_capacity(entry_names.len());
    for name in entry_names {
        // Encrypted/unsupported/structurally odd: let the libarchive path decide, exactly as
        // before, rather than inventing a new failure mode here.
        out.push(zip.read(name, None).ok()?);
    }
    Some(out)
}

/// A ZIP opened through its central directory, its entry names decoded by one [`NameDecoder`] like
/// every name this module reports. Looking names up here rather than with `zip`'s own
/// `by_name` matters for a non-UTF-8 (say Shift-JIS) zip: `zip` decodes those names differently,
/// so `by_name` reported a page that exists as missing.
///
/// Generic over the reader so a ZIP that is not a local file (038's remote archive, read by byte
/// range) is listed and read by exactly the same code as the library's own files.
struct ZipIndex<R: std::io::Read + std::io::Seek = std::fs::File> {
    archive: zip::ZipArchive<R>,
    /// Every entry in the order its data sits in the file, which is the order a forward scan meets
    /// them.
    entries: Vec<ZipIndexEntry>,
    /// Position in `entries` of the first entry with each name.
    positions: std::collections::HashMap<String, usize>,
}

struct ZipIndexEntry {
    index: usize,
    name: String,
    is_regular_file: bool,
    size: u64,
    crc32: u32,
    /// Where the entry's local header starts, and the bytes from there through its data, not
    /// counting the local header's own extra field (which the central directory does not give).
    span: (u64, u64),
}

/// `zip` could not decompress an entry (encrypted, an unsupported method, a damaged stream): the
/// caller falls back to libarchive for the whole call.
struct ZipUnreadable;

/// Why a ZIP read through [`zip_pages_from`] / [`zip_entry_from`] failed. `Io` carries the
/// reader's own error untouched, so a reader that fails on purpose (a range not fetched yet) can
/// recognise its error and retry.
#[derive(Debug)]
pub enum ZipSourceError {
    Io(std::io::Error),
    Unreadable(String),
}

impl std::fmt::Display for ZipSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Unreadable(e) => write!(f, "{e}"),
        }
    }
}

impl From<zip::result::ZipError> for ZipSourceError {
    fn from(error: zip::result::ZipError) -> Self {
        match error {
            zip::result::ZipError::Io(e) => Self::Io(e),
            other => Self::Unreadable(other.to_string()),
        }
    }
}

/// Size of a local file header before its name and extra field.
const ZIP_LOCAL_HEADER_LEN: u64 = 30;
/// A data descriptor after the data, at its largest (signature + CRC + two 64-bit sizes).
const ZIP_DATA_DESCRIPTOR_MAX: u64 = 24;

impl ZipIndex {
    /// `None` when `zip` cannot read this file's central directory.
    fn open(path: &Path) -> Option<Self> {
        Self::from_reader(std::fs::File::open(path).ok()?).ok()
    }
}

impl<R: std::io::Read + std::io::Seek> ZipIndex<R> {
    /// Reads only the end record and the central directory: `by_index_data` never touches a local
    /// header, so opening costs the same however many entries there are.
    fn from_reader(reader: R) -> std::result::Result<Self, ZipSourceError> {
        let archive = zip::ZipArchive::new(reader)?;
        let mut located = Vec::with_capacity(archive.len());
        for index in 0..archive.len() {
            let entry = archive.by_index_data(index)?;
            let name_raw = entry.name_raw().to_vec();
            let span = (
                entry.header_start(),
                ZIP_LOCAL_HEADER_LEN
                    + name_raw.len() as u64
                    + entry.compressed_size()
                    + ZIP_DATA_DESCRIPTOR_MAX,
            );
            located.push((
                entry.header_start(),
                name_raw,
                ZipIndexEntry {
                    index,
                    name: String::new(),
                    is_regular_file: !entry.is_dir() && !entry.is_symlink(),
                    size: entry.size(),
                    crc32: entry.crc32(),
                    span,
                },
            ));
        }
        located.sort_by_key(|(start, _, _)| *start);
        let decoder = NameDecoder::from_names(located.iter().map(|(_, raw, _)| raw.as_slice()));
        let entries: Vec<ZipIndexEntry> = located
            .into_iter()
            .map(|(_, raw, mut entry)| {
                entry.name = decoder.decode(&raw);
                entry
            })
            .collect();
        let mut positions = std::collections::HashMap::with_capacity(entries.len());
        for (position, entry) in entries.iter().enumerate() {
            positions.entry(entry.name.clone()).or_insert(position);
        }
        Ok(Self {
            archive,
            entries,
            positions,
        })
    }

    /// Image entries in page order — the same filter and sort as [`list_pages`].
    fn page_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .entries
            .iter()
            .filter(|entry| entry.is_regular_file && is_image_name(&entry.name))
            .map(|entry| entry.name.clone())
            .collect();
        names.sort_by_key(|n| natural_key(n));
        names
    }

    /// The named entry's bytes, at most `limit` of them; `Ok(None)` when there is no such entry.
    fn read(
        &mut self,
        name: &str,
        limit: Option<u64>,
    ) -> std::result::Result<Option<Vec<u8>>, ZipUnreadable> {
        self.read_detailed(name, limit).map_err(|_| ZipUnreadable)
    }

    fn read_detailed(
        &mut self,
        name: &str,
        limit: Option<u64>,
    ) -> std::result::Result<Option<Vec<u8>>, ZipSourceError> {
        use std::io::Read;
        let Some(&position) = self.positions.get(name) else {
            return Ok(None);
        };
        let entry = self.archive.by_index(self.entries[position].index)?;
        let cap = limit
            .unwrap_or(u64::MAX)
            .min(entry.size())
            .min(MAX_ZIP_ENTRY_PREALLOC);
        let mut bytes = Vec::with_capacity(cap as usize);
        entry
            .take(limit.unwrap_or(u64::MAX))
            .read_to_end(&mut bytes)
            .map_err(ZipSourceError::Io)?;
        Ok(Some(bytes))
    }
}

/// A ZIP's page names read through any `Read + Seek`, with the filter, name decoding and order
/// [`list_pages`] gives the same file on disk.
pub fn zip_pages_from<R: std::io::Read + std::io::Seek>(
    reader: R,
) -> std::result::Result<Vec<String>, ZipSourceError> {
    Ok(ZipIndex::from_reader(reader)?.page_names())
}

/// One entry's bytes from a ZIP behind any `Read + Seek`; `Ok(None)` when there is no such entry.
pub fn zip_entry_from<R: std::io::Read + std::io::Seek>(
    reader: R,
    name: &str,
) -> std::result::Result<Option<Vec<u8>>, ZipSourceError> {
    ZipIndex::from_reader(reader)?.read_detailed(name, None)
}

/// Each page's `(local header offset, length through its data)`, keyed by page name — what a
/// reader that fetches by range needs to ask for a page in one request. The length leaves out the
/// local extra field, which only the local header records.
pub fn zip_entry_spans_from<R: std::io::Read + std::io::Seek>(
    reader: R,
) -> std::result::Result<std::collections::HashMap<String, (u64, u64)>, ZipSourceError> {
    let index = ZipIndex::from_reader(reader)?;
    Ok(index
        .entries
        .iter()
        .map(|entry| (entry.name.clone(), entry.span))
        .collect())
}

/// Reads the raw bytes of a single named entry (used for thumbnail extraction and every reader
/// page). ZIP archives — the overwhelming majority of a manga library — are read through the
/// central directory (O(1) seek + that entry's own decompression); everything else falls back to
/// the forward scan that this function used to do unconditionally.
pub fn read_entry(path: &Path, entry_name: &str) -> Result<Vec<u8>> {
    if is_book(path) {
        return book_read_page(path, entry_name);
    }
    if crate::ugoira::is_ugoira_path(path) {
        if entry_name != crate::ugoira::PAGE_NAME {
            return Err(ArchiveFormatError::EntryNotFound(entry_name.to_string()));
        }
        return crate::ugoira::compose(path)
            .map_err(|error| ArchiveFormatError::Ugoira(error.to_string()));
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }
    if zip_random_access_eligible(path)
        && let Some(bytes) = read_entry_via_zip(path, entry_name)
    {
        return Ok(bytes);
    }
    let mut archive = RawArchiveReader::open(path)?;
    let mut archive_names = ArchiveNames::new(path);
    while let Some(entry) = archive.next_entry()? {
        let matches = archive_names.decode(&entry.name_bytes) == entry_name;
        if matches {
            return archive.read_data_to_vec();
        }
        archive.skip_data()?;
    }
    Err(ArchiveFormatError::EntryNotFound(entry_name.to_string()))
}

/// Reads every entry in `entry_names` in one forward pass over the archive, rather than one
/// `read_entry` call per name — libarchive is a forward-only stream with no cheap random access
/// (see `read_page_dimensions`'s own docs on this same constraint), so calling `read_entry` in a
/// loop for N entries re-opens and re-scans the archive from byte zero N times, an O(n²) cost for
/// "read every page" that only gets worse the more pages an archive has. This instead opens the
/// archive once and walks it exactly once, collecting every wanted entry's bytes as it passes
/// them (`skip_data`-ing everything else), stopping early once every wanted name has been found.
/// Returns bytes in the same order as `entry_names`, `None` for any name never found (matching
/// `read_page_dimensions`'s own per-entry tolerance rather than failing the whole batch over one
/// missing/renamed page).
pub fn read_entries(path: &Path, entry_names: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
    if is_book(path) {
        return entry_names
            .iter()
            .map(|name| match book_read_page(path, name) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(ArchiveFormatError::EntryNotFound(_)) => Ok(None),
                Err(e) => Err(e),
            })
            .collect();
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }
    if entry_names.is_empty() {
        return Ok(Vec::new());
    }

    // Random access first: for a zip this is one seek per entry instead of a walk from the first
    // byte, and the fallback below still handles every name/format it can't serve.
    if zip_random_access_eligible(path)
        && let Some(entries) = read_entries_via_zip(path, entry_names)
    {
        tracing::info!(
            path = %path.display(),
            wanted = entry_names.len(),
            "read_entries: served through the zip central directory (no forward scan)"
        );
        return Ok(entries);
    }

    let wanted: std::collections::HashSet<&str> = entry_names.iter().map(String::as_str).collect();
    let mut found: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    let mut archive = RawArchiveReader::open(path)?;
    let mut archive_names = ArchiveNames::new(path);
    // Instrumentation for verifying the early-break actually fires in practice, not just in
    // theory (reported live: "你把比较耗时的操作都用日志记录下来...是否在应该break的时候准确
    // break") — `entries_walked` counts every `next_entry()` call (found or skipped), so
    // comparing it against `entry_names.len()` at the end shows whether this stopped as soon as
    // every wanted entry was found (walked ≈ highest wanted entry's own position in the archive)
    // or had to scan to the very end (walked == total entry count in the archive) because some
    // wanted name was never matched.
    let mut entries_walked: usize = 0;
    let start = std::time::Instant::now();
    while let Some(entry) = archive.next_entry()? {
        entries_walked += 1;
        let name = archive_names.decode(&entry.name_bytes);
        if wanted.contains(name.as_str()) {
            found.insert(name, archive.read_data_to_vec()?);
            if found.len() == wanted.len() {
                tracing::info!(
                    path = %path.display(),
                    wanted = wanted.len(),
                    entries_walked,
                    elapsed_ms = start.elapsed().as_millis(),
                    "read_entries: early break — every wanted entry found before archive end"
                );
                break;
            }
            continue;
        }
        archive.skip_data()?;
    }
    if found.len() < wanted.len() {
        tracing::info!(
            path = %path.display(),
            wanted = wanted.len(),
            found = found.len(),
            entries_walked,
            elapsed_ms = start.elapsed().as_millis(),
            "read_entries: reached archive end without finding every wanted entry (no early break)"
        );
    }

    Ok(entry_names.iter().map(|name| found.remove(name)).collect())
}

/// Like [`read_entries`], but hands the found entries to `on_batch` as it goes, so a caller that
/// decodes each page can keep only one batch's bytes resident instead of the whole archive's.
///
/// Batches are only taken from a ZIP archive: that path is random-access (the central directory
/// seeks straight to each name), so re-opening per batch costs one directory read. For any other
/// format, chunking would re-walk the archive per batch — the O(n²) shape [`read_entries`] exists
/// to avoid — so the whole set is read in one pass and delivered as a single batch.
///
/// `on_batch` receives `(index into entry_names, bytes)` pairs, in `entry_names` order within each
/// batch; names that were not found are simply absent. Returning `Err` from it stops the walk.
pub fn read_entries_batched<F>(
    path: &Path,
    entry_names: &[String],
    batch_size: usize,
    mut on_batch: F,
) -> Result<()>
where
    F: FnMut(Vec<(usize, Vec<u8>)>) -> Result<()>,
{
    if entry_names.is_empty() {
        return Ok(());
    }
    let step = if zip_random_access_eligible(path) {
        batch_size.max(1)
    } else {
        entry_names.len()
    };

    let mut start = 0;
    while start < entry_names.len() {
        let end = (start + step).min(entry_names.len());
        let chunk = &entry_names[start..end];
        let found = read_entries(path, chunk)?;
        let batch: Vec<(usize, Vec<u8>)> = found
            .into_iter()
            .enumerate()
            .filter_map(|(offset, bytes)| bytes.map(|bytes| (start + offset, bytes)))
            .collect();
        on_batch(batch)?;
        start = end;
    }
    Ok(())
}

/// Natural pixel width/height of the named entries, in the order given; `None` for a name that is
/// missing or not a readable image, rather than failing the whole batch.
///
/// Only the first [`DIMENSION_PROBE_BYTES`] of each entry are read and parsed, then dropped; the
/// whole entry only when its header does not fit in that. Holding every page's full bytes until the
/// end cost gigabytes for a resume deep into a large archive, enough for the host's OOM killer to
/// take the server down. A ZIP is probed through its central directory, so the entries in between
/// are never decompressed; other formats take one forward pass that stops at the last wanted name.
pub fn read_page_dimensions(path: &Path, names: &[String]) -> Result<Vec<Option<(u32, u32)>>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    if is_book(path) {
        // Known from inspection, without producing a single page; pages are listed in that order.
        let info = lanrurugi_book::inspect(path)?;
        let listed = list_pages(path)?;
        return Ok(names
            .iter()
            .map(|name| {
                let index = listed.iter().position(|n| n == name)?;
                info.sizes.get(index).copied()
            })
            .collect());
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }

    if zip_random_access_eligible(path)
        && let Some(dimensions) = read_page_dimensions_via_zip(path, names)
    {
        return Ok(dimensions);
    }

    let mut wanted: std::collections::HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    let mut out = vec![None; names.len()];
    let mut archive = RawArchiveReader::open(path)?;
    let mut archive_names = ArchiveNames::new(path);
    while let Some(entry) = archive.next_entry()? {
        if entry.is_regular_file {
            let name = archive_names.decode(&entry.name_bytes);
            if let Some(index) = wanted.remove(name.as_str()) {
                let mut bytes = Vec::new();
                let ended = archive.read_data_into(&mut bytes, DIMENSION_PROBE_BYTES)?;
                out[index] = match dimensions_of(&bytes) {
                    Some(size) => Some(size),
                    None if !ended => {
                        archive.read_data_into(&mut bytes, usize::MAX)?;
                        dimensions_of(&bytes)
                    }
                    None => None,
                };
                if wanted.is_empty() {
                    break;
                }
            }
        }
        archive.skip_data()?;
    }
    Ok(out)
}

/// How much of a page [`read_page_dimensions`] reads to find its size. Generous for a header —
/// a JPEG's EXIF block, which can carry its own thumbnail, sits before the frame header and is
/// capped at 64 KiB — and still a small fraction of a typical page.
const DIMENSION_PROBE_BYTES: usize = 256 * 1024;

fn dimensions_of(bytes: &[u8]) -> Option<(u32, u32)> {
    crate::image_decode::image_reader(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// [`read_page_dimensions`] through the zip central directory: each page is a seek plus the first
/// [`DIMENSION_PROBE_BYTES`] of its own decompression. `None` under the same conditions as
/// [`read_entries_via_zip`], so the forward scan then decides.
fn read_page_dimensions_via_zip(path: &Path, names: &[String]) -> Option<Vec<Option<(u32, u32)>>> {
    let mut zip = ZipIndex::open(path)?;
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let Some(bytes) = zip.read(name, Some(DIMENSION_PROBE_BYTES as u64)).ok()? else {
            out.push(None);
            continue;
        };
        let size = match dimensions_of(&bytes) {
            Some(size) => Some(size),
            None if bytes.len() >= DIMENSION_PROBE_BYTES => {
                dimensions_of(&zip.read(name, None).ok()??)
            }
            None => None,
        };
        out.push(size);
    }
    Some(out)
}

/// SHA-1 of each named entry's bytes, in the order given; `None` for a name not in the archive, and
/// for every name of a book, whose pages are rendered rather than stored.
///
/// One forward pass reading one entry at a time, so memory stays at one page however large the
/// archive is. Used to follow a page across two revisions of the same work when its name changed.
pub fn hash_entries(path: &Path, names: &[String]) -> Result<Vec<Option<[u8; 20]>>> {
    use sha1::{Digest, Sha1};

    let mut out = vec![None; names.len()];
    if names.is_empty() || is_book(path) {
        return Ok(out);
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }
    let mut wanted: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (index, name) in names.iter().enumerate() {
        wanted.entry(name.as_str()).or_default().push(index);
    }
    if zip_random_access_eligible(path)
        && let Some(hashed) = hash_entries_via_zip(path, &wanted, names.len())
    {
        return Ok(hashed);
    }
    let mut remaining = wanted.len();
    let mut archive = RawArchiveReader::open(path)?;
    let mut archive_names = ArchiveNames::new(path);
    while let Some(entry) = archive.next_entry()? {
        if entry.is_regular_file {
            let name = archive_names.decode(&entry.name_bytes);
            if let Some(indexes) = wanted.remove(name.as_str()) {
                let digest: [u8; 20] = Sha1::digest(archive.read_data_to_vec()?).into();
                for index in indexes {
                    out[index] = Some(digest);
                }
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
                continue;
            }
        }
        archive.skip_data()?;
    }
    Ok(out)
}

/// [`hash_entries`] through the central directory, one entry in memory at a time; `None` sends the
/// caller to the forward scan.
fn hash_entries_via_zip(
    path: &Path,
    wanted: &std::collections::HashMap<&str, Vec<usize>>,
    count: usize,
) -> Option<Vec<Option<[u8; 20]>>> {
    use sha1::{Digest, Sha1};
    let mut zip = ZipIndex::open(path)?;
    let mut out = vec![None; count];
    for (name, indexes) in wanted {
        let regular = zip
            .positions
            .get(*name)
            .is_some_and(|&position| zip.entries[position].is_regular_file);
        if !regular {
            continue;
        }
        if let Some(bytes) = zip.read(name, None).ok()? {
            let digest: [u8; 20] = Sha1::digest(bytes).into();
            for &index in indexes {
                out[index] = Some(digest);
            }
        }
    }
    Some(out)
}

/// One page's entry as the archive's own directory describes it, read without decompressing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: String,
    /// Uncompressed bytes; `None` when the format doesn't say (and always for a book's pages).
    pub size: Option<u64>,
    /// Only the ZIP family records one.
    pub crc32: Option<u32>,
}

/// Every page entry, in [`list_pages`] order, with whatever size/CRC the directory records. ZIP
/// reads only the central directory; other formats walk entry headers; a book's synthetic pages
/// and a ugoira's one page carry names only.
pub fn page_directory(path: &Path) -> Result<Vec<DirectoryEntry>> {
    if is_book(path) || crate::ugoira::is_ugoira_path(path) {
        return Ok(list_pages(path)?
            .into_iter()
            .map(|name| DirectoryEntry {
                name,
                size: None,
                crc32: None,
            })
            .collect());
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }
    let mut entries = match zip_random_access_eligible(path)
        .then(|| page_directory_via_zip(path))
        .flatten()
    {
        Some(entries) => entries,
        None => {
            let mut archive = RawArchiveReader::open(path)?;
            let mut archive_names = ArchiveNames::new(path);
            let mut entries = Vec::new();
            while let Some(entry) = archive.next_entry()? {
                if entry.is_regular_file {
                    let name = archive_names.decode(&entry.name_bytes);
                    if is_image_name(&name) {
                        entries.push(DirectoryEntry {
                            name,
                            size: (archive.entry_size > 0).then_some(archive.entry_size),
                            crc32: None,
                        });
                    }
                }
                archive.skip_data()?;
            }
            entries
        }
    };
    entries.sort_by_key(|e| natural_key(&e.name));
    Ok(entries)
}

/// `None` when `zip` can't read this file's central directory; the caller walks headers instead.
fn page_directory_via_zip(path: &Path) -> Option<Vec<DirectoryEntry>> {
    Some(
        ZipIndex::open(path)?
            .entries
            .into_iter()
            .filter(|entry| entry.is_regular_file && is_image_name(&entry.name))
            .map(|entry| DirectoryEntry {
                name: entry.name,
                size: Some(entry.size),
                crc32: Some(entry.crc32),
            })
            .collect(),
    )
}

/// Finds the first entry whose basename ends with `wanted_suffix` — matches legacy
/// `is_file_in_archive`'s own matching rule exactly (`Utils/Archive.pm`: `"$name$suffix" =~
/// /$wantedname$/`, i.e. a basename-suffix match, not a full-name equality check — so e.g.
/// `wanted_suffix = "info.json"` also matches a real basename of `"some-info.json"`). Unlike
/// [`list_pages`], this considers *every* regular file in the archive, not just image-named ones
/// — sidecar metadata files (`api.json`, `ComicInfo.xml`, ...) live alongside the pages, not
/// among them.
pub fn find_entry_by_suffix(path: &Path, wanted_suffix: &str) -> Result<Option<String>> {
    if is_book(path) {
        // A book carries no sidecar files (`info.json`, `ComicInfo.xml`, …).
        return Ok(None);
    }
    if !is_supported_archive(path) {
        return Err(ArchiveFormatError::UnsupportedExtension(extension_of(path)));
    }
    if zip_random_access_eligible(path)
        && let Some(zip) = ZipIndex::open(path)
    {
        return Ok(zip
            .entries
            .into_iter()
            .find(|entry| {
                entry.is_regular_file
                    && entry
                        .name
                        .rsplit('/')
                        .next()
                        .unwrap_or(&entry.name)
                        .ends_with(wanted_suffix)
            })
            .map(|entry| entry.name));
    }
    let mut archive = RawArchiveReader::open(path)?;
    let mut archive_names = ArchiveNames::new(path);
    while let Some(entry) = archive.next_entry()? {
        if entry.is_regular_file {
            let name = archive_names.decode(&entry.name_bytes);
            let basename = name.rsplit('/').next().unwrap_or(&name).to_string();
            if basename.ends_with(wanted_suffix) {
                return Ok(Some(name));
            }
        }
        archive.skip_data()?;
    }
    Ok(None)
}

/// Rewrites `source` into a new ZIP archive at `target`, leaving out the entries named in
/// `removed` and keeping every other entry (names, order, stored bytes) intact. Returns the
/// remaining page names in the same natural order [`list_pages`] uses.
pub fn rewrite_archive_without(
    source: &Path,
    target: &Path,
    removed: &std::collections::HashSet<String>,
) -> Result<Vec<String>> {
    rewrite_archive_without_with_progress(source, target, removed, |_, _| {})
}

/// [`rewrite_archive_without`] with a progress callback called as each kept entry is written,
/// passing the number of entries written and the total number of kept entries.
pub fn rewrite_archive_without_with_progress<F>(
    source: &Path,
    target: &Path,
    removed: &std::collections::HashSet<String>,
    mut on_progress: F,
) -> Result<Vec<String>>
where
    F: FnMut(usize, usize),
{
    use std::io::Write;

    if is_book(source) {
        return Err(ArchiveFormatError::UnsupportedExtension(
            "books do not have pages to rewrite".to_string(),
        ));
    }
    if crate::ugoira::is_ugoira_path(source) {
        return Err(ArchiveFormatError::Ugoira(
            "animations are not rewritten page by page".to_string(),
        ));
    }

    let out = std::fs::File::create(target)?;
    let mut writer = zip::ZipWriter::new(std::io::BufWriter::new(out));
    if zip_random_access_eligible(source) {
        let file = std::fs::File::open(source)?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| ArchiveFormatError::Libarchive(e.to_string()))?;
        let mut located = Vec::with_capacity(archive.len());
        for index in 0..archive.len() {
            let entry = archive
                .by_index_raw(index)
                .map_err(|e| ArchiveFormatError::Libarchive(e.to_string()))?;
            located.push((entry.header_start(), index, entry.name_raw().to_vec()));
        }
        located.sort_by_key(|(start, _, _)| *start);
        let decoder = NameDecoder::from_names(located.iter().map(|(_, _, raw)| raw.as_slice()));
        let kept: Vec<(usize, String)> = located
            .into_iter()
            .filter_map(|(_, index, raw)| {
                let name = decoder.decode(&raw);
                (!removed.contains(&name)).then_some((index, name))
            })
            .collect();
        let total = kept.len();
        for (written, (index, _name)) in kept.into_iter().enumerate() {
            let entry = archive
                .by_index_raw(index)
                .map_err(|e| ArchiveFormatError::Libarchive(e.to_string()))?;
            writer
                .raw_copy_file(entry)
                .map_err(|e| ArchiveFormatError::Libarchive(e.to_string()))?;
            on_progress(written + 1, total);
        }
    } else {
        // Headers have to be walked to know how many entries survive; that is cheap compared to
        // decompressing every kept entry below, and lets the callback report a real total.
        let mut total = 0usize;
        {
            let mut archive = RawArchiveReader::open(source)?;
            let mut names = ArchiveNames::new(source);
            while let Some(entry) = archive.next_entry()? {
                if entry.is_regular_file {
                    let name = names.decode(&entry.name_bytes);
                    if !removed.contains(&name) {
                        total += 1;
                    }
                }
                archive.skip_data()?;
            }
        }
        let mut archive = RawArchiveReader::open(source)?;
        let mut names = ArchiveNames::new(source);
        let mut written = 0usize;
        while let Some(entry) = archive.next_entry()? {
            if !entry.is_regular_file {
                archive.skip_data()?;
                continue;
            }
            let name = names.decode(&entry.name_bytes);
            if removed.contains(&name) {
                archive.skip_data()?;
                continue;
            }
            let data = archive.read_data_to_vec()?;
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            writer
                .start_file(&name, options)
                .map_err(|e| ArchiveFormatError::Libarchive(e.to_string()))?;
            writer.write_all(&data)?;
            written += 1;
            on_progress(written, total);
        }
    }
    writer
        .finish()
        .map_err(|e| ArchiveFormatError::Libarchive(e.to_string()))?;
    list_pages(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // A real 7z archive (built with `7z a`, not this crate's own test-only `zip::ZipWriter` path)
    // containing two UTF-8-named CJK entries — `zip`'s own writer can only exercise the ZIP
    // format's own encoding quirks, so this is here specifically to confirm `list_pages`/
    // `read_entry` work identically end-to-end on a *different* container format libarchive reads
    // (7z has no legacy Shift-JIS-without-a-flag ambiguity the way old zip tools do; this fixture
    // exists to catch a libarchive-level regression in 7z entry-name handling generally, not to
    // re-test `decode_archive_name`'s CJK-encoding-guessing itself, which the zip-based tests
    // above already cover thoroughly).
    const CJK_NAMES_7Z: &[u8] = include_bytes!("../../../test-fixtures/archives/cjk-names.7z");

    fn write_fixture(bytes: &[u8], suffix: &str) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::with_suffix(suffix).unwrap();
        file.reopen().unwrap().write_all(bytes).unwrap();
        file
    }

    #[test]
    fn list_pages_and_read_entry_recover_cjk_names_from_a_real_7z() {
        let f = write_fixture(CJK_NAMES_7Z, ".7z");
        let mut pages = list_pages(f.path()).unwrap();
        pages.sort();
        let mut expected = vec![
            "測試 檔案.jpg".to_string(),
            "空白 テスト「1」.jpg".to_string(),
        ];
        expected.sort();
        assert_eq!(pages, expected);

        assert_eq!(
            read_entry(f.path(), "測試 檔案.jpg").unwrap(),
            b"fake jpeg content 2"
        );
    }

    fn make_test_zip_with_ext(ext: &str, entries: &[&str]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::with_suffix(format!(".{ext}")).unwrap();
        let mut writer = zip::ZipWriter::new(file.reopen().unwrap());
        let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for name in entries {
            writer.start_file(*name, options).unwrap();
            writer
                .write_all(format!("content of {name}").as_bytes())
                .unwrap();
        }
        writer.finish().unwrap();
        file
    }

    /// Hand-builds a single-entry zip with the given raw *bytes* as the filename and the ZIP
    /// general-purpose UTF-8 flag (bit 11 of the flags field) left unset — the `zip` crate's own
    /// `ZipWriter::start_file` always writes UTF-8 names with that flag set, so it can't produce
    /// the "legacy CJK-locale zip tool" shape these tests need to exercise. This mirrors exactly
    /// what an old Shift-JIS/GBK/EUC-*-locale zip tool actually put on disk: raw legacy-encoded
    /// bytes, no UTF-8 flag, nothing to signal which charset they're in.
    fn make_test_zip_with_raw_name_bytes(
        name_bytes: &[u8],
        content: &[u8],
    ) -> tempfile::NamedTempFile {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc: u32 = 0xFFFF_FFFF;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }

        let file = tempfile::NamedTempFile::with_suffix(".zip").unwrap();
        let crc = crc32(content);
        let name_len = name_bytes.len() as u16;
        let content_len = content.len() as u32;

        let mut local = Vec::new();
        local.extend_from_slice(&0x04034b50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes()); // version needed
        local.extend_from_slice(&0u16.to_le_bytes()); // flags: no UTF-8 bit (0x0800) set
        local.extend_from_slice(&0u16.to_le_bytes()); // compression: stored
        local.extend_from_slice(&0u16.to_le_bytes()); // mod time
        local.extend_from_slice(&0u16.to_le_bytes()); // mod date
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&content_len.to_le_bytes());
        local.extend_from_slice(&content_len.to_le_bytes());
        local.extend_from_slice(&name_len.to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes()); // extra field length
        local.extend_from_slice(name_bytes);
        local.extend_from_slice(content);

        let local_header_offset = 0u32;
        let mut central = Vec::new();
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // compression
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&content_len.to_le_bytes());
        central.extend_from_slice(&content_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra field length
        central.extend_from_slice(&0u16.to_le_bytes()); // comment length
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_header_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);

        let mut eocd = Vec::new();
        eocd.extend_from_slice(&0x06054b50u32.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes()); // disk number
        eocd.extend_from_slice(&0u16.to_le_bytes()); // disk with central dir
        eocd.extend_from_slice(&1u16.to_le_bytes()); // entries on this disk
        eocd.extend_from_slice(&1u16.to_le_bytes()); // total entries
        eocd.extend_from_slice(&(central.len() as u32).to_le_bytes());
        eocd.extend_from_slice(&(local.len() as u32).to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes()); // comment length

        let mut f = file.reopen().unwrap();
        f.write_all(&local).unwrap();
        f.write_all(&central).unwrap();
        f.write_all(&eocd).unwrap();
        file
    }

    // --- pure helpers ---

    #[test]
    fn is_image_name_matches_known_image_extensions_case_insensitively() {
        for ok in [
            "page.jpg", "Page.JPG", "a.png", "b.webp", "c.avif", "d.jxl", "e.jpeg", "f.gif",
            "g.bmp", "h.heic",
        ] {
            assert!(is_image_name(ok), "{ok} should be recognized as an image");
        }
        for no in ["readme.txt", "page", "noext", "index.html", "page.jpg.bak"] {
            assert!(
                !is_image_name(no),
                "{no} should NOT be recognized as an image"
            );
        }
    }

    #[test]
    fn extension_of_is_lowercased_and_empty_when_absent() {
        assert_eq!(extension_of(Path::new("foo.ZIP")), "zip");
        assert_eq!(extension_of(Path::new("a/b/c.CbZ")), "cbz");
        assert_eq!(extension_of(Path::new("archive.tar.lzh")), "lzh");
        assert_eq!(extension_of(Path::new("noext")), "");
    }

    #[test]
    fn natural_key_orders_numerically_not_lexicographically() {
        let mut v = vec!["page10.jpg", "page2.jpg", "page1.jpg", "page20.jpg"];
        v.sort_by_key(|n| natural_key(n));
        assert_eq!(
            v,
            vec!["page1.jpg", "page2.jpg", "page10.jpg", "page20.jpg"]
        );
        assert!(natural_key("page2.jpg") < natural_key("page10.jpg"));
    }

    // --- libarchive read path (zip/cbz/epub exercise the same list_pages/read_entry code every
    //     format goes through; libarchive itself owns rar5/7z/lzh decode correctness) ---

    #[test]
    fn list_pages_returns_only_images_in_natural_order() {
        let f = make_test_zip_with_ext(
            "zip",
            &["page10.jpg", "page2.jpg", "readme.txt", "page1.jpg"],
        );
        assert_eq!(
            list_pages(f.path()).unwrap(),
            vec!["page1.jpg", "page2.jpg", "page10.jpg"]
        );
    }

    #[test]
    fn hash_entries_hashes_each_named_entry_and_leaves_missing_ones_empty() {
        use sha1::{Digest, Sha1};
        let f = make_test_zip_with_ext("zip", &["a.jpg", "b.jpg"]);
        let names = vec![
            "b.jpg".to_string(),
            "missing.jpg".to_string(),
            "a.jpg".to_string(),
        ];
        let hashes = hash_entries(f.path(), &names).unwrap();
        let expected = |name: &str| -> [u8; 20] {
            Sha1::digest(format!("content of {name}").as_bytes()).into()
        };
        assert_eq!(
            hashes,
            vec![Some(expected("b.jpg")), None, Some(expected("a.jpg"))]
        );
    }

    #[test]
    fn page_directory_reads_sizes_and_crcs_in_page_order() {
        let f = make_test_zip_with_ext("zip", &["page10.jpg", "page2.jpg", "readme.txt"]);
        let entries = page_directory(f.path()).unwrap();
        let content = "content of page2.jpg";
        assert_eq!(
            entries,
            vec![
                DirectoryEntry {
                    name: "page2.jpg".into(),
                    size: Some(content.len() as u64),
                    crc32: Some(crc32fast::hash(content.as_bytes())),
                },
                DirectoryEntry {
                    name: "page10.jpg".into(),
                    size: Some("content of page10.jpg".len() as u64),
                    crc32: Some(crc32fast::hash(b"content of page10.jpg")),
                },
            ]
        );
        assert_eq!(
            entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
            list_pages(f.path()).unwrap()
        );
    }

    #[test]
    fn list_all_entries_marks_pages_and_counts_every_real_file() {
        let f = make_test_zip_with_ext(
            "zip",
            &["page10.jpg", "page2.jpg", "readme.txt", "page1.jpg"],
        );
        let entries = list_all_entries(f.path()).unwrap();
        // 4 real files total (3 images + 1 readme.txt) — list_pages's own count for the same
        // fixture is 3, confirming this genuinely surfaces a different, larger set.
        assert_eq!(entries.len(), 4);
        assert_eq!(list_pages(f.path()).unwrap().len(), 3);

        let readme = entries.iter().find(|e| e.name == "readme.txt").unwrap();
        assert!(readme.is_regular_file);
        assert!(!readme.is_page);

        let page = entries.iter().find(|e| e.name == "page1.jpg").unwrap();
        assert!(page.is_regular_file);
        assert!(page.is_page);
    }

    #[test]
    fn read_entry_returns_file_bytes() {
        let f = make_test_zip_with_ext("zip", &["page1.jpg", "page2.jpg"]);
        assert_eq!(
            read_entry(f.path(), "page2.jpg").unwrap(),
            b"content of page2.jpg"
        );
    }

    #[test]
    fn read_entry_reads_a_late_page_of_a_zip() {
        // The forward scan used to walk every earlier entry to reach this one; the
        // central-directory path seeks straight to it. Either way the bytes must be identical.
        let names: Vec<String> = (1..=40)
            .map(|index| format!("page{index:03}.jpg"))
            .collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let f = make_test_zip_with_ext("zip", &refs);
        assert_eq!(
            read_entry(f.path(), "page040.jpg").unwrap(),
            b"content of page040.jpg"
        );
    }

    #[test]
    fn read_entry_uses_the_same_path_for_cbz() {
        let f = make_test_zip_with_ext("cbz", &["page1.jpg", "page2.jpg"]);
        assert_eq!(
            read_entry(f.path(), "page2.jpg").unwrap(),
            b"content of page2.jpg"
        );
    }

    #[test]
    fn ugoira_is_one_synthetic_animated_page() {
        let file = tempfile::NamedTempFile::with_suffix(".ugoira").unwrap();
        let mut writer = zip::ZipWriter::new(file.reopen().unwrap());
        let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for (name, color) in [
            ("000000.png", image::Rgba([255, 0, 0, 255])),
            ("000001.png", image::Rgba([0, 255, 0, 255])),
        ] {
            writer.start_file(name, options).unwrap();
            let frame = image::RgbaImage::from_pixel(4, 4, color);
            let mut bytes = Vec::new();
            image::DynamicImage::ImageRgba8(frame)
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();

        assert_eq!(
            list_pages(file.path()).unwrap(),
            vec![crate::ugoira::PAGE_NAME.to_string()],
            "a .ugoira must report one animated page, not its frames"
        );
        let bytes = read_entry(file.path(), crate::ugoira::PAGE_NAME).unwrap();
        assert_eq!(&bytes[8..12], b"WEBP");
        assert!(matches!(
            read_entry(file.path(), "000000.png"),
            Err(ArchiveFormatError::EntryNotFound(_))
        ));
    }

    #[test]
    fn list_pages_works_across_zip_family_extensions() {
        for ext in ["zip", "cbz"] {
            let f = make_test_zip_with_ext(ext, &["page1.jpg", "page2.jpg"]);
            assert_eq!(
                list_pages(f.path()).unwrap(),
                vec!["page1.jpg", "page2.jpg"],
                "extension .{ext} should be readable via libarchive"
            );
        }
    }

    #[test]
    fn epub_is_read_as_a_book_not_as_a_zip_of_images() {
        // A zip renamed to .epub has no package document: an unreadable book, not a 2-page archive.
        let f = make_test_zip_with_ext("epub", &["page1.jpg", "page2.jpg"]);
        assert!(matches!(
            list_pages(f.path()),
            Err(ArchiveFormatError::Book(_))
        ));
    }

    #[test]
    fn read_entry_reports_missing_entry() {
        let f = make_test_zip_with_ext("zip", &["page1.jpg"]);
        let err = read_entry(f.path(), "does-not-exist.jpg").unwrap_err();
        assert!(matches!(err, ArchiveFormatError::EntryNotFound(_)));
    }

    #[test]
    fn read_entries_returns_every_wanted_entry_in_the_requested_order() {
        let f = make_test_zip_with_ext("zip", &["page1.jpg", "page2.jpg", "page3.jpg"]);
        // Deliberately out of on-disk order and skipping page2 — confirms this isn't just
        // returning entries in archive order, and that an entry not asked for isn't included.
        let wanted = vec!["page3.jpg".to_string(), "page1.jpg".to_string()];
        let result = read_entries(f.path(), &wanted).unwrap();
        assert_eq!(
            result,
            vec![
                Some(b"content of page3.jpg".to_vec()),
                Some(b"content of page1.jpg".to_vec()),
            ]
        );
    }

    #[test]
    fn read_entries_returns_none_for_a_name_not_found_without_failing_the_whole_batch() {
        let f = make_test_zip_with_ext("zip", &["page1.jpg"]);
        let wanted = vec!["page1.jpg".to_string(), "missing.jpg".to_string()];
        let result = read_entries(f.path(), &wanted).unwrap();
        assert_eq!(result, vec![Some(b"content of page1.jpg".to_vec()), None]);
    }

    #[test]
    fn read_entries_returns_empty_for_an_empty_request() {
        let f = make_test_zip_with_ext("zip", &["page1.jpg"]);
        assert_eq!(read_entries(f.path(), &[]).unwrap(), Vec::new());
    }

    /// A noisy JPEG, so it compresses badly; with `pad_header`, comment segments push its frame
    /// header past [`DIMENSION_PROBE_BYTES`].
    fn big_jpeg(width: u32, height: u32, pad_header: bool) -> Vec<u8> {
        let mut seed = 0x9e37_79b9u32;
        let img = image::RgbImage::from_fn(width, height, |_, _| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            image::Rgb([seed as u8, (seed >> 8) as u8, (seed >> 16) as u8])
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&img)
            .unwrap();
        if pad_header {
            let mut padded = jpeg[..2].to_vec();
            for _ in 0..(DIMENSION_PROBE_BYTES / 65_000 + 1) {
                padded.extend_from_slice(&[0xFF, 0xFE, 0xFF, 0xFF]);
                padded.extend(std::iter::repeat_n(b'x', 0xFFFF - 2));
            }
            padded.extend_from_slice(&jpeg[2..]);
            jpeg = padded;
        }
        jpeg
    }

    #[test]
    fn read_page_dimensions_reads_headers_through_both_paths() {
        let mut png = Vec::new();
        image::RgbImage::new(30, 70)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let entries: Vec<(&str, Vec<u8>)> = vec![
            ("01.jpg", big_jpeg(640, 900, false)),
            ("02.jpg", big_jpeg(500, 400, true)),
            ("03.png", png),
            ("04.jpg", b"not an image".to_vec()),
            ("05.jpg", big_jpeg(320, 200, false)),
        ];
        assert!(
            entries[0].1.len() > DIMENSION_PROBE_BYTES,
            "page 1 must outgrow the probe"
        );
        // `.cbr` is not zip-eligible, so the same bytes go through libarchive's forward scan, which
        // recognises the container by its content.
        for ext in ["zip", "cbr"] {
            let file = tempfile::NamedTempFile::with_suffix(format!(".{ext}")).unwrap();
            let mut writer = zip::ZipWriter::new(file.reopen().unwrap());
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            for (name, bytes) in &entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();

            let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
            assert_eq!(
                read_page_dimensions(
                    file.path(),
                    &names(&[
                        "05.jpg",
                        "01.jpg",
                        "02.jpg",
                        "03.png",
                        "04.jpg",
                        "missing.jpg"
                    ])
                )
                .unwrap(),
                vec![
                    Some((320, 200)),
                    Some((640, 900)),
                    Some((500, 400)),
                    Some((30, 70)),
                    None,
                    None
                ],
                "{ext}"
            );
        }
    }

    #[test]
    fn read_entries_batched_delivers_every_page_across_batches_in_order() {
        let names: Vec<String> = (1..=5).map(|index| format!("page{index}.jpg")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let f = make_test_zip_with_ext("zip", &refs);

        let mut seen: Vec<(usize, Vec<u8>)> = Vec::new();
        read_entries_batched(f.path(), &names, 2, |batch| {
            seen.extend(batch);
            Ok(())
        })
        .unwrap();

        assert_eq!(seen.len(), 5);
        for (index, bytes) in &seen {
            assert_eq!(
                bytes,
                format!("content of {}", names[*index]).as_bytes(),
                "batch entry {index} carried the wrong page"
            );
        }
        assert!(
            seen.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "indexes must arrive in order across batches"
        );
    }

    #[test]
    fn find_entry_by_suffix_matches_basename_suffix_not_full_equality() {
        let f = make_test_zip_with_ext("zip", &["page1.jpg", "meta/some-api.json"]);
        assert_eq!(
            find_entry_by_suffix(f.path(), "api.json").unwrap(),
            Some("meta/some-api.json".to_string())
        );
    }

    #[test]
    fn find_entry_by_suffix_returns_none_when_absent() {
        let f = make_test_zip_with_ext("zip", &["page1.jpg"]);
        assert_eq!(find_entry_by_suffix(f.path(), "api.json").unwrap(), None);
    }

    // --- special characters in entry names: spaces, Japanese punctuation, CJK (all UTF-8-flagged,
    //     the normal/modern case — legacy-encoding mojibake is covered separately below) ---

    #[test]
    fn list_pages_handles_spaces_in_entry_names() {
        let f = make_test_zip_with_ext("zip", &["page 01.jpg", "page 02.jpg", "read me.txt"]);
        assert_eq!(
            list_pages(f.path()).unwrap(),
            vec!["page 01.jpg", "page 02.jpg"]
        );
    }

    #[test]
    fn list_pages_handles_japanese_punctuation_and_cjk_entry_names() {
        let f = make_test_zip_with_ext(
            "zip",
            &["第一話「始まり」.jpg", "第二話【終わり】.jpg", "説明。txt"],
        );
        let mut pages = list_pages(f.path()).unwrap();
        pages.sort();
        let mut expected = vec!["第一話「始まり」.jpg", "第二話【終わり】.jpg"];
        expected.sort();
        assert_eq!(pages, expected);
    }

    #[test]
    fn read_entry_round_trips_a_name_with_spaces_and_japanese_punctuation() {
        let f = make_test_zip_with_ext("zip", &["空白 テスト「1」.jpg"]);
        assert_eq!(
            read_entry(f.path(), "空白 テスト「1」.jpg").unwrap(),
            b"content of \xe7\xa9\xba\xe7\x99\xbd \xe3\x83\x86\xe3\x82\xb9\xe3\x83\x88\xe3\x80\x8c1\xe3\x80\x8d.jpg"
        );
    }

    #[test]
    fn find_entry_by_suffix_matches_cjk_basename() {
        let f = make_test_zip_with_ext("zip", &["メタ/情報-api.json"]);
        assert_eq!(
            find_entry_by_suffix(f.path(), "api.json").unwrap(),
            Some("メタ/情報-api.json".to_string())
        );
    }

    // --- non-UTF-8-flagged legacy CJK encodings inside the zip (the mojibake bug fix) ---

    #[test]
    fn decode_archive_name_passes_through_plain_ascii() {
        assert_eq!(decode_archive_name(b"page001.jpg"), "page001.jpg");
    }

    #[test]
    fn decode_archive_name_passes_through_utf8_bytes_unchanged() {
        let bytes = "第一話.jpg".as_bytes();
        assert_eq!(decode_archive_name(bytes), "第一話.jpg");
    }

    #[test]
    fn decode_archive_name_detects_shift_jis() {
        let (bytes, _, had_errors) = encoding_rs::SHIFT_JIS.encode("空白 テスト.jpg");
        assert!(!had_errors);
        assert_eq!(decode_archive_name(&bytes), "空白 テスト.jpg");
    }

    #[test]
    fn decode_archive_name_detects_euc_jp() {
        let (bytes, _, had_errors) = encoding_rs::EUC_JP.encode("第一話「始まり」.jpg");
        assert!(!had_errors);
        assert_eq!(decode_archive_name(&bytes), "第一話「始まり」.jpg");
    }

    #[test]
    fn decode_archive_name_detects_gbk_simplified_chinese() {
        let (bytes, _, had_errors) = encoding_rs::GBK.encode("测试 文件.jpg");
        assert!(!had_errors);
        assert_eq!(decode_archive_name(&bytes), "测试 文件.jpg");
    }

    #[test]
    fn decode_archive_name_detects_big5_traditional_chinese() {
        let (bytes, _, had_errors) = encoding_rs::BIG5.encode("測試 檔案.jpg");
        assert!(!had_errors);
        assert_eq!(decode_archive_name(&bytes), "測試 檔案.jpg");
    }

    #[test]
    fn decode_archive_name_detects_euc_kr_korean() {
        let (bytes, _, had_errors) = encoding_rs::EUC_KR.encode("테스트 파일.jpg");
        assert!(!had_errors);
        assert_eq!(decode_archive_name(&bytes), "테스트 파일.jpg");
    }

    #[test]
    fn list_pages_recovers_shift_jis_filename_without_utf8_flag() {
        let (name_bytes, _, had_errors) = encoding_rs::SHIFT_JIS.encode("空白 テスト.jpg");
        assert!(!had_errors);
        let f = make_test_zip_with_raw_name_bytes(&name_bytes, b"fake jpeg content");
        assert_eq!(list_pages(f.path()).unwrap(), vec!["空白 テスト.jpg"]);
    }

    #[test]
    fn read_entry_recovers_gbk_filename_without_utf8_flag() {
        let (name_bytes, _, had_errors) = encoding_rs::GBK.encode("测试图片.jpg");
        assert!(!had_errors);
        let f = make_test_zip_with_raw_name_bytes(&name_bytes, b"fake jpeg content");
        assert_eq!(
            read_entry(f.path(), "测试图片.jpg").unwrap(),
            b"fake jpeg content"
        );
    }

    /// Hand-builds a stored zip of several entries whose names are raw legacy bytes with the UTF-8
    /// flag unset — what an old Shift-JIS/GBK Windows zip tool writes.
    fn make_legacy_zip(entries: &[(Vec<u8>, &[u8])]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::with_suffix(".zip").unwrap();
        let (mut local, mut central) = (Vec::new(), Vec::new());
        for (name, content) in entries {
            let crc = crc32fast_like(content);
            let offset = local.len() as u32;
            let header = |signature: u32| {
                let mut h = signature.to_le_bytes().to_vec();
                if signature == 0x02014b50 {
                    h.extend_from_slice(&20u16.to_le_bytes()); // version made by
                }
                h.extend_from_slice(&20u16.to_le_bytes()); // version needed
                h.extend_from_slice(&0u16.to_le_bytes()); // flags: no UTF-8 bit
                h.extend_from_slice(&0u16.to_le_bytes()); // stored
                h.extend_from_slice(&0u32.to_le_bytes()); // time + date
                h.extend_from_slice(&crc.to_le_bytes());
                h.extend_from_slice(&(content.len() as u32).to_le_bytes());
                h.extend_from_slice(&(content.len() as u32).to_le_bytes());
                h.extend_from_slice(&(name.len() as u16).to_le_bytes());
                h.extend_from_slice(&0u16.to_le_bytes()); // extra length
                h
            };
            local.extend(header(0x04034b50));
            local.extend_from_slice(name);
            local.extend_from_slice(content);
            central.extend(header(0x02014b50));
            central.extend_from_slice(&[0u8; 8]); // comment len, disk, internal attrs, ...
            central.extend_from_slice(&0u32.to_le_bytes()[..2]); // ... external attrs (4 bytes total)
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let mut eocd = 0x06054b50u32.to_le_bytes().to_vec();
        eocd.extend_from_slice(&[0u8; 4]);
        eocd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        eocd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        eocd.extend_from_slice(&(central.len() as u32).to_le_bytes());
        eocd.extend_from_slice(&(local.len() as u32).to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        let mut f = file.reopen().unwrap();
        f.write_all(&local).unwrap();
        f.write_all(&central).unwrap();
        f.write_all(&eocd).unwrap();
        file
    }

    fn crc32fast_like(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn encoded(encoding: &'static encoding_rs::Encoding, names: &[&str]) -> Vec<Vec<u8>> {
        names
            .iter()
            .map(|name| {
                let (bytes, _, had_errors) = encoding.encode(name);
                assert!(!had_errors, "{name} is not representable");
                bytes.into_owned()
            })
            .collect()
    }

    /// The cases that actually go wrong: an archive whose only non-UTF-8 name is short
    /// (`01.jpg`, `02.jpg`, `表紙.jpg`), names that are all half-width kana, full-width spaces and
    /// `・`, NEC/IBM extension characters, and second bytes equal to `|` or `\\`. Korean is still
    /// recognised given enough text, and a Western name is not read as CJK.
    #[test]
    fn legacy_names_hard_cases() {
        use encoding_rs::{BIG5, EUC_KR, GBK, SHIFT_JIS, WINDOWS_1252};
        let cases: Vec<(&'static encoding_rs::Encoding, Vec<&str>)> = vec![
            (
                SHIFT_JIS,
                vec![
                    "第1話　始まり.jpg",
                    "ソード・オラトリア.jpg",
                    "ﾊﾝｶｸｶﾅ・ﾃｽﾄ.jpg",
                    "①②Ⅲ㈱№.jpg",
                    "髙橋﨑.jpg",
                    "ポスター｜表紙.jpg",
                    "噂の十字架.jpg",
                    "～―－∥￢.jpg",
                    "　.jpg",
                ],
            ),
            (SHIFT_JIS, vec!["01.jpg", "02.jpg", "表紙.jpg"]),
            (SHIFT_JIS, vec!["01.jpg", "あ.jpg"]),
            (SHIFT_JIS, vec!["ﾋｮｳｼ.jpg", "ﾎﾝﾍﾟﾝ.jpg"]),
            (SHIFT_JIS, vec!["01・02.jpg", "a　b.jpg"]),
            (SHIFT_JIS, vec!["目次.jpg"]),
            (
                GBK,
                vec![
                    "第01话　开始.jpg",
                    "封面.jpg",
                    "后记·感谢—完.jpg",
                    "Ⅱ①※.jpg",
                ],
            ),
            (GBK, vec!["01.jpg", "封面.jpg"]),
            (
                BIG5,
                vec![
                    "封面.jpg",
                    "第01話「開始」.jpg",
                    "後記　感謝.jpg",
                    "彩頁【特典】！.jpg",
                ],
            ),
            (BIG5, vec!["01.jpg", "封面.jpg"]),
            (
                EUC_KR,
                vec![
                    "표지.jpg",
                    "제1화 시작하는 이야기.jpg",
                    "후기 감사합니다 여러분.jpg",
                ],
            ),
            (
                WINDOWS_1252,
                vec!["Café Crème.jpg", "Brûlée à la carte.jpg"],
            ),
        ];
        for (encoding, names) in cases {
            let raws = encoded(encoding, &names);
            let decoder = NameDecoder::from_names(raws.iter().map(Vec::as_slice));
            let decoded: Vec<String> = raws.iter().map(|raw| decoder.decode(raw)).collect();
            assert_eq!(decoded, names, "{}", encoding.name());
        }
    }

    /// Names guessed one by one went wrong on short ones (`表紙` read as Windows-1252, `封面` as
    /// Shift-JIS); one guess over the whole archive gets every name back, Japanese punctuation,
    /// full-width digits and characters whose second byte is `\` included.
    #[test]
    fn one_encoding_per_archive_decodes_every_legacy_name() {
        let japanese = [
            "表紙.jpg",
            "第１話「始まり」.jpg",
            "第２話『再会』～前編～.jpg",
            "ソード・オラトリア【特典】.jpg",
            "予告！？♪★.jpg",
            "能力ー十.jpg",
        ];
        let chinese = [
            "封面.jpg",
            "第01话「开始」.jpg",
            "后记·感谢.jpg",
            "彩页【特典】！.jpg",
        ];
        for (encoding, names) in [
            (encoding_rs::SHIFT_JIS, &japanese[..]),
            (encoding_rs::GBK, &chinese[..]),
        ] {
            let raws = encoded(encoding, names);
            let decoder = NameDecoder::from_names(raws.iter().map(Vec::as_slice));
            let decoded: Vec<String> = raws.iter().map(|raw| decoder.decode(raw)).collect();
            assert_eq!(decoded, names, "{}", encoding.name());

            let zip = make_legacy_zip(
                &raws
                    .iter()
                    .map(|raw| (raw.clone(), b"page bytes".as_slice()))
                    .collect::<Vec<_>>(),
            );
            let mut sorted: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            sorted.sort_by_key(|n| natural_key(n));
            assert_eq!(
                list_pages(zip.path()).unwrap(),
                sorted,
                "{}",
                encoding.name()
            );
            assert_eq!(
                read_entries(zip.path(), &sorted).unwrap(),
                vec![Some(b"page bytes".to_vec()); names.len()]
            );
        }
    }

    /// Every ZIP path goes through the central directory now; a page whose name is not UTF-8 must
    /// still be found under the name [`decode_archive_name`] gives it. `zip`'s own `by_name`
    /// decoded it differently, so a batch read reported the page as missing.
    #[test]
    fn zip_paths_find_a_shift_jis_page_under_the_decoded_name() {
        let (name_bytes, _, had_errors) = encoding_rs::SHIFT_JIS.encode("空白 テスト.jpg");
        assert!(!had_errors);
        let content = b"fake jpeg content";
        let f = make_test_zip_with_raw_name_bytes(&name_bytes, content);
        let name = "空白 テスト.jpg".to_string();
        assert_eq!(
            read_entries(f.path(), std::slice::from_ref(&name)).unwrap(),
            vec![Some(content.to_vec())]
        );
        assert!(hash_entries(f.path(), std::slice::from_ref(&name)).unwrap()[0].is_some());
        assert_eq!(
            find_entry_by_suffix(f.path(), "テスト.jpg").unwrap(),
            Some(name.clone())
        );
        let all = list_all_entries(f.path()).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, name);
        assert!(all[0].is_page);
    }

    // --- unsupported extension ---

    #[test]
    fn list_pages_rejects_unknown_extension() {
        let f = tempfile::NamedTempFile::with_suffix(".docx").unwrap();
        let err = list_pages(f.path()).unwrap_err();
        assert!(matches!(err, ArchiveFormatError::UnsupportedExtension(_)));
    }

    #[test]
    fn list_pages_accepts_known_but_unparseable_rar_as_libarchive_error() {
        // A `.rar` with bogus bytes is a *known* extension, so it must reach libarchive (not be
        // rejected as UnsupportedExtension) — libarchive then fails to parse it.
        let f = tempfile::NamedTempFile::with_suffix(".rar").unwrap();
        std::fs::write(f.path(), b"this is not a rar").unwrap();
        let err = list_pages(f.path()).unwrap_err();
        assert!(
            matches!(err, ArchiveFormatError::Libarchive(_)),
            "expected Libarchive error for bogus .rar, got {err:?}"
        );
    }
    #[test]
    fn rewrite_archive_without_copies_kept_entries_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("in.zip");
        let target = dir.path().join("out.zip");
        {
            let file = std::fs::File::create(&source).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            for (name, data) in [
                ("001.jpg", b"one".as_slice()),
                ("002.jpg", b"two".as_slice()),
                ("003.jpg", b"one".as_slice()),
            ] {
                writer.start_file(name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        let removed: std::collections::HashSet<String> =
            ["003.jpg".to_string()].into_iter().collect();
        let pages = rewrite_archive_without(&source, &target, &removed).unwrap();
        assert_eq!(pages, vec!["001.jpg", "002.jpg"]);
        assert_eq!(read_entry(&target, "001.jpg").unwrap(), b"one");
        assert_eq!(read_entry(&target, "002.jpg").unwrap(), b"two");
        assert!(read_entry(&target, "003.jpg").is_err());
    }

    #[test]
    fn sniff_extension_reads_the_leading_bytes() {
        assert_eq!(sniff_extension(b"PK\x03\x04rest"), Some("zip"));
        assert_eq!(sniff_extension(b"Rar!\x1a\x07rest"), Some("rar"));
        assert_eq!(sniff_extension(b"7z\xbc\xaf\x27\x1crest"), Some("7z"));
        assert_eq!(sniff_extension(b"%PDF-1.7"), Some("pdf"));
        assert_eq!(sniff_extension(b"AT&TFORM\x00\x00"), Some("djvu"));
        assert_eq!(sniff_extension(b"\x1f\x8b\x08"), Some("gz"));
        assert_eq!(sniff_extension(b"<html>nope"), None);

        let mut mobi = [0u8; 80];
        mobi[60..68].copy_from_slice(b"BOOKMOBI");
        assert_eq!(sniff_extension(&mobi), Some("mobi"));

        let mut tar = [0u8; 300];
        tar[257..262].copy_from_slice(b"ustar");
        assert_eq!(sniff_extension(&tar), Some("tar"));

        // A file shorter than the MOBI header must not be indexed past its end.
        assert_eq!(sniff_extension(&[0u8; 64]), None);
    }

    #[test]
    fn a_zip_behind_any_reader_lists_and_reads_like_the_file_on_disk() {
        let file = make_test_zip_with_ext("zip", &["10.jpg", "2.jpg", "notes.txt", "1.png"]);
        let bytes = std::fs::read(file.path()).unwrap();

        let pages = zip_pages_from(std::io::Cursor::new(bytes.clone())).unwrap();
        assert_eq!(pages, list_pages(file.path()).unwrap());
        assert_eq!(pages, vec!["1.png", "2.jpg", "10.jpg"]);

        let entry = zip_entry_from(std::io::Cursor::new(bytes.clone()), "10.jpg").unwrap();
        assert_eq!(entry.as_deref(), Some(b"content of 10.jpg".as_slice()));
        assert!(
            zip_entry_from(std::io::Cursor::new(bytes.clone()), "missing.jpg")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_entry_span_covers_its_header_and_data() {
        // Stored, so the entry's bytes appear as written and the window can be searched for them.
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut out);
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for name in ["a.jpg", "b.jpg"] {
                writer.start_file(name, options).unwrap();
                writer
                    .write_all(format!("content of {name}").as_bytes())
                    .unwrap();
            }
            writer.finish().unwrap();
        }
        let bytes = out.into_inner();
        let spans = zip_entry_spans_from(std::io::Cursor::new(bytes.clone())).unwrap();
        let (start, len) = spans["b.jpg"];
        let end = ((start + len) as usize).min(bytes.len());
        let window = &bytes[start as usize..end];
        assert!(window.starts_with(b"PK\x03\x04"));
        let needle = b"content of b.jpg";
        assert!(window.windows(needle.len()).any(|w| w == needle));
    }

    #[test]
    fn a_reader_error_comes_back_untouched() {
        struct Failing;
        impl std::io::Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("not fetched yet"))
            }
        }
        impl std::io::Seek for Failing {
            fn seek(&mut self, _: std::io::SeekFrom) -> std::io::Result<u64> {
                Ok(100)
            }
        }
        match zip_pages_from(Failing) {
            Err(ZipSourceError::Io(e)) => assert_eq!(e.to_string(), "not fetched yet"),
            other => panic!("expected the reader's own error, got {other:?}"),
        }
    }
}

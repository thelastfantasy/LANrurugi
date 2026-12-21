//! A ZIP read by HTTP byte range. The scanner's own ZIP code does the reading, over a sparse file
//! that holds only the ranges fetched so far and fails a read anywhere else with [`NeedRange`];
//! [`with_ranges`] fetches that range and runs the read again. So the page list, name decoding and
//! order are the library's own, and only the tail, the central directory and the pages actually
//! read ever cross the network.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use lanrurugi_scanner::archive_format::{
    zip_entry_from, zip_entry_spans_from, zip_pages_from, ZipSourceError,
};

/// Covers the end record behind the largest possible comment (64 KiB + 22 bytes).
const TAIL_LEN: u64 = 66 * 1024;
/// The smallest range fetched to fill a gap: one round trip costs about a second on a slow site.
const MIN_FETCH: u64 = 64 * 1024;
/// A local header's extra field is not in the central directory; this much is fetched past a
/// page's known span so that one request almost always covers the whole entry.
const LOCAL_EXTRA_SLACK: u64 = 4096;
/// Gaps filled per read before giving up on a file that keeps asking for more.
const MAX_FETCHES: usize = 16;

#[derive(Debug)]
pub(crate) enum FetchError {
    /// The server answered the whole file rather than the range.
    NoRange,
    Other(String),
}

/// Byte ranges of one remote file.
pub(crate) trait RangeSource: Send + Sync {
    /// The last `len` bytes and the file's total length.
    fn tail(&self, len: u64) -> BoxFuture<'_, Result<(u64, Bytes), FetchError>>;
    fn range(&self, offset: u64, len: u64) -> BoxFuture<'_, Result<Bytes, FetchError>>;
}

#[derive(Debug)]
pub(crate) enum OpenError {
    /// Not something quick view can read: no range support, not a ZIP, damaged.
    Unsupported(String),
    Network(String),
}

/// A read reached bytes that have not been fetched.
#[derive(Debug)]
struct NeedRange {
    offset: u64,
    len: u64,
}

impl std::fmt::Display for NeedRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bytes {}+{} not fetched yet", self.offset, self.len)
    }
}

impl std::error::Error for NeedRange {}

#[derive(Clone)]
struct SparseFile {
    len: u64,
    pos: u64,
    chunks: Arc<Vec<(u64, Bytes)>>,
}

impl Read for SparseFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let pos = self.pos;
        let held = self
            .chunks
            .iter()
            .find(|(start, bytes)| *start <= pos && pos < start + bytes.len() as u64);
        let Some((start, bytes)) = held else {
            return Err(std::io::Error::other(NeedRange {
                offset: pos,
                len: buf.len() as u64,
            }));
        };
        let from = (pos - start) as usize;
        let n = buf.len().min(bytes.len() - from);
        buf[..n].copy_from_slice(&bytes[from..from + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SparseFile {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        let Some(target) = target else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before the start of the file",
            ));
        };
        self.pos = target;
        Ok(target)
    }
}

fn need_range(error: &ZipSourceError) -> Option<(u64, u64)> {
    let ZipSourceError::Io(e) = error else {
        return None;
    };
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<NeedRange>())
        .map(|need| (need.offset, need.len))
}

/// Runs `read` over the fetched chunks, fetching whatever range it reports missing, until it
/// succeeds. Returns the result and every chunk held at the end.
async fn with_ranges<T: Send + 'static>(
    source: &dyn RangeSource,
    len: u64,
    mut chunks: Vec<(u64, Bytes)>,
    read: impl Fn(SparseFile) -> Result<T, ZipSourceError> + Clone + Send + 'static,
) -> Result<(T, Vec<(u64, Bytes)>), OpenError> {
    for _ in 0..MAX_FETCHES {
        let file = SparseFile {
            len,
            pos: 0,
            chunks: Arc::new(chunks.clone()),
        };
        let attempt = read.clone();
        let result = lanrurugi_core::concurrency::run_blocking(move || attempt(file))
            .await
            .map_err(|e| OpenError::Network(e.to_string()))?;
        match result {
            Ok(value) => return Ok((value, chunks)),
            Err(error) => {
                let Some((offset, want)) = need_range(&error) else {
                    return Err(OpenError::Unsupported(error.to_string()));
                };
                let fetch = want.max(MIN_FETCH).min(len.saturating_sub(offset));
                if fetch == 0 {
                    return Err(OpenError::Unsupported(error.to_string()));
                }
                let bytes = source.range(offset, fetch).await.map_err(fetch_error)?;
                chunks.push((offset, bytes));
            }
        }
    }
    Err(OpenError::Network(
        "the archive kept asking for more ranges".to_string(),
    ))
}

fn fetch_error(error: FetchError) -> OpenError {
    match error {
        FetchError::NoRange => OpenError::Unsupported(
            "the server does not support reading part of the file".to_string(),
        ),
        FetchError::Other(e) => OpenError::Network(e),
    }
}

pub(crate) struct RemoteZip {
    source: Box<dyn RangeSource>,
    len: u64,
    /// The tail and central directory, kept for every later read.
    resident: Vec<(u64, Bytes)>,
    spans: HashMap<String, (u64, u64)>,
    pub(crate) names: Vec<String>,
}

impl RemoteZip {
    pub(crate) async fn open(source: Box<dyn RangeSource>) -> Result<Self, OpenError> {
        let (len, tail) = source.tail(TAIL_LEN).await.map_err(fetch_error)?;
        let start = len.saturating_sub(tail.len() as u64);
        let ((names, spans), resident) = with_ranges(
            source.as_ref(),
            len,
            vec![(start, tail)],
            |file: SparseFile| {
                let names = zip_pages_from(file.clone())?;
                let spans = zip_entry_spans_from(file)?;
                Ok((names, spans))
            },
        )
        .await?;
        Ok(Self {
            source,
            len,
            resident,
            spans,
            names,
        })
    }

    /// One page's bytes: its whole entry in one request, then the scanner's own decompression.
    pub(crate) async fn read(&self, name: &str) -> Result<Bytes, OpenError> {
        let Some(&(start, span)) = self.spans.get(name) else {
            return Err(OpenError::Unsupported(format!("no entry named {name}")));
        };
        let fetch = (span + LOCAL_EXTRA_SLACK).min(self.len.saturating_sub(start));
        let entry = self.source.range(start, fetch).await.map_err(fetch_error)?;
        let mut chunks = self.resident.clone();
        chunks.push((start, entry));
        let owned = name.to_string();
        let (bytes, _) = with_ranges(self.source.as_ref(), self.len, chunks, move |file| {
            zip_entry_from(file, &owned)
        })
        .await?;
        bytes
            .map(Bytes::from)
            .ok_or_else(|| OpenError::Unsupported(format!("no entry named {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Serves ranges of an in-memory file and counts the bytes sent.
    struct Memory {
        bytes: Vec<u8>,
        sent: Arc<AtomicU64>,
        ranges: bool,
    }

    impl RangeSource for Memory {
        fn tail(&self, len: u64) -> BoxFuture<'_, Result<(u64, Bytes), FetchError>> {
            Box::pin(async move {
                if !self.ranges {
                    return Err(FetchError::NoRange);
                }
                let total = self.bytes.len() as u64;
                let start = total.saturating_sub(len) as usize;
                self.sent.fetch_add(total - start as u64, Ordering::Relaxed);
                Ok((total, Bytes::copy_from_slice(&self.bytes[start..])))
            })
        }

        fn range(&self, offset: u64, len: u64) -> BoxFuture<'_, Result<Bytes, FetchError>> {
            Box::pin(async move {
                let end = ((offset + len) as usize).min(self.bytes.len());
                self.sent
                    .fetch_add((end - offset as usize) as u64, Ordering::Relaxed);
                Ok(Bytes::copy_from_slice(&self.bytes[offset as usize..end]))
            })
        }
    }

    fn zip_with(pages: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut out);
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, body) in pages {
                writer.start_file(*name, options).unwrap();
                writer.write_all(body).unwrap();
            }
            writer.finish().unwrap();
        }
        out.into_inner()
    }

    #[tokio::test]
    async fn pages_are_listed_and_read_without_fetching_the_whole_file() {
        let big = vec![7u8; 300 * 1024];
        let bytes = zip_with(&[
            ("10.jpg", big.clone()),
            ("2.jpg", b"second".to_vec()),
            ("info.txt", b"x".to_vec()),
            ("1.jpg", big.clone()),
        ]);
        let total = bytes.len() as u64;
        let sent = Arc::new(AtomicU64::new(0));
        let source = Memory {
            bytes,
            sent: sent.clone(),
            ranges: true,
        };
        let zip = RemoteZip::open(Box::new(source)).await.unwrap();
        assert_eq!(zip.names, vec!["1.jpg", "2.jpg", "10.jpg"]);
        assert_eq!(&zip.read("2.jpg").await.unwrap()[..], b"second");
        assert_eq!(zip.read("10.jpg").await.unwrap().len(), big.len());
        let sent = sent.load(Ordering::Relaxed);
        assert!(sent < total, "sent {sent} of {total} bytes");
    }

    #[tokio::test]
    async fn a_server_without_ranges_is_unsupported() {
        let source = Memory {
            bytes: zip_with(&[("1.jpg", b"a".to_vec())]),
            sent: Arc::new(AtomicU64::new(0)),
            ranges: false,
        };
        assert!(matches!(
            RemoteZip::open(Box::new(source)).await,
            Err(OpenError::Unsupported(_))
        ));
    }

    #[tokio::test]
    async fn a_file_that_is_not_a_zip_is_unsupported() {
        let source = Memory {
            bytes: b"Rar!\x1a\x07\x00 definitely not a zip".repeat(100),
            sent: Arc::new(AtomicU64::new(0)),
            ranges: true,
        };
        assert!(matches!(
            RemoteZip::open(Box::new(source)).await,
            Err(OpenError::Unsupported(_))
        ));
    }
}

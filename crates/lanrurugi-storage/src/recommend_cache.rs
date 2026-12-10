//! Redis persistence for the reader recommendation engine's precomputed embedding vectors
//! (issue #70's performance fix — the on-demand ONNX embedding previously done inside the request
//! path, at 3s/1k-archives up to a multi-minute timeout at 100k, is replaced by writing each
//! vector at catalogue/title-change time instead).
//!
//! A new, purely additive Redis namespace on the **`config`** logical DB — no legacy key shape
//! touched, and deliberately *not* the `archive` DB: that DB is glob-scanned by both this crate's
//! own `ARCHIVE_KEY_GLOB` (`repository.rs`, 40 lowercase-hex chars) and legacy's own `$redis->keys`
//! call, so a key on DB 0 whose suffix happened to look archive-id-shaped would be silently fed
//! into archive deserialization as a bogus record. These keys live on `config` instead, alongside
//! the other non-legacy additive namespaces (`plugin_options`, `download_queue`).
//!
//! Vectors are stored as raw little-endian `f32` bytes, not JSON — a JSON number array runs
//! ~10-12 bytes/float (`0.05283419,`) vs. 4 raw bytes, the difference between ~430MB and ~154MB
//! at 100k archives for a 384-dim embedding.
//!
//! There used to be a second per-archive table here, `LANRURUGI_RECOMMEND_TOPN_<id>`: each
//! archive's 150 nearest ids, which made a recommendation a cache read. At 12k archives that
//! table was 83 MiB — the largest single thing in Redis — for an answer the request path still
//! re-scored against the anchor's freshly embedded title, so its staleness bought nothing. It is
//! gone: `recommend.rs` ranks the whole library from the vectors below (a few milliseconds of
//! cosine over 12k rows) and hydrates only the shortlist. [`RecommendCacheRepository::drop_topn_lists`]
//! clears the table left behind by an older build.

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RecommendCacheError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    #[error("malformed vector bytes for key {0:?}: {1}")]
    Codec(String, String),
}

type Result<T> = std::result::Result<T, RecommendCacheError>;

fn vector_key(archive_id: &str) -> String {
    format!("LANRURUGI_RECOMMEND_VECTOR_{archive_id}")
}

/// Single fixed key (not per-archive) — no legacy counterpart, holds the two version markers a
/// full rebuild uses to decide whether it ever needs to run again: the completed backfill's
/// version and the title-normalization rule revision its vectors were embedded under.
const META_KEY: &str = "LANRURUGI_RECOMMEND_META";

/// `<u32 LE: title byte length><title utf8 bytes><embedding f32s, 4 bytes each, LE>`. The title
/// is embedded alongside the vector (not a separate key) so a "did this archive's title change
/// since we last embedded it" check never needs a second round trip.
fn encode_vector(title: &str, vector: &[f32]) -> Vec<u8> {
    let title_bytes = title.as_bytes();
    let mut out = Vec::with_capacity(4 + title_bytes.len() + vector.len() * 4);
    out.extend_from_slice(&(title_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(title_bytes);
    for f in vector {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

fn decode_vector(key: &str, bytes: &[u8]) -> Result<(String, Vec<f32>)> {
    if bytes.len() < 4 {
        return Err(RecommendCacheError::Codec(
            key.to_string(),
            "buffer shorter than the 4-byte title-length header".to_string(),
        ));
    }
    let title_len = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let title_end = 4 + title_len;
    if bytes.len() < title_end {
        return Err(RecommendCacheError::Codec(
            key.to_string(),
            format!("title length {title_len} exceeds buffer"),
        ));
    }
    let title = std::str::from_utf8(&bytes[4..title_end])
        .map_err(|e| RecommendCacheError::Codec(key.to_string(), e.to_string()))?
        .to_string();
    let vector_bytes = &bytes[title_end..];
    if !vector_bytes.len().is_multiple_of(4) {
        return Err(RecommendCacheError::Codec(
            key.to_string(),
            format!(
                "trailing vector byte length {} is not a multiple of 4",
                vector_bytes.len()
            ),
        ));
    }
    // `as_chunks` (Rust 1.88+) replaced `chunks_exact` for constant chunk sizes under clippy 1.99.
    let vector: Vec<f32> = vector_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect();
    Ok((title, vector))
}

#[derive(Clone)]
pub struct RecommendCacheRepository {
    pool: Pool,
}

impl RecommendCacheRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    pub async fn get_vector(&self, archive_id: &str) -> Result<Option<(String, Vec<f32>)>> {
        let mut conn = self.pool.get().await?;
        let key = vector_key(archive_id);
        let raw: Option<Vec<u8>> = conn.get(&key).await?;
        match raw {
            None => Ok(None),
            Some(bytes) => decode_vector(&key, &bytes).map(Some),
        }
    }

    pub async fn put_vector(&self, archive_id: &str, title: &str, vector: &[f32]) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let key = vector_key(archive_id);
        let bytes = encode_vector(title, vector);
        let _: () = conn.set(&key, bytes).await?;
        Ok(())
    }

    /// Bulk-loads every persisted vector. Uses `SCAN` (paginated, `COUNT 1000` per round trip),
    /// not `KEYS` — unlike `repository.rs`'s `list_all_by_glob` (which scans the legacy-shaped
    /// `archive` DB glob with `KEYS`, matching legacy's own blocking behavior there), this is a
    /// from-scratch namespace with no legacy precedent to match, and a `KEYS
    /// LANRURUGI_RECOMMEND_VECTOR_*` over 100k entries would block Redis's single command thread
    /// for a user-visible window. Don't "fix" this back to `KEYS` to match `list_all_by_glob`'s
    /// style — the two have different blocking-cost profiles at this table's actual scale.
    pub async fn get_vectors_all(&self) -> Result<Vec<(String, String, Vec<f32>)>> {
        let mut conn = self.pool.get().await?;
        let prefix = "LANRURUGI_RECOMMEND_VECTOR_";
        let mut cursor: u64 = 0;
        let mut keys: Vec<String> = Vec::new();
        loop {
            let (next_cursor, batch): (u64, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(format!("{prefix}*"))
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut conn)
                .await?;
            keys.extend(batch);
            cursor = next_cursor;
            if cursor == 0 {
                break;
            }
        }

        let mut out = Vec::with_capacity(keys.len());
        for chunk in keys.chunks(500) {
            let values: Vec<Option<Vec<u8>>> = conn.mget(chunk).await?;
            for (key, raw) in chunk.iter().zip(values) {
                let Some(bytes) = raw else { continue };
                let (title, vector) = decode_vector(key, &bytes)?;
                let archive_id = key.strip_prefix(prefix).unwrap_or(key.as_str()).to_string();
                out.push((archive_id, title, vector));
            }
        }
        Ok(out)
    }

    /// Removes the persisted vector for a deleted archive. Nothing else refers to it, so no
    /// other key needs rewriting.
    pub async fn delete_for(&self, archive_id: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.del(vector_key(archive_id)).await?;
        Ok(())
    }

    /// Deletes every `LANRURUGI_RECOMMEND_TOPN_*` list left behind by a build that still kept
    /// them, plus their generation hash and repack marker, once (a marker key makes later starts
    /// one `EXISTS`). Returns how many keys went. Runs before requests are served — the current
    /// code never reads that table, so leaving tens of megabytes of dead lists is the only harm.
    pub async fn drop_topn_lists(&self) -> Result<usize> {
        const DONE: &str = "LANRURUGI_RECOMMEND_TOPN_DROPPED";
        let mut conn = self.pool.get().await?;
        if conn.exists(DONE).await? {
            return Ok(0);
        }
        let keys: Vec<String> = {
            let mut iter: deadpool_redis::redis::AsyncIter<String> =
                conn.scan_match("LANRURUGI_RECOMMEND_TOPN_*").await?;
            let mut keys = Vec::new();
            while let Some(item) = iter.next_item().await {
                keys.push(item?);
            }
            keys
        };
        let mut removed = 0usize;
        for chunk in keys.chunks(500) {
            let n: u64 = conn.unlink(chunk).await?;
            removed += n as usize;
        }
        let _: () = conn.set(DONE, lanrurugi_core::clock::now_secs()).await?;
        Ok(removed)
    }

    pub async fn get_backfill_version(&self) -> Result<u32> {
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn.hget(META_KEY, "backfill_version").await?;
        Ok(raw.and_then(|s| s.parse().ok()).unwrap_or(0))
    }

    pub async fn put_backfill_version(&self, version: u32) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.hset(META_KEY, "backfill_version", version).await?;
        Ok(())
    }

    /// Which title-normalization rule revision the persisted vectors were embedded under (see
    /// `lanrurugi_recommend::title::RULE_REVISION`) — `0` for a cache written before the field
    /// existed, which every current revision is above, so an existing library re-embeds once.
    pub async fn get_normalizer_version(&self) -> Result<u32> {
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn.hget(META_KEY, "normalizer_version").await?;
        Ok(raw.and_then(|s| s.parse().ok()).unwrap_or(0))
    }

    pub async fn put_normalizer_version(&self, version: u32) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.hset(META_KEY, "normalizer_version", version).await?;
        Ok(())
    }

    /// Drops every persisted embedding vector. Used when the title-normalization rules change: the vectors are
    /// derived data, and the reuse checks compare *raw* titles, which a rule change never alters,
    /// so leaving them in place would keep the old normalization in effect forever.
    pub async fn purge_vectors(&self) -> Result<usize> {
        let mut conn = self.pool.get().await?;
        let prefix = "LANRURUGI_RECOMMEND_VECTOR_";
        let mut cursor: u64 = 0;
        let mut keys: Vec<String> = Vec::new();
        loop {
            let (next_cursor, batch): (u64, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(format!("{prefix}*"))
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut conn)
                .await?;
            keys.extend(batch);
            cursor = next_cursor;
            if cursor == 0 {
                break;
            }
        }

        let mut deleted = 0usize;
        for chunk in keys.chunks(500) {
            let removed: u64 = conn.del(chunk).await?;
            deleted += removed as usize;
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_codec_round_trips_bit_exact_with_multibyte_title() {
        // Placeholder multi-byte UTF-8 (CJK + accented Latin) — this test only exercises the byte
        // codec, so the content is arbitrary as long as it's genuinely multi-byte; no need for a
        // real archive title here (unlike embedding.rs's real-model smoke test, which needs an
        // actual title's real semantic content and reads one from an env var instead).
        let title = "架空のシリーズ名 テスト巻 café";
        let vector: Vec<f32> = (0..384).map(|i| (i as f32) * 0.01234 - 1.5).collect();
        let encoded = encode_vector(title, &vector);
        let (decoded_title, decoded_vector) = decode_vector("test-key", &encoded).unwrap();
        assert_eq!(decoded_title, title);
        assert_eq!(decoded_vector, vector);
    }

    #[test]
    fn vector_codec_rejects_truncated_buffer() {
        let err = decode_vector("test-key", &[1, 2]).unwrap_err();
        assert!(matches!(err, RecommendCacheError::Codec(_, _)));
    }

    #[test]
    fn vector_codec_rejects_misaligned_trailing_bytes() {
        let mut encoded = encode_vector("x", &[1.0, 2.0]);
        encoded.push(0); // one stray byte breaks the 4-byte float alignment
        let err = decode_vector("test-key", &encoded).unwrap_err();
        assert!(matches!(err, RecommendCacheError::Codec(_, _)));
    }

    #[tokio::test]
    async fn round_trips_a_vector_and_delete_for_removes_it() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = RecommendCacheRepository::new(pool);
        let archive_id = "test-recommend-cache-roundtrip";

        assert_eq!(repo.get_vector(archive_id).await.unwrap(), None);

        let vector: Vec<f32> = (0..384).map(|i| i as f32).collect();
        repo.put_vector(archive_id, "Test Title", &vector)
            .await
            .unwrap();
        assert_eq!(
            repo.get_vector(archive_id).await.unwrap(),
            Some(("Test Title".to_string(), vector))
        );

        repo.delete_for(archive_id).await.unwrap();
        assert_eq!(repo.get_vector(archive_id).await.unwrap(), None);
    }

    async fn test_pool() -> Option<Pool> {
        crate::test_support::test_pool().await
    }

    #[tokio::test]
    async fn the_one_time_drop_removes_lists_left_by_an_older_build() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let _lock = crate::test_support::RedisTestLock::acquire(&pool, "recommend-topn-drop").await;
        const DONE: &str = "LANRURUGI_RECOMMEND_TOPN_DROPPED";
        let repo = RecommendCacheRepository::new(pool.clone());
        let legacy = format!("LANRURUGI_RECOMMEND_TOPN_{}", "a".repeat(40));
        let mut conn = pool.get().await.unwrap();
        let _: () = conn.del(vec![legacy.as_str(), DONE]).await.unwrap();
        let _: () = conn
            .set(&legacy, serde_json::to_vec(&vec!["b".repeat(40)]).unwrap())
            .await
            .unwrap();

        assert!(repo.drop_topn_lists().await.unwrap() >= 1);
        let gone: Option<Vec<u8>> = conn.get(&legacy).await.unwrap();
        assert!(gone.is_none());
        // The marker makes the next start a single EXISTS instead of another full scan.
        assert_eq!(repo.drop_topn_lists().await.unwrap(), 0);

        let _: () = conn.del(vec![legacy.as_str(), DONE]).await.unwrap();
        _lock.release().await;
    }

    #[tokio::test]
    async fn backfill_and_normalizer_versions_round_trip() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = RecommendCacheRepository::new(pool);

        repo.put_backfill_version(3).await.unwrap();
        assert_eq!(repo.get_backfill_version().await.unwrap(), 3);
        repo.put_normalizer_version(2).await.unwrap();
        assert_eq!(repo.get_normalizer_version().await.unwrap(), 2);
    }
}

//! Account-scoped recent searches, one list per owner in the config DB
//! ([`search_history_key`]), newest first.

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;

use crate::keys::{search_history_key, SEARCH_COMMAS_MARKER_KEY, SEARCH_HISTORY_PATTERN};

#[derive(Debug, thiserror::Error)]
pub enum SearchHistoryError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
}

type Result<T> = std::result::Result<T, SearchHistoryError>;

/// Entries one account keeps.
const HISTORY_CAP: isize = 100;

#[derive(Clone)]
pub struct SearchHistoryRepository {
    pool: Pool,
}

impl SearchHistoryRepository {
    /// `pool` is the config DB's.
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// The account's entries, newest first.
    pub async fn list(&self, owner: &str) -> Result<Vec<String>> {
        let mut conn = self.pool.get().await?;
        Ok(conn.lrange(search_history_key(owner), 0, -1).await?)
    }

    /// Puts `filter` first, removing an earlier copy, and keeps the newest [`HISTORY_CAP`].
    pub async fn remember(&self, owner: &str, filter: &str) -> Result<()> {
        let key = search_history_key(owner);
        let mut conn = self.pool.get().await?;
        let () = deadpool_redis::redis::pipe()
            .atomic()
            .lrem(&key, 0, filter)
            .lpush(&key, filter)
            .ltrim(&key, 0, HISTORY_CAP - 1)
            .query_async(&mut conn)
            .await?;
        Ok(())
    }

    /// Removes every occurrence of `filter`.
    pub async fn forget(&self, owner: &str, filter: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: usize = conn.lrem(search_history_key(owner), 0, filter).await?;
        Ok(())
    }

    /// Whether stored searches were already rewritten without separating commas
    /// ([`SEARCH_COMMAS_MARKER_KEY`]).
    pub async fn commas_converted(&self) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        Ok(conn.exists(SEARCH_COMMAS_MARKER_KEY).await?)
    }

    /// Records that they were, at `at`.
    pub async fn mark_commas_converted(&self, at: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let () = conn.set(SEARCH_COMMAS_MARKER_KEY, at).await?;
        Ok(())
    }

    /// Whether any account has an entry `test` accepts.
    pub async fn any(&self, test: impl Fn(&str) -> bool) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        for key in history_keys(&mut conn).await? {
            let entries: Vec<String> = conn.lrange(&key, 0, -1).await?;
            if entries.iter().any(|e| test(e)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Rewrites every account's entries with `change`, keeping their order and dropping the
    /// duplicates a rewrite can make. Returns how many entries changed.
    pub async fn rewrite_all(&self, change: impl Fn(&str) -> String) -> Result<usize> {
        let mut conn = self.pool.get().await?;
        let mut changed = 0;
        for key in history_keys(&mut conn).await? {
            let entries: Vec<String> = conn.lrange(&key, 0, -1).await?;
            let mut rewritten: Vec<String> = Vec::with_capacity(entries.len());
            for entry in &entries {
                let next = change(entry);
                if next != *entry {
                    changed += 1;
                }
                if !next.is_empty() && !rewritten.contains(&next) {
                    rewritten.push(next);
                }
            }
            if rewritten != entries {
                let mut pipe = deadpool_redis::redis::pipe();
                pipe.atomic().del(&key);
                if !rewritten.is_empty() {
                    pipe.rpush(&key, &rewritten);
                }
                let () = pipe.query_async(&mut conn).await?;
            }
        }
        Ok(changed)
    }
}

async fn history_keys(conn: &mut deadpool_redis::Connection) -> Result<Vec<String>> {
    let mut iter: deadpool_redis::redis::AsyncIter<String> =
        conn.scan_match(SEARCH_HISTORY_PATTERN).await?;
    let mut keys = Vec::new();
    while let Some(item) = iter.next_item().await {
        keys.push(item?);
    }
    Ok(keys)
}

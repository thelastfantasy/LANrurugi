//! User-registered ("permanent") tags with no archive association.
//!
//! Normally the tag vocabulary is derived from the archives that carry it, so deleting the last
//! archive that used a tag makes it disappear. A tag registered here lives in its own Redis hash
//! and is never removed by archive deletion, so it stays available to autocomplete and search
//! suggestions even while it has no archives.

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use serde::{Deserialize, Serialize};

use crate::keys::MANUAL_TAGS_KEY;

#[derive(Debug, thiserror::Error)]
pub enum TagRegistryError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
}

type Result<T> = std::result::Result<T, TagRegistryError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualTag {
    /// The full `namespace:value` string.
    pub tag: String,
    pub namespace: String,
    pub value: String,
    pub created_at: u64,
    /// `"llm"` for a model-generated tag, `"manual"` when registered by hand.
    pub source: String,
    /// The words the user searched for when the tag was registered, kept for future tag aliases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_text: Option<String>,
}

pub struct TagRegistryRepository {
    pool: Pool,
}

impl TagRegistryRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Registers `tag` if not already present; an existing registration keeps its original
    /// timestamp/source, filling in `search_text` when an old entry had none.
    pub async fn add(
        &self,
        tag: &str,
        namespace: &str,
        value: &str,
        source: &str,
        search_text: Option<&str>,
        now: u64,
    ) -> Result<ManualTag> {
        let mut conn = self.pool.get().await?;
        if let Some(mut existing) = self.get(&mut conn, tag).await? {
            if existing.search_text.is_none()
                && let Some(search_text) = search_text.map(str::trim).filter(|s| !s.is_empty())
            {
                existing.search_text = Some(search_text.to_string());
                let raw = serde_json::to_string(&existing).map_err(|e| {
                    deadpool_redis::redis::RedisError::from(std::io::Error::other(e))
                })?;
                let _: () = conn.hset(MANUAL_TAGS_KEY, tag, raw).await?;
            }
            return Ok(existing);
        }
        let created_at = now;
        let entry = ManualTag {
            tag: tag.to_string(),
            namespace: namespace.to_string(),
            value: value.to_string(),
            created_at,
            source: source.to_string(),
            search_text: search_text
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        };
        let raw = serde_json::to_string(&entry)
            .map_err(|e| deadpool_redis::redis::RedisError::from(std::io::Error::other(e)))?;
        let _: () = conn.hset(MANUAL_TAGS_KEY, tag, raw).await?;
        Ok(entry)
    }

    pub async fn remove(&self, tag: &str) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        let removed: i64 = conn.hdel(MANUAL_TAGS_KEY, tag).await?;
        Ok(removed > 0)
    }

    pub async fn get(
        &self,
        conn: &mut deadpool_redis::Connection,
        tag: &str,
    ) -> Result<Option<ManualTag>> {
        let raw: Option<String> = conn.hget(MANUAL_TAGS_KEY, tag).await?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub async fn list(&self) -> Result<Vec<ManualTag>> {
        let mut conn = self.pool.get().await?;
        let raw: std::collections::HashMap<String, String> = conn.hgetall(MANUAL_TAGS_KEY).await?;
        let mut tags: Vec<ManualTag> = raw
            .into_values()
            .filter_map(|s| serde_json::from_str::<ManualTag>(&s).ok())
            .collect();
        tags.sort_by(|a, b| a.tag.cmp(&b.tag));
        Ok(tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn add_is_idempotent_and_remove_clears_the_entry() {
        let Some(redis) = crate::test_support::test_redis_dbs().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = TagRegistryRepository::new(redis.config.clone());
        let tag = "test_tag_tool:Alpha";
        let _ = repo.remove(tag).await;
        let first = repo
            .add(
                tag,
                "test_tag_tool",
                "Alpha",
                "llm",
                Some("alpha words"),
                100,
            )
            .await
            .unwrap();
        assert_eq!(first.created_at, 100);
        assert_eq!(first.search_text.as_deref(), Some("alpha words"));
        let second = repo
            .add(
                tag,
                "test_tag_tool",
                "Alpha",
                "manual",
                Some("other words"),
                200,
            )
            .await
            .unwrap();
        assert_eq!(
            second, first,
            "an existing registration is returned unchanged"
        );
        let all = repo.list().await.unwrap();
        assert!(all.iter().any(|entry| entry.tag == tag));
        assert!(repo.remove(tag).await.unwrap());
        assert!(!repo.remove(tag).await.unwrap());
        assert!(!repo
            .list()
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.tag == tag));
    }
}

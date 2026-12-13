//! An account's display preferences, one hash per owner in the config DB
//! (`LANRURUGI_USER_PREFS_<owner>`): plain string fields such as `library_sortby`, and JSON ones
//! such as `missing_volume_search_sites`.

use std::collections::HashMap;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;

use crate::keys::user_preferences_key;

#[derive(Debug, thiserror::Error)]
pub enum UserPreferencesError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
}

type Result<T> = std::result::Result<T, UserPreferencesError>;

#[derive(Clone)]
pub struct UserPreferencesRepository {
    pool: Pool,
}

impl UserPreferencesRepository {
    /// `pool` is the config DB's.
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Every stored field; an account that never saved one has an empty map.
    pub async fn all(&self, owner: &str) -> Result<HashMap<String, String>> {
        let mut conn = self.pool.get().await?;
        Ok(conn.hgetall(user_preferences_key(owner)).await?)
    }

    /// Writes the given fields together.
    pub async fn set(&self, owner: &str, fields: &[(&str, String)]) -> Result<()> {
        if fields.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        let _: () = conn
            .hset_multiple(user_preferences_key(owner), fields)
            .await?;
        Ok(())
    }

    /// Adds one to a counter field, atomically; returns the new value.
    pub async fn increment(&self, owner: &str, field: &str) -> Result<i64> {
        let mut conn = self.pool.get().await?;
        Ok(conn.hincr(user_preferences_key(owner), field, 1).await?)
    }

    /// Removes fields.
    pub async fn remove(&self, owner: &str, fields: &[String]) -> Result<()> {
        if fields.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        let _: () = conn.hdel(user_preferences_key(owner), fields).await?;
        Ok(())
    }
}

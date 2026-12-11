//! A plugin's own settings hash in the config DB, `LRR_PLUGIN_<NAMESPACE>`: `customargs` (the
//! user's parameter values, a JSON array), `enabled` (`"1"`/`"0"`) and `priority` (its place in the
//! Plugins page's order). Also the whole `LRR_CONFIG` hash, which a plugin run reads once.

use std::collections::HashMap;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;

use crate::keys::{plugin_settings_key, CONFIG_KEY};

#[derive(Debug, thiserror::Error)]
pub enum PluginSettingsError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
}

type Result<T> = std::result::Result<T, PluginSettingsError>;

#[derive(Clone)]
pub struct PluginSettingsRepository {
    pool: Pool,
}

impl PluginSettingsRepository {
    /// `pool` is the config DB's.
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// The stored `customargs` JSON as written, `None` when never saved.
    pub async fn customargs(&self, namespace: &str) -> Result<Option<String>> {
        let mut conn = self.pool.get().await?;
        Ok(conn
            .hget(plugin_settings_key(namespace), "customargs")
            .await?)
    }

    pub async fn set_customargs(&self, namespace: &str, encoded: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        Ok(conn
            .hset(plugin_settings_key(namespace), "customargs", encoded)
            .await?)
    }

    pub async fn enabled(&self, namespace: &str) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        let value: Option<String> = conn.hget(plugin_settings_key(namespace), "enabled").await?;
        Ok(value.as_deref() == Some("1"))
    }

    /// `None` for a plugin whose order was never set, or whose stored value is not a number.
    pub async fn priority(&self, namespace: &str) -> Result<Option<i64>> {
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn
            .hget(plugin_settings_key(namespace), "priority")
            .await?;
        Ok(raw.and_then(|v| v.parse().ok()))
    }

    pub async fn set_priority(&self, namespace: &str, priority: i64) -> Result<()> {
        let mut conn = self.pool.get().await?;
        Ok(conn
            .hset(
                plugin_settings_key(namespace),
                "priority",
                priority.to_string(),
            )
            .await?)
    }

    /// Writes whichever of `customargs` (already encoded) and `enabled` are given, in one command.
    pub async fn put(
        &self,
        namespace: &str,
        customargs: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<()> {
        let mut fields: Vec<(&str, &str)> = Vec::new();
        if let Some(customargs) = customargs {
            fields.push(("customargs", customargs));
        }
        if let Some(enabled) = enabled {
            fields.push(("enabled", if enabled { "1" } else { "0" }));
        }
        if fields.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        Ok(conn
            .hset_multiple(plugin_settings_key(namespace), &fields)
            .await?)
    }

    /// The whole `LRR_CONFIG` hash.
    pub async fn config(&self) -> Result<HashMap<String, String>> {
        let mut conn = self.pool.get().await?;
        Ok(conn.hgetall(CONFIG_KEY).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn settings_round_trip() {
        let Some(pool) = crate::test_support::test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = PluginSettingsRepository::new(pool.clone());
        let ns = "test/plugin_settings_round_trip";
        let mut conn = pool.get().await.unwrap();
        let _: () = conn.del(plugin_settings_key(ns)).await.unwrap();

        assert_eq!(repo.customargs(ns).await.unwrap(), None);
        assert!(!repo.enabled(ns).await.unwrap());
        assert_eq!(repo.priority(ns).await.unwrap(), None);

        repo.put(ns, Some(r#"[true,"x"]"#), Some(true))
            .await
            .unwrap();
        assert_eq!(
            repo.customargs(ns).await.unwrap().as_deref(),
            Some(r#"[true,"x"]"#)
        );
        assert!(repo.enabled(ns).await.unwrap());
        repo.put(ns, None, Some(false)).await.unwrap();
        assert!(!repo.enabled(ns).await.unwrap());
        assert_eq!(
            repo.customargs(ns).await.unwrap().as_deref(),
            Some(r#"[true,"x"]"#)
        );

        repo.set_customargs(ns, "[]").await.unwrap();
        assert_eq!(repo.customargs(ns).await.unwrap().as_deref(), Some("[]"));
        repo.set_priority(ns, 3).await.unwrap();
        assert_eq!(repo.priority(ns).await.unwrap(), Some(3));

        let _: () = conn.del(plugin_settings_key(ns)).await.unwrap();
    }
}

//! A dropped folder of local uploads, `LANRURUGI_UPLOAD_FOLDER:<id>` in the config DB: its name and
//! file count, whether it should become a tankoubon, how many of its files are done and which
//! archive each became (`a:<index>`), and what came of the tankoubon. Written by the upload page
//! while the files go up and by the server as each one finishes; expires a week after its last
//! change, since it only matters while the folder is being uploaded and shortly after.

use std::collections::HashMap;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use serde::Serialize;

use crate::keys::upload_folder_key;

/// Seconds a folder record lives after its last write.
const TTL_SECS: i64 = 7 * 24 * 3600;

#[derive(Debug, thiserror::Error)]
pub enum UploadFolderError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
}

type Result<T> = std::result::Result<T, UploadFolderError>;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UploadFolder {
    pub id: String,
    pub name: String,
    pub total: u32,
    pub done: u32,
    pub make_tankoubon: bool,
    /// `uploading`, then once every file is done `creating` → `created` / `skipped` / `failed`.
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tankoubon_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tankoubon_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The archive each file became, by its place in the folder; `None` for one that failed.
    #[serde(skip)]
    pub archives: Vec<Option<String>>,
    /// `local` for a dropped folder, `handoff` for a download plugin's hand-off group (039).
    pub kind: String,
    /// 039: the page the group was handed off from, and the plugin that read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

impl UploadFolder {
    fn from_fields(id: &str, fields: &HashMap<String, String>) -> Option<Self> {
        let name = fields.get("name")?.clone();
        let total: u32 = fields.get("total")?.parse().ok()?;
        let archives = (0..total)
            .map(|i| {
                fields
                    .get(&format!("a:{i}"))
                    .filter(|a| !a.is_empty())
                    .cloned()
            })
            .collect();
        Some(Self {
            id: id.to_string(),
            name,
            total,
            done: fields.get("done").and_then(|d| d.parse().ok()).unwrap_or(0),
            make_tankoubon: fields.get("make").is_none_or(|m| m == "1"),
            state: fields
                .get("state")
                .cloned()
                .unwrap_or_else(|| "uploading".to_string()),
            tankoubon_id: fields.get("tankoubon_id").cloned(),
            tankoubon_name: fields.get("tankoubon_name").cloned(),
            reason: fields.get("reason").cloned(),
            archives,
            kind: fields
                .get("kind")
                .cloned()
                .unwrap_or_else(|| "local".to_string()),
            source_url: fields.get("source_url").cloned(),
            plugin: fields.get("plugin").cloned(),
        })
    }
}

#[derive(Clone)]
pub struct UploadFolderRepository {
    pool: Pool,
}

impl UploadFolderRepository {
    /// `pool` is the config DB's.
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Records a new folder of `total` files under `id`, its tankoubon box ticked.
    pub async fn create(&self, id: &str, name: &str, total: u32) -> Result<()> {
        let key = upload_folder_key(id);
        let mut conn = self.pool.get().await?;
        let _: () = deadpool_redis::redis::pipe()
            .atomic()
            .hset_multiple(
                &key,
                &[
                    ("name", name.to_string()),
                    ("total", total.to_string()),
                    ("done", "0".to_string()),
                    ("make", "1".to_string()),
                    ("state", "uploading".to_string()),
                ],
            )
            .ignore()
            .expire(&key, TTL_SECS)
            .ignore()
            .query_async(&mut conn)
            .await?;
        Ok(())
    }

    /// 039: records a hand-off group of `total` items read from `source_url` by `plugin`.
    pub async fn create_handoff(
        &self,
        id: &str,
        name: &str,
        total: u32,
        make_tankoubon: bool,
        source_url: &str,
        plugin: &str,
    ) -> Result<()> {
        let key = upload_folder_key(id);
        let mut conn = self.pool.get().await?;
        let _: () = deadpool_redis::redis::pipe()
            .atomic()
            .hset_multiple(
                &key,
                &[
                    ("name", name.to_string()),
                    ("total", total.to_string()),
                    ("done", "0".to_string()),
                    ("make", if make_tankoubon { "1" } else { "0" }.to_string()),
                    ("state", "uploading".to_string()),
                    ("kind", "handoff".to_string()),
                    ("source_url", source_url.to_string()),
                    ("plugin", plugin.to_string()),
                ],
            )
            .ignore()
            .expire(&key, TTL_SECS)
            .ignore()
            .query_async(&mut conn)
            .await?;
        Ok(())
    }

    /// 039: adds `more` items to a hand-off group and opens it again, so it settles once they are
    /// done too. `false` when the group is gone (expired).
    pub async fn extend_handoff(&self, id: &str, more: u32) -> Result<bool> {
        let key = upload_folder_key(id);
        let mut conn = self.pool.get().await?;
        if !conn.exists::<_, bool>(&key).await? {
            return Ok(false);
        }
        let _: () = deadpool_redis::redis::pipe()
            .atomic()
            .hincr(&key, "total", more)
            .ignore()
            .hdel(&key, &["claimed", "reason"])
            .ignore()
            .hset(&key, "state", "uploading")
            .ignore()
            .expire(&key, TTL_SECS)
            .ignore()
            .query_async(&mut conn)
            .await?;
        Ok(true)
    }

    pub async fn get(&self, id: &str) -> Result<Option<UploadFolder>> {
        let mut conn = self.pool.get().await?;
        let fields: HashMap<String, String> = conn.hgetall(upload_folder_key(id)).await?;
        Ok(UploadFolder::from_fields(id, &fields))
    }

    /// Ticks or clears the tankoubon box — only while files are still going up; `false` once the
    /// folder has been settled, when the box no longer changes anything.
    pub async fn set_make_tankoubon(&self, id: &str, make: bool) -> Result<bool> {
        let key = upload_folder_key(id);
        let mut conn = self.pool.get().await?;
        let settled: bool = conn.hexists(&key, "claimed").await?;
        if settled || !conn.exists::<_, bool>(&key).await? {
            return Ok(false);
        }
        let _: () = conn
            .hset(&key, "make", if make { "1" } else { "0" })
            .await?;
        Ok(true)
    }

    /// Counts one file of the folder as done, with the archive it became (`None` when it failed).
    /// Returns the folder when this was its last file.
    pub async fn file_done(
        &self,
        id: &str,
        index: u32,
        archive: Option<&str>,
    ) -> Result<Option<UploadFolder>> {
        let key = upload_folder_key(id);
        let mut conn = self.pool.get().await?;
        if !conn.exists::<_, bool>(&key).await? {
            return Ok(None);
        }
        let (done,): (u32,) = deadpool_redis::redis::pipe()
            .atomic()
            .hset(&key, format!("a:{index}"), archive.unwrap_or(""))
            .ignore()
            .hincr(&key, "done", 1)
            .expire(&key, TTL_SECS)
            .ignore()
            .query_async(&mut conn)
            .await?;
        let fields: HashMap<String, String> = conn.hgetall(&key).await?;
        let folder = UploadFolder::from_fields(id, &fields);
        Ok(folder.filter(|f| done >= f.total))
    }

    /// Takes the folder for settling — `true` for exactly one caller, so a tankoubon is made once
    /// however the last files' completions interleave.
    pub async fn claim(&self, id: &str) -> Result<bool> {
        let key = upload_folder_key(id);
        let mut conn = self.pool.get().await?;
        let first: bool = conn.hset_nx(&key, "claimed", "1").await?;
        if first {
            let _: () = conn.hset(&key, "state", "creating").await?;
        }
        Ok(first)
    }

    /// Records what came of the folder's tankoubon.
    pub async fn settle(
        &self,
        id: &str,
        state: &str,
        tankoubon: Option<(&str, &str)>,
        reason: Option<&str>,
    ) -> Result<()> {
        let key = upload_folder_key(id);
        let mut fields = vec![("state", state.to_string())];
        if let Some((tank_id, tank_name)) = tankoubon {
            fields.push(("tankoubon_id", tank_id.to_string()));
            fields.push(("tankoubon_name", tank_name.to_string()));
        }
        if let Some(reason) = reason {
            fields.push(("reason", reason.to_string()));
        }
        let mut conn = self.pool.get().await?;
        let _: () = conn.hset_multiple(&key, &fields).await?;
        let _: () = conn.expire(&key, TTL_SECS).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_back_with_its_archives_in_folder_order() {
        let fields: HashMap<String, String> = [
            ("name", "Vol"),
            ("total", "3"),
            ("done", "2"),
            ("make", "0"),
            ("a:0", "aaa"),
            ("a:1", ""),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let folder = UploadFolder::from_fields("f1", &fields).unwrap();
        assert_eq!(folder.total, 3);
        assert!(!folder.make_tankoubon);
        assert_eq!(folder.state, "uploading");
        assert_eq!(folder.archives, vec![Some("aaa".to_string()), None, None]);
        assert!(UploadFolder::from_fields("f2", &HashMap::new()).is_none());
    }
}

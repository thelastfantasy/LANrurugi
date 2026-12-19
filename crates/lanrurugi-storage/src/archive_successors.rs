//! Where a replaced archive went: old id → the newest archive(s) that took its place.
//!
//! An archive id is its content hash, so a newer revision, a duplicate-page rewrite, an in-place
//! file edit or a split gives the work a new id, and every saved link to the old one would 404.
//! This store lets such a link follow the work instead. It lives on the `archive` DB next to the
//! records, so snapshots and backups carry it.
//!
//! Two hashes are kept in step by one Lua script, so a lookup is always a single step however
//! many times the work was replaced:
//! - [`SUCCESSORS_KEY`]: old id → JSON array of the newest ids it became (several after a split);
//! - [`PREDECESSORS_KEY`]: id → JSON array of every older id that now points at it, which is what
//!   lets the next replacement repoint all of them at once.
//!
//! The current archive's predecessors are also copied into its sidecar (`former_ids`), so a
//! library rebuilt from disk after Redis is lost gets its redirects back ([`restore`]).

use std::path::Path;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use thiserror::Error;

use crate::keys::{
    ARCHIVE_PREDECESSORS_KEY as PREDECESSORS_KEY,
    ARCHIVE_SUCCESSORS_BACKFILL_MARKER_KEY as BACKFILL_MARKER_KEY,
    ARCHIVE_SUCCESSORS_KEY as SUCCESSORS_KEY,
};

#[derive(Debug, Error)]
pub enum ArchiveSuccessorsError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
}

type Result<T> = std::result::Result<T, ArchiveSuccessorsError>;

/// `KEYS[1]` successors, `KEYS[2]` predecessors; `ARGV[1]` the replaced id, the rest what replaced
/// it. Every id that pointed at the old one (and the old one itself) is repointed at the new ids;
/// an id is never made its own successor, so a restored revision replacing its replacement does
/// not loop.
const RECORD_SCRIPT: &str = r#"
local old = ARGV[1]
local news = {}
for i = 2, #ARGV do
  if ARGV[i] ~= old then table.insert(news, ARGV[i]) end
end
if #news == 0 then return 0 end
local function has(list, value)
  for _, x in ipairs(list) do if x == value then return true end end
  return false
end
local preds = {}
local raw = redis.call('HGET', KEYS[2], old)
if raw then preds = cjson.decode(raw) end
if not has(preds, old) then table.insert(preds, old) end
for _, p in ipairs(preds) do
  local list = {}
  local current = redis.call('HGET', KEYS[1], p)
  -- The old id's own entry is stale (it was restored and replaced again): start it afresh.
  if current and p ~= old then
    for _, x in ipairs(cjson.decode(current)) do
      if x ~= old then table.insert(list, x) end
    end
  end
  for _, n in ipairs(news) do
    if n ~= p and not has(list, n) then table.insert(list, n) end
  end
  if #list == 0 then
    redis.call('HDEL', KEYS[1], p)
  else
    redis.call('HSET', KEYS[1], p, cjson.encode(list))
  end
end
for _, n in ipairs(news) do
  local list = {}
  local current = redis.call('HGET', KEYS[2], n)
  if current then list = cjson.decode(current) end
  for _, p in ipairs(preds) do
    if p ~= n and not has(list, p) then table.insert(list, p) end
  end
  if #list == 0 then
    redis.call('HDEL', KEYS[2], n)
  else
    redis.call('HSET', KEYS[2], n, cjson.encode(list))
  end
end
redis.call('HDEL', KEYS[2], old)
return #preds
"#;

/// `KEYS` as above; `ARGV[1]` an archive rebuilt from its sidecar, the rest its former ids. Adds
/// the archive to each former id's successors without dropping the others there (the other
/// volumes of a split are restored one by one).
const RESTORE_SCRIPT: &str = r#"
local id = ARGV[1]
local function has(list, value)
  for _, x in ipairs(list) do if x == value then return true end end
  return false
end
local preds = {}
local raw = redis.call('HGET', KEYS[2], id)
if raw then preds = cjson.decode(raw) end
for i = 2, #ARGV do
  local former = ARGV[i]
  if former ~= id then
    local list = {}
    local current = redis.call('HGET', KEYS[1], former)
    if current then list = cjson.decode(current) end
    if not has(list, id) then table.insert(list, id) end
    redis.call('HSET', KEYS[1], former, cjson.encode(list))
    if not has(preds, former) then table.insert(preds, former) end
  end
end
if #preds > 0 then redis.call('HSET', KEYS[2], id, cjson.encode(preds)) end
return #preds
"#;

#[derive(Clone)]
pub struct ArchiveSuccessorsRepository {
    pool: Pool,
}

impl ArchiveSuccessorsRepository {
    /// On the `archive` DB's pool.
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Records that `old` was replaced by `new` (several ids for a split).
    pub async fn record(&self, old: &str, new: &[String]) -> Result<()> {
        if new.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        let source = deadpool_redis::redis::Script::new(RECORD_SCRIPT);
        let mut script = source.prepare_invoke();
        script.key(SUCCESSORS_KEY).key(PREDECESSORS_KEY).arg(old);
        for id in new {
            script.arg(id);
        }
        let _: i64 = script.invoke_async(&mut *conn).await?;
        Ok(())
    }

    /// The newest ids `id` was replaced by; empty when it never was.
    pub async fn successors(&self, id: &str) -> Result<Vec<String>> {
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn.hget(SUCCESSORS_KEY, id).await?;
        Ok(parse(raw))
    }

    /// Every older id that now leads to `id`.
    pub async fn predecessors(&self, id: &str) -> Result<Vec<String>> {
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn.hget(PREDECESSORS_KEY, id).await?;
        Ok(parse(raw))
    }

    /// Whether the one-time backfill from the activity log has completed.
    pub async fn backfilled(&self) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        Ok(conn.exists(BACKFILL_MARKER_KEY).await?)
    }

    pub async fn mark_backfilled(&self) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.set(BACKFILL_MARKER_KEY, "1").await?;
        Ok(())
    }

    /// Puts back the redirects of an archive rebuilt from its sidecar's `former_ids`.
    pub async fn restore(&self, id: &str, former: &[String]) -> Result<()> {
        if former.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        let source = deadpool_redis::redis::Script::new(RESTORE_SCRIPT);
        let mut script = source.prepare_invoke();
        script.key(SUCCESSORS_KEY).key(PREDECESSORS_KEY).arg(id);
        for f in former {
            script.arg(f);
        }
        let _: i64 = script.invoke_async(&mut *conn).await?;
        Ok(())
    }
}

fn parse(raw: Option<String>) -> Vec<String> {
    raw.and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Records the replacement and copies each new archive's predecessors into its sidecar, so a
/// rebuild from disk can [`restore`](ArchiveSuccessorsRepository::restore) them. Best effort: a
/// failure is logged, never fails the replacement itself.
pub async fn record_replacement(pool: &Pool, library: &Path, old: &str, new: &[String]) {
    let repo = ArchiveSuccessorsRepository::new(pool.clone());
    if let Err(e) = repo.record(old, new).await {
        tracing::warn!(%old, ?new, error = %e, "could not record where a replaced archive went");
        return;
    }
    for id in new {
        let former = match repo.predecessors(id).await {
            Ok(former) => former,
            Err(e) => {
                tracing::warn!(%id, error = %e, "could not read an archive's former ids");
                continue;
            }
        };
        if let Err(e) = crate::sidecar::amend(library, id, |s| s.former_ids = former).await {
            tracing::warn!(%id, error = %e, "could not write former ids into the sidecar");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hashes are shared by every test against one Redis, so each test uses its own ids.
    struct Ids(String);

    impl Ids {
        fn new(test: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            Self(format!("{test}-{nanos}"))
        }

        fn id(&self, name: &str) -> String {
            format!("{}-{name}", self.0)
        }

        fn list(&self, names: &[&str]) -> Vec<String> {
            names.iter().map(|n| self.id(n)).collect()
        }
    }

    async fn repo() -> Option<ArchiveSuccessorsRepository> {
        Some(ArchiveSuccessorsRepository::new(
            crate::test_support::test_pool().await?,
        ))
    }

    #[tokio::test]
    async fn a_chain_of_revisions_resolves_in_one_step() {
        let Some(repo) = repo().await else { return };
        let ids = Ids::new("chain");
        repo.record(&ids.id("a"), &ids.list(&["b"])).await.unwrap();
        repo.record(&ids.id("b"), &ids.list(&["c"])).await.unwrap();
        repo.record(&ids.id("c"), &ids.list(&["d"])).await.unwrap();
        for old in ["a", "b", "c"] {
            assert_eq!(
                repo.successors(&ids.id(old)).await.unwrap(),
                ids.list(&["d"]),
                "{old}"
            );
        }
        let mut former = repo.predecessors(&ids.id("d")).await.unwrap();
        former.sort();
        assert_eq!(former, ids.list(&["a", "b", "c"]));
        assert!(repo.predecessors(&ids.id("c")).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_split_volume_replaced_later_keeps_its_siblings() {
        let Some(repo) = repo().await else { return };
        let ids = Ids::new("split");
        repo.record(&ids.id("a"), &ids.list(&["b"])).await.unwrap();
        repo.record(&ids.id("b"), &ids.list(&["v1", "v2"]))
            .await
            .unwrap();
        repo.record(&ids.id("v1"), &ids.list(&["v1b"]))
            .await
            .unwrap();
        assert_eq!(
            repo.successors(&ids.id("a")).await.unwrap(),
            ids.list(&["v2", "v1b"])
        );
        assert_eq!(
            repo.successors(&ids.id("b")).await.unwrap(),
            ids.list(&["v2", "v1b"])
        );
        assert_eq!(
            repo.successors(&ids.id("v1")).await.unwrap(),
            ids.list(&["v1b"])
        );
    }

    #[tokio::test]
    async fn a_restored_revision_replacing_its_replacement_does_not_loop() {
        let Some(repo) = repo().await else { return };
        let ids = Ids::new("loop");
        repo.record(&ids.id("a"), &ids.list(&["b"])).await.unwrap();
        repo.record(&ids.id("b"), &ids.list(&["a"])).await.unwrap();
        assert!(repo.successors(&ids.id("a")).await.unwrap().is_empty());
        assert_eq!(
            repo.successors(&ids.id("b")).await.unwrap(),
            ids.list(&["a"])
        );
    }

    #[tokio::test]
    async fn restore_rebuilds_redirects_from_former_ids() {
        let Some(repo) = repo().await else { return };
        let ids = Ids::new("restore");
        repo.restore(&ids.id("v1"), &ids.list(&["a", "b"]))
            .await
            .unwrap();
        repo.restore(&ids.id("v2"), &ids.list(&["a", "b"]))
            .await
            .unwrap();
        assert_eq!(
            repo.successors(&ids.id("a")).await.unwrap(),
            ids.list(&["v1", "v2"])
        );
        let mut former = repo.predecessors(&ids.id("v2")).await.unwrap();
        former.sort();
        assert_eq!(former, ids.list(&["a", "b"]));
    }
}

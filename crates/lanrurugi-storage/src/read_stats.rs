//! Per-archive reading statistics by reader identity and page (035): one all-time hash per archive
//! and one hash per day in the configured timezone, both in the config DB. Fields:
//! `v:<actor>` opens, `a:<actor>` dwell ms, `p:<page>` page entries, `d:<page>` page dwell ms;
//! the all-time hash also keeps `i:<actor>` (seen) and `guests` (distinct guests) for the cap.

use std::collections::{BTreeMap, HashMap};

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;

use crate::keys::{read_stat_day_key, read_stat_key};
use crate::repository::RepositoryError;

type Result<T> = std::result::Result<T, RepositoryError>;

/// Distinct guests one archive records; later ones count as `g:other`.
pub const GUEST_CAP: u32 = 50;
/// A day key outlives the 30-day window plus a timezone's worth of slack.
pub const DAY_TTL_SECS: u64 = 35 * 86_400;
pub const OTHER_GUESTS: &str = "g:other";

/// Picks the actor (a guest past the cap becomes `g:other`), then adds every pair to both keys.
/// `V`/`A` stand for the chosen actor's open and dwell fields.
const RECORD_SCRIPT: &str = r#"
local actor = ARGV[1]
if redis.call('HEXISTS', KEYS[1], 'i:' .. actor) == 0 then
  if ARGV[2] == '1' then
    local n = tonumber(redis.call('HGET', KEYS[1], 'guests') or '0')
    if n >= tonumber(ARGV[3]) then
      actor = 'g:other'
    else
      redis.call('HINCRBY', KEYS[1], 'guests', 1)
      redis.call('HSET', KEYS[1], 'i:' .. actor, 1)
    end
  else
    redis.call('HSET', KEYS[1], 'i:' .. actor, 1)
  end
end
for i = 5, #ARGV, 2 do
  local f = ARGV[i]
  if f == 'V' then f = 'v:' .. actor elseif f == 'A' then f = 'a:' .. actor end
  local n = tonumber(ARGV[i + 1])
  redis.call('HINCRBY', KEYS[1], f, n)
  redis.call('HINCRBY', KEYS[2], f, n)
end
redis.call('EXPIRE', KEYS[2], tonumber(ARGV[4]))
return actor
"#;

/// What one request adds for one actor.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Increment {
    pub opens: u64,
    /// `(page, entries)`.
    pub pages: Vec<(u32, u64)>,
    /// `(page, dwell ms)`.
    pub dwell: Vec<(u32, u64)>,
}

impl Increment {
    pub fn is_empty(&self) -> bool {
        self.opens == 0 && self.pages.is_empty() && self.dwell.is_empty()
    }
}

/// Sums over a window, as read back.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Totals {
    pub opens: BTreeMap<String, u64>,
    pub actor_dwell: BTreeMap<String, u64>,
    pub page_views: BTreeMap<u32, u64>,
    pub page_dwell: BTreeMap<u32, u64>,
    /// Each named actor's name when it last reported (`n:<actor>`), for after it is gone.
    pub names: BTreeMap<String, String>,
}

impl Totals {
    pub fn add_fields(&mut self, fields: &HashMap<String, String>) {
        for (field, value) in fields {
            if let Some(actor) = field.strip_prefix("n:") {
                self.names.insert(actor.to_string(), value.clone());
                continue;
            }
            let Ok(n) = value.parse::<u64>() else {
                continue;
            };
            if let Some(actor) = field.strip_prefix("v:") {
                *self.opens.entry(actor.to_string()).or_default() += n;
            } else if let Some(actor) = field.strip_prefix("a:") {
                *self.actor_dwell.entry(actor.to_string()).or_default() += n;
            } else if let Some(page) = field.strip_prefix("p:").and_then(|p| p.parse().ok()) {
                *self.page_views.entry(page).or_default() += n;
            } else if let Some(page) = field.strip_prefix("d:").and_then(|p| p.parse().ok()) {
                *self.page_dwell.entry(page).or_default() += n;
            }
        }
    }

    pub fn merge(&mut self, other: &Totals) {
        for (k, v) in &other.opens {
            *self.opens.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &other.actor_dwell {
            *self.actor_dwell.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &other.page_views {
            *self.page_views.entry(*k).or_default() += v;
        }
        for (k, v) in &other.page_dwell {
            *self.page_dwell.entry(*k).or_default() += v;
        }
        for (k, v) in &other.names {
            self.names.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }

    pub fn views(&self) -> u64 {
        self.opens.values().sum()
    }

    pub fn dwell_ms(&self) -> u64 {
        self.actor_dwell.values().sum()
    }
}

/// Which days a read covers: every day (the all-time key), or these `YYYY-MM-DD` dates.
#[derive(Debug, Clone)]
pub enum Window {
    All,
    Days(Vec<String>),
}

#[derive(Clone)]
pub struct ReadStatsRepository {
    pool: Pool,
}

impl ReadStatsRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Adds `inc` for `actor` on `date`. Returns the actor it was recorded as.
    pub async fn record(
        &self,
        archive_id: &str,
        date: &str,
        actor: &str,
        is_guest: bool,
        inc: &Increment,
    ) -> Result<String> {
        let script = deadpool_redis::redis::Script::new(RECORD_SCRIPT);
        let mut invocation = script.key(read_stat_key(archive_id));
        invocation
            .key(read_stat_day_key(archive_id, date))
            .arg(actor)
            .arg(if is_guest { "1" } else { "0" })
            .arg(GUEST_CAP)
            .arg(DAY_TTL_SECS);
        if inc.opens > 0 {
            invocation.arg("V").arg(inc.opens);
        }
        for (page, n) in &inc.pages {
            invocation.arg(format!("p:{page}")).arg(*n);
        }
        let mut dwell_total = 0;
        for (page, ms) in &inc.dwell {
            invocation.arg(format!("d:{page}")).arg(*ms);
            dwell_total += ms;
        }
        if dwell_total > 0 {
            invocation.arg("A").arg(dwell_total);
        }
        let mut conn = self.pool.get().await?;
        let recorded: String = invocation.invoke_async(&mut conn).await?;
        Ok(recorded)
    }

    /// Keeps `actor`'s current name with the archive's all-time statistics.
    pub async fn remember_name(&self, archive_id: &str, actor: &str, name: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn
            .hset(read_stat_key(archive_id), format!("n:{actor}"), name)
            .await?;
        Ok(())
    }

    /// Whether `archive_id` has any all-time statistics.
    pub async fn exists(&self, archive_id: &str) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        Ok(conn.exists(read_stat_key(archive_id)).await?)
    }

    /// One archive's totals over `window`.
    pub async fn read(&self, archive_id: &str, window: &Window) -> Result<Totals> {
        Ok(self
            .read_many(&[archive_id.to_string()], window)
            .await?
            .remove(archive_id)
            .unwrap_or_default())
    }

    /// Totals for each of `ids`, in pipelined batches.
    pub async fn read_many(
        &self,
        ids: &[String],
        window: &Window,
    ) -> Result<HashMap<String, Totals>> {
        let keys_for = |id: &str| -> Vec<String> {
            match window {
                Window::All => vec![read_stat_key(id)],
                Window::Days(days) => days.iter().map(|d| read_stat_day_key(id, d)).collect(),
            }
        };
        let mut out = HashMap::with_capacity(ids.len());
        let mut conn = self.pool.get().await?;
        // About 2000 HGETALLs a round trip, whatever the window.
        let per_batch = match window {
            Window::All => 2000,
            Window::Days(days) => (2000 / days.len().max(1)).max(1),
        };
        for chunk in ids.chunks(per_batch) {
            let mut pipe = deadpool_redis::redis::pipe();
            let mut owners = Vec::new();
            for id in chunk {
                for key in keys_for(id) {
                    pipe.hgetall(key);
                    owners.push(id);
                }
            }
            let replies: Vec<HashMap<String, String>> = pipe.query_async(&mut conn).await?;
            for (id, fields) in owners.into_iter().zip(replies) {
                out.entry(id.clone())
                    .or_insert_with(Totals::default)
                    .add_fields(&fields);
            }
        }
        Ok(out)
    }

    async fn day_keys(&self, archive_id: &str) -> Result<Vec<String>> {
        let mut conn = self.pool.get().await?;
        let pattern = format!("{}:*", read_stat_key(archive_id));
        let mut cursor = 0u64;
        let mut keys = Vec::new();
        loop {
            let (next, batch): (u64, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut conn)
                .await?;
            keys.extend(batch);
            if next == 0 {
                return Ok(keys);
            }
            cursor = next;
        }
    }

    /// Folds `from`'s statistics into `to` (a newer revision replaced it) and removes `from`'s.
    pub async fn move_to(&self, from: &str, to: &str) -> Result<()> {
        let mut pairs = vec![(read_stat_key(from), read_stat_key(to))];
        let prefix = format!("{}:", read_stat_key(from));
        for key in self.day_keys(from).await? {
            if let Some(date) = key.strip_prefix(&prefix) {
                pairs.push((key.clone(), read_stat_day_key(to, date)));
            }
        }
        let mut conn = self.pool.get().await?;
        for (source, target) in pairs {
            let fields: HashMap<String, String> = conn.hgetall(&source).await?;
            if fields.is_empty() {
                continue;
            }
            let ttl: i64 = conn.ttl(&source).await.unwrap_or(-1);
            let mut pipe = deadpool_redis::redis::pipe();
            for (field, value) in &fields {
                if field.starts_with("i:") || field.starts_with("n:") {
                    pipe.hset(&target, field, value).ignore();
                } else if let Ok(n) = value.parse::<i64>() {
                    pipe.hincr(&target, field, n).ignore();
                }
            }
            if ttl > 0 {
                pipe.expire(&target, ttl).ignore();
            }
            pipe.del(&source).ignore();
            let _: () = pipe.query_async(&mut conn).await?;
        }
        Ok(())
    }

    /// Drops every statistic of an archive that is gone for good.
    pub async fn forget(&self, archive_id: &str) -> Result<()> {
        let mut keys = self.day_keys(archive_id).await?;
        keys.push(read_stat_key(archive_id));
        let mut conn = self.pool.get().await?;
        let _: () = conn.del(keys).await?;
        Ok(())
    }

    /// Removes every guest's fields from every archive. Returns how many archives had any.
    pub async fn clear_guests(&self) -> Result<u64> {
        let mut conn = self.pool.get().await?;
        let mut cursor = 0u64;
        let mut touched = 0u64;
        loop {
            let (next, batch): (u64, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg("LANRURUGI_READSTAT:*")
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut conn)
                .await?;
            for key in batch {
                let fields: Vec<String> = conn.hkeys(&key).await?;
                let guest: Vec<&String> = fields
                    .iter()
                    .filter(|f| {
                        f.as_str() == "guests"
                            || ["v:g:", "a:g:", "i:g:"].iter().any(|p| f.starts_with(p))
                    })
                    .collect();
                if !guest.is_empty() {
                    let _: () = conn.hdel(&key, guest).await?;
                    if !key.trim_start_matches("LANRURUGI_READSTAT:").contains(':') {
                        touched += 1;
                    }
                }
            }
            if next == 0 {
                return Ok(touched);
            }
            cursor = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_sum_by_kind() {
        let mut totals = Totals::default();
        let fields: HashMap<String, String> = [
            ("v:s:fam", "2"),
            ("v:g:abc", "1"),
            ("a:s:fam", "5000"),
            ("p:3", "4"),
            ("d:3", "1200"),
            ("i:s:fam", "1"),
            ("guests", "1"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        totals.add_fields(&fields);
        totals.add_fields(&fields);
        assert_eq!(totals.opens["s:fam"], 4);
        assert_eq!(totals.views(), 6);
        assert_eq!(totals.dwell_ms(), 10_000);
        assert_eq!(totals.page_views[&3], 8);
        assert_eq!(totals.page_dwell[&3], 2400);
    }
}

//! Which rows a grouped (`groupby_tanks`) search shows, worked out from the Tankoubons themselves
//! on every search (spec 036). An archive stands on its own unless some Tankoubon lists it; every
//! Tankoubon is a row, an emptied one included, so it can still be found and refilled or deleted.
//!
//! This replaces the `LRR_TANKGROUPED` set, which about ten writers kept by adding and removing
//! ids and nothing ever checked: an archive one of them dropped by mistake was invisible to the
//! default search for good. The Tankoubons' member lists are the facts; nothing else is stored.

use std::collections::{HashMap, HashSet};

use deadpool_redis::redis::RedisResult;

/// Every Tankoubon key.
pub const TANK_KEY_GLOB: &str = "TANK_??????????";
/// Every archive key (a 40-hex-digit id).
pub const ARCHIVE_KEY_GLOB: &str = "????????????????????????????????????????";

/// The Tankoubons and what they fold, read once per search.
#[derive(Debug, Default, Clone)]
pub struct TankView {
    pub tanks: Vec<String>,
    /// Each Tankoubon's members, in order.
    pub members: HashMap<String, Vec<String>>,
    /// Every archive some Tankoubon lists.
    pub folded: HashSet<String>,
}

impl TankView {
    /// One `SCAN` walk and `ZRANGEBYSCORE`s pipelined a thousand at a time (scores ≥ 1 are
    /// members; lower scores are the Tankoubon's own fields).
    pub async fn load(archive_conn: &mut deadpool_redis::Connection) -> RedisResult<Self> {
        let tanks = scan_keys(archive_conn, TANK_KEY_GLOB).await?;
        if tanks.is_empty() {
            return Ok(Self::default());
        }
        // In chunks, like `hmget_many`: a pipeline per thousand Tankoubons.
        let mut lists: Vec<Vec<String>> = Vec::with_capacity(tanks.len());
        for chunk in tanks.chunks(1000) {
            let mut pipe = deadpool_redis::redis::pipe();
            for tank in chunk {
                pipe.zrangebyscore(tank.as_str(), 1, "+inf");
            }
            let part: Vec<Vec<String>> = pipe.query_async(&mut **archive_conn).await?;
            lists.extend(part);
        }
        let folded = lists.iter().flatten().cloned().collect();
        let members = tanks.iter().cloned().zip(lists).collect();
        Ok(Self {
            tanks,
            members,
            folded,
        })
    }

    pub fn is_folded(&self, id: &str) -> bool {
        self.folded.contains(id)
    }

    /// The grouped list's rows among `archives`: those no Tankoubon lists, plus every Tankoubon.
    pub fn rows(&self, archives: impl IntoIterator<Item = String>) -> HashSet<String> {
        let mut rows: HashSet<String> = archives
            .into_iter()
            .filter(|id| !self.folded.contains(id))
            .collect();
        rows.extend(self.tanks.iter().cloned());
        rows
    }
}

/// Every archive id in the library.
pub async fn archive_ids(
    archive_conn: &mut deadpool_redis::Connection,
) -> RedisResult<Vec<String>> {
    scan_keys(archive_conn, ARCHIVE_KEY_GLOB).await
}

/// Keys each `SCAN` step looks at.
const SCAN_COUNT: usize = 1000;

/// Every key matching `pattern`, sorted and without repeats. `SCAN` rather than `KEYS`, which
/// holds Redis for the whole walk — tens of milliseconds per search on a 100k-archive library.
/// Not a snapshot: a key added or removed during the walk may or may not be included. Fine for a
/// search (the next one sees it); never use it where a consistent set matters.
pub async fn scan_keys(
    conn: &mut deadpool_redis::Connection,
    pattern: &str,
) -> RedisResult<Vec<String>> {
    let mut cursor = 0u64;
    let mut keys = Vec::new();
    loop {
        let (next, batch): (u64, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(pattern)
            .arg("COUNT")
            .arg(SCAN_COUNT)
            .query_async(&mut **conn)
            .await?;
        keys.extend(batch);
        cursor = next;
        if cursor == 0 {
            break;
        }
    }
    // SCAN may return a key twice when the keyspace is rehashed mid-walk.
    keys.sort_unstable();
    keys.dedup();
    Ok(keys)
}

/// Archives no Tankoubon lists — the grouped rows without the Tankoubons themselves.
pub async fn standalone_archives(
    archive_conn: &mut deadpool_redis::Connection,
) -> RedisResult<Vec<String>> {
    let view = TankView::load(archive_conn).await?;
    Ok(archive_ids(archive_conn)
        .await?
        .into_iter()
        .filter(|id| !view.is_folded(id))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use deadpool_redis::redis::AsyncCommands;

    fn view(tanks: &[(&str, &[&str])]) -> TankView {
        let members: HashMap<String, Vec<String>> = tanks
            .iter()
            .map(|(t, m)| (t.to_string(), m.iter().map(|s| s.to_string()).collect()))
            .collect();
        TankView {
            tanks: tanks.iter().map(|(t, _)| t.to_string()).collect(),
            folded: members.values().flatten().cloned().collect(),
            members,
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_member_is_folded_and_a_loose_archive_is_a_row() {
        let v = view(&[("TANK_1", &["a", "b"])]);
        let rows = v.rows(ids(&["a", "b", "c"]));
        assert_eq!(rows, HashSet::from(["c".into(), "TANK_1".into()]));
    }

    #[test]
    fn an_empty_tank_is_still_a_row() {
        let v = view(&[("TANK_1", &[])]);
        assert!(v.rows(ids(&["a"])).contains("TANK_1"));
    }

    #[test]
    fn an_archive_in_two_tanks_is_folded_into_both() {
        let v = view(&[("TANK_1", &["a"]), ("TANK_2", &["a"])]);
        let rows = v.rows(ids(&["a"]));
        assert!(!rows.contains("a"));
        assert!(rows.contains("TANK_1") && rows.contains("TANK_2"));
    }

    #[tokio::test]
    async fn load_reads_members_from_the_tank_zsets() {
        let Some(pool) = lanrurugi_storage::test_support::test_pool().await else {
            return;
        };
        let mut conn = pool.get().await.unwrap();
        let tank = format!("TANK_{:010}", rand_suffix());
        let _: () = deadpool_redis::redis::pipe()
            .zadd(&tank, "name", 0)
            .zadd(&tank, "m1", 1)
            .zadd(&tank, "m2", 2)
            .query_async(&mut *conn)
            .await
            .unwrap();
        let v = TankView::load(&mut conn).await.unwrap();
        assert_eq!(v.members.get(&tank), Some(&ids(&["m1", "m2"])));
        assert!(v.is_folded("m1") && !v.is_folded("name"));
        let _: () = conn.del(&tank).await.unwrap();
    }

    fn rand_suffix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos() as u64
    }
}

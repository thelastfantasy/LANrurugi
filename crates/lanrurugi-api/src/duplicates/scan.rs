//! A duplicate scan's lifecycle around `run_scan`: the phase and counts the page shows, the Redis
//! marker that lets a scan cut short by a restart start again on its own, and the tidy-up of what
//! earlier scans left behind.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use deadpool_redis::redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::model::{ArchiveMeta, DecisionRecord, GroupRecord};
use super::{cover, decisions, group_key, notify_changed, review};
use crate::AppState;

/// Present while a scan runs: `{threshold, attempts}`. Left behind by a restart mid-scan, which is
/// how the next start knows to scan again.
const SCAN_MARKER_KEY: &str = "LANRURUGI_DUP_SCAN_RUNNING";
/// How many archives the last scan could not compare because they have no thumbnail yet.
const NO_COVER_KEY: &str = "LANRURUGI_DUP_NO_COVER";

/// When a scan last ran to completion, whether or not it stored any group. The groups' own
/// `built_at` cannot answer that: a library with no duplicates stores no group, and the page
/// would keep saying it had never been scanned.
const SCANNED_AT_KEY: &str = "LANRURUGI_DUP_SCANNED_AT";
/// A scan that keeps dying (say, the process runs out of memory mid-scan) is not restarted forever.
const MAX_RESUME_ATTEMPTS: u32 = 2;
/// A leftover patch temp file is only removed once it is this old, so a write in flight is safe.
const STALE_TEMP_AGE: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanPhase {
    Preparing,
    Covers,
    /// Deep scan: page fingerprints for candidates.
    Fingerprints,
    /// Deep scan: page-by-page checks of candidate pairs.
    Verify,
    Grouping,
    Patches,
    Reviewing,
    Cleanup,
}

/// What the page shows of a running scan: the phase, and `done`/`total` where the phase counts
/// (covers to hash, groups to review); zero otherwise.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ScanProgress {
    pub phase: ScanPhase,
    pub done: usize,
    pub total: usize,
}

static PROGRESS: Mutex<Option<ScanProgress>> = Mutex::new(None);

pub fn set_progress(phase: ScanPhase, done: usize, total: usize) {
    *PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) = Some(ScanProgress { phase, done, total });
}

pub fn progress() -> Option<ScanProgress> {
    *PROGRESS.lock().unwrap_or_else(|e| e.into_inner())
}

fn clear_progress() {
    *PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// How much a scan compares: covers only, or covers then pages (034).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanMode {
    #[default]
    Cover,
    Deep,
}

#[derive(Debug, Serialize, Deserialize)]
struct ScanMarker {
    threshold: u32,
    attempts: u32,
    #[serde(default)]
    mode: ScanMode,
}

/// Starts a scan in the background unless one is already queued or running (`None` then).
pub async fn start_scan(state: &AppState, threshold: u32, mode: ScanMode) -> Option<String> {
    start_scan_attempt(state, threshold, mode, 0).await
}

async fn running(state: &AppState) -> bool {
    state
        .jobs
        .by_name("find_duplicates")
        .await
        .iter()
        .any(|job| !job.state.is_terminal())
}

async fn start_scan_attempt(
    state: &AppState,
    threshold: u32,
    mode: ScanMode,
    attempts: u32,
) -> Option<String> {
    if running(state).await {
        return None;
    }
    let job_id = state.jobs.create("find_duplicates").await;
    write_marker(
        state,
        &ScanMarker {
            threshold,
            attempts,
            mode,
        },
    )
    .await;
    let state = state.clone();
    let job = job_id.clone();
    let cancel = tokio_util::sync::CancellationToken::new();
    *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
    tokio::spawn(async move {
        state.jobs.mark_active(&job).await;
        set_progress(ScanPhase::Preparing, 0, 0);
        notify_changed();
        // A restore replaces the keyspace: stop the scan before it hashes covers into records that
        // may not exist afterwards. The scan may be in a child, so this process watches the gate.
        let restore_stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            state.restore_gate.closed(),
        ));
        if restore_stopped.load(std::sync::atomic::Ordering::Relaxed) {
            cancel.cancel();
        }
        let watcher = {
            let state = state.clone();
            let cancel = cancel.clone();
            let restore_stopped = restore_stopped.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    if state.restore_gate.closed() {
                        restore_stopped.store(true, std::sync::atomic::Ordering::Relaxed);
                        cancel.cancel();
                        break;
                    }
                }
            })
        };
        let jobs = state.jobs.clone();
        let progress_job = job.clone();
        let on_event = move |message: crate::job_worker::Message| match message {
            crate::job_worker::Message::Fraction(fraction) => {
                let jobs = jobs.clone();
                let job = progress_job.clone();
                tokio::spawn(async move { jobs.set_progress(&job, fraction).await });
            }
            other => super::scan_event(other),
        };
        let in_process_event = on_event.clone();
        let cancel_for_run = cancel.clone();
        let result = crate::job_worker::run_job(
            &state,
            crate::job_worker::JobKind::DuplicateScan,
            json!({ "threshold": threshold, "mode": mode }),
            &cancel,
            on_event,
            |ctx| async move {
                let report = |message: crate::job_worker::Message| in_process_event(message);
                super::scan_job(
                    &ctx,
                    &cancel_for_run,
                    &report,
                    json!({ "threshold": threshold, "mode": mode }),
                )
                .await
            },
        )
        .await;
        watcher.abort();
        *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let stopped = matches!(&result, Err(m) if m == super::SCAN_CANCELLED)
            && !restore_stopped.load(std::sync::atomic::Ordering::Relaxed);
        if stopped {
            // Stopped by the user: the stored groups are partial, so the page keeps saying the
            // scan was interrupted, but it is not restarted on the next start.
            write_marker(
                &state,
                &ScanMarker {
                    threshold,
                    attempts: MAX_RESUME_ATTEMPTS,
                    mode,
                },
            )
            .await;
        } else {
            // Cleared on failure too: a scan that fails is reported, not retried on the next start.
            clear_marker(&state).await;
        }
        match result {
            Ok(found) => {
                super::scan::mark_scanned(&state).await;
                state.jobs.finish(&job, found).await
            }
            Err(_) if restore_stopped.load(std::sync::atomic::Ordering::Relaxed) => {
                state
                    .jobs
                    .fail(&job, lanrurugi_core::restore_gate::RESTORE_ABORTED_MESSAGE)
                    .await
            }
            Err(message) if message == super::SCAN_CANCELLED => {
                state
                    .jobs
                    .finish(&job, json!({ "groups_found": null, "cancelled": true }))
                    .await
            }
            Err(message) => state.jobs.fail(&job, message).await,
        }
        clear_progress();
        notify_changed();
    });
    Some(job_id)
}

/// The running scan's stop signal, if one runs.
static RUNNING: std::sync::Mutex<Option<tokio_util::sync::CancellationToken>> =
    std::sync::Mutex::new(None);

/// Asks the running scan to stop; `false` when none runs. It stops between covers.
pub fn stop_scan() -> bool {
    match RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(cancel) => {
            cancel.cancel();
            true
        }
        None => false,
    }
}

/// On startup: starts again a scan the last run of the server did not finish. The cover hashes it
/// had already computed are cached, so this picks up roughly where it stopped.
pub async fn resume_interrupted(state: &AppState) {
    let Some(marker) = read_marker(state).await else {
        return;
    };
    // A scan started since boot wrote this marker itself: nothing was interrupted.
    if running(state).await {
        return;
    }
    if marker.attempts >= MAX_RESUME_ATTEMPTS {
        tracing::warn!(
            attempts = marker.attempts,
            "an interrupted duplicate scan was stopped or kept failing to finish; not restarting it"
        );
        clear_marker(state).await;
        return;
    }
    tracing::info!(
        threshold = marker.threshold,
        mode = ?marker.mode,
        "restarting an interrupted duplicate scan"
    );
    start_scan_attempt(state, marker.threshold, marker.mode, marker.attempts + 1).await;
}

/// The threshold and mode of the scan that is running or was cut short, so a reloaded page shows
/// what it is following rather than its own defaults.
pub async fn running_settings(state: &AppState) -> Option<(u32, ScanMode)> {
    read_marker(state).await.map(|m| (m.threshold, m.mode))
}

/// A scan was cut short and has not been started again yet: the stored groups are incomplete.
pub async fn interrupted(state: &AppState, scanning: bool) -> bool {
    !scanning && read_marker(state).await.is_some()
}

async fn read_marker(state: &AppState) -> Option<ScanMarker> {
    let mut conn = state.redis.config.get().await.ok()?;
    let raw: Option<String> = conn.get(SCAN_MARKER_KEY).await.ok()?;
    serde_json::from_str(&raw?).ok()
}

async fn write_marker(state: &AppState, marker: &ScanMarker) {
    if let Ok(mut conn) = state.redis.config.get().await {
        let value = serde_json::to_string(marker).unwrap_or_default();
        let _: Result<(), _> = conn.set(SCAN_MARKER_KEY, value).await;
    }
}

async fn clear_marker(state: &AppState) {
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn.del(SCAN_MARKER_KEY).await;
    }
}

/// Marks a finished scan. Written even when the scan stores no group.
pub(crate) async fn mark_scanned(state: &AppState) {
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn
            .set(SCANNED_AT_KEY, lanrurugi_core::clock::now_secs())
            .await;
    }
}

/// The load time of the last finished scan, falling back to the stored groups' `built_at` for
/// tables written before the timestamp existed.
pub(crate) async fn scanned_at(state: &AppState, fallback: i64) -> i64 {
    let Ok(mut conn) = state.redis.config.get().await else {
        return fallback;
    };
    conn.get::<_, Option<i64>>(SCANNED_AT_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or(fallback)
}

pub async fn store_no_cover(ctx: &crate::job_worker::JobContext, count: usize) {
    if let Ok(mut conn) = ctx.redis.config.get().await {
        let _: Result<(), _> = conn.set(NO_COVER_KEY, count).await;
    }
}

pub async fn no_cover(state: &AppState) -> usize {
    let Ok(mut conn) = state.redis.config.get().await else {
        return 0;
    };
    conn.get::<_, Option<usize>>(NO_COVER_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or(0)
}

/// After a finished scan: drops cover hashes of archives no longer in the library, and model
/// reviews and keep/discard choices of groups that no longer exist. "Not a duplicate" marks are
/// per pair and stay.
pub async fn prune(
    ctx: &crate::job_worker::JobContext,
    library_ids: &HashSet<String>,
    groups: &[GroupRecord],
    metas: &[ArchiveMeta],
) {
    let Ok(mut conn) = ctx.redis.config.get().await else {
        return;
    };
    let group_keys: HashSet<String> = groups.iter().map(|g| group_key(&g.members)).collect();
    let review_keys: HashSet<String> = groups
        .iter()
        .flat_map(|g| review::keys_for(g, metas))
        .collect();

    inherit_decisions(&mut conn, groups, &group_keys).await;

    let mut removed = 0usize;
    for (key, keep) in [
        (cover::COVER_HASH_KEY, library_ids),
        (review::REVIEW_KEY, &review_keys),
        (decisions::DECISIONS_KEY, &group_keys),
    ] {
        let fields: Vec<String> = conn.hkeys(key).await.unwrap_or_default();
        let stale: Vec<&String> = fields.iter().filter(|f| !keep.contains(*f)).collect();
        if !stale.is_empty() {
            let _: Result<(), _> = conn.hdel(key, &stale).await;
            removed += stale.len();
        }
    }
    if removed > 0 {
        tracing::info!(removed, "duplicate scan pruned stale cached entries");
    }
}

/// Gives each group without a decision record the keep/discard choices its members had in the
/// records about to be pruned (034): a decision is about an archive, not the member list it was
/// made in, so a group that gained or lost a member keeps what the user already chose.
async fn inherit_decisions(
    conn: &mut deadpool_redis::Connection,
    groups: &[GroupRecord],
    group_keys: &HashSet<String>,
) {
    let raw: HashMap<String, String> = conn
        .hgetall(decisions::DECISIONS_KEY)
        .await
        .unwrap_or_default();
    let stale: Vec<DecisionRecord> = raw
        .iter()
        .filter(|(key, _)| !group_keys.contains(*key))
        .filter_map(|(_, value)| serde_json::from_str(value).ok())
        .collect();
    if stale.is_empty() {
        return;
    }
    for group in groups {
        let key = group_key(&group.members);
        if raw.contains_key(&key) {
            continue;
        }
        let Some(record) = inherited_decisions(&group.members, &stale) else {
            continue;
        };
        if let Ok(value) = serde_json::to_string(&record) {
            let _: Result<(), _> = conn.hset(decisions::DECISIONS_KEY, &key, value).await;
        }
    }
}

/// The decisions `members` carry in `records`, the most recently updated record winning where two
/// disagree; `None` when none of them was decided.
pub fn inherited_decisions(
    members: &[String],
    records: &[DecisionRecord],
) -> Option<DecisionRecord> {
    let mut newest_first: Vec<&DecisionRecord> = records.iter().collect();
    newest_first.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
    let mut out = DecisionRecord::default();
    for id in members {
        if let Some(record) = newest_first.iter().find(|r| r.decisions.contains_key(id)) {
            out.decisions
                .insert(id.clone(), record.decisions[id].clone());
            out.updated_at = out.updated_at.max(record.updated_at);
        }
    }
    (!out.decisions.is_empty()).then_some(out)
}

/// Removes patch temp files (`.<name>.<pid>.tmp`) a restart left beside archives. Only another
/// process's, and only ones older than an hour, so a write in progress is never touched.
pub fn sweep_patch_temps(files: &HashMap<String, String>) -> usize {
    let dirs: HashSet<PathBuf> = files
        .values()
        .filter_map(|file| Path::new(file).parent().map(Path::to_path_buf))
        .collect();
    let own = format!(".{}.tmp", std::process::id());
    let mut removed = 0;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_patch_temp_name(&name) || name.ends_with(&own) {
                continue;
            }
            let old_enough = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                .is_some_and(|age| age >= STALE_TEMP_AGE);
            if old_enough && std::fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// `.<file name>.<pid>.tmp`, as `patching::write_durably` names its temp files.
fn is_patch_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.').and_then(|n| n.strip_suffix(".tmp")) else {
        return false;
    };
    rest.rsplit_once('.').is_some_and(|(stem, pid)| {
        !stem.is_empty() && !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(at: i64, pairs: &[(&str, &str)]) -> DecisionRecord {
        DecisionRecord {
            decisions: pairs
                .iter()
                .map(|(id, d)| (id.to_string(), d.to_string()))
                .collect(),
            updated_at: at,
            ..Default::default()
        }
    }

    #[test]
    fn a_regrouped_member_keeps_its_decision_and_a_newcomer_has_none() {
        let old = record(10, &[("a", "keep"), ("b", "discard")]);
        let members: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let got = inherited_decisions(&members, &[old]).expect("decided members");
        assert_eq!(got.state("a"), "keep");
        assert_eq!(got.decisions.get("b").map(String::as_str), Some("discard"));
        assert!(!got.decisions.contains_key("c"));
        // A newcomer means the group is not "all kept": it shows up again.
        assert!(!got.keeps_all(&members));
    }

    #[test]
    fn the_newest_record_wins_and_nothing_decided_gives_nothing() {
        let older = record(10, &[("a", "discard")]);
        let newer = record(20, &[("a", "keep")]);
        let members = vec!["a".to_string(), "x".to_string()];
        let got = inherited_decisions(&members, &[older, newer]).unwrap();
        assert_eq!(got.decisions["a"], "keep");
        assert!(inherited_decisions(&["z".to_string()], &[record(1, &[("a", "keep")])]).is_none());
    }

    #[test]
    fn patch_temp_names_are_recognised() {
        assert!(is_patch_temp_name(".book.patch.zip.1234.tmp"));
        assert!(!is_patch_temp_name("book.patch.zip.1234.tmp"));
        assert!(!is_patch_temp_name(".book.patch.zip.tmp"));
        assert!(!is_patch_temp_name(".book.zip.12a4.tmp"));
        assert!(!is_patch_temp_name("..1234.tmp"));
    }

    #[test]
    fn sweep_removes_only_old_foreign_temps() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("book.zip");
        std::fs::write(&archive, b"x").unwrap();
        let old = dir.path().join(".book.patch.zip.1.tmp");
        let fresh = dir.path().join(".book.patch.zip.2.tmp");
        let own = dir
            .path()
            .join(format!(".book.patch.zip.{}.tmp", std::process::id()));
        for path in [&old, &fresh, &own] {
            std::fs::write(path, b"x").unwrap();
        }
        let hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        for path in [&old, &own] {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(hours_ago)
                .unwrap();
        }
        let files = HashMap::from([("a".to_string(), archive.to_string_lossy().into_owned())]);
        assert_eq!(sweep_patch_temps(&files), 1);
        assert!(!old.exists());
        assert!(fresh.exists(), "too recent: may still be written");
        assert!(own.exists(), "this process's own temp file");
        assert!(archive.exists());
    }
}

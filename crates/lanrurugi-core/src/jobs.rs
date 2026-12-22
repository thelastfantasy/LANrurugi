//! Generic job-status tracking, reused by the backup, rebuild-index, and bench job endpoints
//! (US5/US6/US8) instead of each reimplementing its own job tracking. Answers the legacy
//! `/minion/{jobid}`-shaped polling contract (`contracts/rest-api.md`) without a separate Minion
//! process (constitution Principle III).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Active,
    Finished,
    Failed,
}

impl JobState {
    /// Terminal states are ones a job never leaves again (`Finished`/`Failed`); `Queued`/`Active`
    /// are still in flight and must not be cleared or evicted (FR-004, research.md §2).
    pub fn is_terminal(self) -> bool {
        matches!(self, JobState::Finished | JobState::Failed)
    }
}

/// The fixed phase vocabulary of a download task's timeline (`specs/029-download-ingest-latency/
/// contracts/jobs-phases.md`). Shared by the job record, the instrumentation in `lanrurugi-api`
/// and the trace spans, so the two timelines can never drift apart.
pub const PHASE_QUEUED: &str = "queued";
pub const PHASE_NEGOTIATE: &str = "negotiate";
pub const PHASE_WAITING: &str = "waiting";
pub const PHASE_TRANSFER: &str = "transfer";
pub const PHASE_INGEST: &str = "ingest";
pub const PHASE_PUBLISH: &str = "publish";
/// 039: asking a handed-off item's plugin for its real download links.
pub const PHASE_RESOLVE: &str = "resolve";
/// 039: joining and extracting a multi-part or password-protected download.
pub const PHASE_UNPACK: &str = "unpack";

/// One interval of a job's own timeline. Epoch milliseconds, the same unit as `started_at`.
/// How much memory the whole process was using while a job ran. Process-wide: whatever else ran at
/// the same time is in these numbers too, which `overlapped` flags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobMemory {
    pub start_bytes: u64,
    pub peak_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_bytes: Option<u64>,
    /// Another job was active at some point during this one.
    pub overlapped: bool,
}

/// One finished job's memory increase, kept per job kind for the resources page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobMemoryRecord {
    pub finished_at: i64,
    /// Peak minus start.
    pub increase_bytes: u64,
    pub overlapped: bool,
}

/// Records per job kind kept for [`JobRegistry::memory_history`].
const MEMORY_HISTORY_PER_KIND: usize = 20;

/// Reads the bytes the program currently has allocated. Set once by the server, whose global
/// allocator counts them; unset (tests, tools) means jobs carry no memory reading.
static MEMORY_GAUGE: OnceLock<fn() -> Option<u64>> = OnceLock::new();

pub fn set_memory_gauge(gauge: fn() -> Option<u64>) {
    let _ = MEMORY_GAUGE.set(gauge);
}

fn memory_now() -> Option<u64> {
    MEMORY_GAUGE.get().and_then(|gauge| gauge())
}

/// Runs after any job ends, finished or failed. Set once by the server, which uses it to hand the
/// memory a large job freed back to the system; unset (tests, tools) means nothing runs.
static JOB_END_HOOK: OnceLock<fn()> = OnceLock::new();

pub fn set_job_end_hook(hook: fn()) {
    let _ = JOB_END_HOOK.set(hook);
}

fn job_ended() {
    if let Some(hook) = JOB_END_HOOK.get() {
        hook();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobPhase {
    pub name: String,
    pub started_at: i64,
    /// `None` only for the phase currently running (at most one such entry, contract C4); every
    /// phase is closed by the time the job reaches a terminal state.
    pub ended_at: Option<i64>,
}

/// Closes the newest still-open phase, if any. Used both by `begin_phase` and by the terminal
/// transitions, so no path can leave a phase open.
fn close_open_phase(phases: &mut [JobPhase], now: i64) {
    if let Some(open) = phases.iter_mut().rev().find(|p| p.ended_at.is_none()) {
        open.ended_at = Some(now.max(open.started_at));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStatus {
    pub id: String,
    pub name: String,
    pub state: JobState,
    /// 0.0-1.0, best-effort; jobs that can't report granular progress just jump 0 -> 1.
    pub progress: f32,
    /// Bytes transferred so far for a real download job (`specs/005-download-plugin-progress/
    /// data-model.md`'s `Download Job` extension), updated incrementally as the Rust-side
    /// streaming download proceeds. `None` — genuinely absent from JSON, not a `0`/`null`
    /// sentinel (`skip_serializing_if` below) — until the download has actually started
    /// transferring bytes, and for every non-download job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    /// Total expected size for a real download job, taken from the response's `Content-Length`
    /// when present. `None` when the server doesn't report a size (spec FR-002) — the frontend
    /// renders an indeterminate indicator in that case rather than treating `None` as zero. For a
    /// multi-resource download, this is the sum across all resources once each one's size becomes
    /// known (spec FR-003: one combined indicator per job, not per-resource).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// Average transfer rate over the window that actually moved bytes (bytes/second), anchored at
    /// the first progress tick rather than at `started_at`.
    ///
    /// A download's elapsed time includes everything before its first byte — plugin negotiation, a
    /// server that spends minutes building an archive before answering — and dividing all bytes by
    /// that whole duration made a 1.5 MB/s transfer read as 132 KB/s. Bytes already on disk from a
    /// resumed transfer are excluded too (the anchor's own byte count is subtracted). Absent until
    /// a window of at least a second exists, and for every non-download job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub average_bytes_per_sec: Option<u64>,
    /// The rate limit actually in effect for this download job — the resolved `max_bytes_per_sec`
    /// for the download's first resource's hostname (`download_manager::domain_rules::resolve`,
    /// spec FR-009/FR-016), in bytes/second. `None` (genuinely absent from JSON, not `null` —
    /// mirroring `downloaded_bytes`/`total_bytes`'s own contract) for every non-download job, for a
    /// download with no matching rate-limit rule, and until the download has actually started. A
    /// `0`/`null` would be ambiguous with "unlimited", so absence means unlimited. The frontend
    /// renders this as a highlighted badge + tooltip next to the progress bar (issue #2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_bytes_per_sec: Option<u64>,
    /// The matching domain-rule pattern that produced `rate_limit_bytes_per_sec` — an exact hostname
    /// (`"cdn.example.com"`), a wildcard (`"*.example.com"`), or `"*"` for the general fallback
    /// (i.e. `download_manager::domain_rules::resolved_key`'s return value). `None` for non-download
    /// jobs and before the download starts. Lets the frontend's rate-limit tooltip show *which* rule
    /// is in effect, and is `None` (not `"*"`) when the first resource's URL had no parseable
    /// hostname at all, to avoid a misleading catch-all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_matched_pattern: Option<String>,
    /// When this job actually started working (epoch ms), and when it reached a terminal state.
    ///
    /// Absent until the job leaves `Queued`, and for a job that has not finished — the queue's own
    /// row shows "started at / took" from these two. Persisted nowhere: an in-process registry
    /// means a server restart drops a finished job's timing along with the job, and the queue row
    /// falls back to the item's own `file_size`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// The task's own phase timeline, in order (029). Empty — and then omitted from JSON — for
    /// every job that never reports phases, which keeps the field purely additive for existing
    /// clients; a job in a terminal state has every entry closed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phases: Vec<JobPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<JobMemory>,
    /// Serialized size of `result`, measured once in `finish()`.
    #[serde(skip)]
    result_bytes: usize,
    /// [`JobStatus::average_bytes_per_sec`]'s window: the first progress tick's byte count and
    /// wall-clock time. Not serialized — the UI only needs the derived rate.
    #[serde(skip)]
    transfer_started_at: Option<i64>,
    #[serde(skip)]
    transfer_start_bytes: u64,
    pub result: Option<serde_json::Value>,
    /// `true` only when `finish()` was handed a `result` whose serialized size exceeded
    /// `MAX_JOB_RESULT_BYTES` — `result` itself is `None` in that case (the oversized value is
    /// dropped, not truncated/partially kept, since a partial JSON value would need per-shape
    /// truncation logic no generic job-result contract can express safely). `#[serde(default)]`
    /// so an older client deserializing a response from a build that didn't have this field yet
    /// (or vice versa) doesn't choke on its absence. Absent (`false`) is the overwhelmingly common
    /// case for every job type today, so this isn't `skip_serializing_if`-hidden the way the
    /// optional download-progress fields above are — those are "doesn't apply to this job type" by
    /// design, this is "something unusual happened", worth always being present enough that a
    /// caller checking for it doesn't need `?? false`.
    #[serde(default)]
    pub result_truncated: bool,
    pub error: Option<String>,
}

/// Wall-clock milliseconds, the unit the frontend's own `created_at`/`metadata_preview_at` use.
use crate::clock::now_ms;

impl JobStatus {
    fn new(id: String, name: &str) -> Self {
        Self {
            id,
            name: name.to_string(),
            state: JobState::Queued,
            progress: 0.0,
            downloaded_bytes: None,
            total_bytes: None,
            average_bytes_per_sec: None,
            rate_limit_bytes_per_sec: None,
            rate_limit_matched_pattern: None,
            started_at: None,
            finished_at: None,
            phases: Vec::new(),
            memory: None,
            result_bytes: 0,
            transfer_started_at: None,
            transfer_start_bytes: 0,
            result: None,
            result_truncated: false,
            error: None,
        }
    }

    /// Applies one download-progress tick. `now` is a parameter rather than read here, so the
    /// transfer-window arithmetic is unit-testable without sleeping.
    fn record_download_progress(&mut self, downloaded: u64, total: Option<u64>, now: i64) {
        if self.transfer_started_at.is_none() {
            self.transfer_started_at = Some(now);
            // Bytes already on disk (a resumed `.part`) were not moved by this attempt; counting
            // them in the numerator would report the whole file as this attempt's throughput.
            self.transfer_start_bytes = downloaded;
        }
        self.downloaded_bytes = Some(downloaded);
        self.total_bytes = total;
        if let Some(total) = total.filter(|&t| t > 0) {
            self.progress = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
        }
        if let Some(started) = self.transfer_started_at {
            let elapsed_ms = now.saturating_sub(started);
            // Below a second the sample is mostly poll jitter; keep the previous reading.
            if elapsed_ms >= 1_000 {
                let moved = downloaded.saturating_sub(self.transfer_start_bytes);
                self.average_bytes_per_sec =
                    Some((moved as f64 / (elapsed_ms as f64 / 1000.0)) as u64);
            }
        }
    }
}

/// Outcome of a single-job clear, distinguishing the three cases the `DELETE /jobs/{id}` contract
/// needs to map to distinct status codes (200/404/409) — a plain `bool` can't tell "unknown ID"
/// apart from "still running", so `clear()` returns this and the handler translates it (T013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearOutcome {
    /// Job existed, was terminal, and has been removed → HTTP 200.
    Cleared,
    /// No job with this ID is tracked → HTTP 404.
    NotFound,
    /// Job exists but is still `Queued`/`Active` (not safe to drop mid-flight) → HTTP 409.
    NotTerminal,
}

/// Upper bound on how many jobs a single process keeps tracked in memory (research.md §2 / FR-006).
/// Generous for coarse admin actions (backups, thumbnail regen, duplicate scans, index rebuilds,
/// plugin runs, URL downloads) — even frequent manual use wouldn't realistically approach this
/// within one uptime. Tuned as a constant, not a user-facing setting (spec Assumptions).
const MAX_TRACKED_JOBS: usize = 500;

/// Upper bound (serialized JSON bytes) on a single job's own `result` field (issue #67):
/// `MAX_TRACKED_JOBS` only ever constrained the *count* of tracked jobs, not how large any one
/// job's own `result: Option<serde_json::Value>` could grow — a job whose caller hands `finish()`
/// a genuinely large payload (e.g. a full duplicate-scan group listing, rather than just a count)
/// could otherwise sit resident in memory for as long as that job stays tracked, times up to
/// `MAX_TRACKED_JOBS` of them. 1 MiB is generous for what every current caller actually reports
/// (counts, IDs, short summaries — `duplicates.rs`'s own scan job deliberately reports only
/// `groups_found`, not the groups themselves, precisely to stay well under this) while still
/// catching a future caller that accidentally dumps an unbounded collection in here.
const MAX_JOB_RESULT_BYTES: usize = 1024 * 1024;

/// In-process job registry. One instance is shared (via `Arc`) across the Axum app state and
/// every background task that reports progress.
#[derive(Debug, Default, Clone)]
pub struct JobRegistry {
    jobs: Arc<RwLock<HashMap<String, JobStatus>>>,
    /// Job IDs in creation order, oldest first (index 0) → newest last. `HashMap` doesn't preserve
    /// insertion order, so this parallel vector is what gives `list_all()` a stable most-recent-
    /// first ordering and `create()`'s eviction a well-defined "oldest terminal job" to pick
    /// (research.md §2). Kept in lockstep with `jobs` under the same write lock acquisitions.
    order: Arc<RwLock<Vec<String>>>,
    memory_history: Arc<std::sync::Mutex<HashMap<String, VecDeque<JobMemoryRecord>>>>,
}

impl JobRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new job under a fresh ID and returns it so the caller can start work. Enforces
    /// the `MAX_TRACKED_JOBS` retention bound: once the registry holds that many entries, the
    /// oldest job currently in a terminal state is evicted before the new one is inserted; if no
    /// terminal job exists to evict (all slots in-flight), the new job is inserted anyway rather
    /// than dropping tracking for a still-running job (research.md §2).
    pub async fn create(&self, name: &str) -> String {
        let id = Uuid::new_v4().to_string();
        let status = JobStatus::new(id.clone(), name);

        // Acquire both write locks in a fixed order (`jobs` then `order`) everywhere they're taken
        // together, so no two methods can deadlock on each other.
        let mut jobs = self.jobs.write().await;
        let mut order = self.order.write().await;

        if jobs.len() >= MAX_TRACKED_JOBS {
            // Evict the oldest terminal-state job. Iterating `order` (oldest first) and picking the
            // first terminal hit is exactly "oldest currently-finished/failed job" (research.md §2).
            let victim = order
                .iter()
                .find(|oid| jobs.get(*oid).is_some_and(|j| j.state.is_terminal()))
                .cloned();
            if let Some(victim) = victim {
                jobs.remove(&victim);
                order.retain(|o| *o != victim);
            }
            // No terminal victim → every slot is in-flight; insert anyway and temporarily exceed the
            // cap rather than lose visibility into a running job.
        }

        order.push(id.clone());
        jobs.insert(id.clone(), status);
        id
    }

    pub async fn mark_active(&self, id: &str) {
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            job.state = JobState::Active;
            // Stamped on every activation, not just the first: a job restarted after a failure (the
            // queue's own retry) begins a new attempt, and keeping the original start would report
            // an elapsed time — and a lower average speed — that includes the failed run.
            job.started_at = Some(now_ms());
            job.finished_at = None;
            // A retry is a new attempt, not a continuation: appending a second `queued` behind the
            // failed run's phases would break the "one monotonic timeline" invariant (V6).
            job.phases.clear();
        }
        let Some(now) = memory_now() else {
            return;
        };
        let mut jobs = self.jobs.write().await;
        let mut others_active = false;
        for (other_id, other) in jobs.iter_mut() {
            if other_id != id && other.state == JobState::Active {
                others_active = true;
                if let Some(memory) = other.memory.as_mut() {
                    memory.overlapped = true;
                }
            }
        }
        if let Some(job) = jobs.get_mut(id) {
            job.memory = Some(JobMemory {
                start_bytes: now,
                peak_bytes: now,
                end_bytes: None,
                overlapped: others_active,
            });
        }
    }

    /// Raises every active job's memory peak to the current reading. Called on a short timer while
    /// jobs run; a no-op when none is active.
    pub async fn sample_memory(&self) {
        if !self
            .jobs
            .read()
            .await
            .values()
            .any(|job| job.state == JobState::Active)
        {
            return;
        }
        let Some(now) = memory_now() else {
            return;
        };
        for job in self.jobs.write().await.values_mut() {
            if job.state == JobState::Active
                && let Some(memory) = job.memory.as_mut()
            {
                memory.peak_bytes = memory.peak_bytes.max(now);
            }
        }
    }

    /// Closes a job's memory reading and files it under the job's kind.
    fn settle_memory(&self, job: &mut JobStatus, finished_at: i64) {
        let Some(memory) = job.memory.as_mut() else {
            return;
        };
        if let Some(now) = memory_now() {
            memory.peak_bytes = memory.peak_bytes.max(now);
            memory.end_bytes = Some(now);
        }
        let record = JobMemoryRecord {
            finished_at,
            increase_bytes: memory.peak_bytes.saturating_sub(memory.start_bytes),
            overlapped: memory.overlapped,
        };
        if let Ok(mut history) = self.memory_history.lock() {
            let kind = history.entry(job.name.clone()).or_default();
            if kind.len() >= MEMORY_HISTORY_PER_KIND {
                kind.pop_front();
            }
            kind.push_back(record);
        }
    }

    /// The last [`MEMORY_HISTORY_PER_KIND`] memory increases per job kind, oldest first.
    pub fn memory_history(&self) -> Vec<(String, Vec<JobMemoryRecord>)> {
        let Ok(history) = self.memory_history.lock() else {
            return Vec::new();
        };
        let mut kinds: Vec<_> = history
            .iter()
            .map(|(name, records)| (name.clone(), records.iter().cloned().collect()))
            .collect();
        kinds.sort_by(|a, b| a.0.cmp(&b.0));
        kinds
    }

    /// Tracked jobs and the bytes their stored results take, for the resources page.
    pub async fn result_usage(&self) -> (usize, usize) {
        let jobs = self.jobs.read().await;
        (jobs.len(), jobs.values().map(|job| job.result_bytes).sum())
    }

    /// Opens `name` as the job's current phase, closing whatever phase was still open. Re-entering
    /// the phase that is already open is a no-op, so a retry loop or a repeated mark is harmless.
    /// The previous phase's end and the new phase's start share one timestamp, which is what keeps
    /// the array monotonic (contract C3).
    pub async fn begin_phase(&self, id: &str, name: &str) {
        let now = now_ms();
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            if job
                .phases
                .last()
                .is_some_and(|phase| phase.name == name && phase.ended_at.is_none())
            {
                return;
            }
            close_open_phase(&mut job.phases, now);
            job.phases.push(JobPhase {
                name: name.to_string(),
                started_at: now,
                ended_at: None,
            });
        }
    }

    /// Closes the currently open phase without opening a new one — for the last phase of a task,
    /// whose end is the task's own end.
    pub async fn end_phase(&self, id: &str) {
        let now = now_ms();
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            close_open_phase(&mut job.phases, now);
        }
    }

    pub async fn set_progress(&self, id: &str, progress: f32) {
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            job.progress = progress.clamp(0.0, 1.0);
        }
    }

    /// Sibling to [`Self::set_progress`] for a real byte-level download (`specs/
    /// 005-download-plugin-progress`'s US1) — called by the download-manager on each streamed
    /// chunk (or at a throttled interval, to avoid excessive lock contention on very fast
    /// transfers). Also keeps the plain `progress: f32` fraction in sync when `total` is known, so
    /// any existing non-download-aware UI still gets a sane fraction rather than being stuck at
    /// its last value.
    pub async fn set_download_progress(&self, id: &str, downloaded: u64, total: Option<u64>) {
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            job.record_download_progress(downloaded, total, now_ms());
        }
    }

    /// Sibling to [`Self::set_download_progress`] recording the resolved rate limit (and the
    /// domain-rule pattern it came from) for a download job, called once when the download starts
    /// (`download_manager`'s `run_managed_downloads`, snapshotting FR-016's limit-at-start-time so a
    /// mid-download settings change doesn't retroactively alter the displayed value). Both fields
    /// stay `None` for every non-download job; a download whose resolved rule declared no
    /// `max_bytes_per_sec` still records the matched `pattern` (e.g. `"*"` catch-all with no cap),
    /// leaving `bytes_per_sec` as `None` to mean "unlimited" — matching `RateLimiterMap::throttle`'s
    /// own "absent cap = full speed" convention. The two args are recorded verbatim rather than
    /// coupled so the frontend can decide what to render.
    pub async fn set_rate_limit(
        &self,
        id: &str,
        bytes_per_sec: Option<u64>,
        matched_pattern: Option<String>,
    ) {
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            job.rate_limit_bytes_per_sec = bytes_per_sec;
            job.rate_limit_matched_pattern = matched_pattern;
        }
    }

    pub async fn finish(&self, id: &str, result: serde_json::Value) {
        // `serde_json::to_vec` (not `.to_string().len()`) to measure the actual serialized byte
        // size a JSON string produces, not a UTF-8-oblivious approximation — matters for a result
        // containing non-ASCII archive titles/tags, which are byte-cheaper as UTF-8 but not 1:1
        // with `.to_string()`'s own char count either way; this is the same "count what actually
        // gets stored/transmitted" measurement whichever direction it errs, just correct instead
        // of approximate.
        let size = serde_json::to_vec(&result).map(|bytes| bytes.len());
        let (result, result_truncated) = match size {
            Ok(n) if n > MAX_JOB_RESULT_BYTES => {
                tracing::warn!(
                    job_id = id,
                    size_bytes = n,
                    limit_bytes = MAX_JOB_RESULT_BYTES,
                    "job result exceeds MAX_JOB_RESULT_BYTES, dropping it"
                );
                (None, true)
            }
            _ => (Some(result), false),
        };
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            job.state = JobState::Finished;
            job.progress = 1.0;
            let now = now_ms();
            job.finished_at = Some(now);
            close_open_phase(&mut job.phases, now);
            job.result_bytes = if result.is_some() {
                size.unwrap_or(0)
            } else {
                0
            };
            job.result = result;
            job.result_truncated = result_truncated;
            self.settle_memory(job, now);
        }
        job_ended();
    }

    pub async fn fail(&self, id: &str, error: impl Into<String>) {
        if let Some(job) = self.jobs.write().await.get_mut(id) {
            job.state = JobState::Failed;
            let now = now_ms();
            job.finished_at = Some(now);
            close_open_phase(&mut job.phases, now);
            job.error = Some(error.into());
            self.settle_memory(job, now);
        }
        job_ended();
    }

    pub async fn get(&self, id: &str) -> Option<JobStatus> {
        self.jobs.read().await.get(id).cloned()
    }

    /// Every tracked job, most-recently-created first (reverse of the creation-order index). Used
    /// by the job console's `GET /jobs` (T003).
    pub async fn list_all(&self) -> Vec<JobStatus> {
        let jobs = self.jobs.read().await;
        let order = self.order.read().await;
        order
            .iter()
            .rev()
            .filter_map(|id| jobs.get(id).cloned())
            .collect()
    }

    /// Removes one job by ID. Only terminal (`Finished`/`Failed`) jobs may be cleared — in-flight
    /// jobs (`Queued`/`Active`) are left untouched (FR-004). The three-valued outcome lets the
    /// caller distinguish "not tracked" from "still running" (T011/T013).
    pub async fn clear(&self, id: &str) -> ClearOutcome {
        let mut jobs = self.jobs.write().await;
        let state = match jobs.get(id) {
            None => return ClearOutcome::NotFound,
            Some(job) => job.state,
        };
        if !state.is_terminal() {
            return ClearOutcome::NotTerminal;
        }
        jobs.remove(id);
        let mut order = self.order.write().await;
        order.retain(|o| o != id);
        ClearOutcome::Cleared
    }

    /// Removes every job currently in a terminal state, returning how many were cleared. In-flight
    /// (`Queued`/`Active`) jobs are left untouched and continue to be tracked (FR-004, T012).
    pub async fn clear_finished(&self) -> usize {
        let mut jobs = self.jobs.write().await;
        let mut order = self.order.write().await;

        let terminal_ids: Vec<String> = jobs
            .iter()
            .filter(|(_, job)| job.state.is_terminal())
            .map(|(id, _)| id.clone())
            .collect();
        let count = terminal_ids.len();
        for id in &terminal_ids {
            jobs.remove(id);
        }
        order.retain(|id| !terminal_ids.contains(id));
        count
    }

    /// Every job currently tracked whose `name` matches, most-recently-created last (insertion
    /// order isn't preserved by `HashMap`, so callers needing FIFO order should sort by `id`'s
    /// embedded UUID creation time via a wrapping timestamp if that's ever needed; Phase 1's
    /// `/minion/{jobname}/queue` only needs "does a job with this name exist and what's its
    /// state", not strict ordering).
    pub async fn by_name(&self, name: &str) -> Vec<JobStatus> {
        self.jobs
            .read()
            .await
            .values()
            .filter(|j| j.name == name)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn download_progress_fields_are_absent_until_set() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        let job = reg.get(&id).await.unwrap();
        let value = serde_json::to_value(&job).unwrap();
        assert!(
            value.get("downloaded_bytes").is_none(),
            "downloaded_bytes must be genuinely absent from JSON, not null, until a download \
             actually starts transferring bytes — got: {value}"
        );
        assert!(value.get("total_bytes").is_none());
    }

    #[tokio::test]
    async fn set_download_progress_populates_both_fields_and_keeps_progress_in_sync() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.set_download_progress(&id, 50, Some(200)).await;

        let job = reg.get(&id).await.unwrap();
        assert_eq!(job.downloaded_bytes, Some(50));
        assert_eq!(job.total_bytes, Some(200));
        assert_eq!(job.progress, 0.25, "plain progress fraction stays in sync");

        let value = serde_json::to_value(&job).unwrap();
        assert_eq!(value["downloaded_bytes"], json!(50));
        assert_eq!(value["total_bytes"], json!(200));
    }

    #[tokio::test]
    async fn set_download_progress_with_no_total_leaves_progress_fraction_alone() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.set_download_progress(&id, 12345, None).await;

        let job = reg.get(&id).await.unwrap();
        assert_eq!(job.downloaded_bytes, Some(12345));
        assert_eq!(job.total_bytes, None);
        assert_eq!(
            job.progress, 0.0,
            "no total means no sane fraction to compute — plain progress is left untouched"
        );

        let value = serde_json::to_value(&job).unwrap();
        assert!(
            value.get("total_bytes").is_none(),
            "an unknown total must stay genuinely absent from JSON (indeterminate progress), \
             not null — got: {value}"
        );
    }

    #[test]
    fn average_speed_measures_the_transfer_window_not_the_whole_job() {
        let mut job = JobStatus::new("j".into(), "download_url");
        job.record_download_progress(1_000_000, Some(10_000_000), 1_000_000);
        assert_eq!(
            job.average_bytes_per_sec, None,
            "one tick is not a window yet"
        );
        job.record_download_progress(5_000_000, Some(10_000_000), 1_002_000);
        assert_eq!(
            job.average_bytes_per_sec,
            Some(2_000_000),
            "4 MB over the 2s window, not over the job's own (later) start"
        );
    }

    #[test]
    fn average_speed_excludes_bytes_already_on_disk_from_a_resumed_transfer() {
        let mut job = JobStatus::new("j".into(), "download_url");
        job.record_download_progress(5_000_000, Some(10_000_000), 0);
        job.record_download_progress(5_400_000, Some(10_000_000), 2_000);
        assert_eq!(
            job.average_bytes_per_sec,
            Some(200_000),
            "only the 400 KB moved by this attempt count toward its rate"
        );
    }

    #[test]
    fn average_speed_is_absent_from_json_until_a_window_exists() {
        let mut job = JobStatus::new("j".into(), "download_url");
        job.record_download_progress(1_000, Some(10_000), 0);
        let value = serde_json::to_value(&job).unwrap();
        assert!(value.get("average_bytes_per_sec").is_none());
        job.record_download_progress(3_000, Some(10_000), 1_500);
        let value = serde_json::to_value(&job).unwrap();
        assert_eq!(value["average_bytes_per_sec"], json!(1_333));
    }

    #[tokio::test]
    async fn rate_limit_fields_are_absent_until_set() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        let job = reg.get(&id).await.unwrap();
        let value = serde_json::to_value(&job).unwrap();
        assert!(
            value.get("rate_limit_bytes_per_sec").is_none(),
            "rate_limit_bytes_per_sec must be genuinely absent from JSON, not null, until the \
             download starts — got: {value}"
        );
        assert!(
            value.get("rate_limit_matched_pattern").is_none(),
            "rate_limit_matched_pattern must be genuinely absent from JSON, not null, until the \
             download starts — got: {value}"
        );
    }

    #[tokio::test]
    async fn set_rate_limit_populates_both_fields() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.set_rate_limit(&id, Some(1_048_576), Some("cdn.example.com".to_string()))
            .await;

        let job = reg.get(&id).await.unwrap();
        assert_eq!(job.rate_limit_bytes_per_sec, Some(1_048_576));
        assert_eq!(
            job.rate_limit_matched_pattern.as_deref(),
            Some("cdn.example.com")
        );

        let value = serde_json::to_value(&job).unwrap();
        assert_eq!(value["rate_limit_bytes_per_sec"], json!(1_048_576));
        assert_eq!(
            value["rate_limit_matched_pattern"],
            json!("cdn.example.com")
        );
    }

    #[tokio::test]
    async fn set_rate_limit_with_none_bytes_per_sec_still_records_pattern() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        // A `"*"` catch-all rule that declared no `max_bytes_per_sec` — the pattern is meaningful
        // ("this hostname matched the fallback rule") even though no cap is in effect.
        reg.set_rate_limit(&id, None, Some("*".to_string())).await;

        let job = reg.get(&id).await.unwrap();
        assert_eq!(job.rate_limit_bytes_per_sec, None);
        assert_eq!(job.rate_limit_matched_pattern.as_deref(), Some("*"));

        let value = serde_json::to_value(&job).unwrap();
        assert!(
            value.get("rate_limit_bytes_per_sec").is_none(),
            "an absent cap must stay genuinely absent from JSON (unlimited), not null — got: {value}"
        );
        assert_eq!(value["rate_limit_matched_pattern"], json!("*"));
    }

    #[tokio::test]
    async fn non_download_job_never_has_rate_limit_fields() {
        let reg = JobRegistry::new();
        let id = reg.create("backup").await;
        reg.mark_active(&id).await;
        reg.finish(&id, json!({})).await;
        let job = reg.get(&id).await.unwrap();
        let value = serde_json::to_value(&job).unwrap();
        assert!(value.get("rate_limit_bytes_per_sec").is_none());
        assert!(value.get("rate_limit_matched_pattern").is_none());
    }

    #[tokio::test]
    async fn list_all_returns_most_recently_created_first() {
        let reg = JobRegistry::new();
        let a = reg.create("backup").await;
        let b = reg.create("restore").await;
        let c = reg.create("rebuild_index").await;

        let all: Vec<String> = reg.list_all().await.into_iter().map(|j| j.id).collect();
        assert_eq!(all, vec![c, b, a], "most-recently-created comes first");
    }

    #[tokio::test]
    async fn clear_removes_terminal_job_and_reports_cleared() {
        let reg = JobRegistry::new();
        let id = reg.create("backup").await;
        reg.finish(&id, json!({ "ok": 1 })).await;

        assert_eq!(reg.clear(&id).await, ClearOutcome::Cleared);
        assert!(reg.get(&id).await.is_none());
    }

    #[tokio::test]
    async fn clear_reports_not_found_for_unknown_id() {
        let reg = JobRegistry::new();
        assert_eq!(reg.clear("does-not-exist").await, ClearOutcome::NotFound);
    }

    #[tokio::test]
    async fn clear_rejects_queued_and_active_jobs_leaving_them_in_place() {
        let reg = JobRegistry::new();
        // Queued (freshly created).
        let queued = reg.create("backup").await;
        assert_eq!(reg.clear(&queued).await, ClearOutcome::NotTerminal);
        assert!(
            reg.get(&queued).await.is_some(),
            "queued job must remain tracked"
        );

        // Active.
        let active = reg.create("backup").await;
        reg.mark_active(&active).await;
        assert_eq!(reg.clear(&active).await, ClearOutcome::NotTerminal);
        assert!(
            reg.get(&active).await.is_some(),
            "active job must remain tracked"
        );
    }

    #[tokio::test]
    async fn clear_finished_removes_only_terminal_jobs_and_counts_them() {
        let reg = JobRegistry::new();
        let finished = reg.create("backup").await;
        reg.finish(&finished, json!({})).await;
        let failed = reg.create("backup").await;
        reg.fail(&failed, "boom").await;
        let active = reg.create("backup").await;
        reg.mark_active(&active).await;
        let queued = reg.create("backup").await;

        let removed = reg.clear_finished().await;
        assert_eq!(removed, 2, "only the finished + failed jobs are cleared");
        assert!(reg.get(&finished).await.is_none());
        assert!(reg.get(&failed).await.is_none());
        assert!(reg.get(&active).await.is_some(), "active job untouched");
        assert!(reg.get(&queued).await.is_some(), "queued job untouched");
    }

    #[tokio::test]
    async fn create_evicts_oldest_terminal_job_when_cap_reached() {
        let reg = JobRegistry::new();
        // Fill to the cap; the very first job is the oldest and is finished (terminal).
        let oldest = reg.create("backup").await;
        reg.finish(&oldest, json!({})).await;
        for _ in 0..(MAX_TRACKED_JOBS - 1) {
            let id = reg.create("backup").await;
            reg.finish(&id, json!({})).await;
        }
        assert_eq!(
            reg.list_all().await.len(),
            MAX_TRACKED_JOBS,
            "registry holds exactly the cap before overflow"
        );

        // One more create must evict the oldest terminal job (`oldest`) to make room.
        let newcomer = reg.create("backup").await;
        let all = reg.list_all().await;
        assert_eq!(
            all.len(),
            MAX_TRACKED_JOBS,
            "cap is maintained after eviction"
        );
        assert!(
            reg.get(&oldest).await.is_none(),
            "the oldest terminal job is the one evicted"
        );
        assert!(reg.get(&newcomer).await.is_some(), "the new job is present");
    }

    #[tokio::test]
    async fn times_are_stamped_only_when_the_job_actually_runs_and_finishes() {
        let reg = JobRegistry::new();
        let id = reg.create("download").await;

        let queued = reg.get(&id).await.unwrap();
        assert!(queued.started_at.is_none(), "a queued job has not started");
        assert!(queued.finished_at.is_none());

        reg.mark_active(&id).await;
        let started = reg.get(&id).await.unwrap().started_at.expect("started");
        let active = reg.get(&id).await.unwrap();
        assert!(
            active.finished_at.is_none(),
            "still running, so no end stamp"
        );

        reg.finish(&id, serde_json::json!({})).await;
        let finished = reg.get(&id).await.unwrap().finished_at.expect("finished");
        assert!(finished >= started, "the run cannot end before it began");
    }

    #[tokio::test]
    async fn a_retried_job_starts_its_clock_over() {
        let reg = JobRegistry::new();
        let id = reg.create("download").await;
        reg.mark_active(&id).await;
        reg.fail(&id, "boom").await;
        let failed = reg.get(&id).await.unwrap();
        assert!(failed.finished_at.is_some());

        reg.mark_active(&id).await;
        let retried = reg.get(&id).await.unwrap();
        assert!(
            retried.finished_at.is_none(),
            "the previous attempt's end stamp must not survive into the new one"
        );
    }

    #[tokio::test]
    async fn create_does_not_evict_in_flight_job_to_make_room() {
        let reg = JobRegistry::new();
        // Fill to the cap with all-Active jobs — nothing is terminal, so there's nothing safe to
        // evict (research.md §2's "practically unreachable" all-in-flight case).
        for _ in 0..MAX_TRACKED_JOBS {
            let id = reg.create("backup").await;
            reg.mark_active(&id).await;
        }
        assert_eq!(reg.list_all().await.len(), MAX_TRACKED_JOBS);

        let extra = reg.create("backup").await;
        assert!(
            reg.get(&extra).await.is_some(),
            "new job is still inserted even with nothing to evict"
        );
        assert_eq!(
            reg.list_all().await.len(),
            MAX_TRACKED_JOBS + 1,
            "registry temporarily exceeds the cap rather than dropping an in-flight job"
        );
    }

    static TEST_MEMORY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);

    fn test_gauge() -> Option<u64> {
        Some(TEST_MEMORY.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[tokio::test]
    async fn a_job_records_its_memory_peak_and_files_it_under_its_kind() {
        set_memory_gauge(test_gauge);
        let reg = JobRegistry::new();
        let id = reg.create("memory_probe_kind").await;
        TEST_MEMORY.store(1_000, std::sync::atomic::Ordering::SeqCst);
        reg.mark_active(&id).await;
        TEST_MEMORY.store(5_000, std::sync::atomic::Ordering::SeqCst);
        reg.sample_memory().await;
        TEST_MEMORY.store(2_000, std::sync::atomic::Ordering::SeqCst);
        reg.finish(&id, json!({})).await;

        let memory = reg
            .get(&id)
            .await
            .unwrap()
            .memory
            .expect("a memory reading");
        assert_eq!(memory.start_bytes, 1_000);
        assert_eq!(memory.peak_bytes, 5_000);
        assert_eq!(memory.end_bytes, Some(2_000));
        assert!(!memory.overlapped);
        let history = reg.memory_history();
        let (_, records) = history
            .iter()
            .find(|(name, _)| name == "memory_probe_kind")
            .expect("the kind is filed");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].increase_bytes, 4_000);
    }

    #[tokio::test]
    async fn jobs_running_at_the_same_time_are_both_marked_overlapped() {
        set_memory_gauge(test_gauge);
        let reg = JobRegistry::new();
        let first = reg.create("scan").await;
        let second = reg.create("scan").await;
        reg.mark_active(&first).await;
        reg.mark_active(&second).await;
        reg.finish(&first, json!({})).await;
        reg.finish(&second, json!({})).await;
        assert!(reg.get(&first).await.unwrap().memory.unwrap().overlapped);
        assert!(reg.get(&second).await.unwrap().memory.unwrap().overlapped);
    }

    #[tokio::test]
    async fn finish_keeps_a_small_result_intact() {
        let reg = JobRegistry::new();
        let id = reg.create("find_duplicates").await;
        reg.finish(&id, json!({ "groups_found": 3 })).await;

        let job = reg.get(&id).await.unwrap();
        assert_eq!(job.result, Some(json!({ "groups_found": 3 })));
        assert!(!job.result_truncated);
    }

    #[tokio::test]
    async fn finish_drops_a_result_over_the_size_cap_and_flags_it_truncated() {
        let reg = JobRegistry::new();
        let id = reg.create("verify").await;
        // One giant string comfortably over MAX_JOB_RESULT_BYTES once JSON-serialized (quotes +
        // escaping overhead aside, this alone already exceeds it).
        let oversized = "x".repeat(MAX_JOB_RESULT_BYTES + 1);
        reg.finish(&id, json!({ "suspect_groups": oversized }))
            .await;

        let job = reg.get(&id).await.unwrap();
        assert_eq!(
            job.result, None,
            "oversized result must be dropped, not partially kept"
        );
        assert!(job.result_truncated);
        assert_eq!(
            job.state,
            JobState::Finished,
            "the job itself still finished successfully"
        );
    }

    #[test]
    fn result_truncated_defaults_to_false_when_absent_from_json() {
        // A response from a build predating this field (or a hand-constructed JSON blob in a
        // test/fixture) must still deserialize — `#[serde(default)]` is what makes that safe.
        let value = json!({
            "id": "abc",
            "name": "backup",
            "state": "finished",
            "progress": 1.0,
            "result": null,
            "error": null,
        });
        let job: JobStatus = serde_json::from_value(value).unwrap();
        assert!(!job.result_truncated);
    }

    // ---- 029: phase timeline (contracts/jobs-phases.md) ----

    #[tokio::test]
    async fn phases_appear_in_order_and_share_the_boundary_timestamp() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.begin_phase(&id, PHASE_QUEUED).await;
        reg.begin_phase(&id, PHASE_NEGOTIATE).await;
        reg.begin_phase(&id, PHASE_WAITING).await;

        let job = reg.get(&id).await.unwrap();
        let names: Vec<&str> = job.phases.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec![PHASE_QUEUED, PHASE_NEGOTIATE, PHASE_WAITING]);
        // C3/C4: one shared boundary, at most one open entry, and it is the last one.
        for pair in job.phases.windows(2) {
            assert_eq!(pair[0].ended_at, Some(pair[1].started_at));
        }
        assert!(job.phases[..job.phases.len() - 1]
            .iter()
            .all(|p| p.ended_at.is_some()));
        assert_eq!(job.phases.last().unwrap().ended_at, None);
    }

    #[tokio::test]
    async fn re_entering_the_open_phase_does_not_append_a_second_entry() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.begin_phase(&id, PHASE_TRANSFER).await;
        reg.begin_phase(&id, PHASE_TRANSFER).await;
        assert_eq!(reg.get(&id).await.unwrap().phases.len(), 1);
    }

    #[tokio::test]
    async fn terminal_states_close_every_phase() {
        for finish in [true, false] {
            let reg = JobRegistry::new();
            let id = reg.create("download_url").await;
            reg.begin_phase(&id, PHASE_TRANSFER).await;
            if finish {
                reg.finish(&id, json!({})).await;
            } else {
                reg.fail(&id, "boom").await;
            }
            let job = reg.get(&id).await.unwrap();
            assert!(
                job.phases.iter().all(|p| p.ended_at.is_some()),
                "a terminal job must not keep a phase open: {:?}",
                job.phases
            );
        }
    }

    #[tokio::test]
    async fn phases_the_task_never_reached_are_not_recorded() {
        // C6: a task that failed during negotiation shows no transfer/ingest/publish entry.
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.begin_phase(&id, PHASE_QUEUED).await;
        reg.begin_phase(&id, PHASE_NEGOTIATE).await;
        reg.fail(&id, "negotiation failed").await;
        let names: Vec<String> = reg
            .get(&id)
            .await
            .unwrap()
            .phases
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(
            names,
            vec![PHASE_QUEUED.to_string(), PHASE_NEGOTIATE.to_string()]
        );
    }

    #[tokio::test]
    async fn end_phase_closes_the_last_entry_without_opening_a_new_one() {
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.begin_phase(&id, PHASE_INGEST).await;
        reg.end_phase(&id).await;
        let job = reg.get(&id).await.unwrap();
        assert_eq!(job.phases.len(), 1);
        assert!(job.phases[0].ended_at.is_some());
        // Idempotent: closing an already-closed timeline changes nothing.
        let closed_at = job.phases[0].ended_at;
        reg.end_phase(&id).await;
        assert_eq!(reg.get(&id).await.unwrap().phases[0].ended_at, closed_at);
    }

    #[tokio::test]
    async fn a_job_that_never_reports_phases_omits_the_key() {
        // C1: absence, not `[]` — an old client must see the same payload it always did.
        let reg = JobRegistry::new();
        let id = reg.create("backup").await;
        let value = serde_json::to_value(reg.get(&id).await.unwrap()).unwrap();
        assert!(value.get("phases").is_none(), "got: {value}");
    }

    #[tokio::test]
    async fn a_retry_starts_a_new_timeline_instead_of_appending_to_the_failed_one() {
        // V6: the queue's retry re-activates the same job; its phases must not grow a second
        // `queued` behind the failed attempt's.
        let reg = JobRegistry::new();
        let id = reg.create("download_url").await;
        reg.begin_phase(&id, PHASE_QUEUED).await;
        reg.begin_phase(&id, PHASE_NEGOTIATE).await;
        reg.fail(&id, "first attempt").await;

        reg.mark_active(&id).await;
        reg.begin_phase(&id, PHASE_QUEUED).await;
        let job = reg.get(&id).await.unwrap();
        assert_eq!(job.phases.len(), 1);
        assert_eq!(job.phases[0].name, PHASE_QUEUED);
        assert_eq!(job.phases[0].ended_at, None);
    }
}

//! Rust-side download-plugin pipeline: real streaming HTTP downloads (a download plugin no
//! longer performs its own byte-level fetch — see `contracts/plugin-download-protocol.md` under
//! `specs/005-download-plugin-progress/`), per-domain concurrency limiting, and per-domain rate
//! limiting. Progress is reported into `lanrurugi_core::jobs::JobRegistry` as the transfer
//! proceeds, which the existing `GET /api/jobs` polling endpoint already surfaces to the frontend.

pub mod bundle;
pub mod domain_rules;
pub mod filename;
pub mod ingest;
pub mod live_rate;
pub mod outbound;
pub use lanrurugi_core::rate_limit;
pub mod resume_support;
pub mod settings;
pub mod stream;
pub mod unpack;
pub mod version_history;

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{Mutex, Semaphore};

use domain_rules::{resolve, resolved_key, DomainRule};
use rate_limit::RateLimiterMap;

/// A semaphore together with the capacity it was actually constructed with — `Semaphore` itself
/// never exposes this once permits start being acquired/released (`available_permits()` reflects
/// current availability, not original capacity, and dips below it for perfectly ordinary reasons:
/// an in-flight download holding a permit), so it must be tracked alongside the `Arc` rather than
/// inferred from it.
struct SizedSemaphore {
    semaphore: Arc<Semaphore>,
    capacity: usize,
}

/// Holds the per-domain concurrency (`Semaphore`) and rate-limit (`governor::RateLimiter`) state
/// shared across every download this process performs. One instance lives in `AppState` (per
/// plugin, keyed by namespace — see `plugins.rs`'s wiring), since different plugins' domain rules
/// are independent (spec Assumptions: "settings changes apply per-plugin, not globally").
#[derive(Default)]
pub struct DownloadManager {
    /// Keyed by [`domain_rules::resolved_key`] (the *matching rule's own pattern*, not the raw
    /// hostname) so two different subdomains matching the same wildcard rule correctly share one
    /// limit (spec US2 Acceptance Scenario 2) — `tokio::sync::Mutex<HashMap<...>>`, not
    /// `dashmap`, to avoid a new dependency for what's a low-contention map (one lock per download
    /// *start*, not per byte).
    semaphores: Mutex<HashMap<String, SizedSemaphore>>,
    rate_limiters: RateLimiterMap,
    /// One permit pool for this plugin's download *jobs* — see
    /// [`domain_rules::job_capacity`] for the capacity's own derivation and why the job (not just
    /// the transfer) needs one. Per-`DownloadManager` rather than per-key: there is already one
    /// manager per plugin, which is the granularity the capacity is derived at.
    job_semaphore: Mutex<Option<SizedSemaphore>>,
    /// Jobs waiting for one of those permits, in queue order.
    job_line: Arc<JobLine>,
    /// One line per [`domain_rules::resolved_key`], so waiting for a *transfer* permit is ordered
    /// by the queue too. Keyed by the rule key rather than the plugin: limits are per domain, and
    /// one plugin can fetch from several (E-Hentai's pages come from `*.hath.network`, its
    /// archiver from the site itself), so a slot on one domain must not hold up a job whose turn
    /// on another has come.
    site_lines: std::sync::Mutex<HashMap<String, Arc<JobLine>>>,
    /// The domain line each queue item is currently waiting on, so a queue reorder can move it
    /// there as well as in [`Self::job_line`]. In-process only, like the lines themselves.
    site_waiters: std::sync::Mutex<HashMap<String, Arc<JobLine>>>,
    /// Jobs holding a job permit that have not reached a domain line yet, in queue order. A job
    /// joins a domain line only as this line's head, so rows started together (a hand-off's
    /// volumes) take transfer slots in queue order, not in the order their plugin calls return.
    arrival_line: Arc<JobLine>,
    arrivals: std::sync::Mutex<HashMap<String, JobTurn>>,
}

/// `f64` positions as a sortable key (`total_cmp`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct LinePosition(f64);

impl Eq for LinePosition {}

impl PartialOrd for LinePosition {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LinePosition {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// A plugin's line for its job permits. Only the head may take a free permit, so the queue's own
/// order decides who goes next — not whichever job's pre-permit work happens to finish first — and
/// moving a row in the queue moves its waiting job with it.
#[derive(Default)]
struct JobLine {
    entries: std::sync::Mutex<LineEntries>,
    /// Woken on every join, leave and move, so each waiter re-checks whether it is the head.
    changed: tokio::sync::Notify,
}

#[derive(Default)]
struct LineEntries {
    order: std::collections::BTreeSet<(LinePosition, u64)>,
    /// key → (position, join number); the join number breaks ties and tells two joins apart.
    by_key: HashMap<String, (LinePosition, u64)>,
    joined: u64,
}

impl JobLine {
    fn lock(&self) -> std::sync::MutexGuard<'_, LineEntries> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_head(&self, turn: &JobTurn) -> bool {
        self.lock()
            .order
            .first()
            .is_some_and(|&(_, seq)| seq == turn.seq)
    }
}

/// A job's place in its plugin's line for [`DownloadManager::acquire_job`], taken when the job is
/// started so it holds its place while its pre-permit work runs. Dropping it leaves the line.
pub struct JobTurn {
    line: Arc<JobLine>,
    key: String,
    seq: u64,
}

impl Drop for JobTurn {
    fn drop(&mut self) {
        {
            let mut entries = self.line.lock();
            if let Some(&(position, seq)) = entries.by_key.get(&self.key)
                && seq == self.seq
            {
                entries.by_key.remove(&self.key);
                entries.order.remove(&(position, seq));
            }
        }
        self.line.changed.notify_waiters();
    }
}

/// A concurrency permit plus the initial resolved rate limit (kept for caller convenience — the
/// actual per-chunk rate limit is re-resolved on every chunk via [`stream::RateResolver`] rather
/// than using this snapshot). Dropping this releases the concurrency permit.
pub struct DownloadPermit {
    _permit: Option<tokio::sync::OwnedSemaphorePermit>,
    pub max_bytes_per_sec: Option<u64>,
    /// The matching domain-rule pattern (exact hostname / wildcard / `"*"`) that this download's
    /// limits were resolved from — `domain_rules::resolved_key`'s value, surfaced through the
    /// permit so the throttle key and the pattern exposed via `JobStatus` (issue #2) are guaranteed
    /// to agree without a second independent traversal. See `acquire`'s resolution-order caveat for
    /// the known approximation when one rule declares concurrency and another the rate limit.
    pub matched_pattern: String,
}

/// Joins `line` at `position` (lower first), returning the turn that leaves it again on drop.
/// `None` gives the job a synthetic key: it never needs repositioning.
fn join_line(line: &Arc<JobLine>, key: Option<&str>, position: f64) -> JobTurn {
    let turn = {
        let mut entries = line.lock();
        entries.joined += 1;
        let seq = entries.joined;
        let key = key.map_or_else(|| format!("#{seq}"), str::to_string);
        let entry = (LinePosition(position), seq);
        if let Some(old) = entries.by_key.insert(key.clone(), entry) {
            entries.order.remove(&old);
        }
        entries.order.insert(entry);
        JobTurn {
            line: line.clone(),
            key,
            seq,
        }
    };
    line.changed.notify_waiters();
    turn
}

/// Moves a job still waiting in `line` to `position`. `false` when no such job is waiting.
fn move_line(line: &Arc<JobLine>, key: &str, position: f64) -> bool {
    {
        let mut entries = line.lock();
        let Some(&(old, seq)) = entries.by_key.get(key) else {
            return false;
        };
        entries.order.remove(&(old, seq));
        let entry = (LinePosition(position), seq);
        entries.order.insert(entry);
        entries.by_key.insert(key.to_string(), entry);
    }
    line.changed.notify_waiters();
    true
}

impl DownloadManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Joins this plugin's line at `position` (the queue row's [`DownloadQueueItem::position`],
    /// lower first). `key` is the queue item id, so [`Self::reposition`] can find the job later;
    /// `None` for a download no queue row tracks.
    ///
    /// [`DownloadQueueItem::position`]: lanrurugi_storage::download_queue::DownloadQueueItem::position
    pub fn take_job_turn(&self, key: Option<&str>, position: f64) -> JobTurn {
        join_line(&self.job_line, key, position)
    }

    /// Records that queue item `key` holds a job permit and will want a transfer slot.
    pub fn arrive(&self, key: &str, position: f64) {
        let turn = join_line(&self.arrival_line, Some(key), position);
        let mut arrivals = self.arrivals.lock().unwrap_or_else(|e| e.into_inner());
        arrivals.insert(key.to_string(), turn);
    }

    /// Drops `key`'s arrival turn (it joined a domain line, or ended before reaching one).
    pub fn leave_arrival(&self, key: &str) {
        let turn = self
            .arrivals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        drop(turn);
    }

    /// Waits until every job ahead of `key` in the arrival line has moved on.
    async fn wait_arrival(&self, key: &str, cancel: &tokio_util::sync::CancellationToken) {
        loop {
            let changed = self.arrival_line.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let head = {
                let arrivals = self.arrivals.lock().unwrap_or_else(|e| e.into_inner());
                match arrivals.get(key) {
                    Some(turn) => self.arrival_line.is_head(turn),
                    None => true,
                }
            };
            if head {
                return;
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                _ = &mut changed => {}
            }
        }
    }

    /// The line for one resolved domain rule, created on first use.
    fn site_line(&self, key: &str) -> Arc<JobLine> {
        let mut lines = self.site_lines.lock().unwrap_or_else(|e| e.into_inner());
        lines.entry(key.to_string()).or_default().clone()
    }

    /// Moves a job still waiting in line to `position`. `false` when no such job is waiting.
    ///
    /// Covers both lines a queue item can be in: the plugin's job line and, once it holds a job
    /// permit, the line for whichever domain it is waiting on a transfer permit from.
    pub fn reposition(&self, key: &str, position: f64) -> bool {
        let site_line = self
            .site_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned();
        let site = site_line.is_some_and(|line| move_line(&line, key, position));
        let arriving = move_line(&self.arrival_line, key, position);
        site | arriving | self.reposition_job(key, position)
    }

    /// Moves a job still waiting in the plugin's own line. `false` when none is.
    fn reposition_job(&self, key: &str, position: f64) -> bool {
        move_line(&self.job_line, key, position)
    }

    /// Resolves `hostname` against `rules`, acquires a concurrency permit for however many
    /// simultaneous downloads that resolved domain currently allows (waiting if the limit is
    /// already reached — spec US2 Acceptance Scenario 1: "the rest wait their turn rather than
    /// failing outright"), and returns a [`DownloadPermit`] holding the permit. The rate limit
    /// (`max_bytes_per_sec`) is captured at this moment only as a convenience snapshot — the real
    /// per-chunk throttle re-resolves it live via [`stream::RateResolver`], so clearing or
    /// changing a rate cap takes effect mid-transfer, not only for future downloads.
    ///
    /// **FR-006 correctness**: `Semaphore`'s capacity is fixed at construction. If `rules`'
    /// resolved `max_concurrent` for this domain differs from the *originally declared* capacity
    /// of the existing semaphore for this resolved key (a user changed the setting since the last
    /// download to this domain), the stale semaphore is replaced with a freshly constructed one at
    /// the new capacity — never resized in place (`tokio::sync::Semaphore` has no such API), and
    /// never based on the misleading `available_permits()` (which legitimately dips below original
    /// capacity while downloads are in flight and must not be mistaken for a capacity change —
    /// see [`SizedSemaphore`]). Replacing the map entry doesn't affect a permit some other
    /// in-flight download already acquired from the old `Arc` (each holds its own clone, which
    /// stays valid independently of the map), so a settings change only ever governs downloads
    /// started after it, per FR-016.
    ///
    /// **Cancel-safe**: races the semaphore acquisition against `cancel` (`tokio::select!`) rather
    /// than a bare `.await`, so a user pressing Stop while this call is blocked waiting for a busy
    /// domain's permit actually takes effect immediately — previously `sem.acquire_owned().await`
    /// ignored `cancel` entirely, so `stop_one` recorded a successful cancellation
    /// (`CancellationToken::cancel()` itself can't fail) that the caller never actually observed
    /// until a permit eventually freed up and the rest of `download_one` got a chance to check
    /// `cancel.is_cancelled()` on its own. Returns `Err(DownloadError::Cancelled)` — the same
    /// variant every other cancellation point in this pipeline already produces — rather than a
    /// new error kind, so callers don't need a second cancellation check.
    /// Whether a job permit is unavailable right now, i.e. [`Self::acquire_job`] would block.
    /// Read-only, and the same "not built yet, or built at a stale capacity, reads as free" rule the
    /// per-host probe used to carry.
    ///
    /// Exists so a queue item can be labelled `Waiting` *before* a download blocks — otherwise
    /// "running the plugin" and "queued behind this plugin's own concurrency limit" look identical
    /// to the user.
    pub async fn is_job_saturated(&self, capacity: Option<u32>) -> bool {
        let Some(capacity) = capacity else {
            return false;
        };
        let semaphores = self.job_semaphore.lock().await;
        match semaphores.as_ref() {
            Some(entry) if entry.capacity == capacity.max(1) as usize => {
                entry.semaphore.available_permits() == 0
            }
            _ => false,
        }
    }

    /// Acquires one of the plugin's `capacity` job permits, held for as long as the returned permit
    /// lives — a download's whole network phase. `None` capacity means the plugin declares no
    /// concurrency limit at all, and the returned permit then holds nothing.
    ///
    /// Jobs are served in line order (see [`JobLine`]); a job moved while waiting is served at its
    /// new place. Cancel-safe in the same way [`Self::acquire`] is: a Stop while queued takes
    /// effect immediately rather than after some other job finishes.
    pub async fn acquire_job(
        &self,
        capacity: Option<u32>,
        turn: JobTurn,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<DownloadPermit, crate::download_manager::stream::DownloadError> {
        loop {
            let changed = self.job_line.changed.notified();
            tokio::pin!(changed);
            // Registered before the check, so a change between the check and the wait still wakes us.
            changed.as_mut().enable();
            if !self.job_line.is_head(&turn) {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        return Err(crate::download_manager::stream::DownloadError::Cancelled);
                    }
                    _ = &mut changed => continue,
                }
            }
            // The head waits for a permit, but gives the wait up when the line changes: a job moved
            // in front of it must get the next permit instead.
            tokio::select! {
                biased;
                permit = self.acquire_job_permit(capacity, cancel) => {
                    // The line can change between the head check above and the permit arriving:
                    // a job moved in front of us during that window must still get this permit,
                    // so hand it back and line up again rather than start out of order.
                    if !self.job_line.is_head(&turn) {
                        continue;
                    }
                    drop(turn);
                    return permit;
                }
                _ = &mut changed => {}
            }
        }
    }

    async fn acquire_job_permit(
        &self,
        capacity: Option<u32>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<DownloadPermit, crate::download_manager::stream::DownloadError> {
        let Some(capacity) = capacity else {
            return Ok(DownloadPermit {
                _permit: None,
                max_bytes_per_sec: None,
                matched_pattern: String::new(),
            });
        };
        let capacity = capacity.max(1) as usize;
        let sem = {
            let mut slot = self.job_semaphore.lock().await;
            let entry = slot.get_or_insert_with(|| SizedSemaphore {
                semaphore: Arc::new(Semaphore::new(capacity)),
                capacity,
            });
            if entry.capacity != capacity {
                // Same FR-006 rule as the per-domain pools: a capacity change replaces the pool
                // rather than resizing it in place, and a permit already held stays valid.
                *entry = SizedSemaphore {
                    semaphore: Arc::new(Semaphore::new(capacity)),
                    capacity,
                };
            }
            entry.semaphore.clone()
        };
        let acquired = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(crate::download_manager::stream::DownloadError::Cancelled);
            }
            permit = sem.acquire_owned() => permit.expect("semaphore is never closed"),
        };
        Ok(DownloadPermit {
            _permit: Some(acquired),
            max_bytes_per_sec: None,
            matched_pattern: String::new(),
        })
    }

    pub async fn acquire(
        &self,
        hostname: &str,
        rules: &[DomainRule],
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<DownloadPermit, crate::download_manager::stream::DownloadError> {
        let resolved = resolve(rules, hostname);
        let key = resolved_key(rules, hostname);

        let permit = if let Some(max_concurrent) = resolved.max_concurrent {
            let max_concurrent = max_concurrent.max(1) as usize;
            let sem = {
                let mut semaphores = self.semaphores.lock().await;
                let entry = semaphores
                    .entry(key.clone())
                    .or_insert_with(|| SizedSemaphore {
                        semaphore: Arc::new(Semaphore::new(max_concurrent)),
                        capacity: max_concurrent,
                    });
                if entry.capacity != max_concurrent {
                    *entry = SizedSemaphore {
                        semaphore: Arc::new(Semaphore::new(max_concurrent)),
                        capacity: max_concurrent,
                    };
                }
                entry.semaphore.clone()
            };
            // Diagnostic only: `available_permits()` legitimately dips below `capacity` for
            // ordinary reasons (an in-flight download holding a permit) — this is logged purely so
            // a real "why did this download wait so long" investigation has *something* to look at
            // (previously nothing at all was logged here, making that question unanswerable from
            // logs alone — see issue #86's own session notes on this exact gap).
            let available_before = sem.available_permits();
            let wait_start = std::time::Instant::now();
            if available_before == 0 {
                tracing::info!(
                    hostname,
                    matched_pattern = %key,
                    max_concurrent,
                    "download waiting for a concurrency permit — all slots currently held"
                );
            }
            let acquired = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(crate::download_manager::stream::DownloadError::Cancelled);
                }
                permit = sem.acquire_owned() => permit.expect("semaphore is never closed"),
            };
            let waited = wait_start.elapsed();
            if waited.as_millis() > 500 {
                tracing::info!(
                    hostname,
                    matched_pattern = %key,
                    max_concurrent,
                    waited_ms = waited.as_millis() as u64,
                    "download acquired its concurrency permit after waiting"
                );
            }
            Some(acquired)
        } else {
            None
        };

        Ok(DownloadPermit {
            _permit: permit,
            max_bytes_per_sec: resolved.max_bytes_per_sec,
            matched_pattern: key,
        })
    }

    /// Like [`Self::acquire`], but a queue-tracked job waits its turn on its domain first.
    ///
    /// `tokio::Semaphore` is FIFO with no priority queue, so who gets the next free slot would
    /// otherwise be decided by which job reached its transfer phase first — a row moved to the top
    /// of the queue could still be overtaken by rows already sitting in that pool's wait list
    /// (issue #518). Ordering is therefore enforced *before* the pool: only the head of the
    /// domain's line may wait on it. The pool's own capacity is untouched, so this changes who
    /// starts next, never how many run at once.
    ///
    /// `key` is the queue item id and `position` its queue position; a reorder moves a job through
    /// [`Self::reposition`] while it waits here.
    pub async fn acquire_in_turn(
        &self,
        hostname: &str,
        rules: &[DomainRule],
        key: &str,
        position: f64,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<DownloadPermit, crate::download_manager::stream::DownloadError> {
        // An unlimited domain has no slot to queue for, so a line would only add latency.
        if resolve(rules, hostname).max_concurrent.is_none() {
            self.leave_arrival(key);
            return self.acquire(hostname, rules, cancel).await;
        }
        self.wait_arrival(key, cancel).await;
        let line = self.site_line(&resolved_key(rules, hostname));
        let turn = join_line(&line, Some(key), position);
        self.leave_arrival(key);
        {
            let mut waiters = self.site_waiters.lock().unwrap_or_else(|e| e.into_inner());
            waiters.insert(key.to_string(), line.clone());
        }
        let result = loop {
            let changed = line.changed.notified();
            tokio::pin!(changed);
            // Registered before the check, so a change between the check and the wait still wakes us.
            changed.as_mut().enable();
            if !line.is_head(&turn) {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        break Err(crate::download_manager::stream::DownloadError::Cancelled);
                    }
                    _ = &mut changed => continue,
                }
            }
            tokio::select! {
                biased;
                permit = self.acquire(hostname, rules, cancel) => {
                    match permit {
                        // The line can change while this job waits for the pool: a row moved in
                        // front of it must get this slot instead, so hand it back and re-queue.
                        Ok(permit) if !line.is_head(&turn) => {
                            drop(permit);
                            continue;
                        }
                        other => break other,
                    }
                }
                _ = &mut changed => {}
            }
        };
        {
            let mut waiters = self.site_waiters.lock().unwrap_or_else(|e| e.into_inner());
            waiters.remove(key);
        }
        drop(turn);
        result
    }

    pub fn rate_limiters(&self) -> &RateLimiterMap {
        &self.rate_limiters
    }
}

/// How the bytes reached the library-side path.
pub(crate) enum Placed {
    /// Renamed on the same filesystem: the source path no longer exists.
    Moved,
    /// Copied across filesystems (or on request): the source is still there for the caller to
    /// remove once the archive is recorded.
    Copied(lanrurugi_core::io::CopyOutcome),
}

/// Moves `from` to `to` durably (027): a same-filesystem rename flushed on both sides, otherwise a
/// checked, flushed copy that leaves `from` in place. `force_copy` always copies (an adopted file
/// is the user's only copy and must stay put until the record exists).
pub(crate) async fn place_into_library(
    from: &std::path::Path,
    to: &std::path::Path,
    force_copy: bool,
    opts: &lanrurugi_core::io::CopyOptions,
) -> Result<Placed, lanrurugi_core::io::CopyError> {
    use lanrurugi_core::io::{copy_file, sync_dir, sync_file, CopyError};
    if !force_copy {
        let source = tokio::fs::File::open(from).await.map_err(CopyError::Io)?;
        sync_file(&source).await.map_err(CopyError::Durability)?;
        drop(source);
        // Any refusal (EXDEV, or a mount that answers EPERM) falls back to the copy, which then
        // reports a real problem with the destination itself.
        if tokio::fs::rename(from, to).await.is_ok() {
            if let Some(parent) = to.parent()
                && let Err(e) = sync_dir(parent).await
            {
                // Not durable yet: hand the bytes back so the failure leaves them where they were.
                let _ = tokio::fs::rename(to, from).await;
                return Err(CopyError::Durability(e));
            }
            return Ok(Placed::Moved);
        }
    }
    // Copy beside the destination, then rename within that same directory: the copy path is the
    // one the watcher can see mid-write. A multi-gigabyte volume takes long enough to be scanned
    // half-written, and the hash of a truncated file is a perfectly valid-looking id — reported
    // live 2026-11-26, when a split's 196-page volume gained a second record whose `file` pointed
    // at the same bytes and whose title was that file's hash. `.part` is not an extension the
    // watcher accepts, so nothing looks at it until the rename makes it whole.
    let staged = match to.file_name() {
        Some(name) => to.with_file_name(format!(".{}.part", name.to_string_lossy())),
        None => return copy_file(from, to, opts).await.map(Placed::Copied),
    };
    let outcome = copy_file(from, &staged, opts).await?;
    if let Err(e) = tokio::fs::rename(&staged, to).await {
        let _ = tokio::fs::remove_file(&staged).await;
        return Err(CopyError::Io(e));
    }
    if let Some(parent) = to.parent() {
        sync_dir(parent).await.map_err(CopyError::Durability)?;
    }
    Ok(Placed::Copied(outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain_rules::DomainRule;

    fn rule(pattern: &str, max_concurrent: u32) -> DomainRule {
        DomainRule {
            pattern: Some(pattern.to_string()),
            max_concurrent: Some(max_concurrent),
            max_bytes_per_sec: None,
            description: None,
        }
    }

    fn no_cancel() -> tokio_util::sync::CancellationToken {
        tokio_util::sync::CancellationToken::new()
    }

    /// The job gate's own read-only probe: saturated only for a plugin that declares a limit, and
    /// only while that limit is fully held.
    #[tokio::test]
    async fn job_saturation_is_only_reported_while_a_declared_limit_is_fully_held() {
        let mgr = DownloadManager::new();

        // No declared concurrency at all: never saturated.
        assert!(!mgr.is_job_saturated(None).await);
        // Declared, but nothing holds it yet — including before the pool is even built.
        assert!(!mgr.is_job_saturated(Some(1)).await);

        let held = mgr
            .acquire_job(Some(1), mgr.take_job_turn(None, 0.0), &no_cancel())
            .await
            .unwrap();
        assert!(mgr.is_job_saturated(Some(1)).await);
        drop(held);
        assert!(
            !mgr.is_job_saturated(Some(1)).await,
            "releasing the only permit must clear the saturation"
        );
    }

    /// A plugin that declares no limit gets an unmanaged (empty) job permit rather than a pool.
    #[tokio::test]
    async fn an_unlimited_plugin_never_queues_on_the_job_gate() {
        let mgr = DownloadManager::new();
        let mut permits = Vec::new();
        for _ in 0..4 {
            permits.push(
                mgr.acquire_job(None, mgr.take_job_turn(None, 0.0), &no_cancel())
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(permits.len(), 4);
    }

    /// Runs `turns` against one permit, held until every job is in line; returns who was served, in order.
    async fn serve_in_turn(
        mgr: Arc<DownloadManager>,
        turns: Vec<(usize, JobTurn, tokio_util::sync::CancellationToken)>,
        before_release: impl FnOnce(),
    ) -> Vec<usize> {
        let held = mgr
            .acquire_job(Some(1), mgr.take_job_turn(None, f64::MIN), &no_cancel())
            .await
            .unwrap();
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for (i, turn, cancel) in turns {
            let (mgr, order) = (mgr.clone(), order.clone());
            tasks.push(tokio::spawn(async move {
                // Later rows reach the gate first, so arrival order is the reverse of line order.
                tokio::time::sleep(std::time::Duration::from_millis(40 - 10 * i as u64)).await;
                if let Ok(permit) = mgr.acquire_job(Some(1), turn, &cancel).await {
                    order.lock().unwrap().push(i);
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    drop(permit);
                }
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        before_release();
        drop(held);
        for task in tasks {
            task.await.unwrap();
        }
        order.lock().unwrap().clone()
    }

    /// Jobs get the slot in line order however late each one reaches the gate, and one cancelled
    /// while waiting holds nobody up.
    #[tokio::test]
    async fn jobs_are_served_in_line_order() {
        let mgr = Arc::new(DownloadManager::new());
        let cancelled = tokio_util::sync::CancellationToken::new();
        let turns = (0..4)
            .map(|i| {
                let cancel = if i == 1 {
                    cancelled.clone()
                } else {
                    no_cancel()
                };
                (
                    i,
                    mgr.take_job_turn(Some(&format!("item-{i}")), i as f64),
                    cancel,
                )
            })
            .collect();
        let order = serve_in_turn(mgr, turns, || cancelled.cancel()).await;
        assert_eq!(order, vec![0, 2, 3]);
    }

    /// Rows started together take a domain's free slots in queue order, even when a later row's
    /// plugin call returns first; one that ends before reaching the domain holds nobody up.
    #[tokio::test]
    async fn free_slots_go_to_rows_in_queue_order_not_call_order() {
        let mgr = Arc::new(DownloadManager::new());
        let rules = vec![rule("example.com", 2)];
        for i in 0..4 {
            mgr.arrive(&format!("item-{i}"), i as f64);
        }
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for i in [3usize, 2, 0] {
            let (mgr, order, rules) = (mgr.clone(), order.clone(), rules.clone());
            tasks.push(tokio::spawn(async move {
                // Later rows' calls return first.
                tokio::time::sleep(std::time::Duration::from_millis(5 * i as u64)).await;
                let permit = mgr
                    .acquire_in_turn(
                        "example.com",
                        &rules,
                        &format!("item-{i}"),
                        i as f64,
                        &no_cancel(),
                    )
                    .await
                    .unwrap();
                order.lock().unwrap().push(i);
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                drop(permit);
            }));
        }
        // Item 1 fails before it ever wants a slot.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        mgr.leave_arrival("item-1");
        for task in tasks {
            task.await.unwrap();
        }
        let order = order.lock().unwrap().clone();
        assert_eq!(&order[..2], &[0, 2]);
        assert_eq!(order[2], 3);
    }

    /// A job moved while waiting is served at its new place; moving a job that is not waiting is
    /// reported as such.
    #[tokio::test]
    async fn a_transfer_permit_goes_to_the_top_of_the_domain_line() {
        let mgr = Arc::new(DownloadManager::new());
        let rules = vec![rule("example.com", 1)];
        // The domain's only slot is taken, so both jobs below can only wait in its line.
        let held = mgr
            .acquire("example.com", &rules, &no_cancel())
            .await
            .unwrap();
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        // Item 1 reaches its transfer phase first but sits behind item 2 in the queue.
        for (i, position) in [(1usize, 20.0f64), (2, 10.0)] {
            let (mgr, order, rules) = (mgr.clone(), order.clone(), rules.clone());
            let key = format!("item-{i}");
            tasks.push(tokio::spawn(async move {
                let permit = mgr
                    .acquire_in_turn("example.com", &rules, &key, position, &no_cancel())
                    .await
                    .unwrap();
                order.lock().unwrap().push(i);
                drop(permit);
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        // Moving item 1 behind item 2 must reach it while it waits for the site's permit, not just
        // while it waits for the plugin's job slot.
        assert!(mgr.reposition("item-1", 30.0));
        drop(held);
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![2, 1]);
    }

    #[tokio::test]
    async fn a_moved_job_is_served_at_its_new_place() {
        let mgr = Arc::new(DownloadManager::new());
        let turns = (0..3)
            .map(|i| {
                (
                    i,
                    mgr.take_job_turn(Some(&format!("item-{i}")), i as f64),
                    no_cancel(),
                )
            })
            .collect();
        let order = serve_in_turn(mgr.clone(), turns, || {
            assert!(mgr.reposition("item-0", 10.0), "to the back");
            assert!(mgr.reposition("item-2", -1.0), "to the front");
            assert!(!mgr.reposition("not-waiting", 0.0));
        })
        .await;
        assert_eq!(order, vec![2, 1, 0]);
    }

    /// A job joining with an earlier position goes ahead of jobs already waiting.
    #[tokio::test]
    async fn a_job_joining_ahead_is_served_first() {
        let mgr = Arc::new(DownloadManager::new());
        let turns = vec![
            (0, mgr.take_job_turn(Some("late-row"), 5.0), no_cancel()),
            (1, mgr.take_job_turn(Some("early-row"), 1.0), no_cancel()),
        ];
        let order = serve_in_turn(mgr, turns, || {}).await;
        assert_eq!(order, vec![1, 0]);
    }

    #[tokio::test]
    async fn no_matching_rule_grants_an_unmanaged_permit_immediately() {
        let mgr = DownloadManager::new();
        let permit = mgr
            .acquire("unrelated.com", &[], &no_cancel())
            .await
            .unwrap();
        assert!(permit._permit.is_none());
    }

    #[tokio::test]
    async fn concurrency_limit_gates_simultaneous_acquisition() {
        let mgr = Arc::new(DownloadManager::new());
        let rules = vec![rule("example.com", 1)];

        // First permit acquires immediately.
        let first = mgr
            .acquire("example.com", &rules, &no_cancel())
            .await
            .unwrap();

        // A second acquire against the same (capacity-1) domain must not complete until the
        // first is dropped — proven by racing it against a short timeout.
        let mgr2 = mgr.clone();
        let rules2 = rules.clone();
        let second =
            tokio::spawn(async move { mgr2.acquire("example.com", &rules2, &no_cancel()).await });

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !second.is_finished(),
            "second acquire must still be waiting while the first permit is held"
        );

        drop(first);
        let second = tokio::time::timeout(std::time::Duration::from_secs(1), second)
            .await
            .expect("second acquire must complete once the first permit is released")
            .expect("task must not panic")
            .unwrap();
        drop(second);
    }

    #[tokio::test]
    async fn capacity_change_takes_effect_for_subsequent_acquires_without_disturbing_in_flight_ones(
    ) {
        let mgr = DownloadManager::new();
        let narrow = vec![rule("example.com", 1)];
        let wide = vec![rule("example.com", 5)];

        // Acquire under the narrow (capacity-1) rule and hold it — simulates an in-flight
        // download that started before a settings change.
        let held = mgr
            .acquire("example.com", &narrow, &no_cancel())
            .await
            .unwrap();

        // A user now changes the setting to allow 5 concurrent downloads (FR-006). Multiple new
        // acquires against the *new* rule set must all succeed without waiting for `held` to be
        // dropped — proving the capacity change took effect for new downloads (FR-006) without
        // retroactively disturbing the one already in flight (FR-016).
        let mut new_permits = Vec::new();
        for _ in 0..4 {
            let permit = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                mgr.acquire("example.com", &wide, &no_cancel()),
            )
            .await
            .expect("new capacity must admit additional concurrent downloads immediately")
            .unwrap();
            new_permits.push(permit);
        }

        drop(held);
        drop(new_permits);
    }

    #[tokio::test]
    async fn acquire_surfaces_matched_pattern_in_permit() {
        let mgr = DownloadManager::new();
        let rules = vec![DomainRule {
            pattern: Some("*.example.com".to_string()),
            max_concurrent: Some(2),
            max_bytes_per_sec: Some(1_048_576),
            description: None,
        }];
        let permit = mgr
            .acquire("cdn.example.com", &rules, &no_cancel())
            .await
            .unwrap();
        assert_eq!(permit.matched_pattern, "*.example.com");
        assert_eq!(permit.max_bytes_per_sec, Some(1_048_576));
    }

    #[tokio::test]
    async fn acquire_returns_asterisk_when_unmanaged() {
        let mgr = DownloadManager::new();
        let permit = mgr
            .acquire("unrelated.com", &[], &no_cancel())
            .await
            .unwrap();
        assert_eq!(permit.matched_pattern, "*");
        assert_eq!(permit.max_bytes_per_sec, None);
    }

    #[tokio::test]
    async fn acquire_is_cancel_safe_while_waiting_for_a_busy_semaphore() {
        let mgr = Arc::new(DownloadManager::new());
        let rules = vec![rule("example.com", 1)];

        // Hold the only permit so a second acquire has to actually wait.
        let held = mgr
            .acquire("example.com", &rules, &no_cancel())
            .await
            .unwrap();

        let cancel = tokio_util::sync::CancellationToken::new();
        let mgr2 = mgr.clone();
        let rules2 = rules.clone();
        let cancel2 = cancel.clone();
        let waiting =
            tokio::spawn(async move { mgr2.acquire("example.com", &rules2, &cancel2).await });

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        cancel.cancel();

        let result = tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
            .await
            .expect("a cancelled acquire must return promptly, not wait for the permit")
            .expect("task must not panic");
        assert!(matches!(
            result,
            Err(crate::download_manager::stream::DownloadError::Cancelled)
        ));

        drop(held);
    }
}

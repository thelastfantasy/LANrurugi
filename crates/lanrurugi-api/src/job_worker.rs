//! Runs a heavy batch job in a child process (032): the same executable's `job-worker` subcommand,
//! which connects to Redis itself, runs the job, and exits — so the job's peak memory, its caches
//! and any crash stay out of the server process, and everything it used goes back to the system
//! when it ends.
//!
//! The server still owns the job: it creates the `JobRegistry` entry, starts the child, and turns
//! the child's output into progress. Protocol, one JSON object per line:
//! - parent → child (stdin): first line the [`Task`]; afterwards `cancel`. A closed stdin (the
//!   parent is gone) cancels too, so a child never outlives its server.
//! - child → parent (stdout): [`Message`]s. Logs go to stderr and are re-logged by the parent.
//!
//! The job logic itself takes a [`JobContext`], built from `AppState` in the server or from the
//! [`Task`] in the child, so both run the same code. `LANRURUGI_JOB_WORKER=0`, or a child that
//! cannot be started, runs the job in the server as before.

#![allow(clippy::disallowed_methods, reason = "resource-owner: subprocess")]

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use lanrurugi_storage::redis::RedisDbs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

use crate::state::{LibraryPaths, Repositories};
use crate::AppState;

/// What a job needs from the process it runs in.
#[derive(Clone)]
pub struct JobContext {
    pub redis: RedisDbs,
    pub repos: Repositories,
    pub library: LibraryPaths,
    pub lifecycle: std::sync::Arc<lanrurugi_library::Library>,
}

impl JobContext {
    pub fn from_state(state: &AppState) -> Self {
        Self {
            redis: state.redis.clone(),
            repos: state.repos.clone(),
            library: state.library.clone(),
            lifecycle: state.lifecycle.clone(),
        }
    }
}

/// The jobs that can run in a child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    IntegrityScan,
    Blake3Backfill,
    FingerprintBackfill,
    DuplicateScan,
    ThumbnailRegen,
}

/// Everything a child needs to run one job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub kind: JobKind,
    #[serde(default)]
    pub params: Value,
    pub redis_url: String,
    pub archive_dir: PathBuf,
    pub thumb_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub temp_dir: PathBuf,
}

/// One line the child writes to stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Message {
    Progress {
        done: usize,
        total: usize,
    },
    /// Overall progress as a fraction, for a job whose phases weigh differently.
    Fraction(f32),
    /// A job's own phase and its count, for a page that shows more than one bar.
    Phase {
        phase: String,
        done: usize,
        total: usize,
    },
    /// Something the server should pass on (the job knows what), e.g. "groups changed".
    Notice(String),
    Heartbeat,
    Result(Value),
    Error(String),
}

/// A progress reporter that moves a `JobRegistry` entry: cheap to clone, so one copy can go to the
/// child's output reader and one to the in-process fallback.
pub fn job_progress(
    state: &AppState,
    job_id: &str,
) -> impl Fn(usize, usize) + Clone + Send + Sync + 'static {
    let jobs = state.jobs.clone();
    let job_id = job_id.to_string();
    move |done: usize, total: usize| {
        let jobs = jobs.clone();
        let job_id = job_id.clone();
        tokio::spawn(async move {
            jobs.set_progress(&job_id, done as f32 / total.max(1) as f32)
                .await
        });
    }
}

/// Adapts a `(done, total)` reporter to [`run_job`]'s message callback.
pub fn on_progress(progress: impl Fn(usize, usize)) -> impl FnMut(Message) {
    move |message| {
        if let Message::Progress { done, total } = message {
            progress(done, total);
        }
    }
}

/// Splits a child's log line (`<timestamp> <LEVEL> <rest>`) into its level and the rest, so the
/// server logs it once, at the same level. A line of another shape is kept whole, as `INFO`.
fn child_log_line(line: &str) -> (&str, &str) {
    let mut parts = line.trim_start().splitn(2, char::is_whitespace);
    let (Some(stamp), Some(rest)) = (parts.next(), parts.next()) else {
        return ("INFO", line);
    };
    if !(stamp.contains('T') && stamp.ends_with('Z')) {
        return ("INFO", line);
    }
    let rest = rest.trim_start();
    let mut parts = rest.splitn(2, char::is_whitespace);
    match (parts.next(), parts.next()) {
        (Some(level @ ("ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE")), Some(text)) => {
            (level, text.trim_start())
        }
        _ => ("INFO", rest),
    }
}

/// How the server can start a child: set once by `serve`. Unset (tests, tools) means every job
/// runs in-process.
#[derive(Debug, Clone)]
pub struct Launch {
    pub redis_url: String,
}

static LAUNCH: OnceLock<Launch> = OnceLock::new();

pub fn set_launch(launch: Launch) {
    let _ = LAUNCH.set(launch);
}

/// No output for this long means the child is stuck: it is killed and the job fails. The child
/// sends a heartbeat every [`HEARTBEAT`], so only a hung child stays silent.
const SILENCE_LIMIT: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(10);

/// Runs one job, in a child process when possible. `on_event` receives each progress, phase and
/// notice message; `in_process` runs the same job here, when a child is disabled or cannot start.
pub async fn run_job<P, F, Fut>(
    state: &AppState,
    kind: JobKind,
    params: Value,
    cancel: &CancellationToken,
    mut on_event: P,
    in_process: F,
) -> Result<Value, String>
where
    P: FnMut(Message),
    F: FnOnce(JobContext) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let disabled = std::env::var("LANRURUGI_JOB_WORKER").is_ok_and(|v| v.trim() == "0");
    let launch = LAUNCH.get().cloned();
    let (Some(launch), false) = (launch, disabled) else {
        return in_process(JobContext::from_state(state)).await;
    };
    let task = Task {
        kind,
        params,
        redis_url: launch.redis_url,
        archive_dir: state.library.archive_dir.clone(),
        thumb_dir: state.library.thumb_dir.clone(),
        cache_dir: state.library.cache_dir.clone(),
        temp_dir: state.library.temp_dir.clone(),
    };
    match run_in_child(&task, cancel, &mut on_event).await {
        Ok(outcome) => outcome,
        Err(spawn_error) => {
            tracing::warn!(?kind, error = %spawn_error, "could not start a job worker; running the job in the server");
            in_process(JobContext::from_state(state)).await
        }
    }
}

/// `Err` only when the child could not be started at all; a child that started and then failed is
/// `Ok(Err(..))`.
async fn run_in_child<P: FnMut(Message)>(
    task: &Task,
    cancel: &CancellationToken,
    on_event: &mut P,
) -> std::io::Result<Result<Value, String>> {
    let exe = std::env::current_exe()?;
    let mut child = tokio::process::Command::new(exe)
        .arg("job-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let kind = task.kind;

    let mut line = serde_json::to_string(task).map_err(std::io::Error::other)?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await?;

    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let (level, text) = child_log_line(&line);
            match level {
                "ERROR" => tracing::error!(target: "job_worker", job = ?kind, "{text}"),
                "WARN" => tracing::warn!(target: "job_worker", job = ?kind, "{text}"),
                "DEBUG" | "TRACE" => tracing::debug!(target: "job_worker", job = ?kind, "{text}"),
                _ => tracing::info!(target: "job_worker", job = ?kind, "{text}"),
            }
        }
    });

    let mut lines = BufReader::new(stdout).lines();
    let mut outcome: Option<Result<Value, String>> = None;
    let mut cancel_sent = false;
    loop {
        tokio::select! {
            next = tokio::time::timeout(SILENCE_LIMIT, lines.next_line()) => match next {
                Err(_) => {
                    let _ = child.kill().await;
                    return Ok(Err(format!("the job worker sent nothing for {} s and was stopped", SILENCE_LIMIT.as_secs())));
                }
                Ok(Ok(Some(raw))) => match serde_json::from_str::<Message>(&raw) {
                    Ok(Message::Heartbeat) => {}
                    Ok(Message::Result(value)) => outcome = Some(Ok(value)),
                    Ok(Message::Error(error)) => outcome = Some(Err(error)),
                    Ok(event) => on_event(event),
                    Err(_) => tracing::debug!(target: "job_worker", "ignored an unreadable line: {raw}"),
                },
                // End of output: the child is exiting.
                Ok(_) => break,
            },
            _ = cancel.cancelled(), if !cancel_sent => {
                cancel_sent = true;
                let _ = stdin.write_all(b"cancel\n").await;
                let _ = stdin.flush().await;
            }
        }
    }
    drop(stdin);
    let status = child.wait().await?;
    Ok(match outcome {
        Some(outcome) => outcome,
        None => Err(format!("the job worker exited without a result ({status})")),
    })
}

/// The `job-worker` subcommand: reads the [`Task`], runs it, reports, exits. Returns the exit code.
pub async fn child_main() -> i32 {
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    let task: Task = match stdin.next_line().await {
        Ok(Some(line)) => match serde_json::from_str(&line) {
            Ok(task) => task,
            Err(e) => {
                emit(&Message::Error(format!("unreadable task: {e}")));
                return 2;
            }
        },
        _ => {
            emit(&Message::Error("no task on stdin".to_string()));
            return 2;
        }
    };
    let redis = match RedisDbs::connect(&task.redis_url) {
        Ok(redis) => redis,
        Err(e) => {
            emit(&Message::Error(format!("could not connect to Redis: {e}")));
            return 1;
        }
    };
    lanrurugi_scanner::fingerprints::set_cache_dir(&task.cache_dir);
    let ctx = JobContext {
        repos: Repositories::new(&redis),
        lifecycle: std::sync::Arc::new(lanrurugi_library::Library::new(
            &redis,
            std::sync::Arc::new(lanrurugi_search::Equivalence::default()),
        )),
        redis,
        library: LibraryPaths {
            archive_dir: task.archive_dir.clone(),
            thumb_dir: task.thumb_dir.clone(),
            cache_dir: task.cache_dir.clone(),
            temp_dir: task.temp_dir.clone(),
            log_dir: None,
        },
    };

    // A `cancel` line, or the parent going away, stops the job at its next batch.
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        loop {
            match stdin.next_line().await {
                Ok(Some(line)) if line.trim() == "cancel" => {
                    stop.cancel();
                }
                Ok(Some(_)) => {}
                _ => {
                    stop.cancel();
                    break;
                }
            }
        }
    });
    tokio::spawn(async {
        let mut tick = tokio::time::interval(HEARTBEAT);
        loop {
            tick.tick().await;
            emit(&Message::Heartbeat);
        }
    });

    let progress = |done: usize, total: usize| emit(&Message::Progress { done, total });
    let report = |message: Message| emit(&message);
    let outcome = match task.kind {
        JobKind::IntegrityScan => {
            crate::integrity_scan::scan_job(&ctx, &cancel, progress, task.params).await
        }
        JobKind::Blake3Backfill => {
            crate::integrity_backfill::backfill_job(&ctx, &cancel, progress, task.params).await
        }
        JobKind::FingerprintBackfill => {
            crate::page_identity_jobs::fingerprint_job(&ctx, &cancel, progress, task.params).await
        }
        JobKind::ThumbnailRegen => {
            crate::archives::regen_thumbnails_job(&ctx, &cancel, progress, task.params).await
        }
        JobKind::DuplicateScan => {
            crate::duplicates::scan_job(&ctx, &cancel, &report, task.params).await
        }
    };
    match outcome {
        Ok(value) => {
            emit(&Message::Result(value));
            0
        }
        Err(e) => {
            emit(&Message::Error(e));
            1
        }
    }
}

/// Writes one message line to stdout. Synchronous and locked, so lines from the heartbeat task
/// never interleave with progress.
fn emit(message: &Message) {
    use std::io::Write;
    if let Ok(mut line) = serde_json::to_vec(message) {
        line.push(b'\n');
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(&line);
        let _ = out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_log_lines_keep_their_level() {
        assert_eq!(
            child_log_line("2026-12-03T11:55:21.945677Z  WARN lanrurugi_api::archives: failed"),
            ("WARN", "lanrurugi_api::archives: failed")
        );
        assert_eq!(
            child_log_line("thread panicked"),
            ("INFO", "thread panicked")
        );
    }

    #[test]
    fn messages_round_trip_as_one_line_each() {
        for message in [
            Message::Progress { done: 3, total: 10 },
            Message::Heartbeat,
            Message::Result(serde_json::json!({"checked": 3})),
            Message::Error("boom".to_string()),
        ] {
            let line = serde_json::to_string(&message).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Message>(&line).unwrap(), message);
        }
    }

    #[test]
    fn a_task_round_trips() {
        let task = Task {
            kind: JobKind::IntegrityScan,
            params: Value::Null,
            redis_url: "redis://127.0.0.1:6379".into(),
            archive_dir: "/lib".into(),
            thumb_dir: "/thumb".into(),
            cache_dir: "/cache".into(),
            temp_dir: "/temp".into(),
        };
        let back: Task = serde_json::from_str(&serde_json::to_string(&task).unwrap()).unwrap();
        assert_eq!(back.kind, JobKind::IntegrityScan);
        assert_eq!(back.archive_dir, PathBuf::from("/lib"));
    }
}

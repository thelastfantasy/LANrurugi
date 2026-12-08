//! Cron check-ins for the tracker's Monitors page.
//!
//! Every long-lived scheduled loop in this process (queue sweep, subscription scheduler, share
//! republisher, stale-rename sweeper, …) reports one check-in per tick. Without these the tracker's
//! Crons page has nothing to plot: a monitor only appears once a check-in names it, and "the job
//! stopped running" is exactly the failure mode an in-process timer cannot report about itself.
//!
//! A check-in is an ordinary Sentry envelope item, so it rides the same transport and forwarding
//! window as everything else — no separate credentials, no second HTTP client.

use std::time::Duration;

/// Reports one run of a scheduled job.
///
/// `slug` is the monitor's identity on the tracker (`lanrurugi-queue-sweep`, …), `status` is `"ok"`
/// or `"error"`, `elapsed` is that run's own duration, and `interval_minutes` is the job's own
/// period — it travels with **every** check-in as `monitor_config`, because the tracker only
/// creates a monitor from a check-in that carries a schedule (verified live 2026-11-01: a
/// check-in without one is accepted with a 200 and creates nothing).
pub fn check_in(slug: &str, status: &str, elapsed: Duration, interval_minutes: u64) {
    // Built by hand rather than through the SDK: `sentry` 0.49 has no `capture_check_in`, and the
    // envelope format is three JSON lines (header, item header, payload).
    let check_in_id = uuid_like_id();
    let payload = serde_json::json!({
        "check_in_id": check_in_id,
        "monitor_slug": slug,
        "status": status,
        "duration": elapsed.as_secs_f64(),
        "environment": crate::version::deployment().environment,
        "release": crate::version::deployment().release,
        "monitor_config": {
            "schedule": { "type": "interval", "value": interval_minutes, "unit": "minute" },
            // One missed run is worth knowing about, and one good run is enough to clear it.
            "checkin_margin": interval_minutes.min(15),
            "max_runtime": (interval_minutes * 2).max(5),
            "failure_issue_threshold": 1,
            "recovery_threshold": 1,
        },
    });
    let header = serde_json::json!({
        "event_id": event_id(),
        "sent_at": jiff::Timestamp::now().to_string(),
    });
    let item = serde_json::json!({ "type": "check_in" });
    let body = format!("{header}\n{item}\n{payload}\n");
    forward(&body);
}

fn forward(body: &str) {
    // A monitor expects a check-in every interval, forever. A forwarding *window* only lets them
    // through for a while: the monitor it creates then reports a missed run every interval after
    // the window closes (thousands of false "Cron failure" events from a beta whose window had
    // long shut). So check-ins go out only where forwarding is continuous.
    if !super::forward::always_forward() {
        return;
    }
    let Some(state) = super::CAPTURE_STATE.get().cloned() else {
        return;
    };
    let body = body.to_owned();
    super::spawn_capture(async move {
        crate::diagnostics::forward::forward_envelope(&state, body.as_bytes()).await;
    });
}

/// A real UUID (v4), used both for the envelope header's `event_id` and for `check_in_id`.
///
/// It has to be a *conforming* UUID, not merely 32 hex characters: a check-in whose id is not a
/// UUID makes the tracker synthesise one of its own for the stored row (measured 2026-11-01: our
/// dashless id came back as `00000000-0000-0000-18e3-…`, whose version nibble is `0`), and the
/// dashboard validates that column as a UUID — so the Crons page failed with "the API returned data
/// this dashboard cannot parse" for every monitor that had a check-in. Sending a proper v4 id keeps
/// the stored row's id valid.
fn uuid_like_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The same id without dashes, which is what an envelope header's `event_id` expects.
fn event_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

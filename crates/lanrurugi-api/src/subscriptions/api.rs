//! HTTP surface for subscriptions and the reservation list
//! (`specs/010-subscription-orchestrator/contracts/subscription-api.md`).
//!
//! Every path here is additive and sits outside the legacy path set, so no existing contract
//! changes (constitution Principle II).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::json;

use lanrurugi_storage::subscriptions::{
    CreditPolicy, Criteria, CycleOutcome, Filters, ReservationStatus, ScanWindow,
    SourceChangePolicy, SourceRemovalPolicy, Subscription, SubscriptionState, MAX_SCAN_DAYS,
    MAX_SCAN_PAGES,
};

use futures_util::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

use crate::common::{error, not_found};

use super::ai_condition;
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/subscriptions", get(list).post(create))
        .route("/subscriptions/stream", get(stream_progress))
        .route("/subscriptions/sources", get(list_sources))
        // Registered before the `{id}` routes so the literal segments are unambiguous to read, even
        // though the router would prefer them anyway.
        .route("/subscriptions/pending", get(list_pending))
        .route("/subscriptions/pending/approve", post(approve_pending))
        .route("/subscriptions/pending/dismiss", post(dismiss_pending))
        // Before the `{id}` routes, like the pending ones above: Axum prefers a literal segment
        // anyway, but keeping them together makes it visible which paths are not ids.
        .route("/subscriptions/preview", post(preview_draft))
        .route("/subscriptions/preview/judge", post(preview_judge))
        .route("/subscriptions/condition/ai", post(ai_condition::generate))
        .route("/subscriptions/condition/parse", post(ai_condition::parse))
        .route(
            "/subscriptions/{id}",
            get(detail).put(update).delete(remove),
        )
        .route("/subscriptions/{id}/enable", post(enable))
        .route("/subscriptions/{id}/disable", post(disable))
        .route("/subscriptions/{id}/resume", post(resume))
        .route("/subscriptions/{id}/preview", post(preview))
        .route("/subscriptions/{id}/check", post(check_now))
        .route("/subscriptions/{id}/forget", post(forget_seen))
        .route("/subscriptions/{id}/block", post(block_sources))
        .route("/subscriptions/{id}/unskip", post(unskip_sources))
        .route(
            "/subscriptions/{id}/approve-pending",
            post(approve_all_pending),
        )
        .route("/subscriptions/tracking", get(tracking_for))
        .route("/subscriptions/history", get(combined_history))
        .route("/subscriptions/blocked", get(blocked_works))
        .route("/reservations", get(list_reservations))
        .route("/reservations/{id}/discard", post(discard_reservation))
        .route("/reservations/{id}/retry", post(retry_reservation))
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionBody {
    pub name: String,
    pub source: String,
    #[serde(default)]
    pub criteria: Criteria,
    /// How far each check looks into the listing. Omitted means the historical four pages.
    #[serde(default)]
    pub scan: ScanWindow,
    #[serde(default)]
    pub filters: Filters,
    pub interval_secs: u64,
    #[serde(default)]
    pub target_category: Option<String>,
    /// Extra tags to merge onto every archive this subscription downloads, in addition to any
    /// metadata plugin's own tags. The backend deduplicates these against the archive's existing
    /// tags when applying them.
    #[serde(default)]
    pub metadata_tags: Vec<String>,
    #[serde(default = "default_true")]
    pub enrich_metadata: bool,
    #[serde(default)]
    pub auto_download: bool,
    #[serde(default)]
    pub credit_policy: CreditPolicy,
    /// What to do when a tracked work's title or tags change at the source. Defaults to the least
    /// destructive option (FR-012c).
    /// Whether it starts enabled. Defaults to on, which is what creating one usually means — but a
    /// rule can also be written now and switched on once its preview looks right.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Cookies/headers for a source whose login plugin is missing. Optional, and empty by default.
    #[serde(default)]
    pub credentials: lanrurugi_storage::subscriptions::Credentials,
    #[serde(default)]
    pub on_source_changed: SourceChangePolicy,
    /// What to do when a tracked work disappears from the listing. No variant deletes a held
    /// archive (FR-012d).
    #[serde(default)]
    pub on_source_removed: SourceRemovalPolicy,
    /// What to do with a matching work the source has withdrawn (E-Hentai's "expunged").
    #[serde(default)]
    pub on_withdrawn: lanrurugi_storage::subscriptions::WithdrawnPolicy,
}

fn default_true() -> bool {
    true
}

/// Reads a source extension's declared interval floor, if it declares one.
///
/// `None` means the source offered no guidance, in which case the user's choice stands unchanged
/// (FR-004c) — absence of advice is not a reason to impose a number of our own.
async fn declared_minimum_interval(state: &AppState, source: &str) -> Option<u64> {
    state
        .plugins
        .plugin_options(source)
        .await
        .ok()
        .flatten()
        .and_then(|o| o.check_interval)
        .map(|i| i.minimum_secs)
}

/// Whether this source can back a subscription at all (FR-002b).
async fn offers_discovery(state: &AppState, source: &str) -> bool {
    state
        .plugins
        .plugin_introspect(source)
        .await
        .map(|i| i.exports_discover)
        .unwrap_or(false)
}

/// Validates a submitted subscription against its source.
///
/// Both failures **refuse with a stated reason** rather than quietly adjusting the input. A silently
/// raised interval would leave the user believing checks happen more often than they do, and
/// misreading every later result; a silently accepted source with no discovery would look fine until
/// its first scheduled check failed, hours later and unattended.
// The `Err` type is axum's `Response` — the shape this module's own error helper produces
// and its callers return directly — so boxing it would ripple through every `?` here for
// no gain on a path that has already failed.
#[allow(clippy::result_large_err)]
async fn validate(state: &AppState, body: &SubscriptionBody) -> Result<(), Response> {
    if !offers_discovery(state, &body.source).await {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "create_subscription",
            format!(
                "The source {:?} cannot discover new works, so it cannot back a subscription.",
                body.source
            ),
        ));
    }
    match body.scan {
        ScanWindow::Pages { pages } if pages == 0 || pages > MAX_SCAN_PAGES => {
            return Err(error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "create_subscription",
                format!(
                    "A page-window scan may read 1–{MAX_SCAN_PAGES} pages; {pages} is outside that range."
                ),
            ));
        }
        ScanWindow::Days { days } if days == 0 || days > MAX_SCAN_DAYS => {
            return Err(error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "create_subscription",
                format!(
                    "A time-window scan may look back 1–{MAX_SCAN_DAYS} days; {days} is outside that range."
                ),
            ));
        }
        _ => {}
    }
    if let Some(minimum) = declared_minimum_interval(state, &body.source).await
        && body.interval_secs < minimum
    {
        return Err(error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "create_subscription",
                format!(
                    "This source asks for at least {minimum} seconds between checks; {} is too frequent.",
                    body.interval_secs
                ),
            ));
    }
    Ok(())
}

use lanrurugi_core::clock::now_secs;

async fn list(State(state): State<AppState>) -> Response {
    match state.subscriptions.list_all().await {
        Ok(items) => axum::Json(json!({ "subscriptions": items })).into_response_owned(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "list_subscriptions",
            e.to_string(),
        ),
    }
}

/// Which sources can back a subscription, with their interval bounds — so the UI can offer only
/// viable sources and show the bounds *before* the user submits, rather than teaching them the
/// rules through a rejection.
async fn list_sources(State(state): State<AppState>) -> Response {
    let namespaces = crate::plugins::discover_namespaces(&state.plugins_dir).await;
    let mut sources = Vec::new();
    for ns in namespaces {
        if !offers_discovery(&state, &ns).await {
            continue;
        }
        let interval = state
            .plugins
            .plugin_options(&ns)
            .await
            .ok()
            .flatten()
            .and_then(|o| o.check_interval);
        // Which fields this source populates, so the form offers filters only over fields that will
        // actually be there (FR-011a). Derived, never stored per subscription — a stored copy would be
        // a second separately-derived answer to the same question.
        let candidate_fields = state
            .plugins
            .plugin_introspect(&ns)
            .await
            .map(|i| i.candidate_fields)
            .unwrap_or_default();
        // Which login and download plugin this source would actually use. Resolved rather than
        // merely declared: an extension names a `login_from` namespace, and whether anything installed
        // answers to it is the part worth showing — a missing one degrades silently to a signed-out
        // check, which returns a smaller listing rather than an error.
        let info = state.plugins.plugin_info(&ns).await.ok();
        let login = match info.as_ref().and_then(|i| i.login_from.as_ref()) {
            Some(declared) => {
                match crate::plugins::resolve_declared_namespace(&state, declared).await {
                    Some((resolved, _)) => json!({ "declared": declared, "resolved": resolved }),
                    None => json!({ "declared": declared, "resolved": null }),
                }
            }
            None => serde_json::Value::Null,
        };

        // The download plugin is chosen per URL at download time, so the best that can be said here is
        // which one matches the source's own domain. Download-kind plugins only, and by domain rather
        // than by URL: login/metadata/discovery plugins declare the same domains, so an unfiltered
        // lookup could name one of those as "the download plugin this source uses".
        let download = match info.as_ref().and_then(|i| i.domain_match.first()) {
            Some(domain) => crate::plugins::resolve_download_plugin_for_domain(&state, domain)
                .await
                .map(|(resolved, _)| serde_json::Value::String(resolved))
                .unwrap_or(serde_json::Value::Null),
            None => serde_json::Value::Null,
        };

        sources.push(json!({
            "namespace": ns,
            "login_plugin": login,
            "download_plugin": download,
            "suggested_secs": interval.as_ref().map(|i| i.suggested_secs),
            "minimum_secs": interval.as_ref().map(|i| i.minimum_secs),
            "description": interval.as_ref().map(|i| i.description.clone()),
            "candidate_fields": candidate_fields,
        }));
    }
    axum::Json(json!({ "sources": sources })).into_response_owned()
}

async fn create(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<SubscriptionBody>,
) -> Response {
    if let Err(resp) = validate(&state, &body).await {
        return resp;
    }
    let subscription = Subscription {
        id: uuid::Uuid::new_v4().to_string(),
        name: body.name,
        source: body.source,
        criteria: body.criteria,
        scan: body.scan,
        filters: body.filters,
        interval_secs: body.interval_secs,
        target_category: body.target_category,
        metadata_tags: body.metadata_tags,
        enrich_metadata: body.enrich_metadata,
        auto_download: body.auto_download,
        credit_policy: body.credit_policy,
        credentials: body.credentials,
        on_source_changed: body.on_source_changed,
        on_source_removed: body.on_source_removed,
        on_withdrawn: body.on_withdrawn,
        state: if body.enabled {
            SubscriptionState::Enabled
        } else {
            SubscriptionState::Disabled
        },
        last_checked_at: None,
        created_at: now_secs(),
        // Starts the settle window: a rule saved a moment ago is the one most likely to be wrong.
        settings_changed_at: Some(now_secs()),
    };
    match state.subscriptions.create_or_replace(&subscription).await {
        Ok(()) => axum::Json(json!({ "subscription": subscription })).into_response_owned(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "create_subscription",
            e.to_string(),
        ),
    }
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.subscriptions.get(&id).await {
        Ok(Some(s)) => {
            let mut cycles = state
                .subscriptions
                .recent_cycles(&id, 20)
                .await
                .unwrap_or_default();
            // A summary stores no rows; they are rebuilt here so the history view is unchanged.
            if cycles.iter().any(|c| c.seq.is_some()) {
                let snapshot = state.subscriptions.snapshot(&id).await.unwrap_or_default();
                for cycle in &mut cycles {
                    if let Some(seq) = cycle.seq {
                        cycle.candidates = super::snapshot::records_at(&snapshot, seq);
                    }
                }
            }
            axum::Json(json!({ "subscription": s, "cycles": cycles })).into_response_owned()
        }
        Ok(None) => not_found("get_subscription", format!("{id} does not exist.")),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_subscription",
            e.to_string(),
        ),
    }
}

async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<SubscriptionBody>,
) -> Response {
    if let Err(resp) = validate(&state, &body).await {
        return resp;
    }
    let edited = state.subscriptions.update(&id, |existing| {
        *existing = Subscription {
            name: body.name,
            source: body.source,
            criteria: body.criteria,
            scan: body.scan,
            filters: body.filters,
            interval_secs: body.interval_secs,
            target_category: body.target_category,
            metadata_tags: body.metadata_tags,
            enrich_metadata: body.enrich_metadata,
            auto_download: body.auto_download,
            credit_policy: body.credit_policy,
            credentials: body.credentials,
            on_source_changed: body.on_source_changed,
            on_source_removed: body.on_source_removed,
            on_withdrawn: body.on_withdrawn,
            // Restarts the settle window on every edit, not only on creation: changing a rule is as
            // likely to be a mistake as writing one, and the check that follows is just as unattended.
            settings_changed_at: Some(now_secs()),
            ..existing.clone()
        };
    });
    match edited.await {
        Ok(None) => not_found("update_subscription", format!("{id} does not exist.")),
        Ok(Some(updated)) => axum::Json(json!({ "subscription": updated })).into_response_owned(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "update_subscription",
            e.to_string(),
        ),
    }
}

async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.subscriptions.delete(&id).await {
        Ok(()) => axum::Json(json!({ "operation": "delete_subscription", "success": 1 }))
            .into_response_owned(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "delete_subscription",
            e.to_string(),
        ),
    }
}

async fn set_state(state: &AppState, id: &str, new_state: SubscriptionState, op: &str) -> Response {
    match state
        .subscriptions
        .update(id, |s| s.state = new_state)
        .await
    {
        Ok(Some(s)) => axum::Json(json!({ "subscription": s })).into_response_owned(),
        Ok(None) => not_found(op, format!("{id} does not exist.")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, op, e.to_string()),
    }
}

async fn enable(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    set_state(
        &state,
        &id,
        SubscriptionState::Enabled,
        "enable_subscription",
    )
    .await
}

async fn disable(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    set_state(
        &state,
        &id,
        SubscriptionState::Disabled,
        "disable_subscription",
    )
    .await
}

/// Clears a system-applied pause. Distinct from `enable`, because a paused subscription was stopped
/// *by the system* and owes the user an explanation — resuming is the user answering it.
async fn resume(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    set_state(
        &state,
        &id,
        SubscriptionState::Enabled,
        "resume_subscription",
    )
    .await
}

/// Every work the user has explicitly blocked, newest first, across all subscriptions.
///
/// Its own endpoint rather than a filter over the history: a block is an *answer* — the user said no
/// to this work — and the history is a log of decisions that keeps being rewritten by later cycles
/// (a work queued and then catalogued reads `already_held` in every record). Only the block list
/// stays exactly as the user left it, which is what makes it worth showing on its own and undoing
/// from there.
async fn blocked_works(State(state): State<AppState>) -> Response {
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "blocked_works",
            "could not read subscriptions",
        );
    };

    let mut entries: Vec<serde_json::Value> = Vec::new();
    for subscription in &subscriptions {
        let Ok(blocked) = state.subscriptions.blocked_all(&subscription.id).await else {
            continue;
        };
        for (source, at) in blocked {
            entries.push(json!({
                "subscription_id": subscription.id,
                "subscription_name": subscription.name,
                "source_url": source,
                "blocked_at": at,
            }));
        }
    }

    entries.sort_by_key(|e| std::cmp::Reverse(e["blocked_at"].as_i64().unwrap_or(0)));
    axum::Json(json!({ "blocked": entries })).into_response_owned()
}

/// Every subscription's recent candidates, newest publication first, as one stream.
///
/// Per-subscription history already exists, but it answers "what did *this* rule do" — the question
/// actually asked is usually the other one: what has arrived lately, and why did something expected
/// not. That needs the subscriptions interleaved rather than read one at a time.
async fn combined_history(
    State(state): State<AppState>,
    Query(params): Query<HistoryQuery>,
) -> Response {
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "subscription_history",
            "could not read subscriptions",
        );
    };

    // What became of the works this subscription queued. A cycle records the *decision* — "queued" —
    // and nothing afterwards updates it, so a download that then failed still reads as queued unless
    // the queue itself is consulted. Joined here rather than copied into the cycle record, which
    // would be a second copy of a state that keeps changing.
    let queue = state.download_queue.list_all().await.unwrap_or_default();
    let outcome_by_source: std::collections::HashMap<String, serde_json::Value> = queue
        .iter()
        .filter(|item| item.subscription_id.is_some())
        .map(|item| {
            (
                crate::plugins::trim_url(&item.url),
                json!({
                    "id": item.id,
                    "state": item.state,
                    "error": item.error,
                    // Restartable states (`is_startable`'s own set), and only when the failure is one
                    // a second attempt could change: "already in the library" is not.
                    "can_retry": matches!(
                        item.state,
                        lanrurugi_storage::download_queue::DownloadQueueState::Error
                            | lanrurugi_storage::download_queue::DownloadQueueState::Cancelled
                    ) && item.error.as_ref().is_none_or(|e| e.retryable()),
                }),
            )
        })
        .collect();

    // What the library says became of these works. A cycle's verdict stops being the whole truth the
    // moment the work is handled, and nothing rewrites it afterwards, so a deleted work would go on
    // reading "queued" for ever. Two records say otherwise: the recycle bin (deleted after it was
    // catalogued, and silent again once restored) and the delete records the queue writes (thrown
    // away before it ever arrived).
    let recycled_by_source = recycled_sources(&state).await;
    let mut deleted_by_source: std::collections::HashMap<(String, String), i64> =
        Default::default();
    // Library deletions this subscription recorded: what keeps a row "deleted" once the recycle bin
    // no longer holds the archive.
    let mut library_deleted_by_source: std::collections::HashMap<(String, String), i64> =
        Default::default();
    // What this subscription actually accepted. Read from its own record rather than inferred from
    // the queue: a finished queue row is swept once its retention passes, so inferring would let a
    // row leave the accepted tab for a reason that is not expiry.
    let mut accepted_by_source: std::collections::HashSet<(String, String)> = Default::default();
    for subscription in &subscriptions {
        for (source, at) in state
            .subscriptions
            .deleted_all(&subscription.id)
            .await
            .unwrap_or_default()
        {
            deleted_by_source.insert((subscription.id.clone(), source), at);
        }
        for (source, at) in state
            .subscriptions
            .library_deleted_all(&subscription.id)
            .await
            .unwrap_or_default()
        {
            library_deleted_by_source.insert((subscription.id.clone(), source), at / 1000);
        }
        for (source, _) in state
            .subscriptions
            .accepted_all(&subscription.id)
            .await
            .unwrap_or_default()
        {
            accepted_by_source.insert((subscription.id.clone(), source));
        }
    }

    // Per subscription, because that is how cycles are stored; merged afterwards by time.
    let mut entries: Vec<serde_json::Value> = Vec::new();
    // Every subscription's skips, kept for after the merge: one whose check aged out of the history
    // is listed from its own record.
    let mut skipped_works: Vec<(
        String,
        String,
        String,
        lanrurugi_storage::subscriptions::SkippedWork,
    )> = Vec::new();
    // Works the retained history shows this subscription queued at some point — the acceptance
    // evidence for rows recorded before the accepted list existed (see `accepted_key`).
    let mut queued_in_history: std::collections::HashSet<(String, String)> = Default::default();
    for subscription in &subscriptions {
        let cycles = state
            .subscriptions
            .recent_cycles(&subscription.id, CYCLES_PER_SUBSCRIPTION)
            .await
            .unwrap_or_default();
        for cycle in &cycles {
            for record in &cycle.candidates {
                if matches!(
                    record.verdict,
                    lanrurugi_storage::subscriptions::CandidateVerdict::Queued
                ) {
                    queued_in_history.insert((subscription.id.clone(), record.source_url.clone()));
                }
            }
        }
        // A cycle's "awaiting approval" is never rewritten once answered, so a skipped work would
        // still read as waiting (and as accepted). The skip record says what actually happened.
        let skipped = state
            .subscriptions
            .skipped_all(&subscription.id)
            .await
            .unwrap_or_default();
        for (source, work) in &skipped {
            skipped_works.push((
                subscription.id.clone(),
                subscription.name.clone(),
                source.clone(),
                work.clone(),
            ));
        }
        // Summaries carry no rows: each work's latest verdict comes from the snapshot instead, which
        // is the same "newest record per work" this view keeps anyway.
        let outcome_by_seq: std::collections::HashMap<u64, &CycleOutcome> = cycles
            .iter()
            .filter_map(|c| c.seq.map(|seq| (seq, &c.outcome)))
            .collect();
        if !outcome_by_seq.is_empty() {
            let snapshot = state
                .subscriptions
                .snapshot(&subscription.id)
                .await
                .unwrap_or_default();
            for entry in snapshot.values() {
                if entry.runs.iter().any(|run| {
                    matches!(
                        run.verdict,
                        lanrurugi_storage::subscriptions::CandidateVerdict::Queued
                    )
                }) {
                    queued_in_history.insert((subscription.id.clone(), entry.source.clone()));
                }
                // Older than every kept summary: past what this history covers, as a full-detail
                // cycle that rolled off the list used to be.
                let Some((last, outcome)) = entry
                    .runs
                    .last()
                    .and_then(|run| outcome_by_seq.get(&run.to_seq).map(|o| (run, *o)))
                else {
                    continue;
                };
                let Some(record) = super::snapshot::record_at(entry, last.to_seq) else {
                    continue;
                };
                entries.push(json!({
                    "skipped": skipped.contains_key(&record.source_url),
                    "subscription_id": subscription.id,
                    "subscription_name": subscription.name,
                    "checked_at": entry.last_verdict_at.unwrap_or(entry.last_seen_at),
                    "outcome": outcome,
                    "download": outcome_by_source.get(&record.source_url),
                    "candidate": record,
                }));
            }
        }
        for cycle in cycles.iter().filter(|c| c.seq.is_none()) {
            for record in &cycle.candidates {
                entries.push(json!({
                    "skipped": skipped.contains_key(&record.source_url),
                    "subscription_id": subscription.id,
                    "subscription_name": subscription.name,
                    "checked_at": cycle.finished_at,
                    "outcome": cycle.outcome,
                    "candidate": record,
                    // Absent for anything never queued — rejected, still waiting, already held.
                    "download": outcome_by_source.get(&record.source_url),
                }));
            }
        }
    }

    entries.sort_by_key(|e| std::cmp::Reverse(e["checked_at"].as_i64().unwrap_or(0)));

    // One row per work per subscription, newest cycle first: the same listing is read every cycle, so
    // without this a single cycle's 400 records fill the window on their own and the reader sees less
    // than one check — which is how a "queued" row from an older cycle could vanish entirely. The
    // newest record is the one that describes the work's current state; a cycle's own verdicts are
    // still what they are, and `download` carries what became of the decision.
    let mut seen: std::collections::HashSet<(String, String)> = Default::default();
    entries.retain(|e| {
        let key = (
            e["subscription_id"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            e["candidate"]["source_url"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        );
        seen.insert(key)
    });

    for (subscription_id, name, source, work) in skipped_works {
        if !seen.insert((subscription_id.clone(), source.clone())) {
            continue;
        }
        entries.push(json!({
            "subscription_id": subscription_id,
            "subscription_name": name,
            "checked_at": work.at / 1000,
            "outcome": "completed",
            "candidate": {
                "source_url": source,
                "title": work.title,
                "verdict": { "verdict": "awaiting_approval" },
            },
            "skipped": true,
            "download": outcome_by_source.get(&source),
        }));
    }

    // A queued work whose cycle has aged out of the history is still the subscription's doing, and
    // the queue still holds it: listed from the queue record so "accepted" never loses it.
    for item in queue.iter() {
        let Some(subscription_id) = &item.subscription_id else {
            continue;
        };
        let source = crate::plugins::trim_url(&item.url);
        if !seen.insert((subscription_id.clone(), source.clone())) {
            continue;
        }
        let name = subscriptions
            .iter()
            .find(|s| &s.id == subscription_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let mut candidate = json!({ "source_url": source, "verdict": { "verdict": "queued" } });
        if let Some(title) = &item.title {
            candidate["title"] = json!({ "origin": title });
        }
        entries.push(json!({
            "subscription_id": subscription_id,
            "subscription_name": name,
            "checked_at": item.created_at / 1000,
            "outcome": "completed",
            "candidate": candidate,
            "download": outcome_by_source.get(&source),
        }));
    }
    for entry in entries.iter_mut() {
        let subscription_id = entry["subscription_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let Some(source) = entry["candidate"]["source_url"]
            .as_str()
            .map(str::to_string)
        else {
            continue;
        };
        let recycled = recycled_by_source.get(&source).copied().max(
            library_deleted_by_source
                .get(&(subscription_id.clone(), source.clone()))
                .copied(),
        );
        let from_queue = deleted_by_source
            .get(&(subscription_id, source))
            .map(|at| at / 1000);
        // Whichever happened last is what the row is about.
        let deleted = match (recycled, from_queue) {
            (Some(bin), Some(queue)) if bin >= queue => Some((bin, "recycled")),
            (Some(_), Some(queue)) => Some((queue, "queue")),
            (Some(bin), None) => Some((bin, "recycled")),
            (None, Some(queue)) => Some((queue, "queue")),
            (None, None) => None,
        };
        if let Some((at, kind)) = deleted {
            entry["deleted"] = json!({ "at": at, "kind": kind });
        }
    }
    // The library itself, read for two things a row cannot answer on its own: whether the work is
    // still held (the queue's finished rows are swept after `download_queue_retention_days` and a
    // deleted one leaves nothing behind, which is how a work sitting in the library came to read
    // "added to the download queue"), and when it entered the library — the time a catalogued row is
    // actually about, and the one the reader asked to see. It is one scan of the library's tags, so
    // it runs once per request rather than only for the rows the queue cannot speak for.
    let held_by_source = match state.repos.archives.held_sources().await {
        Ok(sources) => sources,
        Err(e) => {
            tracing::warn!(error = %e, "could not read the library's sources");
            Default::default()
        }
    };
    for entry in entries.iter_mut() {
        let subscription_id = entry["subscription_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let Some(source) = entry["candidate"]["source_url"]
            .as_str()
            .map(str::to_string)
        else {
            continue;
        };
        // "Accepted" is a membership question with one answer, not a view of the current state: the
        // tab keeps a row until its record expires. The record is the evidence, and the queue's own
        // record counts too — a row queued before the record existed is still accepted.
        let queued = entry["candidate"]["verdict"]["verdict"].as_str() == Some("queued");
        if accepted_by_source.contains(&(subscription_id.clone(), source.clone()))
            || queued_in_history.contains(&(subscription_id, source.clone()))
            || queued
            || !entry["download"].is_null()
            || !entry["deleted"].is_null()
        {
            entry["accepted"] = json!(true);
        }
        let Some(held) = held_by_source.get(&source) else {
            continue;
        };
        // The library's own record of the arrival, for any row whose work it holds — a row the queue
        // is still reporting on included: that the download finished is not when the work entered
        // the library.
        if let Some(added_at) = held.added_at {
            entry["added_at"] = json!(added_at);
        }
        // `held` itself is only the fallback verdict for a row the queue no longer speaks for.
        if entry["download"].is_null() && entry["deleted"].is_null() {
            entry["held"] = json!(true);
        }
    }
    // Two orders: the window is cut by recency of the event, then the rows are presented by
    // publication time. Sorting by publication first would let a work accepted today fall outside
    // `limit` in favour of newer publications that were merely listed.
    entries.sort_by_key(|e| std::cmp::Reverse(e["checked_at"].as_i64().unwrap_or(0)));
    let limit = params.limit.unwrap_or(1000).min(1000);
    entries.truncate(limit);

    // One check gives every work it accepted the same `checked_at`, so the sort above leaves those
    // rows in whatever order the snapshot HashMap iterated — a different order on every request,
    // which made the list appear to shuffle. Publication order is the one a reader expects; the
    // source URL makes it total, so the same data always reads the same way.
    sort_newest_publication_first(&mut entries);

    axum::Json(json!({ "history": entries })).into_response_owned()
}

/// Orders history rows for display: newest publication first; rows with no publication time (a
/// source that exposes none, or one known only from the download queue) last.
///
/// The remaining keys are what make the order total. Without them, rows a single check stamped with
/// the same `checked_at` keep the snapshot `HashMap`'s iteration order, which differs per request —
/// the list visibly reshuffling between two reads of identical data.
fn sort_newest_publication_first(entries: &mut [serde_json::Value]) {
    fn posted(e: &serde_json::Value) -> Option<i64> {
        e["candidate"]["posted_at"].as_i64()
    }
    fn checked(e: &serde_json::Value) -> i64 {
        e["checked_at"].as_i64().unwrap_or(0)
    }
    fn source(e: &serde_json::Value) -> &str {
        e["candidate"]["source_url"].as_str().unwrap_or_default()
    }
    entries.sort_by(|a, b| {
        posted(b)
            .cmp(&posted(a))
            .then_with(|| checked(b).cmp(&checked(a)))
            .then_with(|| source(a).cmp(source(b)))
    });
}

/// The works still in the recycle bin, by trimmed source URL → when it was deleted (epoch seconds).
///
/// Reads the bin itself rather than a copy: restoring an archive makes the bin entry disappear, which
/// is exactly when the "deleted" label should stop being shown.
async fn recycled_sources(state: &AppState) -> std::collections::HashMap<String, i64> {
    let Ok(entries) =
        lanrurugi_storage::recycle::RecycleRepository::new(state.redis.archive.clone())
            .list()
            .await
    else {
        return Default::default();
    };
    entries
        .into_iter()
        .filter_map(|entry| {
            // `primary_source` is the archive record's own field and is *absent* on records written
            // before it existed — the `source:` tag is what those carry, so fall back to it rather
            // than letting a deleted work silently vanish from the history.
            let source = entry
                .snapshot
                .primary_source
                .clone()
                .or_else(|| source_from_tags(&entry.snapshot.tags))?;
            Some((crate::plugins::trim_url(&source), entry.deleted_at))
        })
        .collect()
}

/// An archive's source as subscription records key it: its `primary_source`, else its `source:` tag.
pub(crate) fn archive_source(primary_source: Option<&str>, tags: &str) -> Option<String> {
    primary_source
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| source_from_tags(tags))
        .map(|source| crate::plugins::trim_url(&source))
}

/// An archive a subscription brought in was deleted from the library: mark its history row, for
/// every subscription that has seen the work, so the row keeps reading "deleted" after the recycle
/// bin is emptied (see `library_deleted_key`). Best effort — a failure only loses that status.
pub(crate) async fn record_library_deletion(state: &AppState, source: &str) {
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return;
    };
    let sources = [source.to_string()];
    for subscription in subscriptions {
        if !state
            .subscriptions
            .is_seen(&subscription.id, source)
            .await
            .unwrap_or(false)
        {
            continue;
        }
        if let Err(e) = state
            .subscriptions
            .mark_library_deleted(&subscription.id, &sources)
            .await
        {
            tracing::warn!(subscription_id = %subscription.id, error = %e, "could not record a library deletion");
        }
    }
}

/// The archive was restored from the recycle bin: its rows are no longer "deleted".
pub(crate) async fn clear_library_deletion(state: &AppState, source: &str) {
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return;
    };
    let sources = [source.to_string()];
    for subscription in subscriptions {
        if let Err(e) = state
            .subscriptions
            .forget_library_deleted(&subscription.id, &sources)
            .await
        {
            tracing::warn!(subscription_id = %subscription.id, error = %e, "could not clear a library deletion");
        }
    }
}

/// The first `source:` tag in a comma-separated tag string, if any.
fn source_from_tags(tags: &str) -> Option<String> {
    tags.split(',')
        .find_map(|tag| {
            tag.trim()
                .strip_prefix("source:")
                .map(|source| source.trim().to_string())
        })
        .filter(|source| !source.is_empty())
}

/// How many cycles to read per subscription before merging: every kept one. Summaries are small, and
/// at most a few older full-detail cycles remain after the upgrade trims them.
const CYCLES_PER_SUBSCRIPTION: isize = lanrurugi_storage::subscriptions::CYCLE_HISTORY_LIMIT;

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    limit: Option<usize>,
}

/// Which subscriptions have already handled a given work, by its source URL.
///
/// Asked before deleting an archive, so the delete flow only offers "stop this coming back" for an
/// archive a subscription actually brought in — offering it for a hand-uploaded file would be an
/// option with no effect, which is worse than no option at all.
async fn tracking_for(
    State(state): State<AppState>,
    Query(params): Query<TrackingQuery>,
) -> Response {
    let source = crate::plugins::trim_url(&params.source);
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "subscription_tracking",
            "could not read subscriptions",
        );
    };

    let mut tracking = Vec::new();
    for subscription in subscriptions {
        if state
            .subscriptions
            .is_seen(&subscription.id, &source)
            .await
            .unwrap_or(false)
        {
            tracking.push(json!({ "id": subscription.id, "name": subscription.name }));
        }
    }
    axum::Json(json!({ "tracking": tracking })).into_response_owned()
}

#[derive(Debug, Deserialize)]
struct TrackingQuery {
    source: String,
}

/// Makes a subscription reconsider works it has already handled.
///
/// Being seen is otherwise permanent, which is correct for the ordinary case — a work the user
/// deleted on purpose must not come back on the next check. But two situations need it undone: a
/// deletion made by mistake, and a rule that has since been widened (works rejected under the old
/// rule were recorded as seen at the moment they were rejected, so nothing would reconsider them).
///
/// With `sources`, forgets exactly those. With `all: true`, clears the set — kept as a separate,
/// explicit request because on a long-running subscription it can match the entire back catalogue at
/// once, which is a different order of consequence.
async fn forget_seen(
    State(state): State<AppState>,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<ForgetBody>,
) -> Response {
    if state.subscriptions.get(&id).await.ok().flatten().is_none() {
        return not_found("forget_seen", format!("{id} does not exist."));
    }

    let outcome = if body.all {
        state.subscriptions.forget_all_seen(&id).await
    } else if body.sources.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            "forget_seen",
            "Name the works to forget, or pass `all` to clear the whole set.",
        );
    } else {
        state.subscriptions.forget_seen(&id, &body.sources).await
    };

    match outcome {
        Ok(()) => axum::Json(json!({
            "operation": "forget_seen",
            "success": 1,
            "forgotten": if body.all { None } else { Some(body.sources.len()) },
        }))
        .into_response_owned(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "forget_seen",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct BlockBody {
    #[serde(default)]
    sources: Vec<String>,
}

/// The user's own "no": these works are never downloaded by this subscription again.
///
/// Distinct from a rule rejection on purpose — a rule reads a value that can change, so a rejection is
/// provisional and decided afresh every cycle (FR-011i), while this is an answer, and re-deciding it
/// would ask again what the user already said. The preview offers it per row; `forget_seen` undoes it.
/// `POST /subscriptions/{id}/approve-pending` — after switching a subscription to automatic
/// download: check it once more, then approve every work still waiting on it.
///
/// Decided on the server, not from a list the client holds: a work that reached the approval list
/// after the client last read it would otherwise be left behind. The check runs first so that list
/// is current; with automatic download on, whatever it newly matches is queued by the check itself.
/// Answers at once — a check may page through the source for a while — and does the work behind it.
async fn approve_all_pending(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Ok(Some(_)) = state.subscriptions.get(&id).await else {
        return not_found("approve_all_pending", format!("{id} does not exist."));
    };
    let spawned = state.clone();
    tokio::spawn(async move {
        // One check of a subscription at a time: if the scheduler is checking it now, wait for that
        // to finish rather than running a second one beside it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30 * 60);
        let guard = loop {
            if let Some(guard) = spawned.subscriptions_in_flight.claim(&id).await {
                break Some(guard);
            }
            if std::time::Instant::now() > deadline {
                break None;
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        };
        if guard.is_none() {
            tracing::warn!(subscription_id = %id, "gave up waiting for a running check; approving the current list");
        } else {
            super::runner::run_check(&spawned, &id, super::runner::CheckTrigger::Manual).await;
        }
        let ids: Vec<String> = spawned
            .subscriptions
            .list_pending()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.subscription_id == id)
            .map(|p| p.id)
            .collect();
        let (approved, failures) = approve_entries(&spawned, &ids).await;
        drop(guard);
        tracing::info!(
            subscription_id = %id,
            approved,
            failed = failures.len(),
            "approved the subscription's pending works after a fresh check"
        );
    });
    axum::Json(json!({ "operation": "approve_all_pending", "success": 1, "started": true }))
        .into_response_owned()
}

/// `POST /subscriptions/{id}/unskip` — puts skipped works back on the approval list, under the title
/// they were skipped with, so the user can answer them again.
#[derive(Debug, Deserialize)]
struct UnskipBody {
    sources: Vec<String>,
    /// Queue them for download at once instead of returning them to the approval list.
    #[serde(default)]
    download: bool,
}

async fn unskip_sources(
    State(state): State<AppState>,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<UnskipBody>,
) -> Response {
    let Ok(Some(subscription)) = state.subscriptions.get(&id).await else {
        return not_found(
            "unskip_subscription_sources",
            format!("{id} does not exist."),
        );
    };
    let taken = match state.subscriptions.take_skipped(&id, &body.sources).await {
        Ok(taken) => taken,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "unskip_subscription_sources",
                e.to_string(),
            )
        }
    };
    let mut restored = 0usize;
    for (source, work) in taken {
        if body.download {
            // Same path as approving: queued and started, or left skipped-no-more with the reason.
            if enqueue_work(&state, &subscription, &source).await.is_ok() {
                restored += 1;
                continue;
            }
        }
        let entry = lanrurugi_storage::subscriptions::PendingApproval {
            id: uuid::Uuid::new_v4().to_string(),
            subscription_id: id.clone(),
            source_url: source,
            title: work.title,
            created_at: now_secs(),
        };
        if state.subscriptions.save_pending(&entry).await.is_ok() {
            restored += 1;
        }
    }
    axum::Json(json!({
        "operation": "unskip_subscription_sources",
        "success": 1,
        "restored": restored,
    }))
    .into_response_owned()
}

async fn block_sources(
    State(state): State<AppState>,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<BlockBody>,
) -> Response {
    if state.subscriptions.get(&id).await.ok().flatten().is_none() {
        return not_found(
            "block_subscription_sources",
            format!("{id} does not exist."),
        );
    }
    if body.sources.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            "block_subscription_sources",
            "Name at least one work to block.",
        );
    }

    match state.subscriptions.block(&id, &body.sources).await {
        Ok(()) => axum::Json(json!({
            "operation": "block_subscription_sources",
            "success": 1,
            "blocked": body.sources.len(),
        }))
        .into_response_owned(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "block_subscription_sources",
            e.to_string(),
        ),
    }
}

/// Re-judges a listing already fetched, against possibly-different conditions.
///
/// Changing a condition changes nothing about what the source would return — only `criteria` shapes
/// the request — so re-fetching would be wasted, slow, and one more hit on a source that rate-limits.
/// The judgment still happens here rather than in the browser, because a second implementation of the
/// condition tree would eventually disagree with the real one.
async fn preview_judge(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<JudgeBody>,
) -> Response {
    let subscription = draft_subscription(body.subscription);
    let decision = super::runner::preview_decide(&state, &subscription, &body.listing).await;
    axum::Json(json!({
        "outcome": decision.outcome,
        "candidates": decision.records,
        // Pages this preview actually read. The preview follows the subscription's own scan
        // window now, so this is the same route a scheduled check takes, not a smaller sample.
        "listing_pages": body.listing.pages_read,
        "would_act_on": decision.actionable.len(),
    }))
    .into_response_owned()
}

#[derive(Debug, Deserialize)]
struct JudgeBody {
    subscription: SubscriptionBody,
    /// The listing a previous preview returned, replayed rather than fetched again.
    listing: lanrurugi_plugin::protocol::DiscoveryResult,
}

/// A throwaway `Subscription` standing in for one being drafted. Nothing reads its id: a draft has no
/// history, no seen set and no pending approvals to look up.
fn draft_subscription(body: SubscriptionBody) -> Subscription {
    Subscription {
        id: String::new(),
        name: body.name,
        source: body.source,
        criteria: body.criteria,
        scan: body.scan,
        filters: body.filters,
        interval_secs: body.interval_secs,
        target_category: body.target_category,
        metadata_tags: body.metadata_tags,
        enrich_metadata: body.enrich_metadata,
        auto_download: body.auto_download,
        credit_policy: body.credit_policy,
        credentials: body.credentials,
        on_source_changed: body.on_source_changed,
        on_source_removed: body.on_source_removed,
        on_withdrawn: body.on_withdrawn,
        state: SubscriptionState::Enabled,
        last_checked_at: None,
        created_at: now_secs(),
        // A draft is never scheduled, so it has no settle window to observe.
        settings_changed_at: None,
    }
}

/// Previews a subscription that does not exist yet.
///
/// The id-bearing route cannot serve this: there is no record to read. Yet a subscription being
/// created is exactly when "what would this actually catch" matters most — afterwards the user has
/// already committed to the rule. The draft is evaluated against the source as it is now, and nothing
/// is stored either way.
async fn preview_draft(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<SubscriptionBody>,
) -> Response {
    if let Err(resp) = validate(&state, &body).await {
        return resp;
    }
    // A throwaway subscription standing in for the one about to be created. Nothing reads its id,
    // because a draft has no history, no seen set and no pending approvals to look up.
    let subscription = Subscription {
        id: String::new(),
        name: body.name,
        source: body.source,
        criteria: body.criteria,
        scan: body.scan,
        filters: body.filters,
        interval_secs: body.interval_secs,
        target_category: body.target_category,
        metadata_tags: body.metadata_tags,
        enrich_metadata: body.enrich_metadata,
        auto_download: body.auto_download,
        credit_policy: body.credit_policy,
        credentials: body.credentials,
        on_source_changed: body.on_source_changed,
        on_source_removed: body.on_source_removed,
        on_withdrawn: body.on_withdrawn,
        state: SubscriptionState::Enabled,
        last_checked_at: None,
        created_at: now_secs(),
        settings_changed_at: None,
    };

    match super::runner::preview_check_raw(&state, &subscription).await {
        Ok((decision, listing)) => axum::Json(json!({
            "outcome": decision.outcome,
            "candidates": decision.records,
        // Pages this preview actually read. The preview follows the subscription's own scan
        // window now, so this is the same route a scheduled check takes, not a smaller sample.
        "listing_pages": listing.pages_read,
            "would_act_on": decision.actionable.len(),
            // Handed back so changing a *condition* can be re-judged against this same listing: only
            // `criteria` shapes the request, so a rule change should not fetch the source again.
            "listing": listing,
        }))
        .into_response_owned(),
        Err(e) => error(StatusCode::BAD_GATEWAY, "preview_subscription", e),
    }
}

/// What a check would do, without doing it.
///
/// Deliberately works on a **disabled** subscription: "what would this rule actually catch" is asked
/// precisely while tuning one that is switched off. Nothing is queued, recorded as seen, or logged,
/// so it is safe to run repeatedly — the only cost is one request to the source.
///
/// Accepts an optional body carrying an unsaved subscription, so a rule can be previewed before it is
/// committed. Without that, a user would have to save a rule to find out what it does.
async fn preview(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<axum::Json<SubscriptionBody>>,
) -> Response {
    let Ok(Some(saved)) = state.subscriptions.get(&id).await else {
        return not_found("preview_subscription", format!("{id} does not exist."));
    };
    // The draft's rules over the saved subscription's identity: previewing must not be able to
    // retarget a different source or a different id.
    let subscription = match body {
        Some(axum::Json(draft)) => Subscription {
            criteria: draft.criteria,
            scan: draft.scan,
            filters: draft.filters,
            ..saved
        },
        None => saved,
    };

    match super::runner::preview_check_raw(&state, &subscription).await {
        Ok((decision, listing)) => axum::Json(json!({
            "outcome": decision.outcome,
            "candidates": decision.records,
        // Pages this preview actually read. The preview follows the subscription's own scan
        // window now, so this is the same route a scheduled check takes, not a smaller sample.
        "listing_pages": listing.pages_read,
            "would_act_on": decision.actionable.len(),
            // Handed back so changing a *condition* can be re-judged against this same listing: only
            // `criteria` shapes the request, so a rule change should not fetch the source again.
            "listing": listing,
        }))
        .into_response_owned(),
        Err(e) => error(StatusCode::BAD_GATEWAY, "preview_subscription", e),
    }
}

/// Runs a real check now rather than waiting for the schedule (FR-024).
///
/// Spawned rather than awaited: a check contacts the source and may page through it, which is longer
/// than a request should hold open. The result shows up in the subscription's own history.
async fn check_now(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Ok(Some(_)) = state.subscriptions.get(&id).await else {
        return not_found("check_subscription", format!("{id} does not exist."));
    };
    let spawned = state.clone();
    tokio::spawn(async move {
        super::runner::run_check(&spawned, &id, super::runner::CheckTrigger::Manual).await;
    });
    axum::Json(json!({ "operation": "check_subscription", "success": 1 })).into_response_owned()
}

/// Matched works waiting for the user's go-ahead. Only reachable because `auto_download` defaults
/// off — without this, that default would leave candidates recorded but unanswerable.
async fn list_pending(State(state): State<AppState>) -> Response {
    match state.subscriptions.list_pending().await {
        Ok(items) => axum::Json(json!({ "pending": items })).into_response_owned(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "list_pending",
            e.to_string(),
        ),
    }
}

/// Which already-handled works a subscription should reconsider.
#[derive(Debug, Deserialize)]
struct ForgetBody {
    #[serde(default)]
    sources: Vec<String>,
    /// Clears the whole seen set rather than named works.
    #[serde(default)]
    all: bool,
}

/// Which pending items an approve/dismiss call applies to. A list, not a single id, because FR-007b
/// requires acting on matches "individually or together" — one id is just a list of length one.
#[derive(Debug, Deserialize)]
struct PendingIds {
    ids: Vec<String>,
}

/// Approving is the moment unattended matching becomes attended spending — nothing before this point
/// consumes download credit.
///
/// Partial success is reported rather than rolled back: with several items, one that fails to queue
/// is no reason to un-approve the rest, and the caller is told exactly which ones did not make it.
/// Queues and starts one subscription work, as the unattended runner would. `Err` means it never
/// reached the queue; `Ok(Err)` means it is queued but did not start (still startable by hand).
async fn enqueue_work(
    state: &AppState,
    subscription: &lanrurugi_storage::subscriptions::Subscription,
    source_url: &str,
) -> Result<Result<String, String>, super::reservations::ReservationReason> {
    let item = state
        .download_queue
        .add(queue_entry(state, subscription, source_url).await?)
        .await
        .map_err(|e| super::reservations::ReservationReason::DownloadFailed(e.to_string()))?;
    // Approving or retrying *is* the decision this download was waiting for, so it starts here —
    // see `download_queue::start_item_from_subscription`'s own docs.
    Ok(crate::download_queue::start_item_from_subscription(state, &item.id).await)
}

/// Builds the queue entry for one work without adding it. `None` when no installed download plugin
/// takes its URL.
async fn queue_entry(
    state: &AppState,
    subscription: &lanrurugi_storage::subscriptions::Subscription,
    source_url: &str,
) -> Result<lanrurugi_storage::download_queue::NewQueueItem, super::reservations::ReservationReason>
{
    // The subscription's `source` is the discovery plugin, which has no `execDownload`; the
    // download plugin that owns this URL is resolved separately, and every download-plugin setting
    // is keyed off its namespace. See `plugins::resolve_download_plugin_for_url`.
    let Some((download_namespace, _)) =
        crate::plugins::resolve_download_plugin_for_url(state, source_url).await
    else {
        return Err(super::reservations::ReservationReason::NoDownloadPlugin);
    };
    let overwrite_on_duplicate =
        crate::plugins::resolve_queue_overwrite_on_duplicate(state, &download_namespace).await;
    Ok(lanrurugi_storage::download_queue::NewQueueItem {
        origin: lanrurugi_storage::download_queue::QueueItemOrigin::Download,
        subscription_id: Some(subscription.id.clone()),
        url: source_url.to_string(),
        plugin_namespace: download_namespace,
        file_size: None,
        category: subscription.target_category.clone(),
        metadata_tags: subscription.metadata_tags.clone(),
        auto_fetch_metadata: subscription.enrich_metadata,
        overwrite_on_duplicate,
        // Enters the queue exactly as a manually added URL would, inheriting the existing
        // start/stop/retry behaviour rather than getting a path of its own.
        state: lanrurugi_storage::download_queue::DownloadQueueState::Queued,
    })
}

/// Queues every pending work in `ids` and takes them off the approval list as one batch, then starts
/// the queued items in the background. Returns how many reached the queue and, per id, why one did
/// not.
///
/// Batched end to end — one read of the pending entries, one write that adds every queue row, one
/// that removes every answered entry — so the list empties in one step when the user presses the
/// button, however many works were selected. Starting is not awaited: it reads the whole queue for
/// its duplicate check and launches a plugin per item, and a start that fails afterwards is reported
/// on its queue row, which is where an approved work is followed from anyway.
async fn approve_entries(state: &AppState, ids: &[String]) -> (usize, Vec<serde_json::Value>) {
    let mut failures: Vec<serde_json::Value> = Vec::new();
    let entries = match state.subscriptions.get_pending_many(ids).await {
        Ok(entries) => entries,
        Err(e) => {
            let failures = ids
                .iter()
                .map(|id| json!({ "id": id, "error": e.to_string() }))
                .collect();
            return (0, failures);
        }
    };
    let found: std::collections::HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    for id in ids.iter().filter(|id| !found.contains(id.as_str())) {
        failures.push(json!({ "id": id, "error": "no such pending approval" }));
    }

    let mut subscriptions: std::collections::HashMap<
        String,
        Option<lanrurugi_storage::subscriptions::Subscription>,
    > = std::collections::HashMap::new();
    let mut answered: Vec<String> = Vec::new();
    let mut new_items = Vec::new();
    for entry in &entries {
        if !subscriptions.contains_key(&entry.subscription_id) {
            let subscription = state
                .subscriptions
                .get(&entry.subscription_id)
                .await
                .ok()
                .flatten();
            subscriptions.insert(entry.subscription_id.clone(), subscription);
        }
        let Some(subscription) = &subscriptions[&entry.subscription_id] else {
            failures.push(json!({ "id": entry.id, "error": "the subscription no longer exists" }));
            continue;
        };
        match queue_entry(state, subscription, &entry.source_url).await {
            Ok(new_item) => {
                answered.push(entry.id.clone());
                new_items.push(new_item);
            }
            // Left pending rather than dismissed: installing a missing plugin is a real fix, and
            // the user's answer should survive until then.
            Err(reason) => failures.push(json!({ "id": entry.id, "error": reason.as_key() })),
        }
    }

    let queued = match state.download_queue.add_many(new_items).await {
        Ok(items) => items,
        Err(e) => {
            for id in &answered {
                failures.push(json!({ "id": id, "error": e.to_string() }));
            }
            return (0, failures);
        }
    };
    // Removed only after the queue accepted them; the other order would lose the works entirely
    // while the user believed they had approved them.
    if let Err(e) = state.subscriptions.delete_pending_many(&answered).await {
        tracing::warn!(error = %e, "approved works queued but left on the approval list");
    }
    // Queued again, so no longer a deleted row (see `deleted_key`) — and newly accepted, which is
    // what keeps the row in the history once its queue record is swept (see `accepted_key`).
    for item in &queued {
        let Some(subscription_id) = &item.subscription_id else {
            continue;
        };
        let source = crate::plugins::trim_url(&item.url);
        if let Err(e) = state
            .subscriptions
            .forget_deleted(subscription_id, std::slice::from_ref(&source))
            .await
        {
            tracing::warn!(%subscription_id, error = %e, "could not clear a deleted-work record");
        }
        if let Err(e) = state
            .subscriptions
            .mark_accepted(subscription_id, &[source])
            .await
        {
            tracing::warn!(%subscription_id, error = %e, "could not record an accepted work");
        }
    }
    let approved = queued.len();
    let item_ids: Vec<String> = queued.into_iter().map(|i| i.id).collect();
    let spawned = state.clone();
    tokio::spawn(async move {
        for (item_id, result) in
            crate::download_queue::start_items_from_subscription(&spawned, &item_ids).await
        {
            if let Err(e) = result {
                // Still queued and startable from the upload page, so this is a warning.
                tracing::warn!(queue_item = %item_id, error = %e, "approved work queued but not started");
            }
        }
    });
    (approved, failures)
}

async fn approve_pending(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<PendingIds>,
) -> Response {
    let (approved, failures) = approve_entries(&state, &body.ids).await;

    axum::Json(json!({
        "operation": "approve_pending",
        "success": 1,
        "approved": approved,
        "failures": failures,
    }))
    .into_response_owned()
}

/// Dismissing marks each work seen, so later checks do not raise the same question again. This is
/// the user answering "no" — distinct from a reservation, which is the system reporting it *could*
/// not download something.
async fn dismiss_pending(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<PendingIds>,
) -> Response {
    let mut dismissed = 0usize;
    for id in &body.ids {
        let Ok(Some(entry)) = state.subscriptions.get_pending(id).await else {
            continue;
        };
        let _ = state
            .subscriptions
            .mark_seen(
                &entry.subscription_id,
                std::slice::from_ref(&entry.source_url),
            )
            .await;
        let _ = state
            .subscriptions
            .mark_skipped(
                &entry.subscription_id,
                &[(entry.source_url.clone(), entry.title.clone())],
            )
            .await;
        let _ = state.subscriptions.delete_pending(id).await;
        dismissed += 1;
    }
    axum::Json(json!({
        "operation": "dismiss_pending",
        "success": 1,
        "dismissed": dismissed,
    }))
    .into_response_owned()
}

async fn list_reservations(State(state): State<AppState>) -> Response {
    match state.subscriptions.list_reservations().await {
        Ok(items) => {
            // Only waiting entries are the user's to-do list; discarded ones are retained purely so
            // later cycles know not to re-offer that work (FR-016), and showing them would turn a
            // settled decision back into an open question.
            let waiting: Vec<serde_json::Value> = items
                .into_iter()
                .filter(|e| e.status == ReservationStatus::Waiting)
                .map(|e| {
                    let retryable =
                        super::reservations::ReservationReason::from_key(&e.reason).retryable();
                    let mut value = serde_json::to_value(&e).unwrap_or_default();
                    value["retryable"] = json!(retryable);
                    value
                })
                .collect();
            axum::Json(json!({ "reservations": waiting })).into_response_owned()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "list_reservations",
            e.to_string(),
        ),
    }
}

/// `POST /reservations/{id}/retry` — tries a work that could not be downloaded once more. On
/// success the entry is gone (the queue item now carries the work); on failure it stays, with the
/// new reason.
async fn retry_reservation(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let entry = match state.subscriptions.get_reservation(&id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => return not_found("retry_reservation", format!("{id} does not exist.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "retry_reservation",
                e.to_string(),
            )
        }
    };
    let Ok(Some(subscription)) = state.subscriptions.get(&entry.subscription_id).await else {
        return not_found("retry_reservation", "the subscription no longer exists");
    };
    match enqueue_work(&state, &subscription, &entry.source_url).await {
        Ok(started) => {
            let _ = state.subscriptions.delete_reservation(&id).await;
            axum::Json(json!({
                "operation": "retry_reservation",
                "success": 1,
                "started": started.is_ok(),
                "error": started.err(),
            }))
            .into_response_owned()
        }
        Err(reason) => {
            let mut entry = entry;
            entry.reason = reason.as_key();
            let _ = state.subscriptions.save_reservation(&entry).await;
            crate::common::coded_error(
                StatusCode::CONFLICT,
                "retry_reservation",
                &entry.reason,
                "the work could not be queued",
            )
        }
    }
}

async fn discard_reservation(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.subscriptions.get_reservation(&id).await {
        Ok(Some(mut entry)) => {
            // Marked, not deleted — a deleted entry would let the next cycle re-offer the very work
            // the user just refused.
            entry.status = ReservationStatus::Discarded;
            match state.subscriptions.save_reservation(&entry).await {
                Ok(()) => axum::Json(json!({ "operation": "discard_reservation", "success": 1 }))
                    .into_response_owned(),
                Err(e) => error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "discard_reservation",
                    e.to_string(),
                ),
            }
        }
        Ok(None) => not_found("discard_reservation", format!("{id} does not exist.")),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "discard_reservation",
            e.to_string(),
        ),
    }
}

/// Local shim so the handlers above read uniformly; `axum::Json` already implements `IntoResponse`.
trait IntoResponseOwned {
    fn into_response_owned(self) -> Response;
}

impl<T: serde::Serialize> IntoResponseOwned for axum::Json<T> {
    fn into_response_owned(self) -> Response {
        axum::response::IntoResponse::into_response(self)
    }
}

/// `GET /subscriptions/stream` — live progress of subscription checks.
///
/// Only progress is sent here; the authoritative result is the cycle record the check writes when
/// it finishes, so a client that misses events simply sees the next poll's answer.
async fn stream_progress(State(state): State<AppState>) -> Response {
    let Some(tx) = &state.subscription_check_tx else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "subscriptions_stream",
            "SSE not available",
        );
    };
    let rx = tx.subscribe();
    let events = BroadcastStream::new(rx).filter_map(|result| async move {
        match result {
            Ok(value) => Some(Ok::<_, std::convert::Infallible>(
                Event::default().event("progress").data(value.to_string()),
            )),
            // Lagged means this subscriber missed events; the next chunk's event carries the
            // current totals, so there is nothing to rebuild.
            Err(_) => None,
        }
    });
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::sort_newest_publication_first;
    use serde_json::json;

    fn row(source: &str, posted: Option<i64>, checked: i64) -> serde_json::Value {
        json!({
            "checked_at": checked,
            "candidate": { "source_url": source, "posted_at": posted },
        })
    }

    fn sources(entries: &[serde_json::Value]) -> Vec<&str> {
        entries
            .iter()
            .map(|e| e["candidate"]["source_url"].as_str().unwrap_or_default())
            .collect()
    }

    #[test]
    fn newest_publication_first_whatever_order_the_snapshot_iterated() {
        // One check accepted all three, so `checked_at` is identical: only publication time may
        // decide, or the list depends on the snapshot HashMap's iteration order.
        let mut entries = vec![
            row("https://e/old", Some(100), 1_700_000_000),
            row("https://e/new", Some(300), 1_700_000_000),
            row("https://e/mid", Some(200), 1_700_000_000),
        ];
        sort_newest_publication_first(&mut entries);
        assert_eq!(
            sources(&entries),
            ["https://e/new", "https://e/mid", "https://e/old"]
        );

        // The same rows arriving in another order must read the same way.
        entries.reverse();
        sort_newest_publication_first(&mut entries);
        assert_eq!(
            sources(&entries),
            ["https://e/new", "https://e/mid", "https://e/old"]
        );
    }

    #[test]
    fn rows_without_a_publication_time_come_last_newest_check_first() {
        let mut entries = vec![
            row("https://e/queued-old", None, 10),
            row("https://e/dated", Some(5), 20),
            row("https://e/queued-new", None, 30),
        ];
        sort_newest_publication_first(&mut entries);
        assert_eq!(
            sources(&entries),
            [
                "https://e/dated",
                "https://e/queued-new",
                "https://e/queued-old"
            ]
        );
    }

    #[test]
    fn identical_timestamps_fall_back_to_the_source_url() {
        let mut entries = vec![
            row("https://e/b", Some(100), 7),
            row("https://e/a", Some(100), 7),
        ];
        sort_newest_publication_first(&mut entries);
        assert_eq!(sources(&entries), ["https://e/a", "https://e/b"]);
    }
}

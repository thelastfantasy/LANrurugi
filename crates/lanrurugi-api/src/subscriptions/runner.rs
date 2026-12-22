//! Running one check cycle end to end.
//!
//! The order here is deliberate and worth reading before changing anything:
//!
//! 1. Ask the source what it has.
//! 2. Decide whether that answer is authoritative (it is not, if the sign-in was missing).
//! 3. Filter, dedup, and act.
//! 4. **Only then**, and only for an authoritative cycle, record what was seen.
//!
//! Step 4's condition is the single most consequential line in this module. A degraded check saw a
//! smaller world than the one asked about; recording its candidates as "seen" would mark every work
//! it had no access to as handled, hiding them permanently with no error anywhere to reveal it.

use std::sync::Arc;

use lanrurugi_plugin::protocol::{DiscoveredCandidate, DiscoveryResult, DiscoveryStop};
use lanrurugi_storage::subscriptions::{
    CandidateRecord, CandidateVerdict, CheckCycle, CycleOutcome, PendingReason, ScanWindow,
    Subscription, WithdrawnPolicy, CYCLE_HISTORY_LIMIT, MAX_SCAN_CANDIDATES, MAX_SCAN_PAGES,
    SCAN_CACHE_RUN,
};

use super::matcher;

/// What one cycle decided, before any of it is persisted. Separated from the persistence step so the
/// decision logic can be tested without Redis.
#[derive(Debug, Clone, PartialEq)]
pub struct CycleDecision {
    pub outcome: CycleOutcome,
    pub records: Vec<CandidateRecord>,
    /// Sources to queue or present for approval, in listing order.
    pub actionable: Vec<String>,
    /// Sources that may be recorded as seen. **Empty whenever the cycle is not authoritative** —
    /// see this module's header.
    pub to_mark_seen: Vec<String>,
    /// Sources this cycle rejected by a rule, which a later cycle may therefore consider again (their
    /// rating/tags can change). Empty for a non-authoritative cycle, like `to_mark_seen`.
    pub to_mark_rejected: Vec<String>,
    /// Sources that had been rejected earlier and are now handled (or held) — their reconsideration
    /// record is done with.
    pub reconsidered: Vec<String>,
    /// Sources still waiting out a rule, to re-read on later checks even if they leave the listing.
    /// Empty for a non-authoritative cycle.
    pub to_mark_pending: Vec<String>,
    /// Sources decided this cycle, which stop waiting. Empty for a non-authoritative cycle.
    pub no_longer_pending: Vec<String>,
}

/// Context the decision needs from the outside world, gathered before deciding so the decision
/// itself stays pure.
pub struct CycleContext<'a> {
    /// Sources this subscription has already handled in an earlier conclusive cycle.
    pub already_seen: &'a [String],
    /// The subset of `already_seen` that was turned away by a rule rather than handled, and is
    /// therefore worth re-deciding: a rating that was too low rises, a missing tag gets added. Kept
    /// separate, because re-deciding a work the user already answered (downloaded, approved,
    /// discarded) would re-offer what they have settled.
    pub reconsider: &'a [String],
    /// Answers "is this candidate an *older* revision of a work the library already holds, and if so
    /// which one is newer" — read from the revision chains stored with those archives, so it costs no
    /// requests. Supplied rather than computed here to keep `decide` free of state.
    ///
    /// This is what stops a listing's A/B/C parent-child trio from queueing three downloads: only the
    /// newest is offered, and the other two are recorded as settled rather than downloaded and then
    /// refused by the download stage.
    pub newer_held_revision: &'a dyn Fn(&str) -> Option<(String, String)>,
    /// The archive a held source belongs to, for `AlreadyHeld`'s own carried id.
    pub held_archive: &'a dyn Fn(&str) -> Option<String>,
    /// Sources already held in the library, normalised the same way candidates are.
    pub already_held: &'a [String],
    /// Sources the user discarded from the reservation list — not to be re-reserved (FR-016).
    pub discarded: &'a [String],
    /// Library categories per already-held source, for the excluded-category rule.
    pub categories_for: &'a dyn Fn(&str) -> Vec<String>,
    /// Unix seconds, supplied rather than read so `decide` stays clock-free and testable.
    pub now: i64,
    /// Unix seconds before which a candidate is outside the subscription's own window. `None` for a
    /// page-window scan, which has no age bound.
    pub window_cutoff: Option<i64>,
    /// Whether candidates older than `window_cutoff` are recorded as `OutOfWindow` (the preview
    /// keeps them, greyed out) or dropped without a trace (a real cycle never acts on them, and
    /// history should not fill up with works it was never going to consider).
    pub keep_out_of_window: bool,
    /// Sources re-read by `refreshSources` because a rule rejected them earlier. Decided regardless
    /// of the window: being reconsidered is why they were read at all.
    pub refreshed: &'a [String],
    /// Normalises a tag before comparison, so a rule written in one script or width still matches a
    /// listing that spells the same tag differently. Supplied rather than built here to keep `decide`
    /// free of state.
    pub fold: &'a dyn Fn(&str) -> String,
}

/// Builds the "older revision of something held?" lookup from the chains stored with the library's
/// archives.
///
/// Pure once the inputs are gathered, which is what lets `decide` stay free of Redis: the chains and
/// the canonical sources of everything held are read once per cycle, then answering a candidate is a
/// scan over a handful of lists.
pub fn revision_lookup(
    held: &[(String, String)],
    chains: Vec<Vec<(String, String)>>,
) -> impl Fn(&str) -> Option<(String, String)> + '_ {
    move |candidate: &str| {
        let chain = chains
            .iter()
            .find(|c| c.iter().any(|(source, _)| source == candidate))?;
        // Held members of the same family, newest first by the only field that orders a chain.
        let mut members: Vec<(&str, &str, &str)> = chain
            .iter()
            .filter_map(|(source, posted)| {
                held.iter()
                    .find(|(h, _)| h == source)
                    .map(|(_, archive_id)| (source.as_str(), posted.as_str(), archive_id.as_str()))
            })
            .collect();
        if members.is_empty() {
            return None;
        }
        members.sort_by(|a, b| b.1.cmp(a.1));
        let (newest_source, newest_posted, newest_archive) = members[0];
        let candidate_posted = chain
            .iter()
            .find(|(source, _)| source == candidate)
            .map(|(_, posted)| posted.as_str())
            .unwrap_or_default();
        // ISO 8601 compares lexicographically, which is why the plugin reports it in that shape.
        (candidate_posted < newest_posted)
            .then(|| (newest_source.to_string(), newest_archive.to_string()))
    }
}

/// How many per-candidate rows one cycle keeps.
///
/// A time-window scan can legitimately see tens of thousands of works, and fifty retained cycles of
/// that size would dominate Redis. The count stays honest — only the detail is bounded — so the
/// history still says how much a cycle looked at.
pub const CYCLE_RECORD_LIMIT: usize = 2000;

/// Turns a discovery result into a decision. Pure: no I/O, no clock, no Redis.
pub fn decide(
    subscription: &Subscription,
    result: &DiscoveryResult,
    ctx: &CycleContext<'_>,
) -> CycleDecision {
    // A source that could not be read at all tells us nothing about what exists.
    if let Some(err) = &result.error {
        return CycleDecision {
            outcome: CycleOutcome::Failed {
                reason: err.error_code.clone(),
            },
            records: Vec::new(),
            actionable: Vec::new(),
            to_mark_seen: Vec::new(),
            to_mark_rejected: Vec::new(),
            reconsidered: Vec::new(),
            to_mark_pending: Vec::new(),
            no_longer_pending: Vec::new(),
        };
    }

    let candidates: &[DiscoveredCandidate] = result.candidates.as_deref().unwrap_or(&[]);
    let mut records = Vec::with_capacity(candidates.len());
    let mut actionable = Vec::new();
    let mut seen_candidates = Vec::new();

    let mut to_mark_rejected = Vec::new();
    let mut reconsidered = Vec::new();
    let mut to_mark_pending = Vec::new();
    let mut no_longer_pending = Vec::new();

    for candidate in candidates {
        let source = candidate.source.clone();
        let posted_secs = candidate
            .posted_at
            .as_deref()
            .and_then(matcher::parse_posted_at);
        // Older than the subscription's window. The source stops at that bound for a real check, so
        // this can only be reached through a preview — which keeps the row to explain its own count.
        // A reconsiderable work is decided wherever it was read, listed past the window edge
        // included: being reconsidered is why it matters at all.
        let reconsidering = ctx.refreshed.iter().any(|r| r == &source)
            || ctx.reconsider.iter().any(|r| r == &source);
        if let (Some(cutoff), Some(posted), false) = (ctx.window_cutoff, posted_secs, reconsidering)
            && posted < cutoff
        {
            if ctx.keep_out_of_window {
                records.push(CandidateRecord {
                    source_url: source,
                    title: candidate.title.clone(),
                    uploader: candidate.uploader.clone(),
                    rating: candidate.rating,
                    posted_at: posted_secs,
                    tags: candidate.tags.clone(),
                    verdict: CandidateVerdict::OutOfWindow,
                });
            }
            continue;
        }
        let seen = ctx.already_seen.iter().any(|s| s == &source);
        // Only a work that was *rejected* is decided afresh; one that was handled is not revisited.
        let redecide = seen && ctx.reconsider.iter().any(|r| r == &source);

        let verdict = if ctx.already_held.iter().any(|h| h == &source) {
            if redecide {
                reconsidered.push(source.clone());
            }
            // The id of the copy that is actually here, so the row links to it rather than back out
            // to the site this listing came from. Empty only for an archive whose tags carry no
            // `source:` entry, which is also the only way it could not have matched in the first
            // place.
            CandidateVerdict::AlreadyHeld {
                archive_id: (ctx.held_archive)(&source).unwrap_or_default(),
            }
        } else if let Some((newer_source, newer_archive_id)) = (!seen
            && !ctx.discarded.iter().any(|d| d == &source))
        .then(|| (ctx.newer_held_revision)(&source))
        .flatten()
        {
            // Settled, not "seen by a rule": the user already has this work's newer revision, so
            // there is nothing here to reconsider — only a newer revision than that would be news.
            CandidateVerdict::Superseded {
                newer_source,
                newer_archive_id,
            }
        } else if (seen && !redecide) || ctx.discarded.iter().any(|d| d == &source) {
            // A discarded work counts as settled: the user already said no. Re-offering it every
            // cycle would make the discard meaningless.
            CandidateVerdict::AlreadySeen
        } else {
            let categories = (ctx.categories_for)(&source);
            // The subscription's own rules first: a work that disappeared is only turned away for
            // that once it qualifies — still waiting, it waits; failing a rule, that rule says so.
            let outcome = match matcher::evaluate_outcome(
                candidate,
                &subscription.filters,
                &categories,
                ctx.now,
                ctx.fold,
            ) {
                matcher::Outcome::Accepted
                    if candidate.withdrawn
                        && subscription.on_withdrawn == WithdrawnPolicy::Skip =>
                {
                    matcher::Outcome::Rejected(matcher::RejectionRule::Withdrawn)
                }
                other => other,
            };
            match outcome {
                matcher::Outcome::Rejected(rule) if !rule_can_change(&rule) => {
                    // Rejected by a field that does not change (category, uploader): asking again
                    // would always get the same answer, so it is settled rather than reconsiderable.
                    if redecide {
                        reconsidered.push(source.clone());
                        CandidateVerdict::AlreadySeen
                    } else {
                        CandidateVerdict::Rejected {
                            rule: rule.as_key(),
                        }
                    }
                }
                matcher::Outcome::Rejected(rule) => {
                    if redecide {
                        // Already recorded as rejected once: repeating it would put the same row in
                        // every cycle's history forever, which is exactly why rejections used to be
                        // final. The work stays in the reconsiderable set.
                        CandidateVerdict::AlreadySeen
                    } else {
                        to_mark_rejected.push(source.clone());
                        CandidateVerdict::Rejected {
                            rule: rule.as_key(),
                        }
                    }
                }
                // Pulled back out of `seen_candidates`: recording it as seen would make the waiting
                // period permanent, since a seen work is never looked at again.
                matcher::Outcome::TooSoon(reason) => CandidateVerdict::TooSoon {
                    reason: Some(reason),
                },
                matcher::Outcome::Accepted => {
                    actionable.push(source.clone());
                    // Whatever it was rejected for before no longer applies; it is handled now.
                    if redecide {
                        reconsidered.push(source.clone());
                    }
                    if downloads_automatically(subscription) {
                        CandidateVerdict::Queued
                    } else {
                        CandidateVerdict::AwaitingApproval
                    }
                }
            }
        };

        // Recorded as seen only once a verdict is final. A work still inside its waiting period is
        // deliberately left out: marking it seen would make the wait permanent, since a seen work is
        // never reconsidered.
        // Followed after it leaves the listing only while it waits on its publication time alone;
        // one that waits on anything else, or would fail another rule once old enough, is not.
        match &verdict {
            CandidateVerdict::TooSoon {
                reason: Some(PendingReason::Age { .. }),
            } if matcher::waits_only_on_age(
                candidate,
                &subscription.filters,
                &(ctx.categories_for)(&source),
                ctx.now,
                ctx.fold,
            ) =>
            {
                to_mark_pending.push(source.clone())
            }
            // Not a decision: the work was only outside this scan's window.
            CandidateVerdict::OutOfWindow => {}
            _ => no_longer_pending.push(source.clone()),
        }
        if !matches!(verdict, CandidateVerdict::TooSoon { .. }) {
            seen_candidates.push(source.clone());
        }

        records.push(CandidateRecord {
            source_url: source,
            title: candidate.title.clone(),
            uploader: candidate.uploader.clone(),
            rating: candidate.rating,
            posted_at: posted_secs,
            tags: candidate.tags.clone(),
            verdict,
        });
    }

    // The guard. A degraded listing is a real answer to a smaller question — useful enough to act on
    // what it *did* return, never complete enough to conclude anything about what it did not.
    let outcome = if result.degraded {
        CycleOutcome::Inconclusive {
            reason: result
                .error
                .as_ref()
                .map(|e| e.error_code.clone())
                .unwrap_or_else(|| "not signed in".to_string()),
        }
    } else {
        CycleOutcome::Completed
    };

    let authoritative = outcome.is_authoritative();
    let to_mark_seen = if authoritative {
        seen_candidates
    } else {
        Vec::new()
    };
    let (to_mark_rejected, reconsidered) = if authoritative {
        (to_mark_rejected, reconsidered)
    } else {
        (Vec::new(), Vec::new())
    };
    let (to_mark_pending, no_longer_pending) = if authoritative {
        (to_mark_pending, no_longer_pending)
    } else {
        (Vec::new(), Vec::new())
    };

    CycleDecision {
        outcome,
        records,
        actionable,
        to_mark_seen,
        to_mark_rejected,
        reconsidered,
        to_mark_pending,
        no_longer_pending,
    }
}

/// Whether a rejection could come out differently on a later check.
///
/// Only a single rule over a field that does not change is final. A failed group (`field_rule:all`)
/// does not say which of its rules failed, so it stays reconsiderable, and so does an age rule, which
/// becomes true with time.
fn rule_can_change(rule: &matcher::RejectionRule) -> bool {
    use matcher::RejectionRule::*;
    match rule {
        ExcludedCategory(_) | Withdrawn => false,
        FieldRule(field) => !matches!(field.as_str(), "category" | "uploader"),
        MissingRequiredTag(_) | ExcludedTag(_) | BelowMinimumRating | FieldUnavailable(_) => true,
    }
}

/// Assembles the persisted record of a cycle.
///
/// With a `seq` it is a summary: the rows are rebuilt from the snapshot's verdict runs on read.
/// Without one (the sequence could not be allocated) the rows are stored inline, as before summaries.
pub fn build_cycle(
    id: String,
    subscription_id: String,
    started_at: i64,
    finished_at: i64,
    decision: &CycleDecision,
    seq: Option<u64>,
) -> CheckCycle {
    let mut verdict_counts = std::collections::BTreeMap::new();
    for record in &decision.records {
        *verdict_counts
            .entry(record.verdict.tag().to_string())
            .or_insert(0u32) += 1;
    }
    CheckCycle {
        id,
        subscription_id,
        started_at,
        finished_at,
        outcome: decision.outcome.clone(),
        candidates_seen: decision.records.len() as u32,
        seq,
        verdict_counts,
        candidates: if seq.is_some() {
            Vec::new()
        } else {
            decision
                .records
                .iter()
                .take(CYCLE_RECORD_LIMIT)
                .cloned()
                .collect()
        },
    }
}

// ── Running a real check ────────────────────────────────────────────────────────────────────────

use crate::AppState;
use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};
use lanrurugi_storage::download_queue::{NewQueueItem, QueueItemOrigin};
use lanrurugi_storage::subscriptions::{
    ReservationEntry, ReservationStatus, SourceChangePolicy, SourceRemovalPolicy, SubscriptionState,
};

/// Every revision chain the library has stored, one entry per archive that carries one.
///
/// Read through the pipelined batch accessor: a library-sized set of `GET`s is one round trip, and
/// this runs once per cycle rather than once per candidate.
async fn stored_revision_chains(state: &AppState) -> Vec<Vec<(String, String)>> {
    let Ok(archives) = state.repos.archives.list_all().await else {
        return Vec::new();
    };
    let ids: Vec<lanrurugi_core::ids::ArchiveId> = archives.iter().map(|a| a.id.clone()).collect();
    match state.repos.archives.version_histories_for(&ids).await {
        Ok(rows) => rows.into_iter().map(|(_, chain)| chain).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "could not read stored revision chains");
            Vec::new()
        }
    }
}

use lanrurugi_core::clock::now_secs;

/// Runs one check for one subscription: ask the source, decide, act, record.
///
/// Best-effort throughout. A subscription that cannot be checked right now is checked again next
/// time; nothing here is allowed to abort the scheduler or leave the subscription wedged.
/// What a check *would* do, without doing any of it.
///
/// Runs the real discovery call and the real [`decide`], then throws the decision away: nothing is
/// queued, nothing is recorded as seen, no snapshot is written, no cycle is logged. Sharing `decide`
/// is the point — a preview computed by a separate code path would eventually disagree with the check
/// it claims to preview, and the disagreement would show up as a subscription that behaves unlike its
/// own preview.
///
/// Works on a disabled subscription too: "what would this rule actually catch" is a question asked
/// precisely while a subscription is switched off and being tuned.
/// Decides over candidates already in hand, without contacting the source.
///
/// Exists because a subscription's conditions are evaluated here, not at the source: only `criteria`
/// shapes the request, so changing a rule should re-judge what was already fetched rather than fetch
/// it again. The alternative — re-implementing the condition tree in the browser — would be a second
/// evaluator that eventually disagrees with the real one.
pub async fn preview_decide(
    state: &AppState,
    subscription: &Subscription,
    result: &lanrurugi_plugin::protocol::DiscoveryResult,
) -> CycleDecision {
    let seen = state
        .subscriptions
        .seen_all(&subscription.id)
        .await
        .unwrap_or_default();
    // Same context the real cycle uses, so the preview cannot promise a download the check would not
    // make (or hide one it would).
    let reconsider = state
        .subscriptions
        .rejected_all(&subscription.id)
        .await
        .unwrap_or_default();
    let reservations = state
        .subscriptions
        .list_reservations()
        .await
        .unwrap_or_default();
    let settled = super::reservations::settled_sources(&reservations, &subscription.id);
    let held = held_sources(state).await;
    let chains = stored_revision_chains(state).await;
    let held_names: Vec<String> = held.iter().map(|(source, _)| source.clone()).collect();
    let archive_for: std::collections::HashMap<&str, &str> = held
        .iter()
        .map(|(source, id)| (source.as_str(), id.as_str()))
        .collect();
    let held_archive = |source: &str| archive_for.get(source).map(|id| (*id).to_string());
    let revision = revision_lookup(&held, chains);

    let no_categories = |_: &str| Vec::<String>::new();
    let fold = |t: &str| state.equivalence.fold(t).into_owned();
    // Same bound a check's own `scan_plan` uses, so a row the pane greys out is exactly one a real
    // cycle would never have been offered.
    let window_cutoff = match &subscription.scan {
        ScanWindow::Days { days } => Some(now_secs() - i64::from(*days) * 86_400),
        ScanWindow::Pages { .. } => None,
    };
    decide(
        subscription,
        result,
        &CycleContext {
            already_seen: &seen,
            reconsider: &reconsider,
            already_held: &held_names,
            held_archive: &held_archive,
            newer_held_revision: &revision,
            discarded: &settled,
            categories_for: &no_categories,
            now: now_secs(),
            window_cutoff,
            keep_out_of_window: true,
            refreshed: &[],
            fold: &fold,
        },
    )
}

/// Fetches from the source, then decides. The listing it read is returned alongside so a later
/// re-judge can reuse it.
///
/// The scan follows the subscription's own window, so the pane's count is the count a scheduled
/// check would see (including the settled-run stop rule). Reading one page only would have made a
/// fourteen-day window display whatever fits on page one and look like that was all of it.
pub async fn preview_check_raw(
    state: &AppState,
    subscription: &Subscription,
) -> Result<(CycleDecision, lanrurugi_plugin::protocol::DiscoveryResult), String> {
    let base_args = scan_base_args(state, subscription).await?;
    let (mut plan, _) = scan_plan(subscription);
    // The preview answers "what is in this window", not "what will the next check read": the check
    // stops as soon as it has seen a run of already-settled works, and a steady-state subscription
    // would make every preview look like one page again. Keep the window's own boundaries only.
    plan.stop_on_cache = false;
    let known = known_sources(state, &subscription.id).await;
    let outcome = scan_listing(
        state,
        subscription,
        &base_args,
        |source| known.contains(source),
        &plan,
        |_, _| {},
    )
    .await?;
    let decision = preview_decide(state, subscription, &outcome.result).await;
    Ok((decision, outcome.result))
}

/// Folds hand-entered cookies and headers into the same keys a login plugin's result goes into.
///
/// Merged rather than replacing: a source may need a plugin-supplied session *and* one header the
/// plugin knows nothing about. The manual values win on a conflict, since they are the more specific
/// statement of intent — someone typed them for this subscription.
fn apply_manual_credentials(
    args: &mut serde_json::Value,
    credentials: &lanrurugi_storage::subscriptions::Credentials,
) {
    if credentials.is_empty() {
        return;
    }
    let Some(obj) = args.as_object_mut() else {
        return;
    };

    if !credentials.cookies.trim().is_empty() {
        let existing = obj
            .get("user_agent_cookies")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let merged = if existing.is_empty() {
            credentials.cookies.trim().to_string()
        } else {
            format!("{existing}; {}", credentials.cookies.trim())
        };
        obj.insert("user_agent_cookies".into(), serde_json::json!(merged));
    }

    if !credentials.headers.trim().is_empty() {
        let mut headers = obj
            .get("user_agent_headers")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        // One `Name: value` per line, which is how they are read off a browser's network panel.
        for line in credentials.headers.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let (name, value) = (name.trim(), value.trim());
            if !name.is_empty() {
                headers.insert(name.to_string(), serde_json::json!(value));
            }
        }
        obj.insert("user_agent_headers".into(), serde_json::json!(headers));
    }
}

/// Fetches one chunk of a listing, collapsing concurrent identical requests onto one source call.
///
/// Unlike a time-based cache this can never serve data the source has not just produced: only calls
/// in flight at the same moment share, and they would have been asking for the same thing anyway.
/// The whole argument set is part of the key — a chunk's page budget and resume cursor change what
/// the call means.
async fn fetch_listing_with(
    state: &AppState,
    subscription: &Subscription,
    args: serde_json::Value,
) -> Result<lanrurugi_plugin::protocol::DiscoveryResult, String> {
    let key = format!(
        "{}\n{}",
        subscription.source,
        serde_json::to_string(&args).unwrap_or_default()
    );
    let singleflight = state.discovery_singleflight.clone();
    let state = state.clone();
    let source = subscription.source.clone();
    Arc::unwrap_or_clone(
        singleflight
            .run(key, || async move {
                Arc::new(discover_with(&state, &source, args).await)
            })
            .await,
    )
}

async fn discover_with(
    state: &AppState,
    source: &str,
    args: serde_json::Value,
) -> Result<lanrurugi_plugin::protocol::DiscoveryResult, String> {
    // `None` means the extension has no `discover` at all — distinct from a discovery that ran and
    // found nothing, and worth saying so rather than showing an empty preview.
    let Some(result) = state
        .plugins
        .discover(source, args)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Err("this source no longer offers discovery".into());
    };

    Ok(result)
}

/// What one scan is allowed to do, independent of how the pages come back.
struct ScanPlan {
    page_budget: u32,
    posted_after: Option<i64>,
    stop_on_cache: bool,
    /// Reconsiderable works inside the window, and the oldest of their publication times. The
    /// settled-run stop waits until the listing has passed that time or shown them all, or a
    /// rejected work further down the listing would never be looked at again.
    pending: std::collections::HashSet<String>,
    oldest_pending: Option<i64>,
}

/// Whether a run of settled works may end the scan, given which reconsiderable works are still
/// unseen and the oldest publication time read so far.
fn may_stop_on_cache(
    unseen_pending: usize,
    oldest_read: Option<i64>,
    oldest_pending: Option<i64>,
) -> bool {
    match oldest_pending {
        None => true,
        Some(_) if unseen_pending == 0 => true,
        Some(pending) => oldest_read.is_some_and(|read| read <= pending),
    }
}

struct ScanOutcome {
    result: DiscoveryResult,
    stopped_by_cache: bool,
}

/// The scan a subscription's own settings describe: a page budget, or a time window that ends at
/// the age cutoff. Returns the plan plus whether this cycle is the first after the rules changed.
fn scan_plan(subscription: &Subscription) -> (ScanPlan, bool) {
    let (page_budget, posted_after) = match subscription.scan {
        ScanWindow::Pages { pages } => (pages.min(MAX_SCAN_PAGES), None),
        ScanWindow::Days { days } => (MAX_SCAN_PAGES, Some(now_secs() - i64::from(days) * 86_400)),
    };
    // The one cycle that must not trust the cache is the first after the rules changed: everything
    // the old rules rejected is a fresh question again, and stopping on it would make an edit look
    // inert until the next scheduled check.
    let settings_just_changed = match (
        subscription.settings_changed_at,
        subscription.last_checked_at,
    ) {
        (Some(changed), Some(checked)) => changed > checked,
        (Some(_), None) => true,
        _ => false,
    };
    let stop_on_cache =
        matches!(subscription.scan, ScanWindow::Days { .. }) && !settings_just_changed;
    (
        ScanPlan {
            page_budget,
            posted_after,
            stop_on_cache,
            pending: Default::default(),
            oldest_pending: None,
        },
        settings_just_changed,
    )
}

/// The criteria plus whatever signed-in state the source declared it needs.
async fn scan_base_args(
    state: &AppState,
    subscription: &Subscription,
) -> Result<serde_json::Value, String> {
    let info = state
        .plugins
        .plugin_info(&subscription.source)
        .await
        .map_err(|e| e.to_string())?;
    let mut args = serde_json::to_value(&subscription.criteria).unwrap_or_default();
    if let Some(obj) = args.as_object_mut() {
        // The page budget belongs to the scan plan, not to the stored criteria.
        obj.remove("max_pages");
    }
    let mut args = crate::plugins::with_login_cookies(state, &info, args).await;
    apply_manual_credentials(&mut args, &subscription.credentials);
    Ok(args)
}

/// Sources a scan should treat as handled already: seen, rejected, settled, and held in the library.
async fn known_sources(
    state: &AppState,
    subscription_id: &str,
) -> std::collections::HashSet<String> {
    let seen = state
        .subscriptions
        .seen_all(subscription_id)
        .await
        .unwrap_or_default();
    let reconsider = state
        .subscriptions
        .rejected_all(subscription_id)
        .await
        .unwrap_or_default();
    let reservations = state
        .subscriptions
        .list_reservations()
        .await
        .unwrap_or_default();
    let settled = super::reservations::settled_sources(&reservations, subscription_id);
    let held = held_sources(state).await;
    seen.into_iter()
        .chain(reconsider)
        .chain(settled)
        .chain(held.into_iter().map(|(source, _)| source))
        .collect()
}

/// Pages the listing until the plan says stop.
///
/// The host owns paging because only it can see what is already settled: the extension cannot know
/// that a chunk contained a hundred works a previous cycle already handled, and that is exactly the
/// signal that ends a steady-state scan after a page or two. `on_chunk` reports progress after every
/// chunk; `Err` means the very first call failed, so there is nothing partial to return.
async fn scan_listing<F>(
    state: &AppState,
    subscription: &Subscription,
    base_args: &serde_json::Value,
    is_known: F,
    plan: &ScanPlan,
    mut on_chunk: impl FnMut(u32, usize),
) -> Result<ScanOutcome, String>
where
    F: Fn(&str) -> bool,
{
    let mut collected: Vec<DiscoveredCandidate> = Vec::new();
    let mut collected_sources = std::collections::HashSet::new();
    let mut cache_run = 0usize;
    let mut pages_read = 0u32;
    let mut cursor: Option<String> = None;
    let mut degraded = false;
    let mut error = None;
    let mut stop_reason = None;
    let mut stopped_by_cache = false;
    let mut unseen_pending = plan.pending.clone();
    let mut oldest_read: Option<i64> = None;
    // The first chunk is deliberately one page: in steady state it is enough to hit the settled run
    // and stop, and a larger first chunk would re-read uploads the previous cycle already handled.
    let mut chunk = 1u32;

    loop {
        let remaining = plan.page_budget.saturating_sub(pages_read);
        if remaining == 0 {
            break;
        }
        let this_chunk = chunk.min(remaining);
        let mut args = base_args.clone();
        if let Some(obj) = args.as_object_mut() {
            obj.insert("max_pages".into(), serde_json::json!(this_chunk));
            if let Some(cursor) = &cursor {
                obj.insert("start_after".into(), serde_json::json!(cursor));
            }
            if let Some(cutoff) = plan.posted_after {
                obj.insert("posted_after".into(), serde_json::json!(cutoff));
            }
            let budget = (MAX_SCAN_CANDIDATES as usize)
                .saturating_sub(collected.len())
                .max(1);
            obj.insert("max_candidates".into(), serde_json::json!(budget));
        }

        let result = match fetch_listing_with(state, subscription, args).await {
            Ok(result) => result,
            Err(e) => {
                if collected.is_empty() {
                    return Err(e);
                }
                break;
            }
        };
        let DiscoveryResult {
            candidates,
            degraded: chunk_degraded,
            error: chunk_error,
            next_cursor,
            pages_read: chunk_pages,
            stop_reason: chunk_stop,
        } = result;

        degraded |= chunk_degraded;
        if let Some(chunk_error) = chunk_error {
            // A source that could not be read at all tells us nothing about what exists. Keep a
            // partial answer from earlier chunks only when there is one to keep.
            if collected.is_empty() {
                error = Some(chunk_error);
            }
            break;
        }
        // Older extensions do not report this; one call is still at least one page.
        pages_read += chunk_pages.max(1);

        for candidate in candidates.unwrap_or_default() {
            if !collected_sources.insert(candidate.source.clone()) {
                continue;
            }
            if is_known(candidate.source.as_str()) {
                cache_run += 1;
            } else {
                cache_run = 0;
            }
            unseen_pending.remove(&candidate.source);
            if let Some(posted) = candidate
                .posted_at
                .as_deref()
                .and_then(matcher::parse_posted_at)
            {
                oldest_read = Some(oldest_read.map_or(posted, |o: i64| o.min(posted)));
            }
            collected.push(candidate);
            if collected.len() >= MAX_SCAN_CANDIDATES as usize {
                break;
            }
        }

        on_chunk(pages_read, collected.len());

        if plan.stop_on_cache
            && cache_run >= SCAN_CACHE_RUN
            && may_stop_on_cache(unseen_pending.len(), oldest_read, plan.oldest_pending)
        {
            stopped_by_cache = true;
            break;
        }
        if let Some(stop) = chunk_stop {
            stop_reason = Some(stop);
            break;
        }
        if collected.len() >= MAX_SCAN_CANDIDATES as usize {
            break;
        }
        cursor = next_cursor;
        if cursor.is_none() {
            break;
        }
        // Past a settled run and only still reading for reconsiderable works: one page at a time,
        // so the extra reading stops as soon as their time is passed.
        chunk = if plan.stop_on_cache && cache_run >= SCAN_CACHE_RUN {
            1
        } else {
            5
        };
    }

    Ok(ScanOutcome {
        result: DiscoveryResult {
            candidates: Some(collected),
            degraded,
            error,
            next_cursor: None,
            pages_read,
            stop_reason,
        },
        stopped_by_cache,
    })
}

/// Only an enabled subscription spends anything on its own. A manual check of a disabled or paused
/// one still runs, but its matches wait for approval instead of entering the download queue.
fn downloads_automatically(subscription: &Subscription) -> bool {
    subscription.auto_download && subscription.state == SubscriptionState::Enabled
}

/// From this many unanswered approvals on, a check says so in the log.
const PENDING_BACKLOG_NOTICE: usize = 20;

/// What started a check, for its log lines.
#[derive(Debug, Clone, Copy)]
pub enum CheckTrigger {
    Scheduled,
    Manual,
}

/// Where this check's matches went, summarised in its "finished" log line (#294).
#[derive(Debug, Default)]
struct Routed {
    queued: usize,
    start_failed: usize,
    pending: usize,
    already_pending: usize,
    reserved: usize,
}

pub async fn run_check(state: &AppState, subscription_id: &str, trigger: CheckTrigger) {
    let Ok(Some(mut subscription)) = state.subscriptions.get(subscription_id).await else {
        return;
    };

    let started_at = now_secs();
    // One line when a check starts and one when it ends, so "when was it last checked, what did it
    // find, why did nothing download" is answerable from the log alone (#294).
    tracing::info!(
        %subscription_id,
        name = %subscription.name,
        ?trigger,
        window = ?subscription.scan,
        auto_download = downloads_automatically(&subscription),
        "subscription check started"
    );

    // Discovery runs with whatever signed-in state the source declared it needs, exactly like a
    // metadata or download call — subscriptions introduce no second credential path.
    let base_args = match scan_base_args(state, &subscription).await {
        Ok(args) => args,
        Err(e) => {
            tracing::warn!(%subscription_id, error = %e, "subscription check failed: source is no longer installed");
            return;
        }
    };

    // Everything the scan's own stop rule needs, plus what the decision below needs. Read before
    // discovery because deciding whether to keep paging requires knowing what is already settled —
    // the extension cannot, since only the host holds that cache.
    let seen = state
        .subscriptions
        .seen_all(subscription_id)
        .await
        .unwrap_or_default();
    let reconsider = state
        .subscriptions
        .rejected_all(subscription_id)
        .await
        .unwrap_or_default();
    let pending = state
        .subscriptions
        .pending_all(subscription_id)
        .await
        .unwrap_or_default();
    // The library's stored revision chains, read in one round trip: every "is this candidate an
    // older revision of something we hold?" below is then answered without touching the network.
    let chains = stored_revision_chains(state).await;
    let reservations = state
        .subscriptions
        .list_reservations()
        .await
        .unwrap_or_default();
    let settled = super::reservations::settled_sources(&reservations, subscription_id);
    let held = held_sources(state).await;
    let known: std::collections::HashSet<&str> = seen
        .iter()
        .chain(reconsider.iter())
        .chain(settled.iter())
        .chain(held.iter().map(|(source, _)| source))
        .map(String::as_str)
        .collect();

    // Read before the scan: the settled-run stop needs the publication times of the reconsiderable
    // works, and the diff afterwards needs the rest.
    let previous_snapshot = state
        .subscriptions
        .snapshot(subscription_id)
        .await
        .unwrap_or_default();
    let source_info = state.plugins.plugin_info(&subscription.source).await.ok();
    let data_version = source_info.as_ref().map_or(1, |i| i.data_version);

    let scan = subscription.scan;
    let (mut plan, _) = scan_plan(&subscription);
    let can_refresh = source_info
        .as_ref()
        .is_some_and(|i| i.has_capability("refresh_sources"));
    // A source that can re-read works directly covers every reconsiderable work the scan does not
    // reach, so only one that cannot needs the scan to keep paging for them.
    if let (Some(cutoff), false) = (plan.posted_after, can_refresh) {
        for source in &reconsider {
            let posted = previous_snapshot
                .get(source)
                .and_then(|e| e.posted_at.as_deref())
                .and_then(matcher::parse_posted_at);
            if let Some(posted) = posted.filter(|p| *p >= cutoff) {
                plan.pending.insert(source.clone());
                plan.oldest_pending = Some(plan.oldest_pending.map_or(posted, |o| o.min(posted)));
            }
        }
    }
    let outcome = match scan_listing(
        state,
        &subscription,
        &base_args,
        |source| known.contains(source),
        &plan,
        |pages, candidates| emit_scan_progress(state, &subscription, pages, candidates, false),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(e) => {
            tracing::warn!(%subscription_id, error = %e, "subscription check failed: discovery call failed");
            emit_scan_progress(state, &subscription, 0, 0, true);
            return;
        }
    };
    let stopped_by_cache = outcome.stopped_by_cache;
    let mut result = outcome.result;

    // Reconsiderable works the listing did not show — out of the window now, or past where the scan
    // stopped — are read directly, so a rating that rose is still noticed.
    let mut refreshed = if result.error.is_none() && can_refresh {
        refresh_unlisted(state, &subscription, &base_args, &reconsider, &mut result).await
    } else {
        Vec::new()
    };
    // Works that waited on their publication time alone and are no longer listed are decided on what
    // the snapshot last saw: once a work has left the source, fresher information may not exist.
    if result.error.is_none() && !result.degraded {
        let cached = cached_pending(&pending, &previous_snapshot, &result);
        refreshed.extend(cached.iter().map(|c| c.source.clone()));
        result
            .candidates
            .get_or_insert_with(Vec::new)
            .extend(cached);
    }

    if stopped_by_cache {
        tracing::debug!(
            %subscription_id,
            candidates = result.candidates.as_ref().map_or(0, |c| c.len()),
            "scan stopped on settled works"
        );
    }

    // A snapshot diff may only report works as *removed from the source* when this cycle saw the
    // whole window. A day-window scan that stopped on settled works, hit the cap, or ran out of
    // page budget saw a prefix, and everything after it would look deleted. A page-window scan
    // answers exactly the range it was asked about, so its own budget is the complete answer.
    let scan_complete = match scan {
        ScanWindow::Pages { .. } => true,
        ScanWindow::Days { .. } => {
            !stopped_by_cache
                && matches!(
                    result.stop_reason,
                    Some(DiscoveryStop::End | DiscoveryStop::Age)
                )
        }
    };

    emit_scan_progress(
        state,
        &subscription,
        result.pages_read,
        result.candidates.as_ref().map_or(0, |c| c.len()),
        true,
    );

    let held_names: Vec<String> = held.iter().map(|(source, _)| source.clone()).collect();
    let archive_for: std::collections::HashMap<&str, &str> = held
        .iter()
        .map(|(source, id)| (source.as_str(), id.as_str()))
        .collect();
    let held_archive = |source: &str| archive_for.get(source).map(|id| (*id).to_string());
    let revision = revision_lookup(&held, chains);
    let decision = {
        let no_categories = |_: &str| Vec::<String>::new();
        let fold = |t: &str| state.equivalence.fold(t).into_owned();
        let ctx = CycleContext {
            already_seen: &seen,
            reconsider: &reconsider,
            already_held: &held_names,
            held_archive: &held_archive,
            newer_held_revision: &revision,
            discarded: &settled,
            categories_for: &no_categories,
            now: now_secs(),
            window_cutoff: plan.posted_after,
            keep_out_of_window: false,
            refreshed: &refreshed,
            fold: &fold,
        };
        decide(&subscription, &result, &ctx)
    };

    // Queue (or hold for approval) whatever survived.
    // Already-pending items are skipped so repeated checks don't pile up duplicates of the same
    // unanswered question.
    let pending_already = state
        .subscriptions
        .pending_sources(subscription_id)
        .await
        .unwrap_or_default();

    let mut routed = Routed::default();
    for source in &decision.actionable {
        if !downloads_automatically(&subscription) {
            // Nothing is spent until the user approves. Recorded as its own addressable entry
            // rather than left in the cycle log: that log is bounded by age, so an unanswered
            // question would quietly expire out of it.
            if pending_already.iter().any(|p| p == source) {
                routed.already_pending += 1;
                continue;
            }
            // Carried over from the cycle record rather than left empty: the approval list is
            // where the user decides, and deciding from a bare gid URL is not deciding.
            let title = decision
                .records
                .iter()
                .find(|r| &r.source_url == source)
                .map(|r| r.title.clone())
                .unwrap_or_default();
            let entry = lanrurugi_storage::subscriptions::PendingApproval {
                id: uuid::Uuid::new_v4().to_string(),
                subscription_id: subscription_id.to_string(),
                source_url: source.clone(),
                title,
                created_at: now_secs(),
            };
            let _ = state.subscriptions.save_pending(&entry).await;
            routed.pending += 1;
            continue;
        }
        // The subscription's own `source` is the *discovery* plugin, which has no `execDownload` —
        // the download plugin that owns this URL has to be resolved separately, exactly as the
        // Upload page resolves it client-side for a manual add. Everything the download-plugin
        // settings page governs (domain concurrency/rate rules, revision policies, plugin
        // parameters) is keyed off this namespace, so resolving it here is also what makes those
        // settings apply to a subscription's downloads.
        let Some((download_namespace, _)) =
            crate::plugins::resolve_download_plugin_for_url(state, source).await
        else {
            // Matched, but nothing installed can download it. Recorded as a reservation rather than
            // dropped, and (via `settled_sources`) not re-offered every cycle.
            let entry = ReservationEntry {
                id: uuid::Uuid::new_v4().to_string(),
                subscription_id: subscription_id.to_string(),
                source_url: source.clone(),
                reason: super::reservations::ReservationReason::NoDownloadPlugin.as_key(),
                status: ReservationStatus::Waiting,
                created_at: now_secs(),
            };
            let _ = state.subscriptions.save_reservation(&entry).await;
            routed.reserved += 1;
            continue;
        };
        let overwrite_on_duplicate =
            crate::plugins::resolve_queue_overwrite_on_duplicate(state, &download_namespace).await;

        let queued = state
            .download_queue
            .add(NewQueueItem {
                origin: QueueItemOrigin::Download,
                // Traces the resulting archive back to the rule responsible (FR-022), and lets the
                // delete flow offer to stop this subscription re-fetching it.
                subscription_id: Some(subscription_id.to_string()),
                url: source.clone(),
                plugin_namespace: download_namespace,
                file_size: None,
                category: subscription.target_category.clone(),
                metadata_tags: subscription.metadata_tags.clone(),
                auto_fetch_metadata: subscription.enrich_metadata,
                overwrite_on_duplicate,
                // Enters the queue the same way a manually added URL does, so it inherits the
                // existing start/stop/retry behaviour rather than getting a path of its own.
                state: lanrurugi_storage::download_queue::DownloadQueueState::Queued,
            })
            .await;
        match queued {
            Ok(item) => {
                routed.queued += 1;
                let source = crate::plugins::trim_url(&item.url);
                // Queued again, so it is not a deleted row any more — the history should follow the
                // new decision rather than keep saying the user threw this work away.
                if let Err(e) = state
                    .subscriptions
                    .forget_deleted(subscription_id, std::slice::from_ref(&source))
                    .await
                {
                    tracing::warn!(%subscription_id, error = %e, "could not clear a deleted-work record");
                }
                // The accepted list is what the history's "accepted" tab is built from, so a work
                // the check just queued has to be in it even if its queue row is later swept.
                if let Err(e) = state
                    .subscriptions
                    .mark_accepted(subscription_id, std::slice::from_ref(&source))
                    .await
                {
                    tracing::warn!(%subscription_id, error = %e, "could not record an accepted work");
                }
                // "Download automatically" means started, not merely enqueued: nothing would ever
                // pick a `Queued` item up on its own (only the upload page's own Start buttons call
                // into `start_one`). See `start_item_from_subscription`'s own docs.
                //
                // Recorded *after* the attempt so the entry carries what actually happened: a start
                // that failed leaves the item queued and startable, which is worth seeing in the
                // audit log rather than being described as a success.
                let started = crate::download_queue::start_item_from_subscription(state, &item.id)
                    .await
                    .map_err(|e| {
                        // Left queued and startable: the upload page's own Start button still
                        // works, so this is a warning rather than a lost work item.
                        tracing::warn!(%subscription_id, item = %item.id, error = %e, "subscription download could not be started automatically");
                        routed.start_failed += 1;
                        e
                    });
                crate::activity::record_manual(
                    state,
                    None,
                    action_types::AUTO_DOWNLOAD,
                    ActivityTarget {
                        id: Some(subscription_id.to_string()),
                        label: Some(source.clone()),
                        kind: Some("subscription".to_string()),
                    },
                    match &started {
                        Ok(_) => Outcome::Success,
                        // `started`'s own `Err` is consumed below; the reason is cloned here so the
                        // record still says why.
                        Err(reason) => Outcome::Failure {
                            reason: reason.clone(),
                        },
                    },
                    None,
                    Some(serde_json::json!({
                        "subscription_id": subscription_id,
                        "subscription": subscription.name,
                        "queue_item_id": item.id,
                        "plugin_namespace": item.plugin_namespace,
                        "url": item.url,
                        "job_id": started.ok(),
                    })),
                )
                .await;
            }
            Err(e) => {
                // Could not even enqueue — reserve it so the work is not silently lost.
                let entry = ReservationEntry {
                    id: uuid::Uuid::new_v4().to_string(),
                    subscription_id: subscription_id.to_string(),
                    source_url: source.clone(),
                    reason: super::reservations::ReservationReason::DownloadFailed(e.to_string())
                        .as_key(),
                    status: ReservationStatus::Waiting,
                    created_at: now_secs(),
                };
                let _ = state.subscriptions.save_reservation(&entry).await;
                routed.reserved += 1;
            }
        }
    }

    // Unanswered approvals piling up is the usual reason "nothing downloads" (#294).
    let waiting = pending_already.len() + routed.pending;
    if !downloads_automatically(&subscription) && waiting >= PENDING_BACKLOG_NOTICE {
        tracing::info!(%subscription_id, waiting, "subscription matches are waiting for approval; automatic download is off");
    }

    // The guard, enforced at the one place it matters: only an authoritative cycle may record works
    // as seen. `decide` already returns an empty list otherwise, so this is belt and braces.
    if decision.outcome.is_authoritative() {
        // A rejection is remembered as *reconsiderable* rather than settled, and one that has since
        // been taken stops being a question.
        if let Err(e) = state
            .subscriptions
            .mark_rejected(subscription_id, &decision.to_mark_rejected)
            .await
        {
            tracing::warn!(%subscription_id, error = %e, "could not record reconsiderable works");
        }
        if let Err(e) = state
            .subscriptions
            .forget_rejected(subscription_id, &decision.reconsidered)
            .await
        {
            tracing::warn!(%subscription_id, error = %e, "could not clear reconsidered works");
        }
        let decided: Vec<String> = decision
            .no_longer_pending
            .iter()
            .filter(|s| pending.contains(s))
            .cloned()
            .collect();
        if let Err(e) = state
            .subscriptions
            .forget_pending(subscription_id, &decided)
            .await
        {
            tracing::warn!(%subscription_id, error = %e, "could not clear decided waiting works");
        }
        if let Err(e) = state
            .subscriptions
            .mark_pending(subscription_id, &decision.to_mark_pending)
            .await
        {
            tracing::warn!(%subscription_id, error = %e, "could not record waiting works");
        }
    }
    if decision.outcome.is_authoritative() && !decision.to_mark_seen.is_empty() {
        let _ = state
            .subscriptions
            .mark_seen(subscription_id, &decision.to_mark_seen)
            .await;
    }

    let seq = match state.subscriptions.next_cycle_seq(subscription_id).await {
        Ok(seq) => Some(seq),
        Err(e) => {
            tracing::warn!(%subscription_id, error = %e, "could not allocate a cycle number; storing its rows inline");
            None
        }
    };
    let snapshot = apply_snapshot_diff(
        state,
        &subscription,
        &result,
        &decision,
        SnapshotInputs {
            scan_complete,
            previous: &previous_snapshot,
            seq,
            data_version,
            refreshed: &refreshed,
            reconsider: &reconsider,
            window_cutoff: plan.posted_after,
        },
    )
    .await;

    let cycle = build_cycle(
        uuid::Uuid::new_v4().to_string(),
        subscription_id.to_string(),
        started_at,
        now_secs(),
        &decision,
        seq,
    );
    if let Err(e) = state
        .subscriptions
        .record_cycle_with_snapshot(&cycle, &snapshot.to_save, &snapshot.to_remove)
        .await
    {
        tracing::warn!(%subscription_id, error = %e, "failed to record the check and its snapshot");
    }
    tracing::info!(
        %subscription_id,
        name = %subscription.name,
        outcome = ?decision.outcome,
        pages_read = result.pages_read,
        candidates = result.candidates.as_ref().map_or(0, |c| c.len()),
        refreshed = refreshed.len(),
        matched = decision.actionable.len(),
        queued = routed.queued,
        start_failed = routed.start_failed,
        pending = routed.pending,
        already_pending = routed.already_pending,
        reserved = routed.reserved,
        filtered_or_held = decision.records.len().saturating_sub(decision.actionable.len()),
        stop_reason = ?result.stop_reason,
        stopped_by_cache,
        secs = now_secs() - started_at,
        "subscription check finished"
    );

    // `last_checked_at` advances even for a degraded or failed cycle: the source *was* contacted,
    // and retrying immediately would hammer a source that is already struggling. The next scheduled
    // check will try again.
    // Only this field, onto the subscription as it is now: an edit or a disable made while this
    // check ran must stay.
    let checked_at = now_secs();
    subscription.last_checked_at = Some(checked_at);
    let _ = state
        .subscriptions
        .update(&subscription.id, |s| s.last_checked_at = Some(checked_at))
        .await;

    let _ = state
        .subscriptions
        .prune_reservations(super::scheduler::RESERVATION_LIMIT)
        .await;
}

/// Normalised source URLs already in the library, so a work held under any of them is not offered
/// again.
/// Diffs this listing against the snapshot it last produced, persists the result, and carries out
/// whatever the subscription's own policies ask for (FR-012b–e, issue #111).
///
/// Separated from `decide` because this is all I/O and policy, while `decide` stays pure.
/// Reports how far a running check has read. Deliberately fire-and-forget: a progress event is
/// not part of the check's result, and no subscriber is a normal state (tests, bench, no UI open).
fn emit_scan_progress(
    state: &AppState,
    subscription: &Subscription,
    pages_read: u32,
    candidates: usize,
    done: bool,
) {
    let Some(tx) = &state.subscription_check_tx else {
        return;
    };
    let _ = tx.send(serde_json::json!({
        "subscription_id": subscription.id,
        "name": subscription.name,
        "pages_read": pages_read,
        "candidates": candidates,
        "done": done,
    }));
}

/// What the snapshot diff needs beyond the listing and the decision.
struct SnapshotInputs<'a> {
    scan_complete: bool,
    previous:
        &'a std::collections::HashMap<String, lanrurugi_storage::subscriptions::SnapshotEntry>,
    seq: Option<u64>,
    data_version: u32,
    refreshed: &'a [String],
    reconsider: &'a [String],
    window_cutoff: Option<i64>,
}

/// Waiting works this listing did not show, rebuilt from the snapshot's last sighting. One whose
/// publication time lies inside the stretch this listing covered has disappeared from the source
/// (`withdrawn`); one older than everything listed was only pushed past the scan and has not.
fn cached_pending(
    pending: &[String],
    snapshot: &std::collections::HashMap<String, lanrurugi_storage::subscriptions::SnapshotEntry>,
    result: &DiscoveryResult,
) -> Vec<DiscoveredCandidate> {
    let listed = result.candidates.as_deref().unwrap_or(&[]);
    let present: std::collections::HashSet<&str> =
        listed.iter().map(|c| c.source.as_str()).collect();
    let oldest_listed = listed
        .iter()
        .filter_map(|c| c.posted_at.as_deref().and_then(matcher::parse_posted_at))
        .min();
    let reached_end = matches!(result.stop_reason, Some(DiscoveryStop::End));
    pending
        .iter()
        .filter(|source| !present.contains(source.as_str()))
        .filter_map(|source| snapshot.get(source))
        .map(|entry| {
            let posted = entry
                .posted_at
                .as_deref()
                .and_then(matcher::parse_posted_at);
            let inside = match (posted, oldest_listed) {
                (Some(posted), Some(oldest)) => posted >= oldest,
                _ => reached_end,
            };
            DiscoveredCandidate {
                source: entry.source.clone(),
                title: entry.title.clone(),
                posted_at: entry.posted_at.clone(),
                rating: entry.rating,
                tags: entry.tags.clone(),
                category: entry.category.clone(),
                uploader: entry.uploader.clone(),
                pages: entry.pages,
                size: entry.size,
                withdrawn: inside,
            }
        })
        .collect()
}

/// Reads the reconsiderable works the listing did not show through the source's `refreshSources`
/// and appends them to `result`. Returns which sources were read this way.
async fn refresh_unlisted(
    state: &AppState,
    subscription: &Subscription,
    base_args: &serde_json::Value,
    reconsider: &[String],
    result: &mut DiscoveryResult,
) -> Vec<String> {
    let listed: std::collections::HashSet<&str> = result
        .candidates
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|c| c.source.as_str())
        .collect();
    let wanted: Vec<&String> = reconsider
        .iter()
        .filter(|s| !listed.contains(s.as_str()))
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut args = base_args.clone();
    if let Some(obj) = args.as_object_mut() {
        obj.insert("sources".into(), serde_json::json!(wanted));
    }
    let refreshed = match state
        .plugins
        .refresh_sources(&subscription.source, args)
        .await
    {
        Ok(Some(refreshed)) if refreshed.error.is_none() => refreshed,
        Ok(_) => return Vec::new(),
        Err(e) => {
            tracing::warn!(subscription_id = %subscription.id, error = %e, "could not refresh reconsiderable works");
            return Vec::new();
        }
    };
    let wanted: std::collections::HashSet<&str> = wanted.iter().map(|s| s.as_str()).collect();
    let fresh: Vec<DiscoveredCandidate> = refreshed
        .candidates
        .unwrap_or_default()
        .into_iter()
        .filter(|c| wanted.contains(c.source.as_str()))
        .collect();
    let sources = fresh.iter().map(|c| c.source.clone()).collect();
    result.candidates.get_or_insert_with(Vec::new).extend(fresh);
    sources
}

async fn apply_snapshot_diff(
    state: &AppState,
    subscription: &Subscription,
    result: &lanrurugi_plugin::protocol::DiscoveryResult,
    decision: &CycleDecision,
    inputs: SnapshotInputs<'_>,
) -> super::snapshot::SnapshotDiff {
    let candidates = result.candidates.as_deref().unwrap_or(&[]);
    let previous = inputs.previous;

    let fold = |t: &str| state.equivalence.fold(t).into_owned();
    let still_matches = |c: &lanrurugi_plugin::protocol::DiscoveredCandidate| {
        // Only the subscription's own filters: whether it is *held* is a separate question, and a
        // held work that stopped matching is still worth telling the user about.
        // The same evaluation the decision itself uses, so "still matches" and "matched" can never
        // diverge. A premature candidate counts as still matching: it has not stopped qualifying, it
        // simply has not finished qualifying.
        !matches!(
            matcher::evaluate_outcome(c, &subscription.filters, &[], now_secs(), &fold),
            matcher::Outcome::Rejected(_)
        )
    };

    let verdicts: std::collections::HashMap<String, CandidateVerdict> = decision
        .records
        .iter()
        .map(|r| (r.source_url.clone(), r.verdict.clone()))
        .collect();
    let refreshed: std::collections::HashSet<String> = inputs.refreshed.iter().cloned().collect();
    let reconsider: std::collections::HashSet<String> = inputs.reconsider.iter().cloned().collect();
    let now = now_secs();
    let prune = match subscription.scan {
        ScanWindow::Days { .. } => inputs.window_cutoff.map_or(
            super::snapshot::PruneRule::Never,
            super::snapshot::PruneRule::PostedBefore,
        ),
        // No age bound: dropped once unlisted for a few checks' worth of time.
        ScanWindow::Pages { .. } => {
            super::snapshot::PruneRule::LastSeenBefore(now - 3 * subscription.interval_secs as i64)
        }
    };
    let diff = super::snapshot::diff_with(
        candidates,
        previous,
        &super::snapshot::DiffContext {
            authoritative: decision.outcome.is_authoritative() && inputs.scan_complete,
            now,
            still_matches: &still_matches,
            seq: inputs.seq,
            verdicts: &verdicts,
            data_version: inputs.data_version,
            refreshed: &refreshed,
            window_cutoff: inputs.window_cutoff,
            oldest_kept_seq: inputs
                .seq
                .map_or(0, |s| s.saturating_sub(CYCLE_HISTORY_LIMIT as u64 - 1)),
            prune,
            reconsider: &reconsider,
        },
    );

    for removed in &diff.removed {
        // Withdrawing an unanswered question regardless of policy: the work is gone from the source,
        // so asking the user whether to download it is asking something already settled. Only the
        // *held* archive is policy-governed, and no policy touches it.
        if let Ok(pending) = state.subscriptions.list_pending().await {
            for entry in pending
                .iter()
                .filter(|p| p.subscription_id == subscription.id && &p.source_url == removed)
            {
                let _ = state.subscriptions.delete_pending(&entry.id).await;
            }
        }
        match subscription.on_source_removed {
            SourceRemovalPolicy::Ignore => {}
            SourceRemovalPolicy::MarkOnly | SourceRemovalPolicy::Notify => {
                // The mark itself already lives in the snapshot entry; this is the operator-visible
                // trace. Nothing is deleted from the library under any policy (FR-012d).
                tracing::info!(
                    subscription_id = %subscription.id,
                    source = %removed,
                    "work no longer listed at the source"
                );
            }
        }
    }

    if subscription.on_source_changed == SourceChangePolicy::RefetchMetadata {
        let held = held_archive_ids(state).await;
        for change in &diff.changed {
            let Some(archive_id) = held.get(&change.source) else {
                continue;
            };
            // Re-runs the metadata capability rather than copying snapshot values across: a listing
            // truncates its tag list, so writing those tags onto the archive would delete real ones.
            // That path also keeps the existing merge-never-delete rule.
            let summary = crate::plugins::run_enabled_metadata_plugins_on_archive(
                state, archive_id, None, false,
            )
            .await;
            tracing::info!(
                subscription_id = %subscription.id,
                source = %change.source,
                %archive_id,
                added_tags = summary.added_tags,
                "re-enriched metadata after a source-side change"
            );
        }
    }
    diff
}

/// Canonical source URL to the id of the archive holding it, from the `source:` tag every downloaded
/// archive carries.
async fn held_archive_ids(state: &AppState) -> std::collections::HashMap<String, String> {
    let Ok(archives) = state.repos.archives.list_all().await else {
        return std::collections::HashMap::new();
    };
    let mut out = std::collections::HashMap::new();
    for archive in archives {
        for tag in archive.tags.as_string().split(',') {
            if let Some(source) = tag.trim().strip_prefix("source:") {
                out.insert(crate::plugins::trim_url(source), archive.id.0.clone());
            }
        }
    }
    out
}

async fn held_sources(state: &AppState) -> Vec<(String, String)> {
    let Ok(archives) = state.repos.archives.list_all().await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for archive in archives {
        for tag in archive.tags.as_string().split(',') {
            if let Some(source) = tag.trim().strip_prefix("source:") {
                out.push((crate::plugins::trim_url(source), archive.id.to_string()));
            }
        }
    }
    out
}

/// The scheduler loop: wake periodically, check whatever is due.
///
/// One task owns every start, which is what keeps FR-012's non-overlap a local question. A
/// subscription still mid-check is simply skipped this tick rather than coordinated with.
pub async fn scheduler_loop(state: AppState) {
    let mut ticker =
        tokio::time::interval(std::time::Duration::from_secs(super::scheduler::TICK_SECS));
    // The queue sweep is not a per-tick job: it walks the whole queue, and the thing it bounds is
    // measured in days. Once an hour is already far more often than the setting can change anything.
    let mut last_sweep: Option<std::time::Instant> = None;
    loop {
        ticker.tick().await;
        // The hourly queue sweep is a scheduled job in its own right: a monitor catches the case
        // where it stops running entirely, which is what a self-hosted instance never notices.
        if last_sweep.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(3600)) {
            last_sweep = Some(std::time::Instant::now());
            let run = crate::diagnostics::report::reporter().cron("subscription-sweep");
            sweep_finished_queue(&state).await;
            sweep_accepted(&state).await;
            sweep_skipped(&state).await;
            sweep_deleted(&state).await;
            sweep_rejected(&state).await;
            run.ok();
        }
        let Ok(subscriptions) = state.subscriptions.list_all().await else {
            continue;
        };
        let now = now_secs();
        for subscription in subscriptions {
            if subscription.state != SubscriptionState::Enabled || !subscription.is_due(now) {
                continue;
            }
            let Some(guard) = state.subscriptions_in_flight.claim(&subscription.id).await else {
                // Still running from a previous tick. Normal on a slow source, not a fault.
                tracing::debug!(subscription_id = %subscription.id, "subscription check skipped: previous check still running");
                continue;
            };
            let state = state.clone();
            let id = subscription.id.clone();
            tokio::spawn(async move {
                run_check(&state, &id, CheckTrigger::Scheduled).await;
                drop(guard);
            });
        }
    }
}

fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Deletes finished download-queue rows older than the configured retention.
///
/// Lives here because this is the one long-running loop the API already owns, and because the setting
/// it reads (`download_queue_retention_days`) is about this orchestrator's own queue growth. `0` means
/// the user wants the whole log kept, so nothing is swept at all.
async fn sweep_finished_queue(state: &AppState) {
    let days = crate::settings::read_queue_retention_days(state).await;
    if days <= 0 {
        return;
    }
    let cutoff_ms = now_epoch_ms() - days * 24 * 60 * 60 * 1000;
    match state.download_queue.prune_finished_before(cutoff_ms).await {
        Ok(0) => {}
        Ok(removed) => tracing::info!(removed, days, "swept finished download-queue entries"),
        Err(e) => tracing::warn!(error = %e, "could not sweep the download queue"),
    }
}

/// Deletes skip records older than the configured retention (`skipped_retention_days`; `0` keeps
/// them all). Only the "skipped" label goes — each work stays seen, so it is still never re-offered.
async fn sweep_skipped(state: &AppState) {
    let days = crate::settings::read_skipped_retention_days(state).await;
    if days <= 0 {
        return;
    }
    let cutoff_ms = now_epoch_ms() - days * 24 * 60 * 60 * 1000;
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return;
    };
    for subscription in subscriptions {
        match state
            .subscriptions
            .prune_skipped_before(&subscription.id, cutoff_ms)
            .await
        {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(subscription_id = %subscription.id, removed, days, "swept skip records")
            }
            Err(e) => {
                tracing::warn!(subscription_id = %subscription.id, error = %e, "could not sweep skip records")
            }
        }
    }
}

/// Drops accepted records past the download-record retention: this is the *only* way a row leaves the
/// history's accepted tab (see `accepted_key`). Shares `download_queue_retention_days` with the queue
/// sweep, so a row disappears exactly when its finished queue row would have.
async fn sweep_accepted(state: &AppState) {
    let days = crate::settings::read_queue_retention_days(state).await;
    if days <= 0 {
        return;
    }
    let cutoff_ms = now_epoch_ms() - days * 24 * 60 * 60 * 1000;
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return;
    };
    for subscription in subscriptions {
        match state
            .subscriptions
            .prune_accepted_before(&subscription.id, cutoff_ms)
            .await
        {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(subscription_id = %subscription.id, removed, days, "swept accepted-work records")
            }
            Err(e) => {
                tracing::warn!(subscription_id = %subscription.id, error = %e, "could not sweep accepted-work records")
            }
        }
    }
}

/// Drops delete records (queue and library) past `DELETED_RETENTION_DAYS`: they exist only to explain
/// a row the user may still recognize, and an explanation nobody will read again is just
/// accumulating state. The row's accepted record expires with its mark, so the row leaves the
/// history then instead of going back to reading "added to the download queue".
async fn sweep_deleted(state: &AppState) {
    let cutoff_ms = now_epoch_ms()
        - lanrurugi_storage::subscriptions::DELETED_RETENTION_DAYS * 24 * 60 * 60 * 1000;
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return;
    };
    for subscription in subscriptions {
        match state
            .subscriptions
            .prune_deleted_before(&subscription.id, cutoff_ms)
            .await
        {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(subscription_id = %subscription.id, removed, "swept deleted-work records")
            }
            Err(e) => {
                tracing::warn!(subscription_id = %subscription.id, error = %e, "could not sweep deleted-work records")
            }
        }
    }
}

/// Drops rejections past `RECONSIDER_DAYS` from each subscription's reconsiderable set. They stay
/// seen, so nothing is re-offered; they just stop being refreshed every check. Likewise waiting works
/// past `PENDING_DAYS` that never came back.
async fn sweep_rejected(state: &AppState) {
    let cutoff_ms =
        now_epoch_ms() - lanrurugi_storage::subscriptions::RECONSIDER_DAYS * 24 * 60 * 60 * 1000;
    let pending_cutoff_ms =
        now_epoch_ms() - lanrurugi_storage::subscriptions::PENDING_DAYS * 24 * 60 * 60 * 1000;
    let Ok(subscriptions) = state.subscriptions.list_all().await else {
        return;
    };
    for subscription in subscriptions {
        match state
            .subscriptions
            .prune_pending_before(&subscription.id, pending_cutoff_ms)
            .await
        {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(subscription_id = %subscription.id, removed, "stopped re-reading works that never came back")
            }
            Err(e) => {
                tracing::warn!(subscription_id = %subscription.id, error = %e, "could not sweep waiting works")
            }
        }
        match state
            .subscriptions
            .prune_rejected_before(&subscription.id, cutoff_ms)
            .await
        {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(subscription_id = %subscription.id, removed, "stopped reconsidering old rejections")
            }
            Err(e) => {
                tracing::warn!(subscription_id = %subscription.id, error = %e, "could not sweep reconsiderable works")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_storage::subscriptions::{CreditPolicy, Criteria, Filters, SubscriptionState};

    fn sub(auto: bool, filters: Filters) -> Subscription {
        Subscription {
            id: "s1".into(),
            name: "n".into(),
            source: "discovery/example".into(),
            criteria: Criteria::default(),
            scan: ScanWindow::default(),
            filters,
            interval_secs: 3600,
            target_category: None,
            metadata_tags: Vec::new(),
            enrich_metadata: true,
            auto_download: auto,
            credit_policy: CreditPolicy::default(),
            credentials: Default::default(),
            settings_changed_at: None,
            on_source_changed: Default::default(),
            on_source_removed: Default::default(),
            on_withdrawn: Default::default(),
            state: SubscriptionState::Enabled,
            last_checked_at: None,
            created_at: 0,
        }
    }

    fn cand(source: &str, tags: &[&str]) -> DiscoveredCandidate {
        DiscoveredCandidate {
            source: source.into(),
            title: std::collections::HashMap::new(),
            posted_at: None,
            rating: None,
            tags: tags.iter().map(|s| s.to_string()).collect(),
            category: None,
            uploader: None,
            pages: None,
            size: None,
            withdrawn: false,
        }
    }

    fn result(candidates: Vec<DiscoveredCandidate>, degraded: bool) -> DiscoveryResult {
        DiscoveryResult {
            candidates: Some(candidates),
            degraded,
            error: None,
            ..Default::default()
        }
    }

    /// A context with nothing reconsiderable — the common case, and what every pre-existing test
    /// below means unless it says otherwise (`reconsidering` adds the other set).
    fn ctx<'a>(
        seen: &'a [String],
        held: &'a [String],
        discarded: &'a [String],
        cats: &'a dyn Fn(&str) -> Vec<String>,
    ) -> CycleContext<'a> {
        ctx_with_reconsider(seen, &[], held, discarded, cats)
    }

    /// The default `held_archive` answer for tests: nothing is looked up (the id only decides where a
    /// row links, which no decision depends on).
    fn no_archive(_: &str) -> Option<String> {
        None
    }

    fn ctx_with_reconsider<'a>(
        seen: &'a [String],
        reconsider: &'a [String],
        held: &'a [String],
        discarded: &'a [String],
        cats: &'a dyn Fn(&str) -> Vec<String>,
    ) -> CycleContext<'a> {
        CycleContext {
            already_seen: seen,
            reconsider,
            already_held: held,
            held_archive: &no_archive,
            newer_held_revision: &|_: &str| None,
            discarded,
            categories_for: cats,
            fold: &|t: &str| t.to_string(),
            // Fixed so age-based rules are deterministic in tests; well past any fixture's posted_at.
            now: 4_000_000_000,
            // Page-window semantics: no age bound, so nothing is out of window.
            window_cutoff: None,
            keep_out_of_window: false,
            refreshed: &[],
        }
    }

    const NO_CATS: &dyn Fn(&str) -> Vec<String> = &|_: &str| Vec::new();

    #[test]
    fn a_clean_candidate_becomes_actionable() {
        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("a", &[])], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert_eq!(d.actionable, vec!["a".to_string()]);
        assert_eq!(d.records[0].verdict, CandidateVerdict::Queued);
    }

    /// FR-007a's default: without auto-download, nothing is queued — it waits for approval, and so
    /// spends no credit.
    #[test]
    fn without_auto_download_candidates_await_approval_instead_of_queueing() {
        let d = decide(
            &sub(false, Filters::default()),
            &result(vec![cand("a", &[])], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert_eq!(d.records[0].verdict, CandidateVerdict::AwaitingApproval);
        assert_eq!(
            d.actionable,
            vec!["a".to_string()],
            "still actionable, just not yet spent"
        );
    }

    /// Only a work that waits on its publication time alone is followed after it leaves the listing.
    /// One that would fail another rule once old enough, or waits on a field the source never sent,
    /// is not; a work decided this cycle stops being followed.
    #[test]
    fn only_a_work_waiting_on_age_alone_is_followed() {
        use lanrurugi_storage::subscriptions::{Condition, FieldOperator, FieldRule, RuleValue};
        let rule = |field: &str, operator, value| {
            Condition::Rule(FieldRule {
                field: field.into(),
                operator,
                value,
            })
        };
        // Older than a day, and tagged `x`.
        let filters = Filters {
            condition: Some(Condition::All {
                children: vec![
                    rule(
                        "posted_at",
                        FieldOperator::OlderThan,
                        RuleValue::Number(86_400.0),
                    ),
                    rule(
                        "tags",
                        FieldOperator::IncludesAll,
                        RuleValue::List(vec!["x".into()]),
                    ),
                ],
            }),
            ..Filters::default()
        };
        let an_hour_ago = (4_000_000_000i64 - 3_600).to_string();
        let mut qualifies = cand("qualifies", &["x"]);
        qualifies.posted_at = Some(an_hour_ago.clone());
        let mut untagged = cand("untagged", &["y"]);
        untagged.posted_at = Some(an_hour_ago);
        let undated = cand("undated", &["x"]);
        let mut old_enough = cand("old_enough", &["x"]);
        old_enough.posted_at = Some("1000".into());
        let d = decide(
            &sub(true, filters),
            &result(vec![qualifies, untagged, undated, old_enough], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert!(matches!(
            d.records[1].verdict,
            CandidateVerdict::TooSoon { .. }
        ));
        assert_eq!(d.to_mark_pending, vec!["qualifies".to_string()]);
        assert_eq!(
            d.no_longer_pending,
            vec![
                "untagged".to_string(),
                "undated".to_string(),
                "old_enough".to_string()
            ]
        );
    }

    /// A waiting work no longer listed is rebuilt from the snapshot: one published inside the stretch
    /// the listing covered has disappeared from the source, one older than everything listed was
    /// only pushed past the scan.
    #[test]
    fn a_waiting_work_that_left_the_listing_is_judged_on_its_last_sighting() {
        let entry = |source: &str, posted: &str| lanrurugi_storage::subscriptions::SnapshotEntry {
            source: source.into(),
            title: std::collections::HashMap::new(),
            posted_at: Some(posted.into()),
            tags: vec!["x".into()],
            rating: Some(4.5),
            category: None,
            uploader: None,
            pages: None,
            size: Some(1_000),
            first_seen_at: 0,
            last_seen_at: 0,
            disappeared_at: None,
            missing_count: 0,
            no_longer_matching: false,
            title_changed_from: std::collections::HashMap::new(),
            data_version: 1,
            runs: Vec::new(),
            changes: Vec::new(),
            rating_logged: None,
            last_verdict_at: None,
        };
        let snapshot = std::collections::HashMap::from([
            ("gone".to_string(), entry("gone", "2000")),
            ("pushed".to_string(), entry("pushed", "500")),
            ("listed".to_string(), entry("listed", "1500")),
        ]);
        let mut listed = cand("listed", &[]);
        listed.posted_at = Some("1500".into());
        let mut other = cand("other", &[]);
        other.posted_at = Some("1000".into());
        let pending = ["gone", "pushed", "listed", "unknown"].map(String::from);
        let cached = cached_pending(&pending, &snapshot, &result(vec![listed, other], false));
        let by_source: std::collections::HashMap<&str, &DiscoveredCandidate> =
            cached.iter().map(|c| (c.source.as_str(), c)).collect();
        assert_eq!(
            by_source.len(),
            2,
            "the listed one is judged as listed; nothing is known of the fourth"
        );
        assert!(by_source["gone"].withdrawn);
        assert!(!by_source["pushed"].withdrawn);
        assert_eq!(by_source["gone"].tags, vec!["x".to_string()]);
        assert_eq!(by_source["gone"].size, Some(1_000));
    }

    /// A withdrawn work is downloaded by default and settled as not downloaded when the subscription
    /// skips withdrawn works — a final verdict, not one to reconsider.
    #[test]
    fn a_withdrawn_work_follows_the_subscription_setting() {
        let mut gone = cand("gone", &[]);
        gone.withdrawn = true;
        let by_default = decide(
            &sub(true, Filters::default()),
            &result(vec![gone.clone()], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert_eq!(by_default.records[0].verdict, CandidateVerdict::Queued);

        let mut skipping = sub(true, Filters::default());
        skipping.on_withdrawn = WithdrawnPolicy::Skip;
        let d = decide(
            &skipping,
            &result(vec![gone], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert_eq!(
            d.records[0].verdict,
            CandidateVerdict::Rejected {
                rule: "withdrawn".into()
            }
        );
        assert!(d.actionable.is_empty());
        assert!(d.to_mark_rejected.is_empty(), "settled, not reconsiderable");
        assert_eq!(d.to_mark_seen, vec!["gone".to_string()]);
        assert_eq!(d.no_longer_pending, vec!["gone".to_string()]);

        // Only a qualifying work is turned away for having disappeared: one failing a rule is
        // rejected by that rule.
        let mut untagged = cand("untagged", &["y"]);
        untagged.withdrawn = true;
        let mut strict = skipping.clone();
        strict.filters.required_tags = vec!["x".into()];
        let d = decide(
            &strict,
            &result(vec![untagged], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert!(matches!(
            &d.records[0].verdict,
            CandidateVerdict::Rejected { rule } if rule != "withdrawn"
        ));
    }

    /// A manual check of a subscription that is not enabled never queues a download, even with
    /// auto-download on: switching it off has to mean nothing gets spent.
    #[test]
    fn a_subscription_that_is_not_enabled_never_queues_downloads() {
        for state in [
            SubscriptionState::Disabled,
            SubscriptionState::Paused {
                reason: lanrurugi_storage::subscriptions::PauseReason::InsufficientCredit,
            },
        ] {
            let mut s = sub(true, Filters::default());
            s.state = state;
            let d = decide(
                &s,
                &result(vec![cand("a", &[])], false),
                &ctx(&[], &[], &[], NO_CATS),
            );
            assert_eq!(d.records[0].verdict, CandidateVerdict::AwaitingApproval);
        }
    }

    /// A work older than the window is not a candidate: a check drops it without a trace (history is
    /// not the place for works it was never going to consider), while the preview keeps the row so
    /// the pane's own count stays explicable.
    #[test]
    fn a_work_older_than_the_window_is_dropped_from_a_check_but_kept_by_the_preview() {
        let mut old = cand("old", &[]);
        old.posted_at = Some("2020-01-01 00:00".into());
        let mut fresh = cand("fresh", &[]);
        fresh.posted_at = Some("2026-01-01 00:00".into());
        // 2023-11-14: after "old", before "fresh".
        let cutoff = Some(1_700_000_000);
        let run = |keep| {
            decide(
                &sub(true, Filters::default()),
                &result(vec![old.clone(), fresh.clone()], false),
                &CycleContext {
                    window_cutoff: cutoff,
                    keep_out_of_window: keep,
                    ..ctx(&[], &[], &[], NO_CATS)
                },
            )
        };

        let check = run(false);
        assert_eq!(check.records.len(), 1, "the old row is not even recorded");
        assert_eq!(check.records[0].source_url, "fresh");
        assert_eq!(check.actionable, vec!["fresh".to_string()]);
        assert!(check.to_mark_seen.contains(&"fresh".to_string()));
        assert!(!check.to_mark_seen.contains(&"old".to_string()));

        let preview = run(true);
        assert_eq!(preview.records.len(), 2);
        assert_eq!(preview.records[0].verdict, CandidateVerdict::OutOfWindow);
        assert_eq!(preview.records[1].verdict, CandidateVerdict::Queued);
        assert_eq!(
            preview.actionable,
            vec!["fresh".to_string()],
            "a greyed-out row must not be counted as a download"
        );
    }

    /// The whole point of the reconsiderable set: a work a rule turned away is decided afresh on a
    /// later cycle, so a rating that rose or a tag that was added can still get it downloaded. Without
    /// this it stays in the seen set forever and the user never learns it was there.
    #[test]
    fn a_work_rejected_earlier_is_downloaded_once_it_qualifies() {
        let filters = Filters {
            minimum_rating: Some(4.0),
            ..Filters::default()
        };
        // Rejected at 3 stars: recorded, and remembered as reconsiderable rather than settled.
        let mut low = cand("a", &[]);
        low.rating = Some(3.0);
        let d = decide(
            &sub(true, filters.clone()),
            &result(vec![low], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert!(matches!(
            d.records[0].verdict,
            CandidateVerdict::Rejected { .. }
        ));
        assert_eq!(d.to_mark_rejected, vec!["a".to_string()]);
        assert!(d.reconsidered.is_empty());

        // Next cycle it is at 5 stars. It is in both the seen set and the reconsiderable set, so it
        // is decided again — and now downloaded.
        let mut high = cand("a", &[]);
        high.rating = Some(5.0);
        let seen = vec!["a".to_string()];
        let d = decide(
            &sub(true, filters),
            &result(vec![high], false),
            &ctx_with_reconsider(&seen, &seen, &[], &[], NO_CATS),
        );
        assert_eq!(d.records[0].verdict, CandidateVerdict::Queued);
        assert_eq!(d.actionable, vec!["a".to_string()]);
        assert_eq!(
            d.reconsidered,
            vec!["a".to_string()],
            "it is handled now, so it stops being a question"
        );
    }

    /// Still not good enough is still not a rejection *recorded again*: the same row in every cycle's
    /// history is what made rejections permanent in the first place.
    #[test]
    fn a_reconsidered_work_that_still_fails_reads_as_already_seen_not_rejected() {
        let filters = Filters {
            minimum_rating: Some(4.0),
            ..Filters::default()
        };
        let mut low = cand("a", &[]);
        low.rating = Some(2.0);
        let seen = vec!["a".to_string()];
        let d = decide(
            &sub(true, filters),
            &result(vec![low], false),
            &ctx_with_reconsider(&seen, &seen, &[], &[], NO_CATS),
        );
        assert_eq!(d.records[0].verdict, CandidateVerdict::AlreadySeen);
        assert!(d.to_mark_rejected.is_empty(), "already on record");
        assert!(d.reconsidered.is_empty(), "still a question for next time");
    }

    /// A work the user *answered* is not re-decided: re-offering an approved, downloaded, or
    /// discarded work would be asking again what they already said.
    #[test]
    fn a_handled_work_is_never_reconsidered_even_if_it_would_now_qualify() {
        let filters = Filters {
            minimum_rating: Some(4.0),
            ..Filters::default()
        };
        let mut high = cand("a", &[]);
        high.rating = Some(5.0);
        let seen = vec!["a".to_string()];
        // In the seen set, *not* in the reconsiderable one.
        let d = decide(
            &sub(true, filters),
            &result(vec![high], false),
            &ctx(&seen, &[], &[], NO_CATS),
        );
        assert_eq!(d.records[0].verdict, CandidateVerdict::AlreadySeen);
        assert!(d.actionable.is_empty());
    }

    /// The A/B/C case, at the level it can be decided without any download: the stored chain says the
    /// library holds C, and A/B are older revisions of it.
    #[test]
    fn an_older_revision_of_a_held_work_is_not_queued_at_all() {
        let held = vec![("e-hentai.org/g/3/cccccccccc".to_string(), "ccc".to_string())];
        let chains = vec![vec![
            (
                "e-hentai.org/g/1/aaaaaaaaaa".to_string(),
                "2026-10-01T00:00:00Z".to_string(),
            ),
            (
                "e-hentai.org/g/2/bbbbbbbbbb".to_string(),
                "2026-10-02T00:00:00Z".to_string(),
            ),
            (
                "e-hentai.org/g/3/cccccccccc".to_string(),
                "2026-10-03T00:00:00Z".to_string(),
            ),
        ]];
        let revision = revision_lookup(&held, chains);
        let held_names: Vec<String> = held.iter().map(|(s, _)| s.clone()).collect();
        let ctx = CycleContext {
            held_archive: &|source: &str| {
                held.iter()
                    .find(|(s, _)| s == source)
                    .map(|(_, id)| id.clone())
            },
            newer_held_revision: &revision,
            ..ctx_with_reconsider(&[], &[], &held_names, &[], NO_CATS)
        };

        let d = decide(
            &sub(true, Filters::default()),
            &result(
                vec![
                    cand("e-hentai.org/g/1/aaaaaaaaaa", &[]),
                    cand("e-hentai.org/g/2/bbbbbbbbbb", &[]),
                ],
                false,
            ),
            &ctx,
        );

        assert!(
            d.actionable.is_empty(),
            "neither old revision is downloaded"
        );
        for record in &d.records {
            match &record.verdict {
                CandidateVerdict::Superseded {
                    newer_source,
                    newer_archive_id,
                } => {
                    assert_eq!(newer_source, "e-hentai.org/g/3/cccccccccc");
                    assert_eq!(
                        newer_archive_id, "ccc",
                        "the row links to the copy that is actually here"
                    );
                }
                other => panic!("expected Superseded, got {other:?}"),
            }
        }
        assert_eq!(
            d.to_mark_seen.len(),
            2,
            "settled: the library's newer copy answers for them from now on"
        );
        assert!(d.to_mark_rejected.is_empty(), "not a rule rejection");
    }

    /// A *newer* revision than anything held is still news — the download stage's own supersede
    /// policy takes it from there.
    #[test]
    fn a_newer_revision_than_the_library_holds_is_still_queued() {
        let held = vec![("e-hentai.org/g/1/aaaaaaaaaa".to_string(), "aaa".to_string())];
        let chains = vec![vec![
            (
                "e-hentai.org/g/1/aaaaaaaaaa".to_string(),
                "2026-10-01T00:00:00Z".to_string(),
            ),
            (
                "e-hentai.org/g/2/bbbbbbbbbb".to_string(),
                "2026-10-09T00:00:00Z".to_string(),
            ),
        ]];
        let revision = revision_lookup(&held, chains);
        let held_names: Vec<String> = held.iter().map(|(s, _)| s.clone()).collect();
        let ctx = CycleContext {
            held_archive: &|source: &str| {
                held.iter()
                    .find(|(s, _)| s == source)
                    .map(|(_, id)| id.clone())
            },
            newer_held_revision: &revision,
            ..ctx_with_reconsider(&[], &[], &held_names, &[], NO_CATS)
        };

        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("e-hentai.org/g/2/bbbbbbbbbb", &[])], false),
            &ctx,
        );

        assert_eq!(
            d.actionable,
            vec!["e-hentai.org/g/2/bbbbbbbbbb".to_string()]
        );
    }

    #[test]
    fn an_already_held_work_is_not_offered_again() {
        let held = vec!["a".to_string()];
        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("a", &[])], false),
            &ctx(&[], &held, &[], NO_CATS),
        );
        assert_eq!(
            d.records[0].verdict,
            CandidateVerdict::AlreadyHeld {
                archive_id: String::new()
            }
        );
        assert!(d.actionable.is_empty());
    }

    #[test]
    fn a_discarded_work_is_not_re_offered() {
        let discarded = vec!["a".to_string()];
        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("a", &[])], false),
            &ctx(&[], &[], &discarded, NO_CATS),
        );
        assert_eq!(d.records[0].verdict, CandidateVerdict::AlreadySeen);
        assert!(
            d.actionable.is_empty(),
            "the user already said no to this one"
        );
    }

    #[test]
    fn a_rejected_candidate_carries_the_rule_that_rejected_it() {
        let f = Filters {
            excluded_tags: vec!["bad".into()],
            ..Default::default()
        };
        let d = decide(
            &sub(true, f),
            &result(vec![cand("a", &["bad"])], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        match &d.records[0].verdict {
            CandidateVerdict::Rejected { rule } => assert!(rule.contains("excluded_tag")),
            other => panic!("expected a rejection naming its rule, got {other:?}"),
        }
    }

    /// **The guard.** A degraded cycle may act on what it saw, but must never record anything as
    /// seen — otherwise works it had no access to are marked handled and hidden forever.
    #[test]
    fn a_degraded_cycle_marks_nothing_as_seen() {
        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("a", &[]), cand("b", &[])], true),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert!(
            matches!(d.outcome, CycleOutcome::Inconclusive { .. }),
            "a degraded listing is inconclusive, not completed"
        );
        assert!(
            d.to_mark_seen.is_empty(),
            "recording these as seen would permanently hide every work this check could not access"
        );
        assert_eq!(d.actionable.len(), 2, "what it did see is still actionable");
    }

    #[test]
    fn a_conclusive_cycle_marks_everything_it_saw() {
        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("a", &[]), cand("b", &[])], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert_eq!(d.outcome, CycleOutcome::Completed);
        assert_eq!(d.to_mark_seen.len(), 2);
    }

    #[test]
    fn a_failed_discovery_decides_nothing_at_all() {
        let failed = DiscoveryResult {
            candidates: None,
            degraded: false,
            error: Some(lanrurugi_plugin::protocol::PluginError {
                error_code: "source unreachable".into(),
                data: None,
                settings: None,
                relogin: false,
            }),
            ..Default::default()
        };
        let d = decide(
            &sub(true, Filters::default()),
            &failed,
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert!(matches!(d.outcome, CycleOutcome::Failed { .. }));
        assert!(d.to_mark_seen.is_empty());
        assert!(d.actionable.is_empty());
    }
    /// FR-009b: a newer revision carries its own source URL, so it must not be mistaken for the
    /// revision already held. Deduplication here is by URL; deciding which revision supersedes which
    /// belongs to `download_manager::version_history::classify`, at download time, where the series
    /// history is actually available. Asserting it here pins the division of labour: if this ever
    /// starts reporting AlreadyHeld, subscriptions have gone blind to updates.
    #[test]
    fn a_newer_revision_is_not_mistaken_for_the_revision_already_held() {
        let held = vec!["e-hentai.org/g/100/aaaaaaaaaa".to_string()];
        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("e-hentai.org/g/200/bbbbbbbbbb", &[])], false),
            &ctx(&[], &held, &[], NO_CATS),
        );
        assert!(
            !matches!(d.records[0].verdict, CandidateVerdict::AlreadyHeld { .. }),
            "got {:?}",
            d.records[0].verdict
        );
    }

    #[test]
    fn a_day_window_reads_to_its_age_cutoff() {
        let mut subscription = sub(true, Filters::default());
        subscription.scan = ScanWindow::Days { days: 14 };
        let (plan, just_changed) = scan_plan(&subscription);
        assert_eq!(plan.page_budget, MAX_SCAN_PAGES);
        assert!(!just_changed);
        let cutoff = plan.posted_after.expect("a day window carries a cutoff");
        assert!((cutoff - (now_secs() - 14 * 86_400)).abs() < 5);
        assert!(plan.stop_on_cache);
    }

    #[test]
    fn a_page_window_reads_exactly_its_pages() {
        let mut subscription = sub(true, Filters::default());
        subscription.scan = ScanWindow::Pages { pages: 3 };
        let (plan, _) = scan_plan(&subscription);
        assert_eq!(plan.page_budget, 3);
        assert!(plan.posted_after.is_none());
        assert!(!plan.stop_on_cache, "a page window has no settled-run stop");
    }

    #[test]
    fn changing_the_rules_disables_the_settled_run_stop_once() {
        let mut subscription = sub(true, Filters::default());
        subscription.scan = ScanWindow::Days { days: 7 };
        subscription.last_checked_at = Some(100);
        subscription.settings_changed_at = Some(200);
        let (plan, just_changed) = scan_plan(&subscription);
        assert!(just_changed);
        assert!(!plan.stop_on_cache);
    }

    /// FR-016: the user already said no. Re-offering it every cycle would make the discard
    /// meaningless.
    #[test]
    fn a_discarded_work_is_not_offered_again() {
        let discarded = vec!["e-hentai.org/g/1/a".to_string()];
        let d = decide(
            &sub(true, Filters::default()),
            &result(vec![cand("e-hentai.org/g/1/a", &[])], false),
            &ctx(&[], &[], &discarded, NO_CATS),
        );
        assert!(matches!(
            d.records[0].verdict,
            CandidateVerdict::AlreadySeen
        ));
        assert!(d.actionable.is_empty());
    }

    fn rule_filters(
        field: &str,
        operator: lanrurugi_storage::subscriptions::FieldOperator,
        value: lanrurugi_storage::subscriptions::RuleValue,
    ) -> Filters {
        Filters {
            condition: Some(lanrurugi_storage::subscriptions::Condition::Rule(
                lanrurugi_storage::subscriptions::FieldRule {
                    field: field.into(),
                    operator,
                    value,
                },
            )),
            ..Filters::default()
        }
    }

    /// A rejection by a field that never changes is settled, not reconsiderable: re-reading it every
    /// check could only give the same answer.
    #[test]
    fn a_rejection_by_an_unchanging_field_is_not_reconsiderable() {
        use lanrurugi_storage::subscriptions::{FieldOperator, RuleValue};
        let mut c = cand("e-hentai.org/g/1/aaaaaaaaaa", &[]);
        c.uploader = Some("someone-else".into());
        let by_uploader = rule_filters(
            "uploader",
            FieldOperator::Equals,
            RuleValue::Text("me".into()),
        );
        let d = decide(
            &sub(true, by_uploader),
            &result(vec![c.clone()], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert!(matches!(
            d.records[0].verdict,
            CandidateVerdict::Rejected { .. }
        ));
        assert!(d.to_mark_rejected.is_empty());
        assert_eq!(d.to_mark_seen, vec![c.source.clone()]);

        c.rating = Some(3.0);
        let by_rating = rule_filters("rating", FieldOperator::Gte, RuleValue::Number(4.0));
        let d = decide(
            &sub(true, by_rating),
            &result(vec![c.clone()], false),
            &ctx(&[], &[], &[], NO_CATS),
        );
        assert_eq!(d.to_mark_rejected, vec![c.source.clone()]);
    }

    /// A reconsiderable work is decided even though it is out of the window, whether the listing
    /// showed it or `refreshSources` read it.
    #[test]
    fn a_refreshed_work_is_decided_outside_the_window() {
        let mut c = cand("e-hentai.org/g/1/aaaaaaaaaa", &[]);
        c.posted_at = Some("1600000000".into());
        let seen = vec![c.source.clone()];
        let refreshed = vec![c.source.clone()];
        let run = |refreshed: &[String]| {
            decide(
                &sub(true, Filters::default()),
                &result(vec![c.clone()], false),
                &CycleContext {
                    window_cutoff: Some(1_700_000_000),
                    refreshed,
                    ..ctx_with_reconsider(&seen, &seen, &[], &[], NO_CATS)
                },
            )
        };
        let listed = run(&[]);
        assert_eq!(
            listed.actionable,
            vec![c.source.clone()],
            "a reconsiderable row listed past the window edge is decided too"
        );
        let d = run(&refreshed);
        assert_eq!(d.actionable, vec![c.source.clone()]);
        assert_eq!(d.reconsidered, vec![c.source.clone()]);
        let other = decide(
            &sub(true, Filters::default()),
            &result(vec![c.clone()], false),
            &CycleContext {
                window_cutoff: Some(1_700_000_000),
                ..ctx(&[], &[], &[], NO_CATS)
            },
        );
        assert!(
            other.records.is_empty(),
            "any other row past the window is dropped"
        );
    }

    #[test]
    fn the_settled_run_stop_waits_for_reconsiderable_works() {
        // Nothing to wait for.
        assert!(may_stop_on_cache(0, None, None));
        // All of them already read.
        assert!(may_stop_on_cache(0, Some(500), Some(100)));
        // Still unseen, and the listing has not reached their time yet.
        assert!(!may_stop_on_cache(1, Some(500), Some(100)));
        assert!(!may_stop_on_cache(1, None, Some(100)));
        // The listing has passed their time: they are not in it any more.
        assert!(may_stop_on_cache(1, Some(100), Some(100)));
    }

    #[test]
    fn a_cycle_with_a_number_stores_a_summary() {
        let d = decide(
            &sub(false, Filters::default()),
            &result(vec![cand("a", &[]), cand("b", &[])], false),
            &ctx(&["b".to_string()], &[], &[], NO_CATS),
        );
        let summary = build_cycle("id".into(), "s1".into(), 1, 2, &d, Some(7));
        assert!(summary.candidates.is_empty());
        assert_eq!(summary.candidates_seen, 2);
        assert_eq!(summary.seq, Some(7));
        assert_eq!(summary.verdict_counts.get("awaiting_approval"), Some(&1));
        assert_eq!(summary.verdict_counts.get("already_seen"), Some(&1));
        let inline = build_cycle("id".into(), "s1".into(), 1, 2, &d, None);
        assert_eq!(inline.candidates.len(), 2);
    }
}

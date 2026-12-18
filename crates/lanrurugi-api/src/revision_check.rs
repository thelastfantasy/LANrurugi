//! `POST /archives/check_updates` — whether the source site has a newer revision of archives the
//! library holds, for the reader's overview and the library cards.
//!
//! On demand only. Each archive is checked through one source (the newest revision its version
//! chain records, else its first `source:` tag a checking plugin covers), asked of the download
//! plugin declaring `check_revisions` for that site. Answers are kept in memory for an hour,
//! failures for five minutes, so paging through results does not re-ask the site.
//!
//! The library page only needs whether a newer revision exists. A reader opening an archive asks
//! with `with_history` so the plugin walks the site's revision chain, which is stored onto the
//! archive (the same merge the "check version chains" job uses) so the history is filled in even
//! for archives imported without one.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use lanrurugi_plugin::protocol::RevisionCheck;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::common::{error, ok};
use crate::AppState;

/// One page of library results is at most 100 cards.
const MAX_IDS: usize = 100;
/// Tanks expand to their members; a page of tank cards must not turn into thousands of plugin
/// calls. Members past this budget are left out of their tank's answer.
const MAX_EXPANDED: usize = 200;
const ANSWER_TTL: Duration = Duration::from_secs(60 * 60);
const FAILURE_TTL: Duration = Duration::from_secs(5 * 60);
const CACHE_LIMIT: usize = 20_000;

pub fn router() -> Router<AppState> {
    Router::new().route("/archives/check_updates", post(check_updates))
}

#[derive(Debug, Deserialize)]
pub struct CheckUpdatesRequest {
    pub ids: Vec<String>,
    /// Ask the plugin to walk the site's revision chain and store it on each archive.
    #[serde(default)]
    pub with_history: bool,
}

/// What the library card or overview shows for one archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateState {
    /// The checked source is the site's newest revision.
    Current,
    /// The site has a newer revision the library does not hold.
    Outdated,
    /// The site's newest revision is already another archive in the library.
    NewerInLibrary,
    /// The site could not answer; shown as nothing, never as "up to date".
    Unknown,
}

impl UpdateState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Outdated => "outdated",
            Self::NewerInLibrary => "newer_in_library",
            Self::Unknown => "unknown",
        }
    }
}

/// The archive's own source, the one it is checked through: of its `source:` tags that `covered`
/// accepts, the first its version chain also lists, else the first. Its own, never the chain's
/// newest: the chain records the whole series, so an older revision kept beside a newer one has the
/// newer ones in its chain too.
pub(crate) fn own_source(
    chain: Option<&[(String, String)]>,
    source_tags: &[String],
    covered: impl Fn(&str) -> bool,
) -> Option<String> {
    let in_chain = |tag: &&String| chain.is_some_and(|c| c.iter().any(|(s, _)| s == *tag));
    source_tags
        .iter()
        .filter(|tag| covered(tag))
        .find(in_chain)
        .or_else(|| source_tags.iter().find(|tag| covered(tag)))
        .cloned()
}

/// The revisions the chain records as posted after `own`, newest first. Empty when `own` is not in
/// the chain or has no readable date.
fn newer_in_chain(chain: Option<&[(String, String)]>, own: &str) -> Vec<String> {
    use crate::download_manager::version_history::parse_posted_at;
    let Some(chain) = chain else {
        return Vec::new();
    };
    let Some(own_at) = chain
        .iter()
        .find(|(s, _)| s == own)
        .and_then(|(_, posted)| parse_posted_at(posted))
    else {
        return Vec::new();
    };
    let mut newer: Vec<(i64, &String)> = chain
        .iter()
        .filter_map(|(s, posted)| parse_posted_at(posted).map(|at| (at, s)))
        .filter(|(at, s)| *at > own_at && *s != own)
        .collect();
    newer.sort_by_key(|item| std::cmp::Reverse(item.0));
    newer.into_iter().map(|(_, s)| s.clone()).collect()
}

fn judge(checked: &str, answer: &RevisionCheck, newest_holders: &[String]) -> UpdateState {
    if answer.error.is_some() {
        return UpdateState::Unknown;
    }
    match answer.newest.as_deref() {
        None => UpdateState::Current,
        Some(newest) if newest == checked => UpdateState::Current,
        Some(_) if !newest_holders.is_empty() => UpdateState::NewerInLibrary,
        Some(_) => UpdateState::Outdated,
    }
}

/// `e-hentai.org/g/1/a` or `https://e-hentai.org/g/1/a` → `e-hentai.org`.
pub(crate) fn host_of(source: &str) -> &str {
    let rest = source.split_once("://").map_or(source, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

/// A source as something the download queue can fetch.
fn download_url(source: &str) -> String {
    if source.contains("://") {
        source.to_string()
    } else {
        format!("https://{source}")
    }
}

type CacheKey = (String, String, bool);

fn cache() -> &'static Mutex<HashMap<CacheKey, (Instant, RevisionCheck)>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, (Instant, RevisionCheck)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn history_pending() -> &'static Mutex<HashSet<String>> {
    static PENDING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Archives whose revision chain is being fetched in the background.
fn is_history_pending(id: &str) -> bool {
    history_pending()
        .lock()
        .is_ok_and(|pending| pending.contains(id))
}

fn begin_history_fetch(ids: &[String]) -> Vec<String> {
    let Ok(mut pending) = history_pending().lock() else {
        return Vec::new();
    };
    let mut started = Vec::new();
    for id in ids {
        if pending.insert(id.clone()) {
            started.push(id.clone());
        }
    }
    started
}

fn finish_history_fetch(ids: &[String]) {
    if let Ok(mut pending) = history_pending().lock() {
        for id in ids {
            pending.remove(id);
        }
    }
}

fn mark_history_pending(updates: &mut Map<String, Value>) {
    for (id, value) in updates.iter_mut() {
        if lanrurugi_storage::repository::is_tank_id(id) {
            if let Some(Value::Array(rows)) = value.get_mut("members") {
                for row in rows {
                    if let Some(member_id) = row.get("id").and_then(Value::as_str)
                        && is_history_pending(member_id)
                        && let Some(map) = row.as_object_mut()
                    {
                        map.insert("history_pending".into(), json!(true));
                    }
                }
            }
        } else if is_history_pending(id)
            && let Some(map) = value.as_object_mut()
        {
            map.insert("history_pending".into(), json!(true));
        }
    }
}

fn cached(namespace: &str, source: &str, with_history: bool) -> Option<RevisionCheck> {
    let cache = cache().lock().ok()?;
    let (at, answer) = cache.get(&(namespace.to_string(), source.to_string(), with_history))?;
    let ttl = if answer.error.is_some() {
        FAILURE_TTL
    } else {
        ANSWER_TTL
    };
    (at.elapsed() < ttl).then(|| answer.clone())
}

pub(crate) fn remember(namespace: &str, answers: &[RevisionCheck], with_history: bool) {
    let Ok(mut cache) = cache().lock() else {
        return;
    };
    if cache.len() + answers.len() > CACHE_LIMIT {
        cache.retain(|_, (at, _)| at.elapsed() < ANSWER_TTL);
    }
    let now = Instant::now();
    for answer in answers {
        cache.insert(
            (namespace.to_string(), answer.source.clone(), with_history),
            (now, answer.clone()),
        );
    }
}

struct Target {
    id: String,
    /// The archive's own source, the one asked about.
    source: String,
    namespace: String,
    /// Revisions its chain records as newer, newest first.
    newer: Vec<String>,
    /// The gallery has more than one revision on record (it had parents, or is one).
    versioned: bool,
}

/// Which readable archives carry each of `sources` as a `source:` tag, in one lookup.
async fn holders_of(state: &AppState, sources: Vec<String>) -> HashMap<String, Vec<String>> {
    let sources: Vec<String> = sources
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if sources.is_empty() {
        return HashMap::new();
    }
    let equivalences = crate::settings::read_source_equivalences(state).await;
    match lanrurugi_search::engine::lookup_sources(
        &state.redis.search,
        &state.equivalence,
        &sources,
        &equivalences,
    )
    .await
    {
        Ok(found) => {
            // Only archives that are still readable: the index can name a record that is gone, and
            // a recycled newer revision must let the older one take over.
            let mut readable: HashMap<String, Vec<String>> = HashMap::new();
            for (source, ids) in sources.into_iter().zip(found) {
                let mut live = Vec::new();
                for id in ids {
                    let archive_id = lanrurugi_core::ids::ArchiveId(id.clone());
                    if let Ok(Some(archive)) = state.repos.archives.get(&archive_id).await
                        && !archive.file.is_empty()
                    {
                        live.push(id);
                    }
                }
                readable.insert(source, live);
            }
            readable
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not look up which archives hold newer revisions");
            HashMap::new()
        }
    }
}

/// Check which of `ids` have a newer revision on their source site.
///
/// Answers `{ updates: { <id>: { state, checked_source, plugin, newest?, newer_archive? } } }` for
/// every archive that has a checkable source; others are left out. `state` is `current`,
/// `outdated` (only ever the newest revision the library holds), `newer_in_library` (an older
/// revision kept beside a newer one, which never asks the site) or `unknown`. `newest` (`source`, `url`, `posted_at`, `title`) is
/// the site's newest revision when it differs from the checked one, and `url` with `plugin` is
/// what to add to the download queue to fetch it.
async fn check_updates(
    State(state): State<AppState>,
    Json(request): Json<CheckUpdatesRequest>,
) -> Response {
    if request.ids.len() > MAX_IDS {
        return error(
            StatusCode::BAD_REQUEST,
            "check_updates",
            format!("At most {MAX_IDS} archives per request."),
        );
    }
    // A tank card stands in for its members on the library page: expand it here so the caller
    // sends one id per card and still learns whether any member is outdated.
    let mut archives: Vec<String> = Vec::new();
    let mut tanks: Vec<String> = Vec::new();
    for id in request.ids {
        if lanrurugi_storage::repository::is_tank_id(&id) {
            tanks.push(id);
        } else {
            archives.push(id);
        }
    }
    let mut tank_members: HashMap<String, (Vec<String>, bool)> = HashMap::new();
    for tank in &tanks {
        if archives.len() >= MAX_EXPANDED {
            break;
        }
        let Ok(Some(grouping)) = state
            .repos
            .groupings
            .get(&lanrurugi_core::ids::TankId(tank.clone()))
            .await
        else {
            continue;
        };
        let room = MAX_EXPANDED - archives.len();
        let ids: Vec<String> = grouping
            .archives
            .iter()
            .map(|a| a.to_string())
            .take(room)
            .collect();
        archives.extend(ids.iter().cloned());
        let complete = ids.len() == grouping.archives.len();
        tank_members.insert(tank.clone(), (ids, complete));
    }
    // Always do the quick update check first so the reader renders immediately; when the caller
    // asked for history and no chain is stored, the full chain is walked in the background below.
    let mut updates = check_with_history(&state, &archives, false).await;
    for (tank, (ids, complete)) in tank_members {
        let mut rows: Vec<Value> = Vec::new();
        let mut outdated = 0usize;
        // "current" only when every member was checked and none is behind; a member past the
        // budget or without an answer leaves the tank unknown, never up to date.
        let mut all_settled = complete;
        for id in &ids {
            let Some(answer) = updates.get(id) else {
                all_settled = false;
                continue;
            };
            if !matches!(
                answer.get("state").and_then(Value::as_str),
                Some("current" | "newer_in_library" | "outdated")
            ) {
                all_settled = false;
            }
            let mut row = answer.clone();
            if let Value::Object(map) = &mut row {
                map.insert("id".into(), Value::String(id.clone()));
            }
            if answer.get("state").and_then(Value::as_str) == Some("outdated") {
                outdated += 1;
            }
            rows.push(row);
        }
        updates.insert(
            tank,
            json!({
                "state": if outdated > 0 {
                    "outdated"
                } else if all_settled {
                    "current"
                } else {
                    "unknown"
                },
                "checked_source": "",
                "plugin": "",
                "outdated_count": outdated,
                "member_count": ids.len(),
                "members": rows,
            }),
        );
    }
    if request.with_history {
        // A site's chain only needs walking when the archive reports other revisions and the
        // library holds no chain for it yet (an imported archive); a stored chain is reused.
        let mut need_history = Vec::new();
        for id in &archives {
            let Some(versioned) = updates
                .get(id)
                .and_then(|v| v.get("versioned"))
                .and_then(Value::as_bool)
            else {
                continue;
            };
            if !versioned {
                continue;
            }
            let archive_id = lanrurugi_core::ids::ArchiveId(id.clone());
            let chain = state
                .repos
                .archives
                .version_history(&archive_id)
                .await
                .ok()
                .flatten();
            if chain.as_ref().is_none_or(|c| c.len() < 2) {
                need_history.push(id.clone());
            }
        }
        let started = begin_history_fetch(&need_history);
        if !started.is_empty() {
            let task_state = state.clone();
            tokio::spawn(async move {
                let _ = check_with_history(&task_state, &started, true).await;
                finish_history_fetch(&started);
            });
        }
        mark_history_pending(&mut updates);
    }
    ok("check_updates", [("updates", Value::Object(updates))])
}

/// The answer [`check_updates`] gives, per archive id; shared with scheduled automatic updates.
/// The download plugins that declare `check_revisions`.
pub(crate) async fn checking_plugins(state: &AppState) -> Vec<String> {
    let mut capable: Vec<String> = Vec::new();
    for namespace in crate::plugins::discover_namespaces(&state.plugins_dir).await {
        match state.plugins.plugin_info(&namespace).await {
            Ok(info) if info.kind == "download" && info.has_capability("check_revisions") => {
                capable.push(namespace);
            }
            Ok(_) => {}
            // Such a plugin's archives are left out of the answer; worth seeing when it happens.
            Err(e) => {
                tracing::warn!(plugin = %namespace, error = %e, "could not read a plugin's info to check revisions");
            }
        }
    }
    capable
}

pub(crate) async fn check(state: &AppState, ids: &[String]) -> Map<String, Value> {
    check_with_history(state, ids, false).await
}

/// The update check with/without asking plugins for the full revision chain (and storing it).
pub(crate) async fn check_with_history(
    state: &AppState,
    ids: &[String],
    with_history: bool,
) -> Map<String, Value> {
    let state = state.clone();
    let capable = checking_plugins(&state).await;
    if capable.is_empty() {
        return Map::new();
    }

    // Which plugin covers which host, asked once per host.
    let mut plugin_for_host: HashMap<String, Option<String>> = HashMap::new();
    let mut targets: Vec<Target> = Vec::new();
    for id in ids {
        let archive_id = lanrurugi_core::ids::ArchiveId(id.clone());
        let Ok(Some(archive)) = state.repos.archives.get(&archive_id).await else {
            continue;
        };
        let source_tags: Vec<String> = archive
            .tags
            .iter()
            .filter_map(|t| t.tag.strip_prefix("source:").map(|s| s.trim().to_string()))
            .collect();
        if source_tags.is_empty() {
            continue;
        }
        for tag in &source_tags {
            let host = host_of(tag).to_string();
            if let std::collections::hash_map::Entry::Vacant(slot) = plugin_for_host.entry(host) {
                let found = crate::plugins::find_plugin_by_domain(&state, &capable, slot.key())
                    .await
                    .map(|(namespace, _)| namespace);
                slot.insert(found);
            }
        }
        let chain = state
            .repos
            .archives
            .version_history(&archive_id)
            .await
            .ok()
            .flatten();
        let covered = |source: &str| {
            plugin_for_host
                .get(host_of(source))
                .is_some_and(|ns| ns.is_some())
        };
        let Some(source) = own_source(chain.as_deref(), &source_tags, covered) else {
            continue;
        };
        let Some(Some(namespace)) = plugin_for_host.get(host_of(&source)).cloned() else {
            continue;
        };
        let newer = newer_in_chain(chain.as_deref(), &source);
        let versioned = chain.as_ref().is_some_and(|c| c.len() > 1);
        targets.push(Target {
            id: id.clone(),
            source,
            namespace,
            newer,
            versioned,
        });
    }

    // A newer revision the chain already knows and the library holds settles it without asking the
    // site: this archive is an older one kept beside it.
    let known_newer: Vec<String> = targets.iter().flat_map(|t| t.newer.clone()).collect();
    let held = holders_of(&state, known_newer).await;
    let mut updates = Map::new();
    let mut to_check: Vec<Target> = Vec::new();
    for target in targets {
        let holder = target.newer.iter().find_map(|n| {
            held.get(n)
                .and_then(|ids| ids.iter().find(|h| **h != target.id))
        });
        match holder {
            Some(holder) => {
                let mut entry = Map::new();
                entry.insert("state".into(), json!(UpdateState::NewerInLibrary.as_str()));
                entry.insert("checked_source".into(), json!(target.source));
                entry.insert("plugin".into(), json!(target.namespace));
                entry.insert("newer_archive".into(), json!(holder));
                entry.insert("versioned".into(), json!(true));
                updates.insert(target.id.clone(), Value::Object(entry));
            }
            None => to_check.push(target),
        }
    }

    // Ask each plugin once, for whatever the cache does not already know.
    let mut answers: HashMap<(String, String), RevisionCheck> = HashMap::new();
    let mut to_ask: HashMap<String, Vec<String>> = HashMap::new();
    for target in &to_check {
        match cached(&target.namespace, &target.source, with_history) {
            Some(answer) => {
                answers.insert((target.namespace.clone(), target.source.clone()), answer);
            }
            None => {
                let list = to_ask.entry(target.namespace.clone()).or_default();
                if !list.contains(&target.source) {
                    list.push(target.source.clone());
                }
            }
        }
    }
    for (namespace, sources) in to_ask {
        let fresh = match state
            .plugins
            .check_revisions(&namespace, &sources, with_history)
            .await
        {
            Ok(Some(result)) => result.results,
            Ok(None) => Vec::new(),
            Err(e) => {
                tracing::warn!(plugin = %namespace, error = %e, "revision check failed");
                sources
                    .iter()
                    .map(|source| RevisionCheck {
                        source: source.clone(),
                        newest: None,
                        newest_posted_at: None,
                        newest_title: None,
                        error: Some(e.to_string()),
                        has_other_revisions: None,
                        version_history: None,
                    })
                    .collect()
            }
        };
        remember(&namespace, &fresh, with_history);
        for answer in fresh {
            answers.insert((namespace.clone(), answer.source.clone()), answer);
        }
    }

    // Whether each site's newest revision is already in the library.
    let holders = holders_of(
        &state,
        answers.values().filter_map(|a| a.newest.clone()).collect(),
    )
    .await;
    for target in to_check {
        let Target {
            id,
            source,
            namespace,
            versioned,
            ..
        } = target;
        let Some(answer) = answers.get(&(namespace.clone(), source.clone())) else {
            continue;
        };
        let newest_holders: Vec<String> = answer
            .newest
            .as_ref()
            .and_then(|n| holders.get(n))
            .map(|ids| ids.iter().filter(|h| **h != id).cloned().collect())
            .unwrap_or_default();
        let verdict = judge(&source, answer, &newest_holders);
        // A site that says the gallery has other revisions is versioned even before the chain is
        // stored: the reader shows the update line immediately and its history popover shows a
        // loading state while the chain fills in the background.
        let mut versioned = versioned || answer.has_other_revisions == Some(true);
        if with_history {
            let reported: Vec<(String, String)> = answer
                .version_history
                .iter()
                .flatten()
                .map(|e| (e.source.clone(), e.posted_at.clone()))
                .collect();
            if reported.len() >= 2 {
                match crate::version_chains::merge_reported_history(&state, &id, &reported).await {
                    Ok(crate::version_chains::ChainMerge::Present { revisions }) => {
                        versioned = versioned || revisions > 1;
                    }
                    Ok(crate::version_chains::ChainMerge::Filled { revisions, added }) => {
                        tracing::debug!(archive = %id, added, revisions, "stored the reported revision chain");
                        versioned = versioned || revisions > 1;
                    }
                    Err(e) => {
                        tracing::warn!(archive = %id, error = %e, "could not store the reported revision chain");
                    }
                }
            }
        }
        let mut entry = Map::new();
        entry.insert("state".into(), json!(verdict.as_str()));
        entry.insert("checked_source".into(), json!(source));
        entry.insert("plugin".into(), json!(namespace));
        entry.insert("versioned".into(), json!(versioned));
        if let Some(newest) = answer.newest.as_deref().filter(|n| *n != source) {
            entry.insert(
                "newest".into(),
                json!({
                    "source": newest,
                    "url": download_url(newest),
                    "posted_at": answer.newest_posted_at,
                    "title": answer.newest_title,
                }),
            );
        }
        if let Some(holder) = newest_holders.first() {
            entry.insert("newer_archive".into(), json!(holder));
        }
        updates.insert(id, Value::Object(entry));
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(newest: Option<&str>, error: Option<&str>) -> RevisionCheck {
        RevisionCheck {
            source: "e-hentai.org/g/1/a".into(),
            newest: newest.map(str::to_string),
            newest_posted_at: None,
            newest_title: None,
            error: error.map(str::to_string),
            has_other_revisions: None,
            version_history: None,
        }
    }

    fn chain() -> Vec<(String, String)> {
        vec![
            (
                "e-hentai.org/g/1/a".to_string(),
                "2024-01-01T00:00:00Z".to_string(),
            ),
            (
                "e-hentai.org/g/3/c".to_string(),
                "2025-06-01T00:00:00Z".to_string(),
            ),
            (
                "e-hentai.org/g/2/b".to_string(),
                "2024-09-01T00:00:00Z".to_string(),
            ),
        ]
    }

    #[test]
    fn an_older_revision_is_checked_through_its_own_source_not_the_chain_s_newest() {
        let chain = chain();
        let tags = vec![
            "nhentai.net/g/9".to_string(),
            "e-hentai.org/g/1/a".to_string(),
        ];
        let covered = |s: &str| host_of(s) == "e-hentai.org";
        assert_eq!(
            own_source(Some(&chain), &tags, covered).as_deref(),
            Some("e-hentai.org/g/1/a")
        );
        assert_eq!(
            newer_in_chain(Some(&chain), "e-hentai.org/g/1/a"),
            vec!["e-hentai.org/g/3/c", "e-hentai.org/g/2/b"]
        );
        assert!(newer_in_chain(Some(&chain), "e-hentai.org/g/3/c").is_empty());
    }

    #[test]
    fn a_tag_the_chain_lists_wins_over_an_earlier_covered_one() {
        let chain = chain();
        let tags = vec![
            "e-hentai.org/g/99/z".to_string(),
            "e-hentai.org/g/2/b".to_string(),
        ];
        let covered = |s: &str| host_of(s) == "e-hentai.org";
        assert_eq!(
            own_source(Some(&chain), &tags, covered).as_deref(),
            Some("e-hentai.org/g/2/b")
        );
        assert_eq!(
            own_source(None, &tags, covered).as_deref(),
            Some("e-hentai.org/g/99/z")
        );
        assert_eq!(own_source(None, &tags, |_| false), None);
        assert!(newer_in_chain(None, "e-hentai.org/g/2/b").is_empty());
    }

    #[test]
    fn cached_answers_are_separated_by_whether_history_was_requested() {
        let namespace = "test-history-mode";
        let source = "e-hentai.org/g/9/9";
        let mut thin = answer(None, None);
        thin.source = source.to_string();
        let mut full = answer(None, None);
        full.source = source.to_string();
        full.version_history = Some(vec![lanrurugi_plugin::protocol::VersionHistoryEntry {
            source: source.to_string(),
            posted_at: "2024-01-01T00:00:00Z".into(),
        }]);
        remember(namespace, &[thin], false);
        remember(namespace, &[full], true);
        assert!(cached(namespace, source, false)
            .and_then(|a| a.version_history)
            .is_none());
        assert!(cached(namespace, source, true)
            .and_then(|a| a.version_history)
            .is_some());
    }

    #[test]
    fn a_failed_answer_is_unknown_never_current() {
        assert_eq!(
            judge("e-hentai.org/g/1/a", &answer(None, Some("signed out")), &[]),
            UpdateState::Unknown
        );
        assert_eq!(
            judge("e-hentai.org/g/1/a", &answer(None, None), &[]),
            UpdateState::Current
        );
        assert_eq!(
            judge(
                "e-hentai.org/g/1/a",
                &answer(Some("e-hentai.org/g/1/a"), None),
                &[]
            ),
            UpdateState::Current
        );
    }

    #[test]
    fn a_newer_revision_is_outdated_unless_the_library_already_holds_it() {
        let newer = answer(Some("e-hentai.org/g/5/e"), None);
        assert_eq!(
            judge("e-hentai.org/g/1/a", &newer, &[]),
            UpdateState::Outdated
        );
        assert_eq!(
            judge("e-hentai.org/g/1/a", &newer, &["other".to_string()]),
            UpdateState::NewerInLibrary
        );
    }

    #[test]
    fn hosts_and_download_urls_accept_both_spellings() {
        assert_eq!(host_of("e-hentai.org/g/1/a"), "e-hentai.org");
        assert_eq!(host_of("https://exhentai.org/g/1/a/"), "exhentai.org");
        assert_eq!(
            download_url("e-hentai.org/g/1/a"),
            "https://e-hentai.org/g/1/a"
        );
        assert_eq!(download_url("https://x.org/g/1"), "https://x.org/g/1");
    }
}

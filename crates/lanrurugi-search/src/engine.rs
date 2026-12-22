//! Search execution, verified against `~/LANraragi/lib/LANraragi/Model/Search.pm::do_search`/
//! `search_uncached`. Ports the filtering/sorting logic directly onto Redis; the search-results
//! cache (`LRR_SEARCHCACHE`, with its cache-key-inversion trick for opposite sort order) is a
//! documented Phase 1 simplification — every search here does the "uncached" full pass. Response
//! correctness doesn't depend on the cache (it's purely a latency optimization); SC-008's
//! benchmark (US8) is where a cache would earn its complexity back if warranted.

use std::collections::{HashMap, HashSet};

use std::sync::Arc;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use lanrurugi_core::entities::Category;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_equivalence::Equivalence;
use lanrurugi_storage::bookmarks::BookmarksRepository;
use lanrurugi_storage::keys::PENDING_VISIBILITY_SET;
use thiserror::Error;

use crate::grammar::{parse_query, Expr, Field, Token};
use crate::grouping::TankView;
use crate::keys::{
    NEW_KEY, SOURCE_TAGGED_KEY, SUMMARIES_FOLDED_KEY, TITLES_FOLDED_KEY, TITLES_KEY,
    TITLES_SORT_KEY, UNTAGGED_KEY,
};

#[derive(Debug, Error)]
pub enum SearchError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("pool error: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    /// The attribute operators that read *other repositories* rather than raw Redis: bookmarks
    /// live behind their own error type, categories behind the shared repository one. Both narrow
    /// to the same underlying Redis/pool failures this enum already carries.
    #[error("bookmark repository error: {0}")]
    Bookmarks(#[from] lanrurugi_storage::bookmarks::BookmarksError),
    #[error("repository error: {0}")]
    Repository(#[from] lanrurugi_storage::repository::RepositoryError),
    /// A blocking read (`filename:`'s sidecars) panicked or was cancelled.
    #[error("background task failed: {0}")]
    Task(String),
}

type Result<T> = std::result::Result<T, SearchError>;

#[derive(Debug, Clone)]
pub struct SearchParams {
    pub filter: String,
    pub category: Option<Category>,
    pub sortby: Option<String>,
    pub order_desc: bool,
    pub newonly: bool,
    pub untaggedonly: bool,
    pub hidecompleted: bool,
    pub groupby_tanks: bool,
    /// When true, only keep Tankoubon (TANK_-prefixed) entries in the filtered set.
    pub tankonly: bool,
    /// IANA timezone identifier (e.g. `"Asia/Tokyo"`, `"UTC"`) used only by `date_added:YYYY-MM-DD`
    /// date-range tokens — the day an archive was added is computed in this timezone, not the
    /// viewer's browser timezone, so two viewers always agree on which archives belong to a given
    /// searched date. API layer reads this from the `timezone` setting; defaults to UTC upstream.
    pub timezone: String,
    /// `LRR_CONFIG`'s `newbadgemode` setting — how long an archive's "new" flag counts as new:
    /// `until_opened` (legacy), `until_finished`, or a `Nd` time window. Applied to the `newonly`
    /// filter so the "New Archives" button and the badges never disagree (see
    /// `lanrurugi_api::archives::effective_isnew` for the identical display-side logic).
    pub new_badge_mode: String,
    /// Archive ids that currently have an LLM split suggestion, computed by the caller when (and
    /// only when) the query actually mentions `has:split-suggestion` (`mentions_split_suggestion`).
    /// Split-suggestion records live in the *config* logical DB, which this engine is not wired to
    /// (it holds the archive and search pools only); rather than thread a third pool through every
    /// entry point for one niche operator, the caller supplies the set — the same shape
    /// `restrict_to_archive_ids` below already uses. `None` means "not computed", and the operator
    /// then matches nothing rather than silently matching everything.
    pub split_suggestion_archive_ids: Option<HashSet<String>>,
    /// `source_equivalences` setting: groups of host patterns treated as the same site when
    /// matching `source:` tags, e.g. `[["e-hentai.org", "exhentai.org"]]`. A pattern is either a
    /// literal host or `*.domain`, which stands for any (and only a) subdomain — so
    /// `*.a.com` ↔ `*.b.com` maps `sub.a.com` to `sub.b.com` but never `sub.a.com` to
    /// `sub2.b.com`. Empty means no host equivalence; see [`tag_index_variants`].
    pub source_equivalences: Vec<Vec<String>>,
    /// 007-guest-restricted-access: when `Some`, narrows the candidate set to exactly these
    /// archive ids before any other filter runs — the union of archive ids across every
    /// `visible_to_guest` category, computed once per request by the caller. `None` means no
    /// caller-imposed scope restriction (the normal, non-guest case); `Some(empty set)` means
    /// "nothing is in scope" and correctly excludes everything, it is never conflated with `None`.
    pub restrict_to_archive_ids: Option<HashSet<ArchiveId>>,
}

impl Default for SearchParams {
    fn default() -> Self {
        Self {
            filter: String::new(),
            category: None,
            sortby: None,
            order_desc: false,
            newonly: false,
            untaggedonly: false,
            tankonly: false,
            hidecompleted: false,
            groupby_tanks: true,
            timezone: "UTC".to_string(),
            new_badge_mode: "until_opened".to_string(),
            split_suggestion_archive_ids: None,
            source_equivalences: default_source_equivalences(),
            restrict_to_archive_ids: None,
        }
    }
}

/// The `source_equivalences` setting's out-of-the-box value: the two front ends of the same
/// e-hentai index. Kept here (not only in the API's default settings string) so callers that
/// construct [`SearchParams`] directly — `search_exists`, dynamic category membership — behave
/// like an unconfigured site instead of silently ignoring host equivalence.
pub fn default_source_equivalences() -> Vec<Vec<String>> {
    vec![vec!["e-hentai.org".to_string(), "exhentai.org".to_string()]]
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub total: i64,
    pub filtered_count: usize,
    pub ids: Vec<String>,
    /// Tankoubons whose match came from their members rather than their own record: tank id →
    /// the member ids that matched. Empty unless `groupby_tanks` with an attribute filter folded
    /// one in (see `fold_tanks`); the search API turns this into the "why did this single volume
    /// show up" note on the card.
    pub member_matches: HashMap<String, Vec<String>>,
}

/// Owns the two Redis pools and the canonical `Equivalence` used by every search/index entry
/// point. Construct once at startup (`Arc<SearchEngine>`) so query-time `fold` and index-time
/// `fold` always share the exact same config/pipeline.
pub struct SearchEngine {
    archive_pool: Pool,
    search_pool: Pool,
    equivalence: Arc<Equivalence>,
    /// See [`EvalCtx::bookmarks`] — the caller supplies it so the engine never picks the logical DB
    /// itself.
    bookmarks: Arc<BookmarksRepository>,
}

impl SearchEngine {
    pub fn new(
        archive_pool: Pool,
        search_pool: Pool,
        equivalence: Arc<Equivalence>,
        bookmarks: Arc<BookmarksRepository>,
    ) -> Self {
        Self {
            archive_pool,
            search_pool,
            equivalence,
            bookmarks,
        }
    }

    pub fn equivalence(&self) -> &Equivalence {
        &self.equivalence
    }

    pub async fn search(&self, params: &SearchParams) -> Result<SearchResult> {
        search(
            &self.archive_pool,
            &self.search_pool,
            &self.equivalence,
            &self.bookmarks,
            params,
        )
        .await
    }

    pub async fn search_exists(&self, filter: &str, timezone: &str) -> Result<bool> {
        search_exists(
            &self.archive_pool,
            &self.search_pool,
            &self.equivalence,
            &self.bookmarks,
            filter,
            timezone,
        )
        .await
    }
}

use crate::grouping::{scan_keys, ARCHIVE_KEY_GLOB};

/// Archives that are catalogued but not published yet (spec 025, written by
/// `lanrurugi_api::visibility`). Every result must be a subset of the published archives.
async fn pending_visibility(conn: &mut deadpool_redis::Connection) -> Result<HashSet<String>> {
    Ok(conn.smembers(PENDING_VISIBILITY_SET).await?)
}

/// `hidecompleted`'s own "counts as finished" threshold — matches legacy's
/// `Model/Search.pm::search_uncached` (`$progress / $pagecount > 0.85`), not a Phase-1 invention.
const HIDE_COMPLETED_THRESHOLD: f64 = 0.85;

/// A from-scratch existence check — "does at least one archive match this filter", not "give me
/// the results" — for callers like `lanrurugi_api::search::guest_has_any_visible_archive` that
/// only ever need a yes/no answer. Deliberately not built on top of [`search`] itself: `search`
/// always pays for sorting (`sort_ids`) and the `total`/`filtered_count` bookkeeping regardless of
/// how many results actually matter to the caller, none of which this function needs.
///
/// Evaluates the same expression tree `search` does (via [`eval_expr`]), so a predicate using `|`
/// or grouping is answered correctly here too — the pre-expression-tree version took a flat token
/// list and could only ever express AND. What it still saves over `search`: [`eval_expr`]'s `And`
/// stops the moment the running candidate set empties, and this returns on the first non-empty
/// result rather than materializing a sorted page. Scoped to what guest eligibility actually needs
/// — no `groupby_tanks`, `newonly`, `hidecompleted`, or `restrict_to_archive_ids`, all of which
/// `search` supports but this deliberately doesn't (adding a filter kind here that never gets
/// exercised is dead complexity, not future-proofing).
pub async fn search_exists(
    archive_pool: &Pool,
    search_pool: &Pool,
    eq: &Equivalence,
    bookmarks: &BookmarksRepository,
    filter: &str,
    timezone: &str,
) -> Result<bool> {
    let mut archive_conn = archive_pool.get().await?;
    let mut search_conn = search_pool.get().await?;
    let legacy_fallback = !crate::indexer::fold_fingerprint_matches(search_pool, eq)
        .await
        .unwrap_or(false);

    let expr = parse_query(filter);
    if matches!(&expr, Expr::And(children) if children.is_empty()) {
        // A query with no conditions matches everything — "does anything exist" reduces to "is the
        // library non-empty at all", the one case this function doesn't otherwise have a fast path
        // for.
        let any = scan_keys(&mut archive_conn, ARCHIVE_KEY_GLOB).await?;
        let unpublished = pending_visibility(&mut archive_conn).await?;
        return Ok(any.iter().any(|id| !unpublished.contains(id)));
    }

    let mut candidates: HashSet<String> = scan_keys(&mut archive_conn, ARCHIVE_KEY_GLOB)
        .await?
        .into_iter()
        .collect();
    let unpublished = pending_visibility(&mut archive_conn).await?;
    if !unpublished.is_empty() {
        candidates.retain(|id| !unpublished.contains(id));
    }

    let source_equivalences = default_source_equivalences();
    let mut ctx = EvalCtx {
        archive_pool,
        bookmarks,
        archive_conn: &mut archive_conn,
        search_conn: &mut search_conn,
        eq,
        legacy_fallback,
        timezone,
        split_suggestions: None,
        category_depth: 0,
        source_equivalences: &source_equivalences,
    };
    let matched = eval_expr(&mut ctx, &expr, candidates).await?;
    Ok(!matched.is_empty())
}

/// Batch `source:` resolution — for each input, the archive ids carrying a matching `source:` tag.
///
/// Archive-level by construction: this asks `INDEX_<tag>` directly, so it never looks at the
/// grouped rows, never folds a member behind its Tankoubon (`fold_tanks`) and never builds the
/// candidate set `search` starts from. An archive filed into a Tankoubon therefore still answers
/// "yes" here — the same reason `GET /search/archives` exists — and a Tankoubon's own `TANK_` id,
/// which carries its own tags in the same index, is filtered out so an aggregate can't be mistaken
/// for an archive. Existence, publication (`PENDING_VISIBILITY_SET`) and the empty-`file` rule are
/// left to the API layer; this only reports what the index says.
///
/// Exists because a client checking a whole list used to call `search()` once per URL, and every
/// one of those calls opens with a full `KEYS` scan of the archive keyspace plus a `ZSCAN` over
/// every title — see `search`'s own candidate-set setup. One pipelined `SMEMBERS` per spelling
/// replaces a few hundred full walks.
///
/// Accepted spellings: a bare `host/path` (what plugins store), a full URL with either scheme, with
/// or without a trailing slash, and optionally already prefixed with `source:`.
pub async fn lookup_sources(
    search_pool: &Pool,
    eq: &Equivalence,
    sources: &[String],
    source_equivalences: &[Vec<String>],
) -> Result<Vec<Vec<String>>> {
    let mut conn = search_pool.get().await?;
    // Same staleness rule `search` applies: an index written under a different fold config leaves
    // the pre-fold keys as the only trustworthy copy, so both spellings get queried.
    let legacy_fallback = !crate::indexer::fold_fingerprint_matches(search_pool, eq)
        .await
        .unwrap_or(false);

    // (source index, index key), in the order the sources were given.
    let mut lookups: Vec<(usize, String)> = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let value = source.trim();
        if value.is_empty() {
            continue;
        }
        // Compared as bytes, not as a `&str` slice: `value[..7]` would panic on a source whose
        // first seven bytes split a multi-byte character, and this input comes straight off the
        // wire.
        let tag = if value.len() >= 7 && value.as_bytes()[..7].eq_ignore_ascii_case(b"source:") {
            value.to_string()
        } else {
            format!("source:{value}")
        };
        let mut spellings = tag_index_variants(&tag, source_equivalences);
        // `tag_index_variants` only trims a trailing slash; the stored tag and a pasted URL
        // disagree in *both* directions, and either spelling is the same gallery.
        let with_slash: Vec<String> = spellings
            .iter()
            .filter(|spelling| !spelling.ends_with('/'))
            .map(|spelling| format!("{spelling}/"))
            .collect();
        spellings.extend(with_slash);
        for spelling in spellings {
            lookups.push((index, crate::indexer::folded_tag_key(eq, &spelling)));
            if legacy_fallback {
                lookups.push((index, format!("INDEX_{}", spelling.trim().to_lowercase())));
            }
        }
    }
    lookups.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);

    let mut ids: Vec<HashSet<String>> = vec![HashSet::new(); sources.len()];
    // Ordinary pipelining, not one command per round trip — the size of one request's key list is
    // bounded by the API layer's own cap, so `LOOKUP_BATCH` only keeps a single pipeline's reply
    // from growing with the client's list.
    const LOOKUP_BATCH: usize = 512;
    for chunk in lookups.chunks(LOOKUP_BATCH) {
        let mut pipe = deadpool_redis::redis::pipe();
        for (_, key) in chunk {
            pipe.smembers(key);
        }
        let members: Vec<Vec<String>> = pipe.query_async(&mut *conn).await?;
        for ((index, _), batch) in chunk.iter().zip(members) {
            ids[*index].extend(batch);
        }
    }

    Ok(ids
        .into_iter()
        .map(|set| {
            let mut ids: Vec<String> = set
                .into_iter()
                .filter(|id| !id.starts_with("TANK_"))
                .collect();
            // Stable order: a client comparing two lookups shouldn't see Redis's own set order.
            ids.sort();
            ids
        })
        .collect())
}

/// The inputs that stay identical for every node of one `search`/`search_exists` evaluation,
/// bundled so the recursive evaluator and its leaf matcher keep a readable signature as operators
/// gain data sources — the bookmark operator is the first that needs the *pool* alongside a
/// connection, which is what pushed both functions past clippy's argument limit when threaded
/// individually.
struct EvalCtx<'a> {
    archive_pool: &'a Pool,
    /// Page-level bookmarks (`has:bookmark`, `bookmark:"name"`). Supplied by the caller rather than
    /// constructed here from a pool: bookmarks live on the **config** logical DB while `archive_pool`
    /// above is the archive DB (categories need that one), and the engine picking the pool itself is
    /// exactly how both bookmark operators silently matched nothing — every lookup hit db0's empty
    /// `LANRURUGI_BOOKMARKS` hash while the real data sat in db2.
    bookmarks: &'a BookmarksRepository,
    archive_conn: &'a mut deadpool_redis::Connection,
    search_conn: &'a mut deadpool_redis::Connection,
    eq: &'a Equivalence,
    legacy_fallback: bool,
    timezone: &'a str,
    /// Caller-supplied `has:split-suggestion` membership (see
    /// [`SearchParams::split_suggestion_archive_ids`]); `None` matches nothing.
    split_suggestions: Option<&'a HashSet<String>>,
    /// How many `category:` operators deep this evaluation already is. A dynamic category's own
    /// `search` predicate is itself a query, so it can name another `category:` — including,
    /// through a cycle, this one. Capped rather than cycle-detected: a chain that deep is a
    /// misconfiguration either way, and matching nothing is the safe outcome.
    category_depth: u8,
    /// See [`SearchParams::source_equivalences`]; used only by `source:` tag lookups.
    source_equivalences: &'a [Vec<String>],
}

/// Whether a filter string mentions the `has:split-suggestion` operator — the API's cue to compute
/// [`SearchParams::split_suggestion_archive_ids`] before searching, instead of paying a config-DB
/// round trip on every request that will never look at it.
///
/// Parses rather than substring-matches, so a substring of some *other* token (e.g. a tag value
/// that merely contains these characters) can't trigger the fetch. It deliberately does **not** try
/// to exclude a quoted spelling: quoting cannot escape a reserved operator namespace (see this
/// module's own notes on `has:`), so `"has:split-suggestion"` really is the operator, and the helper
/// reporting `true` for it is correct.
pub fn mentions_split_suggestion(filter: &str) -> bool {
    fn walk(expr: &Expr) -> bool {
        match expr {
            Expr::Term(token) => token.tag == "has:split-suggestion",
            Expr::And(children) | Expr::Or(children) => children.iter().any(walk),
            Expr::Not(inner) => walk(inner),
        }
    }
    walk(&parse_query(filter))
}

/// The `(text, field)` pairs a relevance sort scores against: every leaf the query *requires*.
/// `Not` subtrees are skipped — a term that must be absent cannot make a match more relevant — and
/// wildcards are stripped, since a glob is a matching aid rather than text that literally appears
/// in an archive. `title:`-scoped leaves keep their field so the scorer can weight title hits
/// above tag hits instead of scoring them identically.
fn scoring_terms(expr: &Expr) -> Vec<(String, Field)> {
    fn walk(expr: &Expr, out: &mut Vec<(String, Field)>) {
        match expr {
            Expr::Term(token) => {
                let text = token.tag.replace(['?', '*'], "");
                if !text.is_empty() {
                    out.push((text, token.field));
                }
            }
            Expr::And(children) | Expr::Or(children) => {
                children.iter().for_each(|child| walk(child, out));
            }
            Expr::Not(_) => {}
        }
    }
    let mut out = Vec::new();
    walk(expr, &mut out);
    out
}

/// Evaluates a parsed query against `scope`, returning the subset of it that matches.
///
/// Invariant: the result is always a subset of `scope`. `And` threads its own running candidate set
/// down to each child in order, so a cheap leaf still narrows the set before an expensive one scans
/// it — the same narrowing the pre-expression-tree engine got from its single `retain` loop. `Or`
/// evaluates every branch against the *incoming* scope and unions (a branch can't be narrowed by a
/// sibling it might not need), and `Not` subtracts from the incoming scope, which is what makes
/// `-(a | b)` mean "neither".
async fn eval_expr(
    ctx: &mut EvalCtx<'_>,
    expr: &Expr,
    scope: HashSet<String>,
) -> Result<HashSet<String>> {
    match expr {
        Expr::And(children) => {
            let mut current = scope;
            for child in children {
                if current.is_empty() {
                    break;
                }
                current = Box::pin(eval_expr(ctx, child, current)).await?;
            }
            Ok(current)
        }
        Expr::Or(children) => {
            let mut matched = HashSet::new();
            for child in children {
                let branch = Box::pin(eval_expr(ctx, child, scope.clone())).await?;
                matched.extend(branch);
            }
            Ok(matched)
        }
        Expr::Not(inner) => {
            let excluded = Box::pin(eval_expr(ctx, inner, scope.clone())).await?;
            Ok(scope.difference(&excluded).cloned().collect())
        }
        Expr::Term(token) => token_matches(ctx, token, &scope).await,
    }
}

/// One `HMGET` per id, all in a single round trip, in `ids`' order — one row per id, one entry per
/// field, `None` for a missing field.
///
/// The filters and sorts below ask the same question about every candidate ("progress/pagecount",
/// "tags", "title/tags"); issuing those as one round trip each rather than one per archive is the
/// difference between a handful of Redis commands and N of them for a page of results.
///
/// Callers must exclude Tankoubon ids (`TANK_…`): those are zsets, and `HMGET` on one is a
/// `WRONGTYPE` error that fails the whole pipeline.
/// The tie-break key for two rows whose primary sort value is identical: the title, folded so
/// case does not decide the order, or the id when the archive has no title yet.
fn title_sort_key(title: Option<&str>, id: &str) -> String {
    match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_lowercase(),
        None => id.to_string(),
    }
}

async fn hmget_many(
    conn: &mut deadpool_redis::Connection,
    ids: &[&str],
    fields: &[&str],
) -> Result<Vec<Vec<Option<String>>>> {
    // In chunks, like `ArchiveRepository::list_all`: one pipeline for a 100k-archive library
    // outlasts the client's response timeout.
    let mut rows = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(1000) {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in chunk {
            let mut cmd = deadpool_redis::redis::cmd("HMGET");
            cmd.arg(*id);
            for field in fields {
                cmd.arg(*field);
            }
            pipe.add_command(cmd);
        }
        let part: Vec<Vec<Option<String>>> = pipe.query_async(&mut *conn).await?;
        rows.extend(part);
    }
    Ok(rows)
}

/// An archive's tags as the legacy comma string.
///
/// Records store them as tag objects (`[{"tag":"…","is_manual":false}]`) now that the origin of
/// each tag is remembered; everything below only wants the names, in the order they were written.
fn tag_string(raw: &str) -> String {
    lanrurugi_core::entities::TagList::from_stored(raw).as_string()
}

/// Reads per pipeline in [`archive_fields`].
const FIELD_BATCH: usize = 512;

/// `fields` of every archive in `scope` (tankoubon aggregates skipped), in pipelined batches rather
/// than a round trip per archive. A missing field, or a batch that fails, reads as `None`, the same
/// leniency the per-archive reads this replaced had.
async fn archive_fields(
    archive_conn: &mut deadpool_redis::Connection,
    scope: &HashSet<String>,
    fields: &[&str],
) -> Vec<(String, Vec<Option<String>>)> {
    let ids: Vec<&String> = scope.iter().filter(|id| !id.starts_with("TANK")).collect();
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(FIELD_BATCH) {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in chunk {
            pipe.cmd("HMGET").arg(id.as_str()).arg(fields);
        }
        let rows: Vec<Vec<Option<String>>> = pipe
            .query_async(&mut **archive_conn)
            .await
            .unwrap_or_else(|_| vec![vec![None; fields.len()]; chunk.len()]);
        out.extend(chunk.iter().map(|id| (*id).clone()).zip(rows));
    }
    out
}

/// The furthest page an archive reached and its page count, from an [`archive_fields`] row read
/// with [`PROGRESS_FIELDS`]. The furthest page is `furthest_page`, or `progress` for a record saved
/// before that field existed (or when it is behind, which only an older writer could leave): every
/// read state and percentage goes by it, so re-reading a finished work from page one leaves it
/// finished.
const PROGRESS_FIELDS: &[&str] = &["progress", "furthest_page", "pagecount"];

fn progress_of(row: &[Option<String>]) -> (u32, u32) {
    (
        parse_u32(&row[0]).max(parse_u32(&row[1])),
        parse_u32(&row[2]),
    )
}

fn parse_u32(value: &Option<String>) -> u32 {
    value
        .as_deref()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Up to this many `restrict_to_archive_ids`, an ungrouped search checks each id directly instead
/// of starting from a scan of the whole archive keyspace.
const SMALL_RESTRICTION: usize = 64;

/// Which archive rows a grouped search should list flat instead of folding them into their
/// tankoubons' rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveRows {
    /// Neither term: the usual grouped rows.
    Grouped,
    /// A positive `is:archive`: the archives no tankoubon lists — the ones inside a tankoubon stay
    /// in it, as everywhere else in the grouped library.
    Standalone,
    /// A positive `in:tank`: the archives tankoubons hold, which only a flat list can show.
    Members,
}

/// Reads the positive `is:archive` / `in:tank` terms of `filter` (outside quotes, not negated).
fn archive_rows_wanted(filter: &str) -> ArchiveRows {
    let terms: Vec<&str> = filter
        .split_whitespace()
        .filter(|term| !term.starts_with('"'))
        .map(|term| term.trim_matches(|c| c == '(' || c == ')'))
        .collect();
    if terms.iter().any(|t| t.eq_ignore_ascii_case("in:tank")) {
        ArchiveRows::Members
    } else if terms.iter().any(|t| t.eq_ignore_ascii_case("is:archive")) {
        ArchiveRows::Standalone
    } else {
        ArchiveRows::Grouped
    }
}

/// Whether the filter itself asks about reading progress (`is:completed`, `is:reading`, `read:…`,
/// `progress:…`). Hiding completed archives would then empty or quietly shrink exactly what was
/// asked for, so such a search ignores `hidecompleted`. The library page's `asksAboutProgress`
/// (`apps/frontend/src/lib/searchQuery.ts`) mirrors this to explain it; change both together.
fn asks_about_progress(filter: &str) -> bool {
    filter
        .split_whitespace()
        .filter(|term| !term.starts_with('"'))
        .map(|term| term.trim_matches(|c| c == '(' || c == ')' || c == '-'))
        .filter_map(|term| term.split_once(':'))
        .any(|(namespace, value)| {
            let namespace = namespace.to_ascii_lowercase();
            is_progress_namespace(&namespace)
                || (namespace == "is"
                    && matches!(
                        value.to_ascii_lowercase().as_str(),
                        "completed"
                            | "incomplete"
                            | "reading"
                            | "rereading"
                            | "inprogress"
                            | "read"
                            | "unread"
                    ))
        })
}

pub async fn search(
    archive_pool: &Pool,
    search_pool: &Pool,
    eq: &Equivalence,
    bookmarks: &BookmarksRepository,
    params: &SearchParams,
) -> Result<SearchResult> {
    let unhidden;
    let params = if params.hidecompleted && asks_about_progress(&params.filter) {
        unhidden = SearchParams {
            hidecompleted: false,
            ..params.clone()
        };
        &unhidden
    } else {
        params
    };
    // `is:archive` and `in:tank` ask for archives as such: folded back into their tankoubons'
    // rows they would come back as exactly what was excluded, so such a search lists them flat.
    // `is:archive` keeps the grouped library's own rule that an archive inside a tankoubon is
    // shown through it, so its flat list is narrowed to the archives no tankoubon lists.
    let flattened;
    let rows = archive_rows_wanted(&params.filter);
    let params = if flattens_rows(params, rows) {
        let mut flat = SearchParams {
            groupby_tanks: false,
            ..params.clone()
        };
        if rows == ArchiveRows::Standalone {
            let mut conn = archive_pool.get().await?;
            let standalone: HashSet<ArchiveId> = crate::grouping::standalone_archives(&mut conn)
                .await?
                .into_iter()
                .map(ArchiveId)
                .collect();
            flat.restrict_to_archive_ids = Some(match flat.restrict_to_archive_ids.take() {
                Some(allowed) => allowed.intersection(&standalone).cloned().collect(),
                None => standalone,
            });
        }
        flattened = flat;
        &flattened
    } else {
        params
    };
    let mut archive_conn = archive_pool.get().await?;
    let mut search_conn = search_pool.get().await?;
    let legacy_fallback = !crate::indexer::fold_fingerprint_matches(search_pool, eq)
        .await
        .unwrap_or(false);

    // With grouping on, the rows are the archives no Tankoubon lists plus the Tankoubons
    // (`grouping::TankView`) — which means every attribute filter is answered from the *tank
    // record's own* tags, and a tank whose members all carry `source:` but whose own record does
    // not is invisible to `has:source`, while its members are not candidates either. Legacy has
    // the same shape but exempts `newonly` (`Search.pm`'s `tank_has_archive_in_set`); this
    // generalises that to every attribute by evaluating over everything and folding the matches
    // back into their tanks afterwards (see `fold_tanks`). Guest requests keep the plain row set:
    // folding a guest-visible member into a tank that is *not* guest-visible would surface content
    // the caller may not see.
    let member_aware = params.groupby_tanks && params.restrict_to_archive_ids.is_none();
    let grouped = if params.groupby_tanks {
        let view = TankView::load(&mut archive_conn).await?;
        let archives = crate::grouping::archive_ids(&mut archive_conn).await?;
        Some((view, archives))
    } else {
        None
    };
    let mut filtered: HashSet<String> = if let Some((view, archives)) = &grouped {
        if member_aware {
            archives
                .iter()
                .cloned()
                .chain(view.tanks.iter().cloned())
                .collect()
        } else {
            view.rows(archives.iter().cloned())
        }
    } else if let Some(allowed) = params
        .restrict_to_archive_ids
        .as_ref()
        .filter(|allowed| allowed.len() <= SMALL_RESTRICTION)
    {
        // A handful of known ids (one archive checked against a dynamic category): ask whether
        // each exists rather than listing every archive key in the library.
        let ids: Vec<&ArchiveId> = allowed.iter().collect();
        let mut pipe = deadpool_redis::redis::pipe();
        for id in &ids {
            pipe.exists(id.as_str());
        }
        let present: Vec<bool> = pipe.query_async(&mut *archive_conn).await?;
        ids.into_iter()
            .zip(present)
            .filter(|(_, present)| *present)
            .map(|(id, _)| id.as_str().to_string())
            .collect()
    } else {
        scan_keys(&mut archive_conn, ARCHIVE_KEY_GLOB)
            .await?
            .into_iter()
            .collect()
    };

    let mut expr = parse_query(&params.filter);

    if let Some(category) = &params.category {
        if let Some(predicate) = &category.search {
            // The category's own predicate is one more ANDed condition — but as a real expression,
            // so a saved category is free to use `|`/grouping too.
            expr = Expr::And(vec![expr, parse_query(predicate)]);
        } else {
            let cat_set: HashSet<String> =
                category.archives.iter().map(|a| a.to_string()).collect();
            filtered.retain(|id| cat_set.contains(id));
        }
    }

    if let Some(allowed) = &params.restrict_to_archive_ids {
        // Union in *before* the `retain` below, `groupby_tanks: true` only: `filtered`'s own
        // initial candidate set there is the grouped rows — Tankoubon ids plus the archives no
        // Tankoubon lists — so a raw archive id folded into some Tankoubon was never a candidate
        // in the first place. If that same
        // raw id is guest-visible (e.g. it belongs to a `visible_to_guest` category directly, but
        // the Tankoubon it's actually folded into does not), it would otherwise be silently
        // unreachable — allowed by the caller's own scope computation, yet never appearing in any
        // result, because the whole grouped-candidate mechanism the `retain` below narrows never
        // included it to begin with. This surfaces it as its own standalone result, same as it
        // would appear searched by an admin with `groupby_tanks: false`, rather than trying to
        // fold it into a Tankoubon result the caller has already decided is out of scope.
        if params.groupby_tanks {
            filtered.extend(allowed.iter().map(|id| id.as_str().to_string()));
        }
        let allowed_set: HashSet<&str> = allowed.iter().map(ArchiveId::as_str).collect();
        filtered.retain(|id| allowed_set.contains(id.as_str()));
    }

    // Unpublished archives (spec 025) go only after every step that can add ids back — the guest
    // `extend` above used to re-admit them. Applied again after evaluation below so the result,
    // and the tank members it folds, stay a subset of the published archives.
    let unpublished = pending_visibility(&mut archive_conn).await?;
    if !unpublished.is_empty() {
        filtered.retain(|id| !unpublished.contains(id));
    }

    if params.untaggedonly {
        let untagged: HashSet<String> = search_conn
            .smembers::<_, Vec<String>>(UNTAGGED_KEY)
            .await?
            .into_iter()
            .collect();
        filtered.retain(|id| untagged.contains(id));
    }

    if params.tankonly {
        filtered.retain(|id| id.starts_with("TANK_"));
    }

    if params.newonly {
        let new_set: HashSet<String> = search_conn
            .smembers::<_, Vec<String>>(NEW_KEY)
            .await?
            .into_iter()
            .collect();
        // Applies `new_badge_mode` on top of the raw `LRR_NEW` membership, mirroring
        // `lanrurugi_api::archives::effective_isnew` — under a time window or until-finished
        // mode, an archive whose badge has lapsed must not keep surfacing through the "New
        // Archives" filter.
        //
        // Progress/pagecount/tags for every candidate come from one round trip (`hmget_many`)
        // instead of two or three `HGET`s per archive. Tankoubon ids are zsets, so they stay out
        // of that fetch and read as `(0, 0, None)` — which is exactly what the old per-id `HGET`
        // produced for them (the command errored, and the error was swallowed).
        let window_days = params
            .new_badge_mode
            .strip_suffix('d')
            .and_then(|d| d.parse::<u64>().ok());
        let mut keep = HashSet::new();
        let ids: Vec<&str> = filtered
            .iter()
            .filter(|id| !id.starts_with("TANK"))
            .map(String::as_str)
            .collect();
        let fields: &[&str] = if window_days.is_some() {
            &["progress", "furthest_page", "pagecount", "tags"]
        } else {
            &["progress", "furthest_page", "pagecount"]
        };
        let rows = hmget_many(&mut archive_conn, &ids, fields).await?;
        let mut stats: HashMap<&str, (u32, u32, Option<String>)> =
            HashMap::with_capacity(ids.len());
        for (id, row) in ids.iter().zip(rows) {
            let mut row = row.into_iter();
            let progress = parse_u32(&row.next().flatten()).max(parse_u32(&row.next().flatten()));
            let pagecount = parse_u32(&row.next().flatten());
            let tags = row.next().flatten().map(|raw| tag_string(&raw));
            stats.insert(id, (progress, pagecount, tags));
        }
        for id in &filtered {
            if !new_set.contains(id) {
                continue;
            }
            let (progress, pagecount, tags) = stats
                .get(id.as_str())
                .map(|(p, c, t)| (*p, *c, t.clone()))
                .unwrap_or((0, 0, None));
            let lapsed = match params.new_badge_mode.as_str() {
                "until_opened" => false,
                "until_finished" => pagecount > 0 && progress >= pagecount,
                mode => {
                    // A time-window mode also lapses once the archive is finished (same
                    // threshold `until_finished` uses above), mirroring
                    // `lanrurugi_api::archives::effective_isnew`'s own identical addition — see
                    // that function's own docs for why (an archive read to completion on day one
                    // of a `3d` window used to keep matching `newonly` for the rest of the
                    // window while also having already dropped out of the "On Deck" carousel's
                    // own unrelated `hidecompleted` filter).
                    if pagecount > 0 && progress >= pagecount {
                        true
                    } else {
                        // Unknown mode or a missing/unparseable `date_added` tag → treat as
                        // still new (same conservative fallback as `effective_isnew`).
                        let Some(days) = mode.strip_suffix('d').and_then(|d| d.parse::<u64>().ok())
                        else {
                            continue;
                        };
                        let Some(added) = tags.as_deref().and_then(|tags| {
                            tags.split(',').find_map(|t| {
                                t.trim()
                                    .strip_prefix("date_added:")
                                    .and_then(|v| v.parse::<u64>().ok())
                            })
                        }) else {
                            continue;
                        };
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        now.saturating_sub(added) >= days * 24 * 60 * 60
                    }
                }
            };
            if !lapsed {
                keep.insert(id.clone());
            }
        }
        filtered = keep;
    }

    if params.hidecompleted {
        // Same one-round-trip fetch as `newonly` above; Tankoubons are always kept (they are
        // zsets, and a Tankoubon has no completion of its own to judge).
        let ids: Vec<&str> = filtered
            .iter()
            .filter(|id| !id.starts_with("TANK"))
            .map(String::as_str)
            .collect();
        let rows = hmget_many(
            &mut archive_conn,
            &ids,
            &["progress", "furthest_page", "pagecount"],
        )
        .await?;
        let mut completion: HashMap<&str, (u32, u32)> = HashMap::with_capacity(ids.len());
        for (id, row) in ids.iter().zip(rows) {
            let mut row = row.into_iter();
            let progress = parse_u32(&row.next().flatten()).max(parse_u32(&row.next().flatten()));
            let pagecount = parse_u32(&row.next().flatten());
            completion.insert(id, (progress, pagecount));
        }
        let mut keep = HashSet::new();
        for id in &filtered {
            if id.starts_with("TANK") {
                keep.insert(id.clone());
                continue;
            }
            let (progress, pagecount) = completion.get(id.as_str()).copied().unwrap_or((0, 0));
            let completed =
                pagecount > 0 && (progress as f64 / pagecount as f64) > HIDE_COMPLETED_THRESHOLD;
            if !completed {
                keep.insert(id.clone());
            }
        }
        filtered = keep;
    }

    let filtered = {
        let mut ctx = EvalCtx {
            archive_pool,
            bookmarks,
            archive_conn: &mut archive_conn,
            search_conn: &mut search_conn,
            eq,
            legacy_fallback,
            timezone: &params.timezone,
            split_suggestions: params.split_suggestion_archive_ids.as_ref(),
            category_depth: 0,
            source_equivalences: &params.source_equivalences,
        };
        let mut matched = eval_expr(&mut ctx, &expr, filtered).await?;
        matched.retain(|id| !unpublished.contains(id));
        matched
    };

    let (filtered, member_matches) = match &grouped {
        Some((view, _)) if member_aware => fold_tanks(view, filtered),
        _ => (filtered, HashMap::new()),
    };

    let total: i64 = if let Some((view, archives)) = &grouped {
        view.rows(archives.iter().cloned()).len() as i64
    } else {
        let tank_count: i64 = archive_conn
            .keys::<_, Vec<String>>("TANK_??????????")
            .await?
            .len() as i64;
        let title_count: i64 = search_conn.zcard(TITLES_KEY).await?;
        title_count - tank_count
    };

    let sortkey = params.sortby.as_deref().unwrap_or("title");
    let ordered = sort_ids(
        &mut archive_conn,
        &mut search_conn,
        eq,
        sortkey,
        params.order_desc,
        &filtered,
        &scoring_terms(&expr),
    )
    .await?;

    Ok(SearchResult {
        total,
        filtered_count: ordered.len(),
        ids: ordered,
        member_matches,
    })
}

/// Collapses a member-level match set back into the rows the grouped list shows.
///
/// Keeps every candidate that is itself a row (a standalone archive or a Tankoubon the filter
/// matched directly) and adds any Tankoubon with at least one matching member; member archives
/// themselves drop out, exactly as they never being candidates would have done.
fn fold_tanks(
    view: &TankView,
    matched: HashSet<String>,
) -> (HashSet<String>, HashMap<String, Vec<String>>) {
    let mut out: HashSet<String> = matched
        .iter()
        .filter(|id| id.starts_with("TANK_") || !view.is_folded(id))
        .cloned()
        .collect();
    let mut reasons: HashMap<String, Vec<String>> = HashMap::new();
    for tank in &view.tanks {
        let members = view.members.get(tank).map(Vec::as_slice).unwrap_or(&[]);
        let hits: Vec<String> = members
            .iter()
            .filter(|id| matched.contains(*id))
            .cloned()
            .collect();
        if !hits.is_empty() {
            out.insert(tank.clone());
            // "Matched through these volumes" only when the tank's own record did not match: with
            // no query every tank matches by itself, and the note would show on all of them.
            if !matched.contains(tank) {
                reasons.insert(tank.clone(), hits);
            }
        }
    }
    (out, reasons)
}

/// The `is:` / `has:` / `in:` / `size:` attribute operators — questions about an archive's *state*
/// rather than its text, answered straight from the search-side sets and the archive hash fields
/// this module already reads. Same shape as the `pages:`/`read:`/`rating:`/`date_added:` special
/// cases below, all of which run before the generic tag/title lookup. `None` means "not an
/// attribute operator", so ordinary tag searches fall through untouched.
///
/// These four namespaces are therefore reserved: an *unrecognized* value (`is:nonsense`) yields the
/// empty set rather than falling back to a tag lookup, so a typo can never silently match unrelated
/// archives that happen to carry a tag of that name.
async fn attribute_filter(
    ctx: &mut EvalCtx<'_>,
    token: &Token,
    scope: &HashSet<String>,
) -> Result<Option<HashSet<String>>> {
    let Some((namespace, value)) = token.tag.split_once(':') else {
        return Ok(None);
    };
    // `grammar::normalize` rewrites every `_` to `?` before this point (legacy's own glob-escape
    // convention), so undo that on both halves for the namespaces this function owns — the same
    // step `parse_date_range` already takes for `date_added:`.
    let namespace = namespace.replace('?', "_");
    let value = value.replace('?', "_");
    // Handled before the split borrows below: a dynamic category's own `search` predicate is a
    // nested query, so this arm needs the whole context rather than pieces of it.
    // `category:` names a category, but metadata plugins also write `category:` tags
    // (`category:doujinshi`). An exact token (`$` or quoted) for a tag that exists is that tag —
    // even when a category's name also matches, which the plain form keeps meaning — and a value no
    // category has is looked up as a tag as well.
    if namespace == "category" {
        if token.isexact {
            let tag_key = crate::indexer::folded_tag_key(ctx.eq, &format!("category:{value}"));
            if ctx.search_conn.exists(&tag_key).await.unwrap_or(false) {
                return Ok(None);
            }
        }
        return category_filter(ctx, &value, scope).await;
    }
    let archive_pool = ctx.archive_pool;
    let archive_conn = &mut *ctx.archive_conn;
    let search_conn = &mut *ctx.search_conn;
    match namespace.as_str() {
        "is" => Ok(Some(
            state_filter(archive_conn, search_conn, &value, scope).await?,
        )),
        "has" => Ok(Some(
            has_filter(
                archive_pool,
                archive_conn,
                search_conn,
                ctx.bookmarks,
                ctx.split_suggestions,
                &value,
                scope,
            )
            .await?,
        )),
        "in" => Ok(Some(in_filter(archive_conn, &value, scope).await?)),
        "size" => Ok(Some(size_filter(archive_conn, &value, scope).await?)),
        "origin" => Ok(Some(origin_filter(archive_conn, &value, scope).await?)),
        "bookmark" => Ok(Some(bookmark_name_filter(ctx, &value, scope).await?)),
        "stamp" => Ok(Some(stamp_text_filter(ctx, &value, scope).await?)),
        // One operator for "the note I left on this page", because the reader rarely remembers
        // which of the two holds it. See [`mark_text_filter`].
        "mark" => Ok(Some(mark_text_filter(ctx, &value, scope).await?)),
        "filename" => Ok(Some(filename_filter(ctx, &value, scope).await?)),
        "phrase" => Ok(Some(
            phrase_filter(archive_conn, ctx.eq, &value, scope).await?,
        )),
        _ => Ok(None),
    }
}

/// `is:` — reading/grouping state. `new` / `untagged` / `tank` / `read` / `unread` / `reading` /
/// `completed` / `incomplete` / `damaged` / `updated`.
async fn state_filter(
    archive_conn: &mut deadpool_redis::Connection,
    search_conn: &mut deadpool_redis::Connection,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    match value {
        "new" => intersect_members(search_conn, NEW_KEY, scope).await,
        "untagged" => intersect_members(search_conn, UNTAGGED_KEY, scope).await,
        // The file is known to be unreadable: self-heal failed on it, or a damaged-archive scan
        // found it (#291). Both write the same field on the archive hash.
        "duplicate-pages" | "duplicate_pages" => {
            Ok(
                archive_fields(archive_conn, scope, &["has_duplicate_pages"])
                    .await
                    .into_iter()
                    .filter(|(_, row)| row[0].as_deref() == Some("true"))
                    .map(|(id, _)| id)
                    .collect(),
            )
        }
        "damaged" => Ok(archive_fields(archive_conn, scope, &["heal_failed_at"])
            .await
            .into_iter()
            .filter(|(_, row)| row[0].is_some())
            .map(|(id, _)| id)
            .collect()),
        // Replaced an older revision of itself (`always_overwrite`), which handed over its
        // bookmarks, stamps and progress (031).
        "updated" => Ok(archive_fields(archive_conn, scope, &["replaced_at"])
            .await
            .into_iter()
            .filter(|(_, row)| row[0].is_some())
            .map(|(id, _)| id)
            .collect()),
        "tank" | "tankoubon" => Ok(scope
            .iter()
            .filter(|id| id.starts_with("TANK_"))
            .cloned()
            .collect()),
        // The complement of `is:tank`: archives only, whether or not some tankoubon holds them.
        "archive" => Ok(scope
            .iter()
            .filter(|id| !id.starts_with("TANK_"))
            .cloned()
            .collect()),
        // "Completed" is deliberately the same 85% threshold `hidecompleted` uses
        // (`HIDE_COMPLETED_THRESHOLD`, itself legacy's own), so `is:completed` and the
        // hide-completed toggle can never disagree about a given archive.
        "completed" | "incomplete" => {
            let want_completed = value == "completed";
            // A Tankoubon aggregate carries its members' summed page count but no meaningful
            // progress of its own — excluded (`archive_fields` skips them), like every other
            // per-candidate numeric filter here.
            let mut ids = HashSet::new();
            for (id, row) in archive_fields(archive_conn, scope, PROGRESS_FIELDS).await {
                let (progress, pagecount) = progress_of(&row);
                let completed = pagecount > 0
                    && (progress as f64 / pagecount as f64) > HIDE_COMPLETED_THRESHOLD;
                if completed == want_completed {
                    ids.insert(id);
                }
            }
            Ok(ids)
        }
        // Started, but not yet what this codebase already calls "completed" (>85% — the same
        // `HIDE_COMPLETED_THRESHOLD` `is:completed` and the hide-completed toggle use). Defined
        // that way so `is:unread` / `is:reading` / `is:completed` partition the library exactly:
        // no archive falls into two of them or into none.
        "reading" => {
            let mut ids = HashSet::new();
            for (id, row) in archive_fields(archive_conn, scope, PROGRESS_FIELDS).await {
                let (progress, pagecount) = progress_of(&row);
                let completed = pagecount > 0
                    && (progress as f64 / pagecount as f64) > HIDE_COMPLETED_THRESHOLD;
                if progress > 0 && !completed {
                    ids.insert(id);
                }
            }
            Ok(ids)
        }
        // Finished once (by the furthest page) and now back behind it: "reset to page 1" or a
        // jump back. Outside the unread / reading / completed partition, which goes by the
        // furthest page alone; `inprogress` is reading plus this, the "what am I in the middle
        // of" list.
        "rereading" | "inprogress" => {
            let with_reading = value == "inprogress";
            let mut ids = HashSet::new();
            for (id, row) in archive_fields(archive_conn, scope, PROGRESS_FIELDS).await {
                let (furthest, pagecount) = progress_of(&row);
                let current = parse_u32(&row[0]);
                let completed = pagecount > 0
                    && (furthest as f64 / pagecount as f64) > HIDE_COMPLETED_THRESHOLD;
                let rereading = completed && current > 0 && current < furthest;
                let reading = furthest > 0 && !completed;
                if rereading || (with_reading && reading) {
                    ids.insert(id);
                }
            }
            Ok(ids)
        }
        "read" | "unread" => {
            let want_read = value == "read";
            Ok(archive_fields(archive_conn, scope, PROGRESS_FIELDS)
                .await
                .into_iter()
                .filter(|(_, row)| (progress_of(row).0 > 0) == want_read)
                .map(|(id, _)| id)
                .collect())
        }
        _ => Ok(HashSet::new()),
    }
}

/// `has:` — a piece of associated state rather than text.
///
/// `patch` reads the archive hash directly, `stamp` the stamps it lists. `bookmark` is the one
/// operator here that needs another repository (see its own arm below for why that is still one
/// lookup and not a new index).
/// `category` (static membership only — see that arm) and `split-suggestion` (a caller-supplied id
/// set, since split-suggestion records live on the config DB) complete the set.
async fn has_filter(
    archive_pool: &Pool,
    archive_conn: &mut deadpool_redis::Connection,
    search_conn: &mut deadpool_redis::Connection,
    bookmarks: &BookmarksRepository,
    split_suggestions: Option<&HashSet<String>>,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    match value {
        // "This archive has at least one bookmarked page." Bookmark storage already keeps the
        // archive->latest-timestamp map this needs (`UPDATED_AT_HASH_KEY`, maintained on every
        // add/remove), so this is one HGETALL rather than a new search-side index — and therefore
        // has no migration/rebuild-index story to get wrong. If it ever measures slow on a large
        // library, a maintained `LRR_BOOKMARKED` membership set is the optimization, not a
        // prerequisite for the feature.
        //
        // Deliberately *not* gated for `guest_visitor`: the result set is already narrowed to that
        // caller's visible archives by `restrict_to_archive_ids`, and for any archive a guest can
        // see they can already read its bookmarks directly (`route_policy.csv` allows
        // `/api/archives/:id/bookmarks`), so this discloses nothing new. Tankoubon aggregates are
        // skipped, like every other per-archive attribute here — a tank has no bookmarks of its
        // own, and a bookmarked member does not bubble up to it.
        // "This archive has a pending split suggestion" — the caller-supplied set (see
        // `SearchParams::split_suggestion_archive_ids` for why it can't be read from here).
        "split-suggestion" => Ok(scope
            .iter()
            .filter(|id| split_suggestions.is_some_and(|ids| ids.contains(id.as_str())))
            .cloned()
            .collect()),
        // "This archive is filed in at least one category." Static membership only — a dynamic
        // category's members are whatever its predicate currently matches, queried through
        // `category:<name>` instead of being evaluated for every archive here (that would mean one
        // nested search per dynamic category on every `has:category`, plus a cycle to guard, for no
        // benefit). The tests pin both halves of that split rather than leaving it implicit.
        "category" => {
            let categories =
                lanrurugi_storage::repository::CategoryRepository::new(archive_pool.clone())
                    .list_all()
                    .await?;
            Ok(scope
                .iter()
                .filter(|id| {
                    categories
                        .iter()
                        .filter(|c| c.search.is_none())
                        .any(|c| c.archives.iter().any(|a| a.as_str() == id.as_str()))
                })
                .cloned()
                .collect())
        }
        "bookmark" => {
            let bookmarked = bookmarks.latest_bookmark_per_archive().await?;
            Ok(scope
                .iter()
                .filter(|id| !id.starts_with("TANK") && bookmarked.contains_key(id.as_str()))
                .cloned()
                .collect())
        }
        // "This archive has at least one stamp." Read from the stamps themselves rather than the
        // archive's `stamps` list alone: that list can still name a stamp whose hash is gone (#102).
        // Guests see the same thing they could already read per archive (`/api/archives/:id/stamps`).
        "stamp" => Ok(stamp_contents(archive_conn, scope)
            .await?
            .into_keys()
            .collect()),
        // "This archive has at least one `source:` tag." A maintained set rather than a per-archive
        // `HGET tags` walk: the point of `has:source` is sweeping a whole library for missing
        // sources, which is exactly when a per-id round trip would hurt most. Negation composes
        // like any other atom, so `-has:source` is "has no source at all".
        "source" => intersect_members(search_conn, SOURCE_TAGGED_KEY, scope).await,
        "chapters" => chapters_filter(archive_conn, scope).await,
        "patch" => Ok(archive_fields(archive_conn, scope, &["has_patch"])
            .await
            .into_iter()
            .filter(|(_, row)| row[0].as_deref() == Some("true"))
            .map(|(id, _)| id)
            .collect()),
        "duplicate-pages" | "duplicate_pages" => {
            Ok(
                archive_fields(archive_conn, scope, &["has_duplicate_pages"])
                    .await
                    .into_iter()
                    .filter(|(_, row)| row[0].as_deref() == Some("true"))
                    .map(|(id, _)| id)
                    .collect(),
            )
        }
        _ => Ok(HashSet::new()),
    }
}

/// `has:chapters` — an archive with at least one chapter (the table of contents counts), or a
/// tankoubon one of whose members has one. Read in pipelined batches: a whole library's worth of
/// `HGET toc` one round trip at a time would be most of the search.
async fn chapters_filter(
    archive_conn: &mut deadpool_redis::Connection,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    const BATCH: usize = 512;
    let (tanks, archives): (Vec<&String>, Vec<&String>) =
        scope.iter().partition(|id| id.starts_with("TANK_"));
    let mut members: HashMap<String, Vec<String>> = HashMap::new();
    for tank in &tanks {
        let ids: Vec<String> = archive_conn
            .zrangebyscore(tank.as_str(), 1, "+inf")
            .await
            .unwrap_or_default();
        members.insert((*tank).clone(), ids);
    }
    let mut wanted: Vec<String> = archives.iter().map(|id| (*id).clone()).collect();
    wanted.extend(members.values().flatten().cloned());
    wanted.sort_unstable();
    wanted.dedup();
    let mut with_chapters: HashSet<String> = HashSet::new();
    for chunk in wanted.chunks(BATCH) {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in chunk {
            pipe.hget(id, "toc");
        }
        let tocs: Vec<Option<String>> = pipe.query_async(&mut **archive_conn).await?;
        for (id, toc) in chunk.iter().zip(tocs) {
            let toc = toc.unwrap_or_default();
            let toc = toc.trim();
            if !toc.is_empty() && toc != "[]" {
                with_chapters.insert(id.clone());
            }
        }
    }
    let mut ids: HashSet<String> = archives
        .into_iter()
        .filter(|id| with_chapters.contains(*id))
        .cloned()
        .collect();
    ids.extend(
        members
            .into_iter()
            .filter(|(_, ids)| ids.iter().any(|id| with_chapters.contains(id)))
            .map(|(tank, _)| tank),
    );
    Ok(ids)
}

/// `in:tank` — a real archive currently folded into some Tankoubon (`grouping::TankView`).
async fn in_filter(
    archive_conn: &mut deadpool_redis::Connection,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    match value {
        "tank" => {
            let view = TankView::load(archive_conn).await?;
            Ok(scope
                .iter()
                .filter(|id| !id.starts_with("TANK_") && view.is_folded(id))
                .cloned()
                .collect())
        }
        _ => Ok(HashSet::new()),
    }
}

/// `size:>=100M` / `size:<10K` / `size:1G` — archive size, binary suffixes (K/M/G = 1024^n).
/// No suffix means bytes. Deliberately a single comparator (not a range): two `size:` conditions
/// AND together naturally, e.g. `size:>=10M size:<100M`.
async fn size_filter(
    archive_conn: &mut deadpool_redis::Connection,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    let Some((op, size)) = parse_comparison::<u64>(value, parse_size_bytes) else {
        return Ok(HashSet::new());
    };
    Ok(archive_fields(archive_conn, scope, &["arcsize"])
        .await
        .into_iter()
        .filter(|(_, row)| {
            let arcsize = row[0]
                .as_deref()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(0);
            compare_ord(op, arcsize, size)
        })
        .map(|(id, _)| id)
        .collect())
}

/// `origin:<kind>[,<kind>…]` — archives by how they came into the library (035): `upload`,
/// `download`, `subscription`, `share` (or `share_import`), `scan`, `split`, `deduplicated`; a comma list is any of
/// them (a comma is term text, so the list arrives whole). An unknown kind matches nothing, like
/// every other reserved operator.
async fn origin_filter(
    archive_conn: &mut deadpool_redis::Connection,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    use lanrurugi_core::origin::{ArchiveOrigin, OriginKind};
    let mut kinds = Vec::new();
    for part in value
        .split(',')
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|p| !p.is_empty())
    {
        kinds.push(match part.as_str() {
            "upload" => OriginKind::Upload,
            "download" => OriginKind::Download,
            "subscription" => OriginKind::Subscription,
            "share" | "share_import" => OriginKind::ShareImport,
            "scan" => OriginKind::Scan,
            "split" => OriginKind::Split,
            "deduplicated" | "dedup" => OriginKind::Deduplicated,
            _ => return Ok(HashSet::new()),
        });
    }
    Ok(archive_fields(archive_conn, scope, &["origin"])
        .await
        .into_iter()
        .filter(|(_, row)| {
            row[0]
                .as_deref()
                .and_then(|raw| serde_json::from_str::<ArchiveOrigin>(raw).ok())
                .is_some_and(|origin| kinds.contains(&origin.kind))
        })
        .map(|(id, _)| id)
        .collect())
}

/// How deep a chain of `category:` operators (through dynamic categories' own predicates) may go
/// before it stops contributing. Capped rather than cycle-detected: a chain that deep is a
/// misconfiguration either way, and matching nothing is the safe outcome.
const MAX_CATEGORY_DEPTH: u8 = 4;

/// `category:<id-or-name>` — every archive filed in a matching category.
///
/// The value matches a category's **id** exactly (the `SET_<...>` form the UI shows in URLs), or its
/// **name** with the same folded substring/glob semantics every other text token uses, so
/// `category:cosplay` and `category:"My Series"` both work without memorising ids. All matches are
/// unioned, like any other operator that can legitimately hit more than one thing.
///
/// A *dynamic* category (`search` predicate present) contributes whatever its predicate currently
/// matches, evaluated as a real nested query against the same scope — so a saved search composed
/// with `|`/`is:`/`phrase:` keeps working when referenced this way. `category_depth` bounds a
/// predicate that references categories in a cycle.
///
/// `None` when no category matches at all, so the token is searched as a `category:` tag instead.
async fn category_filter(
    ctx: &mut EvalCtx<'_>,
    value: &str,
    scope: &HashSet<String>,
) -> Result<Option<HashSet<String>>> {
    if value.is_empty() {
        return Ok(Some(HashSet::new()));
    }
    let categories =
        lanrurugi_storage::repository::CategoryRepository::new(ctx.archive_pool.clone())
            .list_all()
            .await?;
    // Names are compared folded and lowercased on both sides (`fold` handles CJK/kana; the
    // lowercasing has to be explicit — same split as `indexer::folded_tag_key`). The id path is a
    // plain case-insensitive equality instead: an id is not text to be globbed.
    let folded = ctx.eq.fold_pattern(value);
    let name_pattern = format!("*{folded}*");
    let mut matched = HashSet::new();
    let mut any_category = false;
    for category in categories {
        let matches = category.catid.as_str().eq_ignore_ascii_case(value)
            || glob_match(&name_pattern, &ctx.eq.fold(&category.name.to_lowercase()));
        if !matches {
            continue;
        }
        any_category = true;
        match &category.search {
            Some(predicate) if !predicate.is_empty() => {
                if ctx.category_depth >= MAX_CATEGORY_DEPTH {
                    continue;
                }
                let expr = parse_query(predicate);
                ctx.category_depth += 1;
                // Boxed for the same reason `eval_expr`'s own recursive arms are: the cycle
                // eval_expr -> token_matches -> attribute_filter -> category_filter -> eval_expr
                // has to be broken at one edge or the future's type is infinitely sized.
                let nested = Box::pin(eval_expr(ctx, &expr, scope.clone())).await;
                ctx.category_depth -= 1;
                matched.extend(nested?);
            }
            _ => {
                matched.extend(
                    category
                        .archives
                        .iter()
                        .filter(|a| scope.contains(a.as_str()))
                        .map(|a| a.as_str().to_string()),
                );
            }
        }
    }
    Ok(any_category.then_some(matched))
}

/// Whether this request's rows must be plain archives rather than grouped ones: `is:archive` and
/// `in:tank` ask for archives as such.
fn flattens_rows(params: &SearchParams, rows: ArchiveRows) -> bool {
    params.groupby_tanks && rows != ArchiveRows::Grouped
}

/// `phrase:"two words"` — the *ordered, adjacent* occurrence of that text anywhere in an archive's
/// own searchable text (title plus tag text), which is the one thing the quoting syntax cannot
/// express: quotes match a contiguous run inside a *single* tag key, or the title, and never across
/// the two.
///
/// Deliberately a per-candidate scan rather than an index: a real positional index would be a new
/// Redis structure with its own migration/rebuild story (and the constitution's own bar for a
/// second *store*), while this reuses data every archive already has. Cost is O(candidates × text),
/// which the `And` evaluation order keeps honest — a `phrase:` combined with anything else only
/// scans what that anything else already narrowed to. If a large library ever measures this as the
/// bottleneck, the fix is a maintained folded-text field (or a positional index), not a rewrite of
/// the semantics.
///
/// The value is matched **literally**: `?`/`*` globs mean nothing here (adjacency and wildcards
/// don't compose into anything a user could predict), and the grammar has already lowercased it.
async fn phrase_filter(
    archive_conn: &mut deadpool_redis::Connection,
    eq: &Equivalence,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    if value.is_empty() {
        return Ok(HashSet::new());
    }
    let folded_needle = eq.fold(value);
    let mut ids = HashSet::new();
    for (id, row) in archive_fields(archive_conn, scope, &["title", "tags"]).await {
        let title = row[0].as_deref().unwrap_or_default();
        let tags = tag_string(row[1].as_deref().unwrap_or_default());
        let raw = format!("{title} {tags}").to_lowercase();
        // Fast path first: an unfolded containment check answers the common case (ASCII, already
        // matching case) without paying for the equivalence folding below.
        let hit = raw.contains(value) || eq.fold(&raw).contains(folded_needle.as_ref());
        if hit {
            ids.insert(id);
        }
    }
    Ok(ids)
}

/// `bookmark:"name"` — archives with a bookmarked page whose *name* matches. The text counterpart of
/// `has:bookmark`. The quoted value is a small query over each name ([`TextMatcher`]): words AND,
/// `|` ORs, `-` negates, all within the *same* name; the quotes are the value's boundary, so a word
/// after them is an ordinary term. An empty value (`bookmark:`) means
/// "some *named* bookmark exists" — unnamed bookmarks never match.
///
/// Tankoubon aggregates are skipped like every other per-archive attribute.
async fn bookmark_name_filter(
    ctx: &mut EvalCtx<'_>,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    let matcher = TextMatcher::parse(ctx.eq, value);
    let bookmarks = ctx.bookmarks.list_all().await?;
    Ok(bookmarks
        .into_iter()
        .filter(|b| !b.archive_id.starts_with("TANK") && scope.contains(&b.archive_id))
        .filter(|b| {
            // Lowercased *before* folding, exactly like `indexer::folded_tag_key` does for tag text:
            // `fold` handles CJK/kana equivalences, not case, and the query side arrives already
            // lowercased by `grammar::normalize` — folding the raw name would make every
            // capitalised bookmark name unmatchable.
            b.name
                .as_deref()
                .is_some_and(|name| matcher.matches(ctx.eq, name))
        })
        .map(|b| b.archive_id)
        .collect())
}

/// `stamp:"text"` — archives with a stamp whose text matches the value's query ([`TextMatcher`]),
/// evaluated per stamp like `bookmark:`. An empty value means "some stamp with text exists".
async fn stamp_text_filter(
    ctx: &mut EvalCtx<'_>,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    let matcher = TextMatcher::parse(ctx.eq, value);
    let stamps = stamp_contents(ctx.archive_conn, scope).await?;
    Ok(stamps
        .into_iter()
        .filter(|(_, contents)| {
            contents
                .iter()
                .any(|text| !text.is_empty() && matcher.matches(ctx.eq, text))
        })
        .map(|(id, _)| id)
        .collect())
}

/// `mark:"text"` — a stamp **or** a bookmark whose text matches. The union of `stamp:` and
/// `bookmark:`, so an archive with both still answers once, and a negation (`-mark:`) excludes an
/// archive whose either mark matches.
async fn mark_text_filter(
    ctx: &mut EvalCtx<'_>,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    let mut ids = stamp_text_filter(ctx, value, scope).await?;
    ids.extend(bookmark_name_filter(ctx, value, scope).await?);
    Ok(ids)
}

/// A `bookmark:`/`stamp:`/`mark:` value as a query over *one* text (one bookmark name, one stamp): the value
/// is parsed with the search box's own grammar, so spaces AND, `|` ORs, `-` negates and parentheses
/// group, while every word is a substring test with the tag/title folding and `?`/`*` globs.
/// `stamp:"a -b"` is therefore "a stamp with a and without b", not two independent archive tests.
/// An empty value matches any text.
enum TextMatcher {
    All(Vec<TextMatcher>),
    Any(Vec<TextMatcher>),
    Not(Box<TextMatcher>),
    Word(String),
}

impl TextMatcher {
    fn parse(eq: &Equivalence, value: &str) -> Self {
        fn build(eq: &Equivalence, expr: Expr) -> TextMatcher {
            match expr {
                Expr::And(children) => {
                    TextMatcher::All(children.into_iter().map(|e| build(eq, e)).collect())
                }
                Expr::Or(children) => {
                    TextMatcher::Any(children.into_iter().map(|e| build(eq, e)).collect())
                }
                Expr::Not(child) => TextMatcher::Not(Box::new(build(eq, *child))),
                Expr::Term(token) => {
                    TextMatcher::Word(format!("*{}*", eq.fold_pattern(&token.tag)))
                }
            }
        }
        build(eq, parse_query(value))
    }

    /// Lowercased *before* folding, exactly like `indexer::folded_tag_key` does for tag text:
    /// `fold` handles CJK/kana equivalences, not case, and the query side arrives lowercased by
    /// `grammar::normalize`.
    fn matches(&self, eq: &Equivalence, text: &str) -> bool {
        let lower = text.to_lowercase();
        self.matches_folded(&eq.fold(&lower))
    }

    fn matches_folded(&self, folded: &str) -> bool {
        match self {
            Self::All(children) => children.iter().all(|c| c.matches_folded(folded)),
            Self::Any(children) => children.iter().any(|c| c.matches_folded(folded)),
            Self::Not(child) => !child.matches_folded(folded),
            Self::Word(pattern) => glob_match(pattern, folded),
        }
    }
}

/// `filename:"…"` — the archive's actual file name, extension included, matched like `stamp:`'s
/// text ([`TextMatcher`]). Under `_byname/` that is the name on disk; under the hash layout
/// (`<bucket>/<id>.<ext>`) the disk name is the id, so the user's own name comes from the sidecar
/// beside it (`<id>.json`'s `original_filename`), falling back to the disk name when there is none.
/// A percent-encoded name (legacy uploads kept `%20`-style names on disk) also matches decoded.
async fn filename_filter(
    ctx: &mut EvalCtx<'_>,
    value: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    const BATCH: usize = 512;
    let matcher = TextMatcher::parse(ctx.eq, value);
    let ids: Vec<&String> = scope.iter().filter(|id| !id.starts_with("TANK")).collect();
    let mut files: Vec<(String, String)> = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(BATCH) {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in chunk {
            pipe.hget(id.as_str(), "file");
        }
        let paths: Vec<Option<String>> = pipe.query_async(&mut *ctx.archive_conn).await?;
        for (id, path) in chunk.iter().zip(paths) {
            if let Some(path) = path.filter(|p| !p.is_empty()) {
                files.push(((*id).clone(), path));
            }
        }
    }
    // Sidecars are small files beside the archives; reading a library's worth is blocking IO.
    let names = tokio::task::spawn_blocking(move || {
        files
            .into_iter()
            .map(|(id, path)| {
                let name = file_name_of(&id, std::path::Path::new(&path));
                (id, name)
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| SearchError::Task(e.to_string()))?;
    Ok(names
        .into_iter()
        .filter(|(_, name)| {
            let decoded = percent_encoding::percent_decode_str(name).decode_utf8_lossy();
            matcher.matches(ctx.eq, name)
                || (decoded != name.as_str() && matcher.matches(ctx.eq, &decoded))
        })
        .map(|(id, _)| id)
        .collect())
}

/// The user's file name for an archive at `path`: the sidecar's `original_filename` when the file
/// is hash-named after `id`, else the name on disk.
fn file_name_of(id: &str, path: &std::path::Path) -> String {
    let on_disk = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if path.file_stem().and_then(|s| s.to_str()) == Some(id) {
        let sidecar = path.with_file_name(format!("{id}.json"));
        if let Some(original) = std::fs::read(&sidecar)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|json| json.get("original_filename")?.as_str().map(str::to_string))
            .filter(|name| !name.is_empty())
        {
            return original;
        }
    }
    on_disk
}

/// Every archive in `scope` that has at least one stamp, with each existing stamp's text. Two
/// pipelined passes — the archives' `stamps` lists, then those stamps' `content` — so a whole-library
/// scope costs two round trips per batch, not one per archive. A listed stamp whose hash is gone is
/// skipped. Tankoubon aggregates have no stamps of their own.
async fn stamp_contents(
    archive_conn: &mut deadpool_redis::Connection,
    scope: &HashSet<String>,
) -> Result<HashMap<String, Vec<String>>> {
    const BATCH: usize = 512;
    let ids: Vec<&String> = scope.iter().filter(|id| !id.starts_with("TANK")).collect();
    let mut listed: Vec<(String, String)> = Vec::new();
    for chunk in ids.chunks(BATCH) {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in chunk {
            pipe.hget(id.as_str(), "stamps");
        }
        let lists: Vec<Option<String>> = pipe.query_async(&mut *archive_conn).await?;
        for (id, raw) in chunk.iter().zip(lists) {
            let stamp_ids: Vec<String> = raw
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            listed.extend(stamp_ids.into_iter().map(|stamp| ((*id).clone(), stamp)));
        }
    }
    let mut contents: HashMap<String, Vec<String>> = HashMap::new();
    for chunk in listed.chunks(BATCH) {
        let mut pipe = deadpool_redis::redis::pipe();
        for (_, stamp) in chunk {
            pipe.hget(stamp.as_str(), "content");
        }
        let texts: Vec<Option<String>> = pipe.query_async(&mut *archive_conn).await?;
        for ((archive, _), text) in chunk.iter().zip(texts) {
            if let Some(text) = text {
                contents.entry(archive.clone()).or_default().push(text);
            }
        }
    }
    Ok(contents)
}

/// `smembers(key) ∩ scope`.
async fn intersect_members(
    search_conn: &mut deadpool_redis::Connection,
    key: &str,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    let members: HashSet<String> = search_conn
        .smembers::<_, Vec<String>>(key)
        .await?
        .into_iter()
        .collect();
    Ok(scope.intersection(&members).cloned().collect())
}

/// `>`, `>=`, `<`, `<=`, `=` (bare value means `=`) followed by a value parsed by `parse`.
fn parse_comparison<T>(rest: &str, parse: impl Fn(&str) -> Option<T>) -> Option<(&'static str, T)> {
    for (prefix, op) in [
        (">=", ">="),
        ("<=", "<="),
        (">", ">"),
        ("<", "<"),
        ("=", "="),
    ] {
        if let Some(value) = rest.strip_prefix(prefix) {
            return parse(value).map(|parsed| (op, parsed));
        }
    }
    parse(rest).map(|parsed| ("=", parsed))
}

fn compare_ord<T: PartialOrd>(op: &str, actual: T, expected: T) -> bool {
    match op {
        ">=" => actual >= expected,
        "<=" => actual <= expected,
        ">" => actual > expected,
        "<" => actual < expected,
        "=" => actual == expected,
        _ => false,
    }
}

/// `100`, `100K`, `10M`, `2G` — binary suffixes, case-insensitive.
fn parse_size_bytes(value: &str) -> Option<u64> {
    let value = value.trim();
    let (digits, multiplier) = match value.chars().last()?.to_ascii_lowercase() {
        'k' => (&value[..value.len() - 1], 1024u64),
        'm' => (&value[..value.len() - 1], 1024 * 1024),
        'g' => (&value[..value.len() - 1], 1024 * 1024 * 1024),
        _ => (value, 1),
    };
    digits.trim().parse::<u64>().ok()?.checked_mul(multiplier)
}

/// The two spellings of "how far through this archive the reader is". `read:` is the one the
/// search-syntax help documents (`read:>=80%`, `read:<5`), `progress:` is the same field under the
/// name the archive hash actually uses — it was already accepted by the percentage form, and this
/// makes the absolute/range forms agree with it instead of leaving one spelling half-supported.
fn is_progress_namespace(namespace: &str) -> bool {
    matches!(namespace.replace('?', "_").as_str(), "read" | "progress")
}

/// `read:>=80%` / `progress:<50%` — progress as a share of page count, for the one question the
/// absolute `read:` form can't express ("mostly read, whatever its length").
fn parse_percent_filter(tag: &str) -> Option<(&'static str, f64)> {
    let (namespace, rest) = tag.split_once(':')?;
    if !is_progress_namespace(namespace) {
        return None;
    }
    let (op, number) = parse_comparison::<f64>(rest, |v| {
        // `grammar::normalize` rewrites `%` to `*` (legacy's own glob-escaping convention) before
        // the engine ever sees the token, so the percent sign arrives here as `*` — accept both
        // spellings rather than making the documented `read:>=80%` form silently match nothing.
        let digits = v.strip_suffix('%').or_else(|| v.strip_suffix('*'))?;
        digits.trim().parse::<f64>().ok()
    })?;
    Some((op, number))
}

/// `read:40-50` / `progress:40%-50%` — a whole progress band in one token, always a *percentage*
/// (an absolute page range stays expressible as two tokens: `read:>=40 read:<=50`). The `-`
/// separator has no other meaning in this syntax, so the form is unambiguous; either end may carry
/// the optional `%`, which `grammar::normalize` has already rewritten to `*` (see
/// [`parse_percent_filter`]'s own note). Inclusive at both ends, and tolerant of a reversed pair.
fn parse_progress_range_filter(tag: &str) -> Option<(f64, f64)> {
    let (namespace, rest) = tag.split_once(':')?;
    if !is_progress_namespace(namespace) {
        return None;
    }
    let (low, high) = rest.split_once('-')?;
    let parse_end = |value: &str| {
        let digits = value
            .trim()
            .strip_suffix('%')
            .or_else(|| value.trim().strip_suffix('*'))
            .unwrap_or(value.trim());
        digits.trim().parse::<f64>().ok()
    };
    let (low, high) = (parse_end(low)?, parse_end(high)?);
    Some((low.min(high), low.max(high)))
}

/// The tag-index spellings one token should be looked up under. Two things widen the set, both
/// additively so neither an index built before either change nor a mixed library needs a rebuild:
///
/// - `source:` is a URL namespace plugins write inconsistently (`ehentai.ts`'s `canonicalizeSource`
///   drops the scheme, ComicInfo's `<Web>`/FAKKU keep it), so a URL copied out of the address bar
///   (`source:https://…`) must find an archive indexed as `source:example.org/…`, and vice versa.
/// - The `source_equivalences` setting groups hosts that are the same site (`e-hentai.org` /
///   `exhentai.org` by default, or `*.a.com` / `*.b.com` for mirror domains); only the host is
///   substituted, the path that identifies the gallery is preserved.
///
/// A `source:` tag stores a bare host and path, but a URL pasted from a browser may keep its scheme
/// in any casing; both `http://` and `https://` mean the same tag.
fn strip_url_scheme(value: &str) -> &str {
    for prefix in ["https://", "http://"] {
        if let Some(head) = value.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            return &value[prefix.len()..];
        }
    }
    value
}

/// Every spelling a `source:` lookup for `source` also accepts (equivalent hosts included), as bare
/// `host/path` strings without the `source:` prefix or a scheme.
pub fn source_spellings(source: &str, source_equivalences: &[Vec<String>]) -> Vec<String> {
    let value = source.trim();
    let tag = if value.len() >= 7 && value.as_bytes()[..7].eq_ignore_ascii_case(b"source:") {
        value.to_string()
    } else {
        format!("source:{value}")
    };
    let mut out: Vec<String> = Vec::new();
    for variant in tag_index_variants(&tag, source_equivalences) {
        let bare =
            strip_url_scheme(variant.strip_prefix("source:").unwrap_or(&variant)).to_string();
        if !bare.contains('*') && !out.contains(&bare) {
            out.push(bare);
        }
    }
    out
}

fn tag_index_variants(tag: &str, source_equivalences: &[Vec<String>]) -> Vec<String> {
    let Some(rest) = tag.strip_prefix("source:") else {
        return vec![tag.to_string()];
    };
    let bare = strip_url_scheme(rest);
    let mut variants = Vec::new();
    let mut push = |value: String| {
        if !variants.contains(&value) {
            variants.push(value);
        }
    };
    let mut push_bare = |bare: &str| {
        for prefix in ["source:", "source:https://", "source:http://"] {
            push(format!("{prefix}{bare}"));
        }
    };
    push_bare(bare);
    // A URL copied out of a browser usually ends with `/`, but the tag a plugin stored does not —
    // the prefix glob would then require a slash the stored key does not have, so the trimmed form
    // is looked up too (as a prefix, it still matches a stored trailing slash).
    if let Some(trimmed) = bare.strip_suffix('/') {
        push_bare(trimmed);
    }
    if !source_equivalences.is_empty() {
        let (host, path) = match bare.split_once('/') {
            Some((host, path)) => (host, Some(path)),
            None => (bare, None),
        };
        // `source:*.example.com` asks for "any host under example.com"; the apex itself is part of
        // that answer, and plugins do store a bare `source:example.com/...`. The glob alone would
        // require a dot before the domain, so the apex spelling is added here as well.
        if let Some(base) = host.strip_prefix("*.") {
            match path {
                Some(path) => push_bare(&format!("{base}/{path}")),
                None => push_bare(base),
            }
        }
        for equivalent in equivalent_hosts(&host.to_ascii_lowercase(), source_equivalences) {
            match path {
                Some(path) => {
                    let combined = format!("{equivalent}/{path}");
                    push_bare(&combined);
                    if let Some(trimmed) = combined.strip_suffix('/') {
                        push_bare(trimmed);
                    }
                    // The apex rule applies to mapped wildcard hosts too: `*.e-hentai.org` is
                    // equivalent to `*.exhentai.org`, and `exhentai.org/...` itself is part of
                    // that second family.
                    if let Some(base) = equivalent.strip_prefix("*.") {
                        push_bare(&format!("{base}/{path}"));
                    }
                }
                None => {
                    push_bare(&equivalent);
                    if let Some(base) = equivalent.strip_prefix("*.") {
                        push_bare(base);
                    }
                }
            }
        }
    }
    variants
}

/// One pattern of a `source_equivalences` group matched against a host.
enum HostMatch<'h> {
    /// The pattern is a literal host and equals the host.
    Literal,
    /// The pattern is `*.<base>`; holds the concrete subdomain prefix that matched.
    Subdomain(&'h str),
}

fn match_host_pattern<'h>(host: &'h str, pattern: &str) -> Option<HostMatch<'h>> {
    match pattern.strip_prefix("*.") {
        Some(base) => {
            let sub = host.strip_suffix(base)?.strip_suffix('.')?;
            (!sub.is_empty()).then_some(HostMatch::Subdomain(sub))
        }
        None => (host == pattern).then_some(HostMatch::Literal),
    }
}

/// The hosts a group says are equivalent to `host`. Literal ↔ literal swaps the whole host;
/// wildcard ↔ wildcard keeps the same subdomain prefix (`sub.a.com` → `sub.b.com`, never
/// `sub2.b.com`). A `*.a.com` entry may also be grouped with a literal host, which subdomains of
/// a.com map to that literal; a literal host never maps onto a `*.` entry, because there is no
/// subdomain to carry and `*.b.com` does not cover the apex `b.com`.
fn equivalent_hosts(host: &str, equivalences: &[Vec<String>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // A wildcard host asks about a whole family, so its equivalents are wildcards of the same
    // family: `*.e-hentai.org` also covers `*.exhentai.org` (the caller adds the apex spellings).
    // Matching the group by its *base* is what lets the default literal group
    // (`e-hentai.org` ≡ `exhentai.org`) answer a wildcard query at all.
    if let Some(base) = host.strip_prefix("*.") {
        for group in equivalences {
            let related = group
                .iter()
                .any(|pattern| pattern == base || pattern.strip_prefix("*.") == Some(base));
            if !related {
                continue;
            }
            for pattern in group {
                let other = pattern.strip_prefix("*.").unwrap_or(pattern);
                if other != base {
                    out.push(format!("*.{other}"));
                }
            }
        }
        out.sort();
        out.dedup();
        return out;
    }
    for group in equivalences {
        let Some(matched) = group
            .iter()
            .find_map(|pattern| match_host_pattern(host, pattern))
        else {
            continue;
        };
        for pattern in group {
            let candidate = match (&matched, pattern.strip_prefix("*.")) {
                (HostMatch::Literal, None) => pattern.clone(),
                (HostMatch::Subdomain(sub), Some(base)) => format!("{sub}.{base}"),
                (HostMatch::Subdomain(_), None) => pattern.clone(),
                (HostMatch::Literal, Some(_)) => continue,
            };
            if candidate != host && !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

/// Unions the archive ids behind one `INDEX_<folded>` tag lookup. `Search.pm::search_uncached`
/// only trusts a literal set when an *exact* search finds `INDEX_$tag` actually exists; otherwise
/// (even though `isexact` is true) it falls back to the same glob-key lookup the non-exact case
/// uses. That fallback is load-bearing, not a redundant legacy quirk: `_`/`%` in a tag are
/// unconditionally glob-escaped to `?`/`*` *before* this check runs, so the literal
/// `INDEX_date?added:...` key almost never exists, and skipping the fallback silently returned zero
/// results for exact-match searches on any namespace containing an underscore.
async fn collect_tag_index(
    conn: &mut deadpool_redis::Connection,
    folded: &str,
    isexact: bool,
    excluded: &[String],
    ids: &mut HashSet<String>,
) -> Result<()> {
    let exact_key = format!("INDEX_{folded}");
    if isexact && conn.exists(&exact_key).await.unwrap_or(false) {
        let members: Vec<String> = conn.smembers(&exact_key).await.unwrap_or_default();
        ids.extend(members);
    } else {
        let pattern = if folded.contains(':') {
            format!("INDEX_{folded}*")
        } else {
            format!("INDEX_*{folded}*")
        };
        collect_index_keys(conn, &pattern, None, excluded, ids).await?;
    }
    Ok(())
}

/// Unions every variant of one query token in as few scans as possible.
///
/// `source:` tags are written by plugins in several shapes (`source:`, `source:https://`, with or
/// without a trailing slash, plus equivalent hosts), and `collect_tag_index` scans once *per*
/// variant — up to a dozen full `SCAN INDEX_*` passes for a single URL. All those patterns are
/// prefixes of `INDEX_<namespace>:*`, so one scan of that pattern plus a client-side prefix filter
/// is equivalent. Exact lookups first try their literal keys (cheap `EXISTS`), which is also
/// legacy's own early-return rule.
async fn collect_tag_variants(
    conn: &mut deadpool_redis::Connection,
    variants: &[String],
    isexact: bool,
    excluded: &[String],
    ids: &mut HashSet<String>,
) -> Result<()> {
    if variants.is_empty() {
        return Ok(());
    }

    if isexact {
        let mut hit = false;
        for variant in variants {
            let key = format!("INDEX_{variant}");
            if conn.exists(&key).await.unwrap_or(false) {
                let members: Vec<String> = conn.smembers(&key).await.unwrap_or_default();
                ids.extend(members);
                hit = true;
            }
        }
        if hit {
            return Ok(());
        }
    }

    if let Some(namespace) = shared_namespace(variants) {
        // A variant carrying a glob (`source:*.chaika.moe`, `source:foo?.jpg`) cannot be expressed
        // as a literal `starts_with` prefix, so the one-scan path would silently match nothing —
        // exactly how wildcard source queries regressed. Literal variants keep the cheap shared
        // scan; globbed ones go back through their own `SCAN MATCH` pattern.
        let (globs, literals): (Vec<&String>, Vec<&String>) = variants
            .iter()
            .partition(|variant| variant.contains(['*', '?']));
        if !literals.is_empty() {
            let prefixes: Vec<String> = literals.iter().map(|v| format!("INDEX_{v}")).collect();
            let pattern = format!("INDEX_{namespace}:*");
            collect_index_keys(conn, &pattern, Some(&prefixes), excluded, ids).await?;
        }
        for variant in globs {
            collect_tag_index(conn, variant, isexact, excluded, ids).await?;
        }
        return Ok(());
    }

    for variant in variants {
        collect_tag_index(conn, variant, isexact, excluded, ids).await?;
    }
    Ok(())
}

/// The namespaces `work:` searches: the ones that say *who made this*, next to the title. Anything
/// else (`parody:`, `series:`, `language:`, …) is classification noise to a reader asking "this
/// artist's stuff".
const WORK_NAMESPACES: &[&str] = &["artist", "circle", "group", "cosplayer"];

/// Unions the archives whose `artist`/`circle`/`group`/`cosplayer` tag contains `needle`.
///
/// One `SCAN` for all four namespaces rather than one each: every key is `INDEX_<ns>:…`, so a
/// single `INDEX_*<needle>*` walk plus a `starts_with` filter is equivalent for a quarter of the
/// key walks. A quoted value keeps `collect_tag_index`'s own rule — an existing literal
/// `INDEX_<ns>:<needle>` key wins — and falls back to that same substring walk when it does not, so
/// `work:"zeta"` still finds `artist:zeta` and `artist:zeta extra` alike.
async fn collect_work_matches(
    conn: &mut deadpool_redis::Connection,
    needle: &str,
    isexact: bool,
    ids: &mut HashSet<String>,
) -> Result<()> {
    if needle.is_empty() {
        return Ok(());
    }
    if isexact {
        let mut hit = false;
        for ns in WORK_NAMESPACES {
            let key = format!("INDEX_{ns}:{needle}");
            if conn.exists(&key).await.unwrap_or(false) {
                let members: Vec<String> = conn.smembers(&key).await.unwrap_or_default();
                ids.extend(members);
                hit = true;
            }
        }
        if hit {
            return Ok(());
        }
    }
    let prefixes: Vec<String> = WORK_NAMESPACES
        .iter()
        .map(|ns| format!("INDEX_{ns}:"))
        .collect();
    collect_index_keys(
        conn,
        &format!("INDEX_*{needle}*"),
        Some(&prefixes),
        &[],
        ids,
    )
    .await
}

/// The namespace part shared by every variant (`"source"` for `source:…`), or `None` when they
/// disagree — the caller then falls back to per-variant lookups.
fn shared_namespace(variants: &[String]) -> Option<String> {
    let mut iter = variants.iter();
    let first = iter.next()?.split_once(':')?.0.to_string();
    if iter.all(|v| v.split_once(':').is_some_and(|(ns, _)| ns == first)) {
        Some(first)
    } else {
        None
    }
}

/// pages:/read: numeric filters, the additive `date_added:YYYY-MM-DD` date-range filter, and the
/// general tag-index/title-fuzzy-match lookup, matching `search_uncached`'s per-token logic (the
/// date-range branch is an additive improvement over legacy, which has no "search by calendar day"
/// at all — see [`parse_date_range`]).
async fn token_matches(
    ctx: &mut EvalCtx<'_>,
    token: &Token,
    scope: &HashSet<String>,
) -> Result<HashSet<String>> {
    // The attribute operators get the whole context (the bookmark one needs the pool, not just a
    // connection), so this has to run *before* the fields below are borrowed out of `ctx`.
    if let Some(ids) = attribute_filter(ctx, token, scope).await? {
        return Ok(ids);
    }
    let (archive_conn, search_conn, eq, legacy_fallback, timezone) = (
        &mut *ctx.archive_conn,
        &mut *ctx.search_conn,
        ctx.eq,
        ctx.legacy_fallback,
        ctx.timezone,
    );
    if let Some((op, percent)) = parse_percent_filter(&token.tag) {
        let mut ids = HashSet::new();
        for (id, row) in archive_fields(archive_conn, scope, PROGRESS_FIELDS).await {
            let (progress, pagecount) = progress_of(&row);
            if pagecount == 0 {
                continue;
            }
            let percent_read = 100.0 * f64::from(progress) / f64::from(pagecount);
            if compare_ord(op, percent_read, percent) {
                ids.insert(id);
            }
        }
        return Ok(ids);
    }
    if let Some((low, high)) = parse_progress_range_filter(&token.tag) {
        let mut ids = HashSet::new();
        for (id, row) in archive_fields(archive_conn, scope, PROGRESS_FIELDS).await {
            let (progress, pagecount) = progress_of(&row);
            if pagecount == 0 {
                continue;
            }
            let percent_read = 100.0 * f64::from(progress) / f64::from(pagecount);
            if percent_read >= low && percent_read <= high {
                ids.insert(id);
            }
        }
        return Ok(ids);
    }
    if let Some(filter) = parse_date_filter(&token.tag, timezone) {
        let mut ids = HashSet::new();
        for (id, row) in archive_fields(archive_conn, scope, &["tags"]).await {
            // `date_added`/`timestamp` live inside the archive's comma-separated `tags` string as
            // `date_added:<unix_seconds>`, not as their own Redis hash fields — so unlike
            // `pages:`/`read:` (which read a dedicated `pagecount`/`progress` field) this has to
            // scan the tags string for the matching namespace. Tolerates a malformed/missing
            // numeric value (treated as not matching) rather than erroring, matching the rest of
            // this function's own `unwrap_or_default()` resilience. `time:` matches when *either*
            // namespace lands in the range (see `date_filter_tags`).
            let tags = tag_string(row[0].as_deref().unwrap_or_default());
            let matches = tags.split(',').any(|t| {
                let t = t.trim();
                filter.tags.iter().any(|ns| {
                    t.strip_prefix(*ns)
                        .and_then(|rest| rest.strip_prefix(':'))
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .is_some_and(|ts| ts >= filter.start && ts < filter.end)
                })
            });
            if matches {
                ids.insert(id);
            }
        }
        return Ok(ids);
    }
    if let Some((col, op, value)) = parse_numeric_filter(&token.tag) {
        let mut ids = HashSet::new();
        for (id, row) in archive_fields(archive_conn, scope, &[col]).await {
            let count = parse_u32(&row[0]);
            let matches = match op {
                "=" => count == value,
                ">" => count > value,
                ">=" => count >= value,
                "<" => count < value,
                "<=" => count <= value,
                _ => false,
            };
            if matches {
                ids.insert(id);
            }
        }
        return Ok(ids);
    }
    if let Some((op, value)) = parse_rating_filter(&token.tag) {
        let mut ids = HashSet::new();
        for (id, row) in archive_fields(archive_conn, scope, &["tags"]).await {
            // `rating:` lives inside the archive's comma-separated `tags` string, same as
            // `date_added:` above — not a dedicated Redis hash field the way `pages:`/`read:`'s
            // `pagecount`/`progress` are, so this scans the tags string rather than a direct
            // `HGET`. An archive with no `rating:` tag at all never matches any comparison
            // (`None` from `find_map` short-circuits the whole `is_some_and` to `false`) rather
            // than being treated as `rating:0` — an unrated archive isn't the same claim as one
            // explicitly rated zero stars, and `rating:>=0` matching every unrated archive in the
            // library would be a surprising, almost certainly unwanted result for that query.
            let tags = tag_string(row[0].as_deref().unwrap_or_default());
            let matches = tags
                .split(',')
                .find_map(|t| t.trim().strip_prefix("rating:")?.trim().parse::<f64>().ok())
                .is_some_and(|rating| match op {
                    "=" => rating == value,
                    ">" => rating > value,
                    ">=" => rating >= value,
                    "<" => rating < value,
                    "<=" => rating <= value,
                    _ => false,
                });
            if matches {
                ids.insert(id);
            }
        }
        return Ok(ids);
    }

    // The date namespaces only support the `YYYY-MM-DD` forms above. Any other value — a raw epoch
    // (`date_added:1784871857`, `timestamp:1670000012`) or a bare year (`timestamp:2020`) — returns
    // *empty* rather than falling through to the tag-index/title lookup, which would otherwise
    // prefix-scan `INDEX_timestamp:2020*` and match every posting time in that decade. These tags
    // *are* indexed (`indexer::write_tag_indexes` writes every tag; `BASIC_NAMESPACES` only decides
    // what counts as "untagged"), so this reservation is a real guarantee, not a coincidence.
    if let Some((namespace, _)) = token.tag.split_once(':')
        && date_filter_tags(&namespace.replace('?', "_")).is_some()
    {
        return Ok(HashSet::new());
    }

    let mut ids = HashSet::new();

    // Canonicalize the query token's literal segments; `*`/`?` wildcards are preserved by
    // `fold_pattern` and only the literal runs between them are folded, so glob semantics stay
    // intact and OpenCC phrase mappings never cross a wildcard.
    let folded = eq.fold_pattern(&token.tag);

    // A bare number must not match a date. Legacy's bare term is "substring of any indexed tag", so
    // `12` used to hit every `INDEX_date_added:1700000012`/`INDEX_timestamp:...` whose digits
    // contained it — unrelated archives for a query like `生活 12`. Dates stay reachable through
    // their own namespaces (`date_added:`/`timestamp:`/`time:`), which never scan the tag index.
    let excluded_date_prefixes: Vec<String> = if is_numeric_bare_token(token) {
        ["date_added", "timestamp"]
            .iter()
            .map(|ns| format!("INDEX_{}", eq.fold(&format!("{ns}:"))))
            .collect()
    } else {
        Vec::new()
    };

    // `title:`/`filename:` skip the tag index entirely — that field scoping is the one thing
    // legacy's syntax had no way to express, since a bare token always searched tags *and* the
    // title. `folded` is still needed by the title half below.
    if token.field == Field::Any {
        let variants: Vec<String> = tag_index_variants(&token.tag, ctx.source_equivalences)
            .iter()
            .map(|variant| eq.fold_pattern(variant).into_owned())
            .collect();
        collect_tag_variants(
            search_conn,
            &variants,
            token.isexact,
            &excluded_date_prefixes,
            &mut ids,
        )
        .await?;
    }

    // `work:` scopes the tag half to the creator namespaces; the title half below still runs, which
    // is what makes it "title *or* who made it" in one operator.
    if token.field == Field::Work {
        collect_work_matches(search_conn, &folded, token.isexact, &mut ids).await?;
    }

    // Title match: LRR_TITLES_FOLDED members are "<folded title>\0id". `isexact` deliberately does
    // *not* narrow this to the legacy whole-title-equality behavior (legacy's own
    // `$isexact ? "$tag\x00*" : "*$tag*"` on a `"<title>\x00id"` member only ever matched a title
    // equal to the quoted string, since `\0` had to follow the tag immediately) — a quoted query
    // now means "this exact phrase appears anywhere in the title", which is what a user typing
    // `"tari tari"` is actually asking for. Real titles in this library are shaped
    // `[circle] Title [DL版]`, so whole-title equality made quoting useless for exactly the
    // title-phrase lookup it looks like it should serve; see `grammar.rs`'s own docs. Strictly
    // additive: every title the old form matched still contains that same text.
    if token.field != Field::Summary {
        collect_title_matches(search_conn, TITLES_FOLDED_KEY, &folded, &mut ids).await?;
    }

    // Summary match: same `"<folded text>\0id"` shape, so the same scan serves it. A bare token
    // searches it too — a phrase someone remembers is as likely from the summary as from the title
    // — while `title:`/`work:` keep their narrower scopes.
    if matches!(token.field, Field::Any | Field::Summary) {
        collect_title_matches(search_conn, SUMMARIES_FOLDED_KEY, &folded, &mut ids).await?;
    }

    // Migration bridge: when the stored fingerprint doesn't match this config, the pre-folded
    // `INDEX_*`/`LRR_TITLES` indexes from before this change are still the only trustworthy copy
    // for old archives. Read both and union; once `rebuild-index` writes the fingerprint, this
    // branch is disabled and only the canonical indexes are used.
    if legacy_fallback {
        if token.field == Field::Any {
            let variants = tag_index_variants(&token.tag, ctx.source_equivalences);
            collect_tag_variants(
                search_conn,
                &variants,
                token.isexact,
                &excluded_date_prefixes,
                &mut ids,
            )
            .await?;
        }

        // `work:` against the pre-fold indexes, whose tag text was never folded.
        if token.field == Field::Work {
            collect_work_matches(search_conn, &token.tag, token.isexact, &mut ids).await?;
        }

        // Same title semantics as the canonical branch above (phrase anywhere in the title), and
        // the same title-only glob — see that helper's own comments.
        collect_title_matches(search_conn, TITLES_KEY, &token.tag, &mut ids).await?;
    }

    // Invariant every caller depends on: the returned set is a subset of `scope`. The tag-index and
    // title halves above collect from *global* Redis sets/keys — `scope` only ever reaches the
    // per-candidate filters (and the early-returning operator branches, which build from `scope`
    // directly) — so without this intersection a leaf would hand back archives that the caller had
    // already excluded. The pre-expression-tree engine got this for free from its own
    // `filtered.retain(|id| ids.contains(id))`; `eval_expr`'s `Not`/`Or` correctness depends on it
    // (subtracting a non-subset, or unioning one, silently re-admits excluded ids — caught live by
    // `contract_api`'s tank-member test and `settings_toggles`'s guest-scoping test).
    ids.retain(|id| scope.contains(id));

    Ok(ids)
}

/// Unions every archive id indexed under the `INDEX_*` keys matching `pattern` into `ids`.
///
/// `SCAN` rather than `KEYS`: a mid-word pattern (`INDEX_*k*`) walks the whole keyspace, and
/// `KEYS` blocks Redis for that entire walk while every other client waits. Keys are collected
/// and deduplicated first (one `SCAN` iteration can return the same key twice) so each
/// `SMEMBERS` is issued once, and they are read back in pipelined batches rather than one round
/// trip per key.
async fn collect_index_keys(
    conn: &mut deadpool_redis::Connection,
    pattern: &str,
    prefixes: Option<&[String]>,
    excluded: &[String],
    ids: &mut HashSet<String>,
) -> Result<()> {
    let mut cursor = String::from("0");
    let mut keys: HashSet<String> = HashSet::new();
    loop {
        let (next, batch): (String, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
            .arg(&cursor)
            .arg("MATCH")
            .arg(redis_match_pattern(pattern))
            .arg("COUNT")
            .arg(500)
            .query_async(&mut *conn)
            .await?;
        keys.extend(batch);
        if next == "0" {
            break;
        }
        cursor = next;
    }
    // `prefixes` narrows one broad scan (`INDEX_source:*`) down to the exact variant keys, so the
    // caller pays for one SCAN instead of one per variant (see `collect_tag_variants`).
    if let Some(prefixes) = prefixes {
        keys.retain(|key| {
            prefixes
                .iter()
                .any(|prefix| key.starts_with(prefix.as_str()))
        });
    }
    // Date namespaces are skipped for a bare number (see `is_numeric_bare_token`): `12` would
    // otherwise substring-match every `INDEX_date_added:...`/`INDEX_timestamp:...` containing it.
    if !excluded.is_empty() {
        keys.retain(|key| {
            !excluded
                .iter()
                .any(|prefix| key.starts_with(prefix.as_str()))
        });
    }
    if keys.is_empty() {
        return Ok(());
    }
    // Batched, not one pipeline for every key: a single-letter query can match thousands of
    // `INDEX_*` keys, and one pipeline that large would make Redis build (and this side hold)
    // every member list at once. Each batch is still one round trip.
    const KEY_BATCH: usize = 256;
    let keys: Vec<String> = keys.into_iter().collect();
    for chunk in keys.chunks(KEY_BATCH) {
        let mut pipe = deadpool_redis::redis::pipe();
        for key in chunk {
            let mut cmd = deadpool_redis::redis::cmd("SMEMBERS");
            cmd.arg(key);
            pipe.add_command(cmd);
        }
        let members: Vec<Vec<String>> = pipe.query_async(&mut *conn).await?;
        for batch in members {
            ids.extend(batch);
        }
    }
    Ok(())
}

/// Unions every archive whose title contains `needle` into `ids`, reading them out of the
/// `"<title>\0<id>"` sorted set at `key`.
///
/// Driven by `ZSCAN ... MATCH`: the set holds one entry per archive, so reading it whole would move
/// the entire library's titles per query token (legacy scanned for the same reason). The server's
/// `MATCH` does the coarse substring filter and, because a member's id half is part of the member,
/// over-matches; the glob below re-checks the title half only — legacy globbed the whole member,
/// which let a query like `dead` hit any archive whose 40-char hex id merely contained it, and then
/// read the id back out of the very substring that matched.
async fn collect_title_matches(
    search_conn: &mut deadpool_redis::Connection,
    key: &str,
    needle: &str,
    ids: &mut HashSet<String>,
) -> Result<()> {
    let pattern = format!("*{needle}*");
    let redis_pattern = redis_match_pattern(&pattern);
    let mut cursor = String::from("0");
    loop {
        let (next, members): (String, Vec<String>) = deadpool_redis::redis::cmd("ZSCAN")
            .arg(key)
            .arg(&cursor)
            .arg("MATCH")
            .arg(&redis_pattern)
            .arg("COUNT")
            .arg(500)
            .query_async(&mut *search_conn)
            .await?;
        for member in members {
            let Some(pos) = member.find('\0') else {
                continue;
            };
            if glob_match(&pattern, &member[..pos]) {
                ids.insert(member[pos + 1..].to_string());
            }
        }
        if next == "0" {
            return Ok(());
        }
        cursor = next;
    }
}

/// The archive tags a date filter reads. `time:` is deliberately the union of the other two: an
/// archive matches when *either* tag falls in the range, so one query covers both archives whose
/// only known date is the source's posting time and archives that carry both.
fn date_filter_tags(namespace: &str) -> Option<&'static [&'static str]> {
    match namespace {
        "date_added" => Some(&["date_added"]),
        "timestamp" => Some(&["timestamp"]),
        "time" => Some(&["date_added", "timestamp"]),
        _ => None,
    }
}

/// A parsed date filter: the tags it reads and the half-open `[start, end)` it accepts.
struct DateFilter {
    tags: &'static [&'static str],
    start: u64,
    end: u64,
}

/// Whether a token is a bare run of digits — no namespace, no wildcard. Those are the queries where
/// "substring of any indexed tag" turns every timestamp into a false hit.
fn is_numeric_bare_token(token: &Token) -> bool {
    token.field == Field::Any
        && !token.tag.is_empty()
        && token.tag.bytes().all(|b| b.is_ascii_digit())
}

/// Parses an additive `date_added:` / `timestamp:` / `time:` token into the half-open
/// Unix-timestamp range `[start, end)` — `YYYY-MM-DD` for that calendar day, `YYYY-MM-DDTHH:MM`
/// for one minute, `YYYY-MM-DDTHH:MM:SS` for one second — and returns `None` for anything else (a
/// bare epoch such as `date_added:1784871857`, a year without month/day, an unknown namespace).
/// The window is computed in `timezone` and converted back to absolute UTC seconds — what the
/// `date_added`/`timestamp` tags actually store — so two viewers in different timezones searching
/// the same string resolve to the same archives, by design (see `SearchParams::timezone`).
///
/// Legacy LANraragi has no equivalent — its `date_added:` is a plain Unix-timestamp tag with no
/// calendar-day search at all; this is a purely additive improvement, not a port.
fn parse_date_filter(tag: &str, timezone: &str) -> Option<DateFilter> {
    let (ns, rest) = tag.split_once(':')?;
    // Comparison forms (`date_added:>=2026-01-01`) come first: a bare date means "that whole
    // calendar day" (the original, still-supported spelling), while the operators express
    // "on/after", "on/before", "after" and "before" — the range queries legacy's single-day form
    // had no way to ask for.
    let (op, rest) = [
        (">=", ">="),
        ("<=", "<="),
        (">", ">"),
        ("<", "<"),
        ("=", "="),
    ]
    .into_iter()
    .find_map(|(prefix, op)| rest.strip_prefix(prefix).map(|rest| (op, rest)))
    .unwrap_or(("=", rest));
    // `token.tag` arrives here *after* `grammar::normalize` has already rewritten every `_` to `?`
    // (legacy's own glob-escape convention — see `grammar.rs`), so `date_added:` shows up as
    // `date?added:`. Reverse that rewrite on the namespace half only before comparing, so the
    // literal `date_added` namespace is recognized without disturbing the `?` wildcard semantics
    // the rest of the search engine depends on for actual wildcard queries.
    let tags = date_filter_tags(&ns.replace('?', "_"))?;
    let tz = lanrurugi_core::clock::time_zone(timezone);
    // Three resolutions, widest first: a bare date means the whole calendar day (legacy's only
    // spelling), `T`-separated minute or second narrows that to one minute / one second. `T` and
    // not a space because the grammar splits on spaces — the space spelling could never arrive here
    // as one token.
    // `grammar::normalize` lowercases every token before it reaches the engine, so the `T` that
    // separates date from time arrives as `t`; upcase a copy for the parse rather than teaching
    // the whole pipeline to preserve case.
    let upper = rest.to_ascii_uppercase();
    let (window_start, window_end) =
        if let Ok(at) = jiff::civil::DateTime::strptime("%Y-%m-%dT%H:%M:%S", &upper) {
            let start = local_instant(at, &tz)?;
            (start, start + 1)
        } else if let Ok(at) = jiff::civil::DateTime::strptime("%Y-%m-%dT%H:%M", &upper) {
            let start = local_instant(at, &tz)?;
            (start, start + 60)
        } else {
            let date = jiff::civil::Date::strptime("%Y-%m-%d", rest).ok()?;
            let start = local_instant(date.to_datetime(jiff::civil::Time::midnight()), &tz)?;
            let end = local_instant(
                date.tomorrow()
                    .ok()?
                    .to_datetime(jiff::civil::Time::midnight()),
                &tz,
            )?;
            (start, end)
        };
    // Half-open `[start, end)` in every case, using the timestamp bounds the caller already
    // compares against: `u64::MAX` is "no upper bound" and `0` is "no lower bound" (the epoch is
    // the earliest `date_added` that can exist).
    let (start, end) = match op {
        "=" => (window_start, window_end),
        ">=" => (window_start, u64::MAX),
        ">" => (window_end, u64::MAX),
        "<=" => (0, window_end),
        "<" => (0, window_start),
        _ => return None,
    };
    Some(DateFilter { tags, start, end })
}

fn parse_numeric_filter(tag: &str) -> Option<(&'static str, &'static str, u32)> {
    let (col_str, rest) = tag.split_once(':')?;
    let col = match col_str {
        "pages" => "pagecount",
        // `read:`/`progress:` are one field under two spellings — see `is_progress_namespace`.
        _ if is_progress_namespace(col_str) => "progress",
        _ => return None,
    };
    // `=` is accepted explicitly too (`pages:=100`), as `rating:` and the percentage form already
    // do; without it the token fell through to a tag search that never matches.
    for (op_str, op) in [
        (">=", ">="),
        ("<=", "<="),
        (">", ">"),
        ("<", "<"),
        ("=", "="),
    ] {
        if let Some(num) = rest.strip_prefix(op_str) {
            return num.parse().ok().map(|n| (col, op, n));
        }
    }
    rest.parse().ok().map(|n| (col, "=", n))
}

/// `rating:>=1`/`rating:<4`/`rating:=5`-style comparison filters — additive on top of the plain
/// `rating:5` exact-tag search the generic tag-index lookup already handles (`token_matches`'s own
/// fallthrough at the bottom of this function's call site). Deliberately requires an explicit
/// operator (`>=`/`<=`/`>`/`<`/`=`) and returns `None` for a bare `rating:5` with no operator at
/// all — unlike `parse_numeric_filter` above (whose `pages:100` bare-number form is already the
/// *only* way to filter by page count, since there's no separate `pages:` tag-index to fall back
/// to), `rating:5` already has a working, separately-tested exact-match path via the tag index
/// (`INDEX_rating:5`), and this function claiming that same bare form would bypass it for a
/// float-comparison path that produces an identical result the slower way (a full tags-string scan
/// instead of an index lookup) for zero behavior change — no reason to duplicate work that already
/// happens correctly. `f64`, not `u32` like `parse_numeric_filter` — `rating:` values are decimal
/// (`rating:4.5`, one-tenth precision; see `apps/frontend/src/lib/utils/rating.ts`'s own docs on
/// the storage format), so a `rating:>=4.5` filter has to compare against a real fraction, not
/// truncate/reject it the way parsing straight into a `u32` would.
fn parse_rating_filter(tag: &str) -> Option<(&'static str, f64)> {
    let rest = tag.strip_prefix("rating:")?;
    for (op_str, op) in [
        (">=", ">="),
        ("<=", "<="),
        (">", ">"),
        ("<", "<"),
        ("=", "="),
    ] {
        if let Some(num) = rest.strip_prefix(op_str) {
            return num.parse().ok().map(|n| (op, n));
        }
    }
    None
}

/// `pattern` for Redis's `MATCH`, where only `*` and `?` are wildcards as in [`glob_match`]: Redis
/// also reads `[`…`]` as a character class and `\` as an escape, so a term with a bracket inside
/// (`title[dl版`) matched nothing before the scan even reached [`glob_match`].
fn redis_match_pattern(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    for c in pattern.chars() {
        if matches!(c, '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A wall-clock time in `tz` as Unix seconds, a daylight-saving gap or repeat resolved as
/// [`lanrurugi_core::clock::instant_at`] does — so a day with no midnight still has a start.
fn local_instant(at: jiff::civil::DateTime, tz: &jiff::tz::TimeZone) -> Option<u64> {
    u64::try_from(lanrurugi_core::clock::instant_at(tz, at)?.as_second()).ok()
}

/// Minimal glob matcher supporting `*` (any run) and `?` (single char) — the two wildcard forms
/// `grammar.rs` normalizes into (legacy relies on Redis's own glob-capable `SCAN`/`ZSCAN MATCH`;
/// this reimplements the same semantics in-process since we fetch title members directly).
fn glob_match(pattern: &str, text: &str) -> bool {
    fn helper(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => helper(&p[1..], t) || (!t.is_empty() && helper(p, &t[1..])),
            Some('?') => !t.is_empty() && helper(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && helper(&p[1..], &t[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    helper(&p, &t)
}

async fn sort_ids(
    archive_conn: &mut deadpool_redis::Connection,
    search_conn: &mut deadpool_redis::Connection,
    eq: &Equivalence,
    mut sortkey: &str,
    mut order_desc: bool,
    filtered: &HashSet<String>,
    terms: &[(String, Field)],
) -> Result<Vec<String>> {
    // Nothing to rank without a scoring term: every candidate would tie at 0 and the id tie-break
    // would present archive-hash order as if it were relevance. Newest-first is the useful default
    // when there is no query text at all.
    if sortkey == "relevance" && terms.is_empty() {
        sortkey = "date_added";
        order_desc = true;
    }
    // Deliberately opt-in and never the default: every other sort here is a total order a caller
    // can predict from stored fields, while this one changes meaning as the query changes. It also
    // cannot reuse the tag-namespace fallback below (which would happily treat the literal string
    // "relevance" as a namespace), so it is matched by name first.
    //
    // Scoring is intentionally explainable rather than clever: a title hit is worth 3, a tag hit 1,
    // per required term; ties break on title order. No recency term — two archives that match the
    // query equally well should not be ordered by anything but the query.
    if sortkey == "relevance" {
        let folded: Vec<(String, Field)> = terms
            .iter()
            .map(|(text, field)| (eq.fold(&text.to_lowercase()).into_owned(), *field))
            .collect();
        // One round trip for every candidate's title+tags. Tankoubons are zsets — `HGET` on one
        // errors, which the old per-id code turned into empty strings and therefore a score of 0;
        // they still score 0 here, just without the round trips.
        let ids: Vec<&str> = filtered
            .iter()
            .filter(|id| !id.starts_with("TANK"))
            .map(String::as_str)
            .collect();
        let rows = hmget_many(archive_conn, &ids, &["title", "tags"]).await?;
        let mut documents: HashMap<&str, (String, String)> = HashMap::with_capacity(ids.len());
        for (id, row) in ids.iter().zip(rows) {
            let mut row = row.into_iter();
            let title = row.next().flatten().unwrap_or_default();
            let tags = tag_string(&row.next().flatten().unwrap_or_default());
            documents.insert(id, (title, tags));
        }
        let mut scored: Vec<(i64, String)> = Vec::with_capacity(filtered.len());
        for id in filtered {
            let (title, tags) = documents.get(id.as_str()).cloned().unwrap_or_default();
            let folded_title = eq.fold(&title.to_lowercase()).into_owned();
            let folded_tags = eq.fold(&tags.to_lowercase()).into_owned();
            let mut score = 0i64;
            for (needle, field) in &folded {
                if !needle.is_empty() && folded_title.contains(needle.as_str()) {
                    score += 3;
                }
                // A `title:` token can only ever score against the title; both the unscoped and the
                // `work:` form do read tags, so they score there too.
                if *field != Field::Title
                    && !needle.is_empty()
                    && folded_tags.contains(needle.as_str())
                {
                    score += 1;
                }
            }
            scored.push((score, id.clone()));
        }
        // An attribute-only query (`is:new`, `pages:>100`, …) has no text that can appear in a
        // title or a tag, so every candidate ties at 0 again — same fallback, not fake relevance.
        if scored.iter().all(|(score, _)| *score == 0) {
            sortkey = "date_added";
            order_desc = true;
        } else {
            // Highest score first by default (`order_desc == false`, i.e. the API's own default) —
            // an ascending relevance sort is never what a caller means by asking for relevance, so
            // `order=asc` is what flips this to lowest-first.
            scored.sort_by(|a, b| {
                if order_desc {
                    a.0.cmp(&b.0)
                } else {
                    b.0.cmp(&a.0)
                }
                .then_with(|| a.1.cmp(&b.1))
            });
            return Ok(scored.into_iter().map(|(_, id)| id).collect());
        }
    }
    if sortkey == "title" {
        // The natural-order index, unless it is still being filled (first start after it was
        // added): then the plain one, so no archive drops out of the result meanwhile.
        let sort_count: i64 = search_conn.zcard(TITLES_SORT_KEY).await?;
        let plain_count: i64 = search_conn.zcard(TITLES_KEY).await?;
        let index = if sort_count >= plain_count {
            TITLES_SORT_KEY
        } else {
            TITLES_KEY
        };
        let ordered: Vec<String> = search_conn.zrangebyscore(index, "-inf", "+inf").await?;
        // This is the one sort branch that walks the *index* rather than the candidate set, so it is
        // also the only place a duplicated index member can turn into a duplicated search result.
        // That is not hypothetical: `zadd` keys a member by `"<title>\0<id>"`, so an archive whose
        // title changed without the old member being removed (or a test fixture a killed run never
        // cleaned up, or a leftover from a run pointed at the wrong Redis) leaves two members for
        // one id — and every other branch here can't, because it iterates `filtered`, a set.
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for member in ordered {
            if let Some(pos) = member.find('\0') {
                let id = &member[pos + 1..];
                if filtered.contains(id) && seen.insert(id.to_string()) {
                    result.push(id.to_string());
                }
            }
        }
        if order_desc {
            result.reverse();
        }
        return Ok(result);
    }

    // `lastread` keeps its original meaning (only archives that have actually been opened, newest
    // first) because the carousel's "continue reading" mode depends on it. `lastread_all` is the
    // library-facing variant: never-opened archives get key 0 and therefore sit at the back when
    // descending and at the front when ascending, so nothing silently disappears from the grid.
    if sortkey == "lastread" || sortkey == "lastread_all" {
        let include_unread = sortkey == "lastread_all";
        // One round trip for every plain archive's `lastreadtime`; Tankoubons have no such field
        // and are imputed from their members below (each tank's own members come back in one
        // further round trip rather than one per member).
        let ids: Vec<&str> = filtered
            .iter()
            .filter(|id| !id.starts_with("TANK"))
            .map(String::as_str)
            .collect();
        let rows = hmget_many(archive_conn, &ids, &["lastreadtime"]).await?;
        let mut lastread: HashMap<&str, u64> = HashMap::with_capacity(ids.len());
        for (id, row) in ids.iter().zip(rows) {
            let t = row
                .first()
                .and_then(|v| v.as_deref())
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            lastread.insert(id, t);
        }
        let mut pairs: Vec<(String, u64)> = Vec::new();
        for id in filtered {
            let t: u64 = if id.starts_with("TANK") {
                tank_lastread_value(archive_conn, id).await
            } else {
                lastread.get(id.as_str()).copied().unwrap_or(0)
            };
            if include_unread || t > 0 {
                pairs.push((id.clone(), t));
            }
        }
        // Unlike the tag-namespace branch below there is no unkeyed tail to leave behind: every
        // candidate carries a number here (0 for a never-opened archive), so the direction
        // applies to the whole list.
        // Ties fall back to the id: `filtered` comes out of Redis set iteration, whose order is
        // not stable between calls, so two archives read at the same second (or two never-opened
        // ones under `lastread_all`) would otherwise swap places on every refresh.
        if order_desc {
            pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        } else {
            pairs.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        }
        return Ok(pairs.into_iter().map(|(id, _)| id).collect());
    }

    // Sort by an arbitrary tag namespace (every `sortby` value that isn't `title`/`lastread`/
    // `relevance`/a date namespace lands here), mirroring legacy `Model/Search.pm`'s
    // `sort_results`:
    // ids carrying the namespace sort first by their value (`date_added`/`timestamp` values are
    // numeric Unix timestamps, compared numerically like legacy's own `ncmp`; other namespaces
    // alphabetically), ids without it go to the back in an unspecified order. Descending order
    // reverses only the keyed section — legacy applies `reverse` to `@keyed_ids` before pushing
    // the unkeyed ones on, so ids missing the sort namespace always stay at the very back
    // regardless of direction. (The port's original whole-list `rev()` at the call site inverted
    // that and wrongly flipped unkeyed ids — the Tankoubons with no `date_added` — to the front
    // under a descending `date_added` sort.)
    //
    // A Tankoubon is a zset, not an archive hash, so `HGET <id> tags` fails outright — its sort
    // value is imputed from its member archives exactly like legacy's `_impute_tank_date_tags`:
    // the tank's own `date_added`/`timestamp` tag wins if present, otherwise the MAX across its
    // members' tags of the same namespace (`get_tank_unified_tags`'s coalescing).
    let sortkey_prefix = format!("{sortkey}:");
    let is_date_sort = sortkey == "date_added" || sortkey == "timestamp";
    // One round trip for every plain archive's tags; Tankoubons are zsets and are imputed from
    // their members below, exactly as before.
    let ids: Vec<&str> = filtered
        .iter()
        .filter(|id| !id.starts_with("TANK"))
        .map(String::as_str)
        .collect();
    let rows = hmget_many(archive_conn, &ids, &["tags", "title"]).await?;
    let mut tags_by_id: HashMap<&str, String> = HashMap::with_capacity(ids.len());
    // Only needed to break ties: archives added in the same second (a split's outputs, a batch
    // import) otherwise came back in whatever order the candidate set happened to hold.
    let mut titles_by_id: HashMap<&str, String> = HashMap::with_capacity(ids.len());
    for (id, row) in ids.iter().zip(rows) {
        let mut fields = row.into_iter();
        // Stored as a JSON array since tags carry their manual mark; read raw, no `date_added:` was
        // ever found and every archive sorted after every tankoubon.
        tags_by_id.insert(
            *id,
            tag_string(&fields.next().flatten().unwrap_or_default()),
        );
        titles_by_id.insert(*id, fields.next().flatten().unwrap_or_default());
    }
    // Equal sort values fall back to the title, and to the id when there is no title at all — a
    // stable order either way.
    let title_key = |id: &str| title_sort_key(titles_by_id.get(id).map(String::as_str), id);
    let mut unkeyed: Vec<String> = Vec::new();
    if is_date_sort {
        let mut keyed: Vec<(String, u64)> = Vec::new();
        for id in filtered {
            let value = if id.starts_with("TANK") {
                tank_date_sort_value(archive_conn, id, &sortkey_prefix).await
            } else {
                let tags = tags_by_id
                    .get(id.as_str())
                    .map(String::as_str)
                    .unwrap_or_default();
                tags.split(',').find_map(|t| {
                    t.trim()
                        .strip_prefix(&sortkey_prefix)
                        .and_then(|v| v.parse().ok())
                })
            };
            match value {
                Some(v) => keyed.push((id.clone(), v)),
                None => unkeyed.push(id.clone()),
            }
        }
        // Ties (archives that share one `date_added` second — a split's own outputs, a batch
        // import) break on the title, so the order is both stable and meaningful. `order_desc`
        // reverses the whole keyed run, so the title's direction follows the date's.
        keyed.sort_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| title_key(&a.0).cmp(&title_key(&b.0)))
        });
        if order_desc {
            keyed.reverse();
        }
        let mut result: Vec<String> = keyed.into_iter().map(|(id, _)| id).collect();
        result.extend(unkeyed);
        return Ok(result);
    }

    let mut keyed: Vec<(String, String)> = Vec::new();
    for id in filtered {
        let tags = tags_by_id
            .get(id.as_str())
            .map(String::as_str)
            .unwrap_or_default();
        let value = tags.split(',').find_map(|t| {
            let t = t.trim();
            t.strip_prefix(&sortkey_prefix)
        });
        match value {
            Some(v) => keyed.push((id.clone(), v.to_ascii_lowercase())),
            None => unkeyed.push(id.clone()),
        }
    }
    if order_desc {
        keyed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    } else {
        keyed.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    }
    let mut result: Vec<String> = keyed.into_iter().map(|(id, _)| id).collect();
    result.extend(unkeyed);
    Ok(result)
}

/// A Tankoubon's effective `lastread` sort key. Its own `lastreadtime` (score -10 in the tank's
/// zset, `Grouping::lastreadtime`) wins; records written before that field existed carry no such
/// member, so impute the MAX `lastreadtime` across member archives — legacy's own Lua-scripted sort
/// (`Model/Search.pm`'s `sort_results`), and still the right answer for a tank nobody has opened
/// since the upgrade (`ZRANGEBYSCORE id 1 '+inf'` is the score range holding real member archive
/// ids; scores 0 and below are the tank's own metadata fields).
async fn tank_lastread_value(archive_conn: &mut deadpool_redis::Connection, tank_id: &str) -> u64 {
    use deadpool_redis::redis::AsyncCommands;
    let own: Vec<String> = archive_conn
        .zrangebyscore(tank_id, -10, -10)
        .await
        .unwrap_or_default();
    if let Some(value) = own
        .iter()
        .find_map(|m| m.strip_prefix("lastreadtime_"))
        .and_then(|v| v.parse::<u64>().ok())
    {
        return value;
    }
    let members: Vec<String> = archive_conn
        .zrangebyscore(tank_id, 1, "+inf")
        .await
        .unwrap_or_default();
    let member_ids: Vec<&str> = members.iter().map(String::as_str).collect();
    hmget_many(archive_conn, &member_ids, &["lastreadtime"])
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            row.first()
                .and_then(|v| v.as_deref())
                .and_then(|v| v.trim().parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0)
}

/// Imputes a Tankoubon's `date_added`/`timestamp` sort value (legacy `_impute_tank_date_tags` /
/// `get_tank_unified_tags`): the tank's own tag of that namespace first, else the MAX numeric
/// value across its member archives' tags. Returns the numeric timestamp (`u64`) or `None` when
/// neither the tank nor any member carries the namespace.
async fn tank_date_sort_value(
    archive_conn: &mut deadpool_redis::Connection,
    tank_id: &str,
    sortkey_prefix: &str,
) -> Option<u64> {
    // Priority: created_at (`date_added`) or updated_at > created_at (`timestamp`) > Tank ID
    // timestamp > member MAX (fallback).
    // The `updated_at`/`created_at` zset members (scores -9/-8, `GroupingRepository`'s
    // `SCORE_UPDATED_AT`/`SCORE_CREATED_AT`) are stored as `updated_at_<u64>` /
    // `created_at_<u64>` — same prefix pattern as the other metadata members.
    use deadpool_redis::redis::AsyncCommands;
    let own_members: Vec<String> = archive_conn
        .zrangebyscore(tank_id, -9, -8)
        .await
        .unwrap_or_default();
    let mut found_updated: Option<u64> = None;
    let mut found_created: Option<u64> = None;
    for m in &own_members {
        if let Some(v) = m.strip_prefix("updated_at_").and_then(|s| s.parse().ok()) {
            found_updated = Some(v);
        } else if let Some(v) = m.strip_prefix("created_at_").and_then(|s| s.parse().ok()) {
            found_created = Some(v);
        }
    }

    // When it arrived is when it was made: editing a tankoubon must not move it to the top of a
    // `date_added` sort. `timestamp` (when it last changed) keeps the update first.
    let own = if sortkey_prefix == "date_added:" {
        found_created
    } else {
        found_updated.or(found_created)
    };
    if let Some(ts) = own {
        return Some(ts);
    }

    // Fallback 1: extract from Tank ID (`TANK_{unix_timestamp}`).
    if let Some(ts) = tank_id
        .strip_prefix("TANK_")
        .and_then(|rest| rest.parse::<u64>().ok())
    {
        return Some(ts);
    }

    // Fallback 2: tank's own tags (zset score -2, `tags_<value>` — `SCORE_TAGS`).
    let own_tags: Vec<String> = archive_conn
        .zrangebyscore(tank_id, -2, -2)
        .await
        .unwrap_or_default();
    if let Some(tag) = own_tags.first().and_then(|m| m.strip_prefix("tags_"))
        && let Some(v) = tag
            .split(',')
            .find_map(|t| t.trim().strip_prefix(sortkey_prefix))
            .and_then(|v| v.parse().ok())
    {
        return Some(v);
    }
    let members: Vec<String> = archive_conn
        .zrangebyscore(tank_id, 1, "+inf")
        .await
        .unwrap_or_default();
    let mut max = None;
    for member in &members {
        let raw_tags: String = archive_conn.hget(member, "tags").await.unwrap_or_default();
        let tags = tag_string(&raw_tags);
        if let Some(v) = tags
            .split(',')
            .find_map(|t| t.trim().strip_prefix(sortkey_prefix))
            .and_then(|v| v.parse::<u64>().ok())
        {
            max = Some(max.map_or(v, |m: u64| m.max(v)));
        }
    }
    max
}

#[cfg(test)]
mod tests {
    #[test]
    fn is_archive_lists_standalone_archives_and_in_tank_the_members() {
        use super::{archive_rows_wanted, ArchiveRows};
        assert_eq!(archive_rows_wanted("female:x"), ArchiveRows::Grouped);
        assert_eq!(archive_rows_wanted("is:archive"), ArchiveRows::Standalone);
        assert_eq!(
            archive_rows_wanted("(is:archive) x"),
            ArchiveRows::Standalone
        );
        assert_eq!(archive_rows_wanted("-is:archive"), ArchiveRows::Grouped);
        assert_eq!(archive_rows_wanted("\"is:archive\""), ArchiveRows::Grouped);
        assert_eq!(
            archive_rows_wanted("in:tank is:archive"),
            ArchiveRows::Members
        );
    }

    /// Tags as this version stores them (JSON), written from a comma list for readability.
    fn stored(tags: impl AsRef<str>) -> String {
        lanrurugi_core::entities::TagList::parse(tags.as_ref()).to_stored()
    }

    use super::*;

    /// Two archives with the same `date_added` second (a split's outputs, a batch import) must
    /// still come back in a defined order — by title, folded, falling back to the id.
    #[test]
    fn a_tie_on_the_sort_value_breaks_on_the_title() {
        assert_eq!(title_sort_key(Some("  Volume B "), "aaaa"), "volume b");
        assert_eq!(title_sort_key(None, "f35fe0c9"), "f35fe0c9");
        assert_eq!(title_sort_key(Some("   "), "f35fe0c9"), "f35fe0c9");
        // Case must not decide the order.
        let mut pair = vec!["b", "A"];
        pair.sort_by_key(|t| title_sort_key(Some(t), ""));
        assert_eq!(pair, vec!["A", "b"]);
    }

    /// The three things every test here needs: the archive DB, the search DB, and a bookmark
    /// repository bound to the **config** DB — the same split production uses, so a test can no
    /// longer pass by writing bookmarks into one DB and having the engine read that same wrong one.
    async fn test_pools() -> Option<(Pool, Pool, BookmarksRepository)> {
        let base = std::env::var("LANRURUGI_TEST_REDIS_URL").ok()?;
        let archive_url = format!("{}/0", base.trim_end_matches('/'));
        let search_url = format!("{}/3", base.trim_end_matches('/'));
        let config_url = format!("{}/2", base.trim_end_matches('/'));
        let archive = lanrurugi_storage::test_support::test_pool_for_url(&archive_url).await?;
        let search = lanrurugi_storage::test_support::test_pool_for_url(&search_url).await?;
        let config = lanrurugi_storage::test_support::test_pool_for_url(&config_url).await?;
        Some((archive, search, BookmarksRepository::new(config)))
    }

    fn test_eq() -> Equivalence {
        Equivalence::new(lanrurugi_equivalence::FoldConfig::all())
    }

    /// Issue regression (2026-08-04): a descending `date_added` sort used to `rev()` the *whole*
    /// list at the call site, flipping unkeyed ids — Tankoubons, which have no archive `tags`
    /// hash — to the front, so a library sorted newest-first showed its (older) Tankoubons above
    /// freshly-added archives. Legacy sorts only the keyed section and pushes unkeyed ids on at
    /// the back regardless of direction.
    #[tokio::test]
    async fn date_added_descending_keeps_unkeyed_tankoubons_at_the_back() {
        let Some((archive_pool, search_pool, _bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let mut aconn = archive_pool.get().await.unwrap();
        let id_old = "a".repeat(40);
        let id_new = "b".repeat(40);
        let id_no_date = "c".repeat(40);
        // Deliberately NOT the real `TANK_<unix-timestamp>` shape (`tankoubons.rs`'s own
        // `TankId(format!("TANK_{now}"))`) — `tank_date_sort_value`'s Fallback 1 legitimately
        // extracts a sort timestamp straight from an ID in that shape (a real Tankoubon's ID
        // literally IS its creation time), so a real-shaped id here would always resolve to
        // "keyed" regardless of tags/zset content, defeating the "completely unkeyed" scenario
        // this test means to set up. A non-numeric suffix guarantees Fallback 1 can't match.
        let tank = "TANK_test_no_date";

        for (id, tags) in [
            (id_old.as_str(), "date_added:1000"),
            (id_new.as_str(), "date_added:2000"),
            (id_no_date.as_str(), "artist:x"),
        ] {
            let _: () = aconn.hset(id, "tags", stored(tags)).await.unwrap();
        }
        // The tank's only member has no date tag either → the tank itself stays unkeyed.
        let _: () = aconn
            .zadd_multiple(tank, &[(1, id_no_date.clone())])
            .await
            .unwrap();

        let filtered: HashSet<String> = [&id_old, &id_new, &id_no_date, tank]
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let ids = sort_ids(
            &mut aconn,
            &mut search_pool.get().await.unwrap(),
            &test_eq(),
            "date_added",
            true,
            &filtered,
            // No relevance terms: this test is about date ordering, and `sortby` here is never
            // `relevance`, so the scorer's inputs are unused.
            &[],
        )
        .await
        .unwrap();

        // Descending: keyed (newest first) then unkeyed (both at the back, order unspecified).
        assert_eq!(ids[0], id_new, "newest archive must come first");
        assert_eq!(ids[1], id_old, "older archive second");
        assert_eq!(ids.len(), 4, "nothing may be dropped from the result");
        assert!(
            ids[2] == id_no_date || ids[2] == tank,
            "unkeyed ids must be at the back, got {ids:?}"
        );
        assert!(
            ids[3] == id_no_date || ids[3] == tank,
            "unkeyed ids must be at the back, got {ids:?}"
        );
        assert_ne!(ids[2], ids[3]);

        for id in [&id_old, &id_new, &id_no_date, &tank.to_string()] {
            let _: () = aconn.del(id).await.unwrap();
        }
    }

    /// Archive tags are stored as a JSON array; the date sort has to read `date_added:` out of that
    /// shape, or every archive lands after every tankoubon. A tankoubon sorts by when it was made.
    #[tokio::test]
    async fn date_sort_reads_tags_stored_as_json() {
        let Some((archive_pool, search_pool, _bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let mut aconn = archive_pool.get().await.unwrap();
        let id_old = "b1".repeat(20);
        let id_new = "b2".repeat(20);
        for (id, stamp) in [(&id_old, 1000), (&id_new, 3000)] {
            let tags = format!(r#"[{{"tag":"date_added:{stamp}","is_manual":false}}]"#);
            let _: () = aconn.hset(id, "tags", tags).await.unwrap();
        }
        let tank = "TANK_test_json_date";
        let _: () = aconn
            // Edited after both archives arrived: a `date_added` sort still places it by creation.
            .zadd_multiple(
                tank,
                &[
                    (-9, "updated_at_9000"),
                    (-8, "created_at_2000"),
                    (1, id_old.as_str()),
                ],
            )
            .await
            .unwrap();
        let filtered: HashSet<String> = [&id_old, &id_new, &tank.to_string()]
            .into_iter()
            .cloned()
            .collect();
        let ids = sort_ids(
            &mut aconn,
            &mut search_pool.get().await.unwrap(),
            &test_eq(),
            "date_added",
            true,
            &filtered,
            &[],
        )
        .await
        .unwrap();
        assert_eq!(ids, vec![id_new.clone(), tank.to_string(), id_old.clone()]);
        for id in [&id_old, &id_new, &tank.to_string()] {
            let _: () = aconn.del(id).await.unwrap();
        }
    }

    /// A bracket inside a term is text: Redis's `MATCH` reads `[` as a character class, so the
    /// pattern has to be escaped before the scan or the title never comes back.
    #[tokio::test]
    async fn a_bracket_inside_a_term_matches_the_title_literally() {
        let Some((_archive_pool, search_pool, _bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let key = "TEST_TITLES_BRACKET";
        let id = "d".repeat(40);
        let mut conn = search_pool.get().await.unwrap();
        let _: () = conn.del(key).await.unwrap();
        let _: () = conn
            .zadd(key, format!("[circle] title[dl版]\0{id}"), 0)
            .await
            .unwrap();
        for needle in ["title[dl版", "title[dl版]", "e]"] {
            let mut ids = HashSet::new();
            collect_title_matches(&mut conn, key, needle, &mut ids)
                .await
                .unwrap();
            assert!(ids.contains(&id), "{needle} should match the title");
        }
        let mut ids = HashSet::new();
        collect_title_matches(&mut conn, key, "title[x", &mut ids)
            .await
            .unwrap();
        assert!(ids.is_empty(), "the bracket is a character, not a class");
        let _: () = conn.del(key).await.unwrap();
    }

    /// `sortby=relevance` with nothing to score (an empty filter, or an attribute-only query whose
    /// terms can never appear in a title/tag) ties every candidate at 0. The id tie-break would
    /// then hand back random archive-hash order, so the sort must fall back to newest-first.
    #[tokio::test]
    async fn relevance_without_scoring_terms_falls_back_to_newest_first() {
        let Some((archive_pool, search_pool, _bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let mut aconn = archive_pool.get().await.unwrap();
        // `d0…` sorts before `d1…`, so a test that silently kept the id tie-break would return
        // them in the opposite order and fail.
        let id_old = "d0".repeat(20);
        let id_new = "d1".repeat(20);
        for (id, tags) in [
            (id_old.as_str(), "date_added:1000"),
            (id_new.as_str(), "date_added:2000"),
        ] {
            let _: () = aconn.hset(id, "tags", stored(tags)).await.unwrap();
        }
        let filtered: HashSet<String> = [&id_old, &id_new]
            .into_iter()
            .map(|s| s.to_string())
            .collect();

        // Empty query: no scoring terms at all.
        let ids = sort_ids(
            &mut aconn,
            &mut search_pool.get().await.unwrap(),
            &test_eq(),
            "relevance",
            false,
            &filtered,
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            ids,
            vec![id_new.clone(), id_old.clone()],
            "an empty query must fall back to newest-first, not archive-id order"
        );

        // Attribute-only query: the term exists but cannot appear in any title/tag, so every
        // candidate still scores 0.
        let ids = sort_ids(
            &mut aconn,
            &mut search_pool.get().await.unwrap(),
            &test_eq(),
            "relevance",
            false,
            &filtered,
            &[("is:new".to_string(), Field::Any)],
        )
        .await
        .unwrap();
        assert_eq!(
            ids,
            vec![id_new.clone(), id_old.clone()],
            "an attribute-only query must fall back to newest-first too"
        );

        for id in [&id_old, &id_new] {
            let _: () = aconn.del(id).await.unwrap();
        }
    }

    /// The other half of the same issue: a Tankoubon's own `date_added` sort value is imputed
    /// from its member archives (legacy `_impute_tank_date_tags` — MAX across members), so the
    /// tank participates in keyed ordering instead of always trailing as unkeyed.
    #[tokio::test]
    async fn date_added_sort_imputes_tank_value_from_member_archives() {
        let Some((archive_pool, search_pool, _bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let mut aconn = archive_pool.get().await.unwrap();
        let id_old = "d".repeat(40);
        let member_new = "e".repeat(40);
        let tank = "TANK_1785750001";

        let _: () = aconn
            .hset(&id_old, "tags", stored("date_added:1000"))
            .await
            .unwrap();
        let _: () = aconn
            .hset(&member_new, "tags", stored("date_added:3000"))
            .await
            .unwrap();
        // Tank's own tags (zset score -2, `tags_` member) carry no date; its member does.
        let _: () = aconn
            .zadd_multiple(tank, &[(-2, "tags_artist:x"), (1, member_new.as_str())])
            .await
            .unwrap();

        let filtered: HashSet<String> = [&id_old, &member_new, tank]
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let ids = sort_ids(
            &mut aconn,
            &mut search_pool.get().await.unwrap(),
            &test_eq(),
            "date_added",
            true,
            &filtered,
            // No relevance terms: this test is about date ordering, and `sortby` here is never
            // `relevance`, so the scorer's inputs are unused.
            &[],
        )
        .await
        .unwrap();

        // Descending: both the tank (imputed 3000) and its member (3000) must sort above the
        // older archive (1000); their relative order when values are equal is deterministic
        // (tie-broken by ID) but the test should not depend on which comes first.
        assert_eq!(ids.len(), 3);
        assert!(
            ids[0] == tank || ids[1] == tank,
            "tank (imputed 3000) must be in top 2"
        );
        assert!(
            ids[0] == member_new || ids[1] == member_new,
            "member (3000) must be in top 2"
        );
        assert_eq!(ids[2], id_old, "oldest archive last");

        for id in [&id_old, &member_new, &tank.to_string()] {
            let _: () = aconn.del(id).await.unwrap();
        }
    }

    /// A member folded into a Tankoubon comes back as its tank, never as a second standalone row
    /// for the same content; a tank that matched only through members says which.
    #[test]
    fn fold_tanks_puts_a_member_behind_its_tank() {
        let member = "f".repeat(40);
        let loose = "a".repeat(40);
        let tank = "TANK_1785750099".to_string();
        let view = TankView {
            tanks: vec![tank.clone()],
            members: HashMap::from([(tank.clone(), vec![member.clone()])]),
            folded: HashSet::from([member.clone()]),
        };

        let matched: HashSet<String> = [member.clone(), tank.clone(), loose.clone()].into();
        let (out, reasons) = fold_tanks(&view, matched);
        assert_eq!(out, HashSet::from([tank.clone(), loose.clone()]));
        // The tank matched by itself (an empty query matches everything): no "through its
        // volumes" note.
        assert!(!reasons.contains_key(&tank));

        // Only the member matched: the tank comes in through it, and says so.
        let (out, reasons) = fold_tanks(&view, HashSet::from([member.clone()]));
        assert!(out.contains(&tank));
        assert_eq!(
            reasons.get(&tank).map(|v| v.as_slice()),
            Some([member.clone()].as_slice())
        );
    }

    /// A Tankoubon's own `lastreadtime` (score -10 metadata member) must win over the MAX across
    /// its members, and a record without one must still fall back to that MAX — otherwise every
    /// tank written before the field existed would suddenly drop out of "recently read".
    #[tokio::test]
    async fn tank_lastread_prefers_its_own_timestamp_over_its_members() {
        let Some((archive_pool, _search_pool, _bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let mut conn = archive_pool.get().await.unwrap();
        let member = "e".repeat(40);
        let tank = "TANK_1785750098";
        let _: () = conn.hset(&member, "lastreadtime", 100_u64).await.unwrap();
        let _: () = conn
            .zadd_multiple(tank, &[(1, member.as_str())])
            .await
            .unwrap();

        assert_eq!(
            tank_lastread_value(&mut conn, tank).await,
            100,
            "with no own timestamp the newest member stands in"
        );

        let _: () = conn
            .zadd_multiple(tank, &[(-10, "lastreadtime_300")])
            .await
            .unwrap();
        assert_eq!(
            tank_lastread_value(&mut conn, tank).await,
            300,
            "the tank's own timestamp wins"
        );

        let _: () = conn.del(tank).await.unwrap();
        let _: () = conn.del(&member).await.unwrap();
    }

    /// Spec 025: an archive in the pending set is absent from every search shape — admin grouped
    /// and ungrouped, and the guest-scoped grouped search whose `extend` used to re-admit it — and
    /// a tank whose only matching member is pending does not appear either. Removing it from the
    /// set makes it findable on the very next query.
    #[tokio::test]
    async fn pending_archives_are_hidden_from_every_search_shape() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        // The pending set is one shared key; `lanrurugi-api`'s visibility tests take this lock too.
        let lock = lanrurugi_storage::test_support::RedisTestLock::acquire(
            &archive_pool,
            "pending_visibility",
        )
        .await;
        let eq = test_eq();
        let mut aconn = archive_pool.get().await.unwrap();

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tag = format!("artist:pendgate{nonce}");
        let pending = format!("{:0>40}", format!("{nonce}a"));
        let published = format!("{:0>40}", format!("{nonce}b"));
        let tank = format!("TANK_{:0>10}", nonce % 10_000_000_000);
        for id in [&pending, &published] {
            let _: () = aconn.hset(id, "tags", stored(&tag)).await.unwrap();
            crate::indexer::index_new_archive(&search_pool, &eq, id, "pending gate")
                .await
                .unwrap();
            crate::indexer::update_tag_indexes(&search_pool, &eq, id, "", &tag)
                .await
                .unwrap();
        }
        // The pending archive is folded into a tank; the published one stands alone.
        let _: () = aconn
            .zadd_multiple(&tank, &[(1, pending.as_str())])
            .await
            .unwrap();
        let _: () = aconn.sadd(PENDING_VISIBILITY_SET, &pending).await.unwrap();

        let scope: HashSet<lanrurugi_core::ids::ArchiveId> = [&pending, &published]
            .into_iter()
            .map(|id| lanrurugi_core::ids::ArchiveId(id.clone()))
            .collect();
        let shapes = [
            ("admin grouped", true, None),
            ("admin ungrouped", false, None),
            ("guest grouped", true, Some(scope.clone())),
            ("guest ungrouped", false, Some(scope.clone())),
        ];
        for (label, groupby_tanks, restrict) in &shapes {
            let params = SearchParams {
                filter: tag.clone(),
                groupby_tanks: *groupby_tanks,
                restrict_to_archive_ids: restrict.clone(),
                ..Default::default()
            };
            let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap();
            assert_eq!(result.ids, vec![published.clone()], "{label}");
            assert!(
                result
                    .member_matches
                    .values()
                    .all(|m| !m.contains(&pending)),
                "{label}: a pending member leaked into a tank card"
            );
        }
        assert!(
            search_exists(&archive_pool, &search_pool, &eq, &bookmarks, &tag, "UTC")
                .await
                .unwrap(),
            "the published archive still answers an existence check"
        );

        let _: () = aconn.srem(PENDING_VISIBILITY_SET, &pending).await.unwrap();
        let params = SearchParams {
            filter: tag.clone(),
            groupby_tanks: false,
            ..Default::default()
        };
        let mut ids = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
            .await
            .unwrap()
            .ids;
        ids.sort();
        let mut expected = vec![pending.clone(), published.clone()];
        expected.sort();
        assert_eq!(ids, expected, "published on the next query");

        for id in [&pending, &published, &tank] {
            let _: () = aconn.del(id).await.unwrap();
        }
        lock.release().await;
    }

    /// `source_equivalences`: e-hentai's two front ends are one site by default, so a Chaika or
    /// e-hentai source tag is found by either hostname, with the scheme variants still applied.
    #[test]
    fn source_equivalence_maps_hosts_without_touching_the_path() {
        let groups = default_source_equivalences();
        let variants = tag_index_variants("source:e-hentai.org/g/637474/02981a1399", &groups);
        assert!(variants.contains(&"source:exhentai.org/g/637474/02981a1399".to_string()));
        assert!(variants.contains(&"source:https://e-hentai.org/g/637474/02981a1399".to_string()));

        // And the other direction, for an archive that stored the exhentai front end.
        let variants = tag_index_variants("source:exhentai.org/g/1/abc", &groups);
        assert!(variants.contains(&"source:e-hentai.org/g/1/abc".to_string()));

        // A URL copied from the address bar usually ends with `/`; both the scheme and host
        // equivalence still have to find the tag stored without it.
        let copied =
            tag_index_variants("source:https://e-hentai.org/g/637474/02981a1399/", &groups);
        assert!(copied.contains(&"source:exhentai.org/g/637474/02981a1399".to_string()));

        // `http://` and `https://` are the same tag, and a pasted scheme may be upper-case.
        let plain = tag_index_variants("source:E-Hentai.org/g/1/abc", &groups);
        assert!(plain
            .iter()
            .any(|variant| variant.eq_ignore_ascii_case("source:http://e-hentai.org/g/1/abc")));
        assert!(plain
            .iter()
            .any(|variant| variant.eq_ignore_ascii_case("source:https://e-hentai.org/g/1/abc")));
    }

    #[test]
    fn a_literal_group_may_hold_more_than_two_hosts() {
        let groups = vec![vec![
            "g.e-hentai.org".to_string(),
            "g.exhentai.org".to_string(),
            "e-hentai.org".to_string(),
            "exhentai.org".to_string(),
        ]];
        let variants = tag_index_variants("source:g.e-hentai.org/g/1/abc", &groups);
        for host in ["g.exhentai.org", "e-hentai.org", "exhentai.org"] {
            assert!(
                variants.contains(&format!("source:{host}/g/1/abc")),
                "missing {host} in {variants:?}"
            );
        }
    }

    #[test]
    fn wildcard_equivalence_keeps_the_same_subdomain_prefix() {
        let groups = vec![vec!["*.a.com".to_string(), "*.b.com".to_string()]];

        let variants = tag_index_variants("source:sub1.a.com/g/1/abc", &groups);
        assert!(variants.contains(&"source:sub1.b.com/g/1/abc".to_string()));
        assert!(!variants
            .iter()
            .any(|variant| variant.contains("sub2.b.com")));

        // A deeper subdomain keeps its whole prefix rather than collapsing to one label.
        let deep = tag_index_variants("source:x.y.a.com/g/1", &groups);
        assert!(deep.contains(&"source:x.y.b.com/g/1".to_string()));

        // `*.a.com` does not cover the apex, so `a.com` maps to nothing.
        let apex = tag_index_variants("source:a.com/g/1", &groups);
        assert!(!apex.iter().any(|variant| variant.contains("b.com")));
    }

    #[test]
    fn literal_equivalence_does_not_cross_into_subdomains() {
        let groups = vec![vec!["a.com".to_string(), "b.com".to_string()]];
        assert!(tag_index_variants("source:a.com/g/1", &groups)
            .contains(&"source:b.com/g/1".to_string()));
        // A literal entry is exactly one host; its subdomains are not implicitly equivalent.
        let sub = tag_index_variants("source:sub.a.com/g/1", &groups);
        assert!(!sub.iter().any(|variant| variant.contains("b.com")));
    }

    #[test]
    fn only_source_tags_are_expanded() {
        let groups = default_source_equivalences();
        assert_eq!(
            tag_index_variants("artist:someone", &groups),
            vec!["artist:someone".to_string()]
        );
    }

    #[tokio::test]
    async fn a_bare_term_and_the_summary_field_both_match_the_summary() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let eq = test_eq();
        let id = "c".repeat(40);
        let summary = "A long farewell in the rain";
        let mut aconn = archive_pool.get().await.unwrap();
        let _: () = aconn
            .hset_multiple(
                &id,
                &[
                    ("title", "Quiet Shelf"),
                    ("tags", stored("artist:bob").as_str()),
                    ("summary", summary),
                    ("pagecount", "10"),
                    ("progress", "0"),
                ],
            )
            .await
            .unwrap();
        crate::indexer::index_new_archive(&search_pool, &eq, &id, "Quiet Shelf")
            .await
            .unwrap();
        crate::indexer::update_summary_index(&search_pool, &eq, &id, "", summary)
            .await
            .unwrap();

        for (filter, expected) in [
            // A word only the summary carries is found by a bare term — the whole point of
            // indexing it.
            ("farewell", true),
            // ... and `summary:` reaches the same text without the tag/title halves.
            ("summary:farewell", true),
            // Scoping still works the other way: the word is not in the title, so `title:` misses.
            ("title:farewell", false),
            // Negation reads the same index, so it excludes the archive.
            ("-summary:farewell", false),
        ] {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks: true,
                ..Default::default()
            };
            let found = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap()
                .ids
                .contains(&id);
            assert_eq!(found, expected, "filter {filter:?}");
        }

        let _: () = aconn.del(&id).await.unwrap();
        // Full teardown through the indexer's own delete path: other tests share this Redis and
        // assert on exact result sets, so a leftover title member or tag set would break them.
        crate::indexer::remove_archive_index(&search_pool, &eq, &id, "Quiet Shelf", "artist:bob")
            .await
            .unwrap();
        crate::indexer::remove_summary_index(&search_pool, &eq, &id, summary)
            .await
            .unwrap();
        let mut sconn = search_pool.get().await.unwrap();
        let _: () = sconn.del("INDEX_artist:bob").await.unwrap();
    }

    #[tokio::test]
    async fn finds_archive_by_tag_and_respects_negation() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let eq = test_eq();
        let id_a = "1".repeat(40);
        let id_b = "2".repeat(40);

        let mut aconn = archive_pool.get().await.unwrap();
        let _: () = aconn
            .hset_multiple(
                &id_a,
                &[
                    ("tags", stored("artist:jane").as_str()),
                    ("pagecount", "10"),
                    ("progress", "0"),
                ],
            )
            .await
            .unwrap();
        let _: () = aconn
            .hset_multiple(
                &id_b,
                &[
                    ("tags", stored("artist:bob").as_str()),
                    ("pagecount", "10"),
                    ("progress", "0"),
                ],
            )
            .await
            .unwrap();

        crate::indexer::index_new_archive(&search_pool, &eq, &id_a, "Book A")
            .await
            .unwrap();
        crate::indexer::index_new_archive(&search_pool, &eq, &id_b, "Book B")
            .await
            .unwrap();
        crate::indexer::update_tag_indexes(&search_pool, &eq, &id_a, "", "artist:jane")
            .await
            .unwrap();
        crate::indexer::update_tag_indexes(&search_pool, &eq, &id_b, "", "artist:bob")
            .await
            .unwrap();

        let params = SearchParams {
            filter: "artist:jane".to_string(),
            groupby_tanks: true,
            ..Default::default()
        };
        let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
            .await
            .unwrap();
        assert_eq!(result.ids, vec![id_a.clone()]);

        let neg_params = SearchParams {
            filter: "-artist:jane".to_string(),
            groupby_tanks: true,
            ..Default::default()
        };
        let neg_result = search(&archive_pool, &search_pool, &eq, &bookmarks, &neg_params)
            .await
            .unwrap();
        assert!(neg_result.ids.contains(&id_b));
        assert!(!neg_result.ids.contains(&id_a));

        for id in [&id_a, &id_b] {
            let _: () = aconn.del(id).await.unwrap();
        }
        let mut sconn = search_pool.get().await.unwrap();
        let _: () = sconn.del("INDEX_artist:jane").await.unwrap();
        let _: () = sconn.del("INDEX_artist:bob").await.unwrap();
        // `srem` this test's own ids, not `del` the whole set — `UNTAGGED_KEY`/`NEW_KEY` are shared across every test in this file (and `indexer.rs`'s own
        // tests, same DB3), and `cargo test` runs `#[tokio::test]`s concurrently by default. A
        // wholesale `del` here could wipe another concurrently-running test's just-written
        // membership out from under it — a real, observed flake (issue #86), not hypothetical.
        for id in [&id_a, &id_b] {
            let _: () = sconn.srem(UNTAGGED_KEY, id).await.unwrap();
            let _: () = sconn.srem(NEW_KEY, id).await.unwrap();
        }
        let _: () = sconn
            .zrem(
                TITLES_KEY,
                vec![
                    "book a\0".to_string() + &id_a,
                    "book b\0".to_string() + &id_b,
                ],
            )
            .await
            .unwrap();
    }

    /// A `source:` value pasted straight out of the address bar (`source:https://…`) and the bare
    /// host path must select the same archive, whichever spelling the archive was *indexed* under:
    /// `ehentai.ts` stores the bare form, ComicInfo's `<Web>`/FAKKU keep the scheme. Scoped to this
    /// test's own two archives because the file's other tests share the same Redis.
    #[tokio::test]
    async fn source_tag_matches_with_or_without_a_url_scheme() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let eq = test_eq();
        let id_a = "a".repeat(40);
        let id_b = "b".repeat(40);
        let bare = "source:e-hentai.org/g/2752616/b4cdde17d1";
        let scheme = "source:https://fakku.net/g/12345";

        let mut aconn = archive_pool.get().await.unwrap();
        for (id, tag, title) in [
            (&id_a, bare, "source scheme a"),
            (&id_b, scheme, "source scheme b"),
        ] {
            let _: () = aconn
                .hset_multiple(
                    id,
                    &[
                        ("tags", stored(tag).as_str()),
                        ("pagecount", "1"),
                        ("progress", "0"),
                    ],
                )
                .await
                .unwrap();
            crate::indexer::index_new_archive(&search_pool, &eq, id, title)
                .await
                .unwrap();
            crate::indexer::update_tag_indexes(&search_pool, &eq, id, "", tag)
                .await
                .unwrap();
        }

        let scope: HashSet<lanrurugi_core::ids::ArchiveId> = [&id_a, &id_b]
            .into_iter()
            .map(|id| lanrurugi_core::ids::ArchiveId(id.clone()))
            .collect();
        for (filter, expected) in [
            ("source:https://e-hentai.org/g/2752616/b4cdde17d1", &id_a),
            (bare, &id_a),
            ("source:fakku.net/g/12345", &id_b),
            (scheme, &id_b),
            // The default equivalence group pairs the two e-hentai front ends, so either host
            // finds the tag stored under the other one — including a URL copied with `https://`
            // and a trailing slash.
            ("source:exhentai.org/g/2752616/b4cdde17d1", &id_a),
            ("source:https://exhentai.org/g/2752616/b4cdde17d1/", &id_a),
        ] {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks: true,
                restrict_to_archive_ids: Some(scope.clone()),
                ..Default::default()
            };
            let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap();
            assert_eq!(result.ids, vec![expected.clone()], "filter {filter:?}");
        }

        for id in [&id_a, &id_b] {
            let _: () = aconn.del(id).await.unwrap();
        }
        let mut sconn = search_pool.get().await.unwrap();
        for tag in [bare, scheme] {
            let _: () = sconn.del(format!("INDEX_{tag}")).await.unwrap();
        }
        for id in [&id_a, &id_b] {
            let _: () = sconn.srem(UNTAGGED_KEY, id).await.unwrap();
            let _: () = sconn.srem(NEW_KEY, id).await.unwrap();
        }
        let _: () = sconn
            .zrem(
                TITLES_KEY,
                vec![
                    "source scheme a\0".to_string() + &id_a,
                    "source scheme b\0".to_string() + &id_b,
                ],
            )
            .await
            .unwrap();
    }

    /// `source:*.example.com` is a glob over the host half of a stored tag: it must find
    /// `source:sub.example.com/...` without also demanding the apex. The shared-scan fast path
    /// expresses its variants as literal `starts_with` prefixes, which a `*` can never satisfy —
    /// that turned these queries into silent zero results. This pins the glob fallback.
    #[tokio::test]
    async fn wildcard_source_tag_matches_subdomains() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let eq = test_eq();
        let id_c = "c".repeat(40);
        let id_d = "d".repeat(40);
        let id_e = "e".repeat(40);
        let id_f = "f".repeat(40);
        let id_g = "g".repeat(40);
        let chaika = "source:panda.chaika.moe/archive/65070";
        let eht = "source:www.e-hentai.org/g/1/abc";
        let apex = "source:e-hentai.org/g/2/def";
        let ex_sub = "source:g.exhentai.org/g/4/ghi";
        let ex_apex = "source:exhentai.org/g/5/jkl";

        let mut aconn = archive_pool.get().await.unwrap();
        for (id, tag, title) in [
            (&id_c, chaika, "wildcard source chaika"),
            (&id_d, eht, "wildcard source eht"),
            (&id_e, apex, "wildcard source apex"),
            (&id_f, ex_sub, "wildcard source ex sub"),
            (&id_g, ex_apex, "wildcard source ex apex"),
        ] {
            let _: () = aconn
                .hset_multiple(
                    id,
                    &[
                        ("tags", stored(tag).as_str()),
                        ("pagecount", "1"),
                        ("progress", "0"),
                    ],
                )
                .await
                .unwrap();
            crate::indexer::index_new_archive(&search_pool, &eq, id, title)
                .await
                .unwrap();
            crate::indexer::update_tag_indexes(&search_pool, &eq, id, "", tag)
                .await
                .unwrap();
        }

        let scope: HashSet<lanrurugi_core::ids::ArchiveId> = [&id_c, &id_d, &id_e, &id_f, &id_g]
            .into_iter()
            .map(|id| lanrurugi_core::ids::ArchiveId(id.clone()))
            .collect();
        for (filter, expected) in [
            ("source:*.chaika.moe", &id_c),
            ("source:*.e-hentai.org/g/1/abc", &id_d),
            ("source:https://*.e-hentai.org/g/1/abc", &id_d),
            // The apex is part of "any host under this domain", and plugins store it bare.
            ("source:*.e-hentai.org/g/2/def", &id_e),
            // The default equivalence group also answers wildcard queries: subdomains map to the
            // equivalent host's subdomains, and its apex is included the same way.
            ("source:*.e-hentai.org/g/4/ghi", &id_f),
            ("source:*.e-hentai.org/g/5/jkl", &id_g),
        ] {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks: true,
                restrict_to_archive_ids: Some(scope.clone()),
                ..Default::default()
            };
            let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap();
            assert_eq!(result.ids, vec![expected.clone()], "filter {filter:?}");
        }

        for id in [&id_c, &id_d, &id_e, &id_f, &id_g] {
            let _: () = aconn.del(id).await.unwrap();
        }
        let mut sconn = search_pool.get().await.unwrap();
        for tag in [chaika, eht, apex, ex_sub, ex_apex] {
            let _: () = sconn.del(format!("INDEX_{tag}")).await.unwrap();
        }
        for id in [&id_c, &id_d, &id_e, &id_f, &id_g] {
            let _: () = sconn.srem(UNTAGGED_KEY, id).await.unwrap();
            let _: () = sconn.srem(NEW_KEY, id).await.unwrap();
        }
        let _: () = sconn
            .zrem(
                TITLES_KEY,
                vec![
                    "wildcard source chaika\0".to_string() + &id_c,
                    "wildcard source eht\0".to_string() + &id_d,
                    "wildcard source apex\0".to_string() + &id_e,
                    "wildcard source ex sub\0".to_string() + &id_f,
                    "wildcard source ex apex\0".to_string() + &id_g,
                ],
            )
            .await
            .unwrap();
    }

    /// The new progress filters end to end, through the real `search()` entry point: a whole band
    /// in one token (`read:40-50`, both spellings), and `is:reading`'s own definition — started but
    /// not yet "completed" (the same >85% threshold `is:completed` uses), so the three `is:` states
    /// partition the library rather than overlapping.
    #[tokio::test]
    async fn progress_range_and_is_reading_filters_select_the_right_archives() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let eq = test_eq();
        let mut aconn = archive_pool.get().await.unwrap();

        // (id, progress, furthest page, pagecount)
        let cases: [(&str, u32, u32, u32); 5] = [
            ("1", 0, 0, 100),     // unread
            ("2", 10, 10, 100),   // started
            ("3", 45, 45, 100),   // mid — inside the 40-50 band
            ("4", 100, 100, 100), // finished
            ("5", 1, 100, 100),   // finished, then reset to page 1
        ];
        let mut ids = Vec::new();
        for (suffix, progress, furthest, pagecount) in cases {
            let id = format!("progress-filter-{suffix}").repeat(3)[..40].to_string();
            let _: () = aconn
                .hset_multiple(
                    &id,
                    &[
                        ("tags", stored(format!("artist:progresstest{suffix}"))),
                        ("pagecount", pagecount.to_string()),
                        ("progress", progress.to_string()),
                        ("furthest_page", furthest.to_string()),
                    ],
                )
                .await
                .unwrap();
            crate::indexer::index_new_archive(
                &search_pool,
                &eq,
                &id,
                &format!("progress {suffix}"),
            )
            .await
            .unwrap();
            crate::indexer::update_tag_indexes(
                &search_pool,
                &eq,
                &id,
                "",
                &format!("artist:progresstest{suffix}"),
            )
            .await
            .unwrap();
            ids.push(id);
        }
        let (unread, started, mid, finished, reread) =
            (&ids[0], &ids[1], &ids[2], &ids[3], &ids[4]);
        let scope: HashSet<lanrurugi_core::ids::ArchiveId> = ids
            .iter()
            .map(|id| lanrurugi_core::ids::ArchiveId(id.clone()))
            .collect();

        // A nested `async fn` rather than a closure: the future has to borrow the pools, which an
        // `async move` closure would have to clone (`Equivalence` is deliberately not `Clone`).
        // Scoped to this test's own four archives: the file's other tests write into the same
        // Redis concurrently, and an unscoped `is:reading` legitimately also matches whatever
        // halfway-read archive one of them just created.
        async fn run(
            archive_pool: &deadpool_redis::Pool,
            search_pool: &deadpool_redis::Pool,
            eq: &Equivalence,
            bookmarks: &lanrurugi_storage::bookmarks::BookmarksRepository,
            scope: &HashSet<lanrurugi_core::ids::ArchiveId>,
            filter: &str,
        ) -> Vec<String> {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks: true,
                restrict_to_archive_ids: Some(scope.clone()),
                ..Default::default()
            };
            let mut result = search(archive_pool, search_pool, eq, bookmarks, &params)
                .await
                .unwrap();
            result.ids.sort();
            result.ids
        }
        // Called directly at each site rather than through a closure: a closure returning the
        // borrowed future trips a lifetime error, and spelling the arguments out is clearer anyway.

        let band = run(
            &archive_pool,
            &search_pool,
            &eq,
            &bookmarks,
            &scope,
            "read:40-50",
        )
        .await;
        assert_eq!(
            band,
            vec![mid.clone()],
            "the 40-50% band holds exactly the 45% archive"
        );
        // Every spelling agrees.
        for filter in [
            "read:40-50",
            "progress:40-50",
            "progress:40%-50%",
            "read:40*-50*",
        ] {
            assert_eq!(
                run(&archive_pool, &search_pool, &eq, &bookmarks, &scope, filter).await,
                band,
                "{filter} should select the same archive"
            );
        }

        let mut reading = run(
            &archive_pool,
            &search_pool,
            &eq,
            &bookmarks,
            &scope,
            "is:reading",
        )
        .await;
        reading.sort();
        let mut expected = vec![started.clone(), mid.clone()];
        expected.sort();
        assert_eq!(
            reading, expected,
            "is:reading is everything started but not completed"
        );
        assert_eq!(
            run(
                &archive_pool,
                &search_pool,
                &eq,
                &bookmarks,
                &scope,
                "is:unread"
            )
            .await,
            vec![unread.clone()]
        );
        let mut completed = vec![finished.clone(), reread.clone()];
        completed.sort();
        assert_eq!(
            run(
                &archive_pool,
                &search_pool,
                &eq,
                &bookmarks,
                &scope,
                "is:completed"
            )
            .await,
            completed,
            "a re-read keeps counting as completed"
        );
        assert_eq!(
            run(
                &archive_pool,
                &search_pool,
                &eq,
                &bookmarks,
                &scope,
                "is:rereading"
            )
            .await,
            vec![reread.clone()]
        );
        let mut in_progress = vec![started.clone(), mid.clone(), reread.clone()];
        in_progress.sort();
        assert_eq!(
            run(
                &archive_pool,
                &search_pool,
                &eq,
                &bookmarks,
                &scope,
                "is:inprogress"
            )
            .await,
            in_progress,
            "is:inprogress is reading plus rereading"
        );

        // Cleanup, per-archive and targeted (the file's other tests share this Redis).
        for id in &ids {
            let _: () = aconn.del(id).await.unwrap();
        }
    }

    /// 007-guest-restricted-access: `restrict_to_archive_ids` narrows the candidate set exactly
    /// like `category`/`untaggedonly`/`tankonly` already do — `None` is a no-op, an empty `Some`
    /// set excludes everything (never conflated with `None`, per the field's own doc comment), and
    /// a non-empty set narrows correctly alongside an active keyword filter.
    #[tokio::test]
    async fn restrict_to_archive_ids_narrows_the_candidate_set() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let eq = test_eq();
        // NOT a single-character-repeated id (`"3".repeat(40)`, `"f".repeat(40)`, ...) — this
        // whole module (and `indexer.rs` in the same crate, sharing the same CI Redis instance/DB
        // via `test_pools()`'s fixed `LANRURUGI_TEST_REDIS_URL`) already has a same-shaped test for
        // nearly every single character 0-9/a-g, and CI runs tests in parallel against one shared
        // Redis unlike the local dev container's own per-invocation instance. Confirmed live
        // twice, 2026-08-27: first `"3".repeat(40)` collided with
        // `multi_word_tag_value_is_findable_...` elsewhere in this file, then `"f".repeat(40)`
        // (picked specifically to dodge that) turned out to *also* collide with
        // `indexer.rs::new_archive_lands_in_untagged_new_and_ungrouped_sets`'s own `"f".repeat(40)`
        // — the two raced on shared search-side sets, intermittently removing `id_a` from the
        // candidate set between this test's two assertions. A real (non-repeated) hex string exhausts the "single digit repeated"
        // collision space this module and its sibling have been drawing from entirely.
        let id_a = "f00dfeed".repeat(5);
        let id_b = "deadbeef".repeat(5);

        let mut aconn = archive_pool.get().await.unwrap();
        for (id, title) in [(&id_a, "Book A"), (&id_b, "Book B")] {
            let _: () = aconn
                .hset_multiple(
                    id,
                    &[
                        ("tags", stored("").as_str()),
                        ("pagecount", "10"),
                        ("progress", "0"),
                    ],
                )
                .await
                .unwrap();
            crate::indexer::index_new_archive(&search_pool, &eq, id, title)
                .await
                .unwrap();
        }

        // `None` — no restriction — both archives are candidates.
        let unrestricted = SearchParams {
            groupby_tanks: true,
            ..Default::default()
        };
        let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &unrestricted)
            .await
            .unwrap();
        assert!(result.ids.contains(&id_a));
        assert!(result.ids.contains(&id_b));

        // `Some({id_a})` — only id_a is in scope, even though id_b would otherwise match too.
        let scoped = SearchParams {
            groupby_tanks: true,
            restrict_to_archive_ids: Some([ArchiveId(id_a.clone())].into_iter().collect()),
            ..Default::default()
        };
        let scoped_result = search(&archive_pool, &search_pool, &eq, &bookmarks, &scoped)
            .await
            .unwrap();
        assert!(scoped_result.ids.contains(&id_a));
        assert!(!scoped_result.ids.contains(&id_b));

        // `Some({})` — an empty scope excludes everything, not treated the same as `None`.
        let empty_scope = SearchParams {
            groupby_tanks: true,
            restrict_to_archive_ids: Some(HashSet::new()),
            ..Default::default()
        };
        let empty_result = search(&archive_pool, &search_pool, &eq, &bookmarks, &empty_scope)
            .await
            .unwrap();
        assert!(!empty_result.ids.contains(&id_a));
        assert!(!empty_result.ids.contains(&id_b));

        for id in [&id_a, &id_b] {
            let _: () = aconn.del(id).await.unwrap();
        }
        let mut sconn = search_pool.get().await.unwrap();
        for id in [&id_a, &id_b] {
            let _: () = sconn.srem(UNTAGGED_KEY, id).await.unwrap();
            let _: () = sconn.srem(NEW_KEY, id).await.unwrap();
        }
        let _: () = sconn
            .zrem(
                TITLES_KEY,
                vec![
                    "book a\0".to_string() + &id_a,
                    "book b\0".to_string() + &id_b,
                ],
            )
            .await
            .unwrap();
    }

    // Issue #59, end-to-end (not just token-level, unlike grammar.rs's own tests): a real archive
    // with a genuinely multi-word tag value, searched via both accepted quoting spellings plus a
    // second, space-separated ANDed term — through the actual `search()` entry point, hitting real
    // Redis indexes, the same way a live request does.
    #[tokio::test]
    async fn multi_word_tag_value_is_findable_both_quoted_forms_and_ands_with_a_second_term() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let eq = test_eq();
        let id = "3".repeat(40);
        let tags = "female:huge breasts,female:milf";

        let mut aconn = archive_pool.get().await.unwrap();
        let _: () = aconn
            .hset_multiple(
                &id,
                &[
                    ("tags", stored(tags).as_str()),
                    ("pagecount", "10"),
                    ("progress", "0"),
                ],
            )
            .await
            .unwrap();

        crate::indexer::index_new_archive(&search_pool, &eq, &id, "Book C")
            .await
            .unwrap();
        crate::indexer::update_tag_indexes(&search_pool, &eq, &id, "", tags)
            .await
            .unwrap();

        for filter in [
            // Whole-token quote form.
            "\"female:huge breasts\"",
            // Value-only quote form (e-hentai's own literal syntax).
            "female:\"huge breasts\"",
            // Space-separated AND with a second, unquoted single-word term — the exact shape of
            // the originally-reported bug (`female:huge breasts female:milf` returning 0).
            "female:\"huge breasts\" female:milf",
        ] {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks: true,
                ..Default::default()
            };
            let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap();
            assert_eq!(
                result.ids,
                vec![id.clone()],
                "filter {filter:?} should match"
            );
        }

        // Deliberately NOT asserted here: "the unquoted form finds nothing". That was the
        // original claim, but it's false for *this* fixture specifically — `female:huge breasts`
        // splits into `female:huge` and `breasts`, and both fragments independently re-match the
        // very same tag they were cut from (`female:huge` prefix-globs `INDEX_female:huge
        // breasts*`; `breasts` substring-fuzzy-matches the same tag text), so the AND of the two
        // still finds this archive — not a coincidence of leftover data, an unavoidable structural
        // property of any fixture whose multi-word value contains its own prefix/substring as a
        // token boundary. (A local run against the host's own persistent test Redis happened to
        // "pass" this assertion — an artifact of unrelated pre-existing data in `filtered`'s scope
        // masking the real logic, not evidence the assertion was ever correct; CI's clean-slate
        // Redis exposed it immediately.) Space genuinely being a token delimiter now is already
        // covered without this trap by grammar.rs's own `space_separates_tokens_like_comma`
        // (token-level, no shared-substring fixture involved).

        // Negation (`-`) combined with the value-only quote form — still excludes the archive it
        // matches, same as any other token, whether quoted or not.
        let negated_params = SearchParams {
            filter: "-female:\"huge breasts\"".to_string(),
            groupby_tanks: true,
            ..Default::default()
        };
        let negated_result = search(
            &archive_pool,
            &search_pool,
            &eq,
            &bookmarks,
            &negated_params,
        )
        .await
        .unwrap();
        assert!(!negated_result.ids.contains(&id));

        let _: () = aconn.del(&id).await.unwrap();
        let mut sconn = search_pool.get().await.unwrap();
        let _: () = sconn.del("INDEX_female:huge breasts").await.unwrap();
        let _: () = sconn.del("INDEX_female:milf").await.unwrap();
        // `srem` this test's own id, not `del` the whole set — see the sibling test above (issue
        // #86) for why a wholesale `del` on a set shared across concurrently-running tests is a
        // real flake, not just a theoretical one.
        let _: () = sconn.srem(UNTAGGED_KEY, &id).await.unwrap();
        let _: () = sconn.srem(NEW_KEY, &id).await.unwrap();
        let _: () = sconn
            .zrem(TITLES_KEY, "book c\0".to_string() + &id)
            .await
            .unwrap();
    }

    // A quoted multi-word query is a *title/phrase* lookup for most real uses ("find the work
    // called Tari Tari"), and real titles here are shaped `[circle] Title [DL版]` — so the phrase
    // sits in the middle of the title, never as the whole of it. Legacy's `"<title>\0id"`-with-a-
    // trailing-`\0` pattern only ever matched a title *equal* to the quoted string, which made
    // quoting return nothing for exactly this case (verified live: `"pink album"` → 0 against a
    // title stored as `[新堂エル] the pink album [dl版]`, while the bare `pink album` → 1). The
    // canonical branch now matches on "title contains the phrase" for both exact and fuzzy tokens,
    // while the tag half of an exact token still goes through the literal `INDEX_<tag>` key.
    #[tokio::test]
    async fn quoted_phrase_matches_a_title_that_only_contains_it_mid_string() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let eq = test_eq();
        let id = "7".repeat(40);
        // Deliberately no tag containing the phrase, so a match can only come from the title.
        let tags = "artist:jane";

        let mut aconn = archive_pool.get().await.unwrap();
        let _: () = aconn
            .hset_multiple(
                &id,
                &[
                    ("tags", stored(tags).as_str()),
                    ("pagecount", "10"),
                    ("progress", "0"),
                ],
            )
            .await
            .unwrap();

        crate::indexer::index_new_archive(&search_pool, &eq, &id, "[circle] Tari Tari [DL版]")
            .await
            .unwrap();
        crate::indexer::update_tag_indexes(&search_pool, &eq, &id, "", tags)
            .await
            .unwrap();

        for filter in [
            // The phrase, quoted — the case legacy returned nothing for.
            "\"tari tari\"",
            // Same phrase via the `$` spelling, which is the same token as far as the parser is
            // concerned.
            "tari tari$",
            // And the plain AND spelling keeps working (it matched before this change too).
            "tari tari",
        ] {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks: true,
                ..Default::default()
            };
            let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap();
            assert_eq!(
                result.ids,
                vec![id.clone()],
                "filter {filter:?} should match the mid-title phrase"
            );
        }

        // A quoted phrase that is not present must still not match — "contains" is not "matches
        // loosely".
        let params = SearchParams {
            filter: "\"tari tokoyo\"".to_string(),
            groupby_tanks: true,
            ..Default::default()
        };
        let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
            .await
            .unwrap();
        assert!(result.ids.is_empty());

        let _: () = aconn.del(&id).await.unwrap();
        // `remove_archive_index` builds the title members with the same helpers the indexer wrote
        // them with, so this test can't drift on the folded form of `[circle] Tari Tari [DL版]`.
        crate::indexer::remove_archive_index(
            &search_pool,
            &eq,
            &id,
            "[circle] Tari Tari [DL版]",
            tags,
        )
        .await
        .unwrap();
    }

    // `parse_rating_filter` is a pure function — no Redis needed, unlike the `token_matches`-level
    // integration tests above.
    #[tokio::test]
    async fn canonical_folding_makes_cn_jp_kana_and_latin_variants_findable() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let eq = test_eq();
        let mut aconn = archive_pool.get().await.unwrap();

        let id_jp = "a1".repeat(20);
        let id_cn = "f3".repeat(20); // not "b1": the `id_old` test above uses it in the same DB
        let id_half = "c1".repeat(20);
        let id_latin = "d1".repeat(20);

        for (id, title, tags) in [
            (&id_jp, "龍が如く", "series:龍が如く"),
            (&id_cn, "龙与虎", "series:龙与虎"),
            (&id_half, "スーパー", "series:スーパー"),
            (&id_latin, "MAR", "series:MAR"),
        ] {
            let _: () = aconn
                .hset_multiple(
                    id,
                    &[
                        ("tags", stored(tags).as_str()),
                        ("pagecount", "10"),
                        ("progress", "0"),
                    ],
                )
                .await
                .unwrap();
            crate::indexer::index_new_archive(&search_pool, &eq, id, title)
                .await
                .unwrap();
            crate::indexer::update_tag_indexes(&search_pool, &eq, id, "", tags)
                .await
                .unwrap();
        }

        for (filter, expected) in [
            ("series:龙が如く", &id_jp),
            ("series:龍が如く", &id_jp),
            ("series:ｽｰﾊﾟｰ", &id_half),
            ("series:MÄR", &id_latin),
            ("龙*", &id_cn),
        ] {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks: true,
                ..Default::default()
            };
            let result = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap();
            assert!(
                result.ids.contains(expected),
                "filter {filter:?} should match {expected:?}, got {:?}",
                result.ids
            );
        }

        for id in [&id_jp, &id_cn, &id_half, &id_latin] {
            let _: () = aconn.del(id).await.unwrap();
        }
        let mut sconn = search_pool.get().await.unwrap();
        for id in [&id_jp, &id_cn, &id_half, &id_latin] {
            let _: () = sconn.srem(UNTAGGED_KEY, id).await.unwrap();
            let _: () = sconn.srem(NEW_KEY, id).await.unwrap();
        }
        // Remove this test's own canonical indexes (folded tag keys + both title zsets).
        for key in [
            "INDEX_series:龙が如く",
            "INDEX_series:龙与虎",
            "INDEX_series:すーぱー",
            "INDEX_series:MAR",
        ] {
            let _: () = sconn.del(key).await.unwrap();
        }
        for (title, id) in [
            ("龍が如く", &id_jp),
            ("龙与虎", &id_cn),
            ("スーパー", &id_half),
            ("MAR", &id_latin),
        ] {
            let _: () = sconn
                .zrem(TITLES_KEY, format!("{}\0{id}", title.to_lowercase()))
                .await
                .unwrap();
            let lower = title.to_lowercase();
            let folded = eq.fold(&lower).into_owned();
            let _: () = sconn
                .zrem(TITLES_FOLDED_KEY, format!("{folded}\0{id}"))
                .await
                .unwrap();
        }
    }

    #[test]
    fn progress_questions_are_recognised_for_hidecompleted() {
        for filter in [
            "is:completed",
            "IS:Reading artist:foo",
            "read:>=100*",
            "(progress:<50*)",
            "-is:unread",
        ] {
            assert!(asks_about_progress(filter), "{filter}");
        }
        for filter in ["", "artist:foo", "is:tank", "\"read:me\"", "pages:>100"] {
            assert!(!asks_about_progress(filter), "{filter}");
        }
    }

    #[test]
    fn parse_progress_range_filter_accepts_both_progress_spellings() {
        assert_eq!(
            parse_progress_range_filter("read:40-50"),
            Some((40.0, 50.0))
        );
        assert_eq!(
            parse_progress_range_filter("progress:40-50"),
            Some((40.0, 50.0)),
            "the same field under the name the archive hash uses"
        );
        // `grammar::normalize` rewrites `%` to `*` before the engine sees a token, so both
        // spellings have to parse — and a reversed pair is tolerated rather than matching nothing.
        assert_eq!(
            parse_progress_range_filter("read:40%-50%"),
            Some((40.0, 50.0))
        );
        assert_eq!(
            parse_progress_range_filter("read:40*-50*"),
            Some((40.0, 50.0))
        );
        assert_eq!(
            parse_progress_range_filter("read:50-40"),
            Some((40.0, 50.0))
        );
        // Not a range, not a progress namespace, or not numbers.
        assert_eq!(parse_progress_range_filter("read:>=40"), None);
        assert_eq!(parse_progress_range_filter("pages:1-2"), None);
        assert_eq!(parse_progress_range_filter("artist:x-y"), None);
        assert_eq!(parse_progress_range_filter("read:40-"), None);
    }

    #[test]
    fn progress_namespaces_are_one_field_under_two_spellings() {
        for spelling in ["read", "progress"] {
            assert_eq!(
                parse_numeric_filter(&format!("{spelling}:100")),
                Some(("progress", "=", 100)),
                "{spelling}:100 is an absolute page number"
            );
            assert_eq!(
                parse_percent_filter(&format!("{spelling}:>=80%")),
                Some((">=", 80.0)),
                "{spelling}:>=80% is a share of the page count"
            );
        }
        // `pages:` stays about the page count, and an unknown namespace is still left alone.
        assert_eq!(
            parse_numeric_filter("pages:100"),
            Some(("pagecount", "=", 100))
        );
        assert_eq!(parse_numeric_filter("reader:100"), None);
        // An explicit `=` means the same as the bare number.
        assert_eq!(
            parse_numeric_filter("pages:=100"),
            Some(("pagecount", "=", 100))
        );
        assert_eq!(
            parse_numeric_filter("read:=40"),
            Some(("progress", "=", 40))
        );
        assert_eq!(
            parse_numeric_filter("progress:=40"),
            Some(("progress", "=", 40))
        );
    }

    #[test]
    fn parse_rating_filter_recognizes_every_operator() {
        assert_eq!(parse_rating_filter("rating:>=1"), Some((">=", 1.0)));
        assert_eq!(parse_rating_filter("rating:<=4"), Some(("<=", 4.0)));
        assert_eq!(parse_rating_filter("rating:>3"), Some((">", 3.0)));
        assert_eq!(parse_rating_filter("rating:<2"), Some(("<", 2.0)));
        assert_eq!(parse_rating_filter("rating:=5"), Some(("=", 5.0)));
    }

    #[test]
    fn parse_rating_filter_supports_decimal_precision() {
        assert_eq!(parse_rating_filter("rating:>=4.5"), Some((">=", 4.5)));
    }

    // A bare `rating:5` (no operator) is deliberately NOT claimed by this function — it falls
    // through to the existing exact-match tag-index lookup instead (see this function's own docs
    // on why duplicating that path would be pointless).
    #[test]
    fn parse_rating_filter_ignores_bare_value_with_no_operator() {
        assert_eq!(parse_rating_filter("rating:5"), None);
    }

    #[test]
    fn parse_rating_filter_ignores_other_namespaces() {
        assert_eq!(parse_rating_filter("pages:>=5"), None);
        assert_eq!(parse_rating_filter("artist:jane"), None);
    }

    #[test]
    fn parse_rating_filter_rejects_unparseable_numbers() {
        assert_eq!(parse_rating_filter("rating:>=abc"), None);
    }

    /// The API's cue to fetch the split-suggestion set at all: must parse rather than
    /// substring-match, so a *quoted* spelling (a literal tag search for that name) does not
    /// trigger a config-DB round trip on every such request.
    #[test]
    fn mentions_split_suggestion_only_for_the_real_operator() {
        assert!(mentions_split_suggestion("has:split-suggestion"));
        assert!(mentions_split_suggestion("artist:x | has:split-suggestion"));
        assert!(mentions_split_suggestion(
            "artist:x -(artist:y has:split-suggestion)"
        ));
        assert!(!mentions_split_suggestion("artist:x"));
        // Quoting does *not* turn a reserved operator namespace back into literal tag text, so the
        // quoted spelling is still the operator — asserted rather than assumed, because the
        // opposite would silently skip the set fetch and make the operator match nothing.
        assert!(mentions_split_suggestion(r#""has:split-suggestion""#));
        // A tag that merely contains the characters is a different token entirely.
        assert!(!mentions_split_suggestion("artist:has:split-suggestion"));
    }

    #[test]
    fn parse_date_filter_widens_from_second_to_minute_to_day() {
        let day = parse_date_filter("timestamp:2026-08-20", "UTC").unwrap();
        assert_eq!(day.end - day.start, 86_400);
        let minute = parse_date_filter("timestamp:2026-08-20T14:30", "UTC").unwrap();
        assert_eq!(minute.start, day.start + 14 * 3600 + 30 * 60);
        assert_eq!(minute.end - minute.start, 60);
        // The engine receives `t`, not `T` (`grammar::normalize` lowercases the token).
        let lower = parse_date_filter("timestamp:2026-08-20t14:30", "UTC").unwrap();
        assert_eq!(lower.start, minute.start);
        let second = parse_date_filter("timestamp:2026-08-20T14:30:05", "UTC").unwrap();
        assert_eq!(second.start, minute.start + 5);
        assert_eq!(second.end - second.start, 1);
    }

    #[test]
    fn parse_date_filter_clamps_comparisons_to_the_parsed_window() {
        // `>` / `<` mean "after / before the window", not "after / before its first second" —
        // otherwise `>2026-08-20T14:30` would still match 14:30:00 itself.
        let from = parse_date_filter("time:>=2026-08-20T14:30", "UTC").unwrap();
        let after = parse_date_filter("time:>2026-08-20T14:30", "UTC").unwrap();
        let until = parse_date_filter("time:<=2026-08-20T14:30", "UTC").unwrap();
        let before = parse_date_filter("time:<2026-08-20T14:30", "UTC").unwrap();
        assert_eq!((from.start, from.end), (1_787_236_200, u64::MAX));
        assert_eq!((after.start, after.end), (from.start + 60, u64::MAX));
        assert_eq!((until.start, until.end), (0, from.start + 60));
        assert_eq!((before.start, before.end), (0, from.start));
    }

    #[test]
    fn parse_date_filter_resolves_a_wall_clock_time_in_the_callers_timezone() {
        let tokyo = parse_date_filter("date_added:2026-08-20T00:00", "Asia/Tokyo").unwrap();
        let utc_day = parse_date_filter("date_added:2026-08-19", "UTC").unwrap();
        assert_eq!(tokyo.start, utc_day.start + 15 * 3600);
        // An unparseable zone falls back to UTC instead of silently dropping the filter.
        let bogus = parse_date_filter("date_added:2026-08-20T00:00", "Not/AZone").unwrap();
        assert_eq!(bogus.start, utc_day.start + 24 * 3600);
    }

    #[test]
    fn parse_date_filter_rejects_shapes_it_never_supported() {
        assert!(parse_date_filter("timestamp:1784871857", "UTC").is_none());
        assert!(parse_date_filter("timestamp:2026-08", "UTC").is_none());
        assert!(parse_date_filter("timestamp:2026-08-20T25:00", "UTC").is_none());
        assert!(parse_date_filter("artist:2026-08-20", "UTC").is_none());
    }

    // Bare numbers must not reach the date namespaces, while `date_added:` / `timestamp:` /
    // `time:` stay the way to ask about a calendar day — with `time:` matching *either* tag.
    #[tokio::test]
    async fn bare_numbers_skip_date_tags_and_time_unions_both() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let eq = test_eq();
        // 1122334455 = 2005-07-25 UTC, 1700000012 = 2023-11-14 UTC. Both digit strings contain
        // `12`, and the pair also shares the span `2233` — so a bare number used to match both
        // archives through their `date_added:`/`timestamp:` tags alone.
        let id_a = "7a".repeat(20);
        let id_b = "7b".repeat(20);

        let mut aconn = archive_pool.get().await.unwrap();
        for (id, title, tags) in [
            (
                &id_a,
                "Volume 12 Special",
                "artist:zeta,date_added:1122334455,timestamp:1700000012",
            ),
            (
                &id_b,
                "Quiet Shelf",
                "artist:eta,date_added:1700000012,timestamp:1122334455",
            ),
        ] {
            let _: () = aconn
                .hset_multiple(
                    id,
                    &[
                        ("title", title),
                        ("tags", stored(tags).as_str()),
                        ("pagecount", "1"),
                    ],
                )
                .await
                .unwrap();
            crate::indexer::index_new_archive(&search_pool, &eq, id, title)
                .await
                .unwrap();
            crate::indexer::update_tag_indexes(&search_pool, &eq, id, "", tags)
                .await
                .unwrap();
        }

        let search_ids = |filter: &'static str| {
            let (archive_pool, search_pool, bookmarks) =
                (archive_pool.clone(), search_pool.clone(), bookmarks.clone());
            let (id_a, id_b) = (id_a.clone(), id_b.clone());
            async move {
                let params = SearchParams {
                    filter: filter.to_string(),
                    ..Default::default()
                };
                let mut ids = search(&archive_pool, &search_pool, &test_eq(), &bookmarks, &params)
                    .await
                    .unwrap()
                    .ids;
                // The test Redis is shared and outlives this binary, so unrelated archives sit in
                // the same indexes (a stale `source:` URL containing `12` is a *correct* match for a
                // bare `12`); trim to this test's own fixtures before asserting exact sets.
                ids.retain(|id| id == &id_a || id == &id_b);
                ids.sort();
                ids
            }
        };

        // Bare digits no longer hit the date tags: `12` reaches `id_a` through its *title* only
        // (`id_b`'s tags contain `12` twice over, and neither title mentions `2233`).
        assert_eq!(search_ids("12").await, vec![id_a.clone()]);
        assert!(search_ids("2233").await.is_empty());
        assert!(search_ids("1700000012").await.is_empty());

        // Explicit namespaces read the one tag they name.
        assert_eq!(
            search_ids("date_added:2005-07-25").await,
            vec![id_a.clone()]
        );
        assert_eq!(
            search_ids("date_added:2023-11-14").await,
            vec![id_b.clone()]
        );
        assert_eq!(search_ids("timestamp:2005-07-25").await, vec![id_b.clone()]);
        assert_eq!(search_ids("timestamp:2023-11-14").await, vec![id_a.clone()]);

        // `time:` is the union of the two, so a day that is `date_added` for one archive and
        // `timestamp` for the other returns both.
        let mut both = vec![id_a.clone(), id_b.clone()];
        both.sort();
        assert_eq!(search_ids("time:2023-11-14").await, both);
        assert_eq!(search_ids("time:2005-07-25").await, both);

        // Comparison forms, including the exclusive one that drops the archive added *on* the day.
        assert_eq!(search_ids("time:>=2000-01-01").await, both);
        assert!(search_ids("time:<2000-01-01").await.is_empty());
        assert_eq!(
            search_ids("date_added:>2005-07-25").await,
            vec![id_b.clone()]
        );

        // Minute and second windows, spelled with a `T` the grammar lowercases to `t` on the way in.
        assert_eq!(
            search_ids("date_added:2023-11-14T22:13").await,
            vec![id_b.clone()]
        );
        assert!(search_ids("date_added:2023-11-14T22:14").await.is_empty());
        assert_eq!(
            search_ids("date_added:2023-11-14T22:13:32").await,
            vec![id_b.clone()]
        );
        assert!(search_ids("date_added:2023-11-14T22:13:33")
            .await
            .is_empty());
        assert_eq!(
            search_ids("date_added:2005-07-25T23:34").await,
            vec![id_a.clone()]
        );
        // The same minute read through the *other* namespace is b's, not a's: the two fixtures
        // swap which tag holds the 2005 stamp, so this is what proves the namespace is honoured.
        assert_eq!(
            search_ids("timestamp:2005-07-25T23:34").await,
            vec![id_b.clone()]
        );

        // Any other value is no longer a prefix search into the tag index.
        assert!(search_ids("timestamp:1122334455").await.is_empty());
        assert!(search_ids("date_added:2023").await.is_empty());

        // Leave nothing behind: a later test in this file searches the same Redis, and a leftover
        // `artist:zeta` would answer for another fixture's `work:` query.
        for (id, title, tags) in [
            (
                &id_a,
                "Volume 12 Special",
                "artist:zeta,date_added:1122334455,timestamp:1700000012",
            ),
            (
                &id_b,
                "Quiet Shelf",
                "artist:eta,date_added:1700000012,timestamp:1122334455",
            ),
        ] {
            let _: () = aconn.del(id).await.unwrap();
            let _ = crate::indexer::remove_archive_index(&search_pool, &eq, id, title, tags).await;
        }
    }

    // `work:` is "the archive as a work": title plus the namespaces that say who made it, and
    // nothing else. `title:` stays the title-only scope it always was.
    #[tokio::test]
    async fn work_field_covers_title_and_creators_only() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let eq = test_eq();
        let id_a = "6a".repeat(20);
        let id_b = "6b".repeat(20);
        let id_c = "6c".repeat(20);
        let id_d = "6d".repeat(20);

        let mut aconn = archive_pool.get().await.unwrap();
        for (id, title, tags) in [
            (&id_a, "Sword Maiden", "artist:zeta,parody:common"),
            (&id_b, "Goblin Slayer", "circle:zeta,series:common"),
            (&id_c, "Quiet Shelf", "group:zeta,language:japanese"),
            // d has `zeta` *only* in a creator namespace too, but also carries the classification
            // tags `common` lives in — that mix is what makes the scope assertions below real.
            (
                &id_d,
                "Fourth Thing",
                "cosplayer:zeta,parody:common,series:common",
            ),
        ] {
            let _: () = aconn
                .hset_multiple(
                    id,
                    &[
                        ("title", title),
                        ("tags", stored(tags).as_str()),
                        ("pagecount", "1"),
                    ],
                )
                .await
                .unwrap();
            crate::indexer::index_new_archive(&search_pool, &eq, id, title)
                .await
                .unwrap();
            crate::indexer::update_tag_indexes(&search_pool, &eq, id, "", tags)
                .await
                .unwrap();
        }

        let search_ids = |filter: &'static str| {
            let (archive_pool, search_pool, bookmarks) =
                (archive_pool.clone(), search_pool.clone(), bookmarks.clone());
            let fixtures = [id_a.clone(), id_b.clone(), id_c.clone(), id_d.clone()];
            async move {
                let params = SearchParams {
                    filter: filter.to_string(),
                    ..Default::default()
                };
                let mut ids = search(&archive_pool, &search_pool, &test_eq(), &bookmarks, &params)
                    .await
                    .unwrap()
                    .ids;
                // Same shared-Redis caveat as the date test: only our four fixtures are the subject.
                ids.retain(|id| fixtures.contains(id));
                ids.sort();
                ids
            }
        };

        // All four "who made it" namespaces are in scope…
        let all = vec![id_a.clone(), id_b.clone(), id_c.clone(), id_d.clone()];
        assert_eq!(search_ids("work:zeta").await, all);
        assert_eq!(search_ids(r#"work:"zeta""#).await, all);
        // …including through a wildcard, which must not escape the namespace filter.
        assert_eq!(search_ids("work:z*ta").await, all);
        // A value that only exists in classification tags matches *nothing* under `work:`.
        assert!(search_ids("work:common").await.is_empty());
        // The title half is still in scope.
        assert_eq!(search_ids("work:sword").await, vec![id_a.clone()]);
        assert_eq!(search_ids("work:goblin").await, vec![id_b.clone()]);

        // Quoted, every word keeps the scope, so `common` is looked for *in the work fields* and
        // finds nothing: classification tags are out of scope.
        assert!(search_ids(r#"work:"maiden common""#).await.is_empty());
        // Unquoted, the value ends at the space: `common` is an ordinary token again, and a has it.
        assert_eq!(search_ids("work:maiden common").await, vec![id_a.clone()]);

        // `title:` is strictly the title — no creator tags, and the same quoting rule.
        assert!(search_ids("title:zeta").await.is_empty());
        assert_eq!(search_ids("title:sword").await, vec![id_a.clone()]);
        assert_eq!(
            search_ids(r#"title:"sword maiden""#).await,
            vec![id_a.clone()]
        );
        assert!(search_ids(r#"title:"sword zeta""#).await.is_empty());
        assert_eq!(search_ids("title:sword zeta").await, vec![id_a.clone()]);

        // Unscoped search still sees every tag, so the deviation is only inside `work:`/`title:`.
        let mut with_common = vec![id_a.clone(), id_b.clone(), id_d.clone()];
        with_common.sort();
        assert_eq!(search_ids("common").await, with_common);

        for (id, title, tags) in [
            (&id_a, "Sword Maiden", "artist:zeta,parody:common"),
            (&id_b, "Goblin Slayer", "circle:zeta,series:common"),
            (&id_c, "Quiet Shelf", "group:zeta,language:japanese"),
            (
                &id_d,
                "Fourth Thing",
                "cosplayer:zeta,parody:common,series:common",
            ),
        ] {
            let _: () = aconn.del(id).await.unwrap();
            let _ = crate::indexer::remove_archive_index(&search_pool, &eq, id, title, tags).await;
        }
    }

    // End-to-end coverage for the expression tree and the first batch of attribute/field
    // operators: OR (`|`), grouping, `title:`, `is:`, `has:`, `in:` and `size:` — all through the
    // public `search()` entry point against real Redis indexes. Deliberately its own synthetic ids
    // (never a single-character repeat, per this file's own collision history).
    // One long future that outgrows the default 2 MiB test-thread stack in a debug build, so it
    // runs on a thread of its own with room to spare.
    #[test]
    fn boolean_structure_and_attribute_operators() {
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(boolean_structure_and_attribute_operators_body())
            })
            .unwrap()
            .join()
            .unwrap();
    }

    async fn boolean_structure_and_attribute_operators_body() {
        let Some((archive_pool, search_pool, bookmarks)) = test_pools().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };

        let eq = test_eq();
        let id_a = "8".repeat(40);
        let id_b = "9".repeat(40);
        let id_c = "e1".repeat(20);

        let mut aconn = archive_pool.get().await.unwrap();
        for (id, title, tags, arcsize, patch, progress) in [
            // a: the only one whose *title* carries the phrase, the biggest, the patched one.
            (
                &id_a,
                "Orword Fixture",
                "artist:alpha,female:milf",
                "2000000",
                "true",
                "0",
            ),
            // b: same phrase, but as a *tag* — this is what makes the `title:` assertion meaningful.
            (
                &id_b,
                "Second Fixture",
                "series:orword,artist:beta",
                "1024",
                "false",
                "0",
            ),
            (
                &id_c,
                "Third Fixture",
                "artist:gamma",
                "500000",
                "false",
                "6",
            ),
        ] {
            // The `title` field is written here as well as into the title *index* below, exactly as
            // a real archive record is (`ArchiveRepository::create_or_replace` writes both): the `phrase:`
            // operator scans the archive's own hash, so a fixture with only the index entry would
            // silently test nothing.
            let _: () = aconn
                .hset_multiple(
                    id,
                    &[
                        ("title", title),
                        ("tags", stored(tags).as_str()),
                        ("pagecount", "10"),
                        ("progress", progress),
                        ("arcsize", arcsize),
                        ("has_patch", patch),
                    ],
                )
                .await
                .unwrap();
        }

        for (id, title) in [
            (&id_a, "Orword Fixture"),
            (&id_b, "Second Fixture"),
            (&id_c, "Third Fixture"),
        ] {
            crate::indexer::index_new_archive(&search_pool, &eq, id, title)
                .await
                .unwrap();
        }
        for (id, tags) in [
            (&id_a, "artist:alpha,female:milf"),
            (&id_b, "series:orword,artist:beta"),
            (&id_c, "artist:gamma"),
        ] {
            crate::indexer::update_tag_indexes(&search_pool, &eq, id, "", tags)
                .await
                .unwrap();
        }

        async fn ids_for(
            archive_pool: &Pool,
            search_pool: &Pool,
            eq: &Equivalence,
            bookmarks: &BookmarksRepository,
            filter: &str,
            groupby_tanks: bool,
        ) -> Vec<String> {
            let params = SearchParams {
                filter: filter.to_string(),
                groupby_tanks,
                ..Default::default()
            };
            let mut result = search(archive_pool, search_pool, eq, bookmarks, &params)
                .await
                .unwrap()
                .ids;
            result.sort();
            result
        }

        let search_ids = |filter: &'static str| {
            let (archive_pool, search_pool, eq, bookmarks) = (
                archive_pool.clone(),
                search_pool.clone(),
                test_eq(),
                bookmarks.clone(),
            );
            async move { ids_for(&archive_pool, &search_pool, &eq, &bookmarks, filter, true).await }
        };

        // `|` is OR; adjacency is still AND, and binds tighter.
        let mut expected = vec![id_a.clone(), id_b.clone()];
        expected.sort();
        assert_eq!(search_ids("artist:alpha | artist:beta").await, expected);
        assert_eq!(
            search_ids("artist:alpha | artist:beta artist:gamma").await,
            vec![id_a.clone()]
        );
        // Grouping: `(alpha | beta) gamma` is unsatisfiable (no archive carries gamma *and* one of
        // the other two), where `alpha | (beta gamma)` is just alpha.
        assert!(search_ids("(artist:alpha | artist:beta) artist:gamma")
            .await
            .is_empty());
        assert_eq!(
            search_ids("artist:alpha | (artist:beta artist:gamma)").await,
            vec![id_a.clone()]
        );
        // Negation over a whole group.
        assert_eq!(
            search_ids("artist:gamma -(artist:alpha | artist:gamma)").await,
            Vec::<String>::new()
        );

        // `title:` matches b's *tag* text too when unscoped, and only a's title once scoped — the
        // one thing legacy's syntax could not express.
        let mut both = vec![id_a.clone(), id_b.clone()];
        both.sort();
        assert_eq!(search_ids("orword").await, both);
        assert_eq!(search_ids("title:orword").await, vec![id_a.clone()]);
        assert!(!search_ids("-title:orword").await.contains(&id_a));

        // `is:new` (all three were just indexed as new), `is:untagged` (none are).
        assert_eq!(search_ids("artist:alpha is:new").await, vec![id_a.clone()]);
        assert!(search_ids("artist:alpha is:untagged").await.is_empty());

        // `is:damaged` reads the archive's own `heal_failed_at` marker.
        assert!(search_ids("artist:beta is:damaged").await.is_empty());
        {
            let mut conn = archive_pool.get().await.unwrap();
            let _: () =
                deadpool_redis::redis::AsyncCommands::hset(&mut conn, &id_b, "heal_failed_at", 1)
                    .await
                    .unwrap();
        }
        assert_eq!(
            search_ids("(artist:alpha | artist:beta) is:damaged").await,
            vec![id_b.clone()]
        );
        {
            let mut conn = archive_pool.get().await.unwrap();
            let _: () =
                deadpool_redis::redis::AsyncCommands::hdel(&mut conn, &id_b, "heal_failed_at")
                    .await
                    .unwrap();
        }

        // `origin:` reads the archive's `origin` record; a comma list (or an `|`) is any of them.
        {
            let mut conn = archive_pool.get().await.unwrap();
            for (id, kind) in [(&id_a, "download"), (&id_b, "subscription")] {
                let _: () = deadpool_redis::redis::AsyncCommands::hset(
                    &mut conn,
                    id,
                    "origin",
                    format!(r#"{{"kind":"{kind}","at":1}}"#),
                )
                .await
                .unwrap();
            }
        }
        assert_eq!(
            search_ids("(artist:alpha | artist:beta) origin:download").await,
            vec![id_a.clone()]
        );
        let mut both = vec![id_a.clone(), id_b.clone()];
        both.sort();
        assert_eq!(
            search_ids("(artist:alpha | artist:beta) (origin:download | origin:subscription)")
                .await,
            both
        );
        assert_eq!(
            search_ids("(artist:alpha | artist:beta) origin:download,subscription").await,
            both
        );
        assert!(
            search_ids("(artist:alpha | artist:beta) -origin:download,subscription")
                .await
                .is_empty()
        );
        assert_eq!(
            search_ids("(artist:alpha | artist:beta) -origin:download").await,
            vec![id_b.clone()]
        );
        assert!(search_ids("artist:alpha origin:nonsense").await.is_empty());
        {
            let mut conn = archive_pool.get().await.unwrap();
            for id in [&id_a, &id_b] {
                let _: () = deadpool_redis::redis::AsyncCommands::hdel(&mut conn, id, "origin")
                    .await
                    .unwrap();
            }
        }

        // `has:patch`.
        assert_eq!(
            search_ids("artist:alpha has:patch").await,
            vec![id_a.clone()]
        );
        assert!(search_ids("artist:beta has:patch").await.is_empty());

        // `has:bookmark` — read from the bookmark repository's own archive->timestamp map (no
        // search-side index), so it is asserted through a real add/remove round trip rather than a
        // hand-written Redis key. `beta` gets two bookmarked pages (pinning "at least one"), and is
        // cleaned up again so a repeat run starts where this one did.
        assert!(search_ids("artist:beta has:bookmark").await.is_empty());
        bookmarks.add(&id_b, 1, 1_700_000_000).await.unwrap();
        bookmarks.add(&id_b, 4, 1_700_000_060).await.unwrap();
        assert_eq!(
            search_ids("artist:beta has:bookmark").await,
            vec![id_b.clone()]
        );
        assert!(search_ids("artist:alpha has:bookmark").await.is_empty());
        // Composes like any other atom: OR across namespaces, and negation.
        assert_eq!(
            search_ids("artist:alpha has:bookmark | artist:beta has:bookmark").await,
            vec![id_b.clone()]
        );
        assert!(search_ids("artist:beta -has:bookmark").await.is_empty());

        // `bookmark:"name"` — fuzzy over the bookmark's own name, the text counterpart of
        // `has:bookmark`. A synthetic name keeps this independent of any real library content.
        assert!(search_ids(r#"bookmark:"Fixture Chapter""#).await.is_empty());
        bookmarks
            .set_name(&id_b, 4, Some("Fixture Chapter One"))
            .await
            .unwrap();
        assert_eq!(
            search_ids(r#"bookmark:"Fixture Chapter""#).await,
            vec![id_b.clone()],
            "every word of a quoted value must be in the name"
        );
        assert_eq!(
            search_ids("bookmark:chapter").await,
            vec![id_b.clone()],
            "unquoted single word is a substring match on the name"
        );
        assert_eq!(
            search_ids("bookmark:Fixture*One").await,
            vec![id_b.clone()],
            "grammar wildcards reach the name the same way they reach tags"
        );
        assert!(search_ids("bookmark:nosuchname").await.is_empty());
        // The name is per bookmarked *page*: clearing it drops the archive out of the name match
        // while `has:bookmark` stays true (page 1 is still bookmarked, just unnamed).
        bookmarks.set_name(&id_b, 4, None).await.unwrap();
        assert!(search_ids("bookmark:chapter").await.is_empty());
        assert_eq!(
            search_ids("artist:beta has:bookmark").await,
            vec![id_b.clone()]
        );

        bookmarks.remove_all_for_archive(&id_b).await.unwrap();
        assert!(search_ids("artist:beta has:bookmark").await.is_empty());

        // Boxed: this test is one long future, and inline it overflowed the test thread's stack.
        Box::pin(async {
            // `has:stamp` / `stamp:"text"` — read from the stamps the archive lists, with `bookmark:`'s
            // text semantics. Synthetic text, and cleaned up again for a repeat run.
            let stamps = lanrurugi_storage::repository::StampRepository::new(archive_pool.clone());
            assert!(search_ids("artist:beta has:stamp").await.is_empty());
            let stamp = stamps
                .create(
                    &ArchiveId(id_b.clone()),
                    3,
                    "Fixture Twist Ending",
                    "10,10",
                    "",
                    "",
                    1_700_000_000_000,
                )
                .await
                .unwrap();
            assert_eq!(
                search_ids("artist:beta has:stamp").await,
                vec![id_b.clone()]
            );
            assert!(search_ids("artist:alpha has:stamp").await.is_empty());
            assert_eq!(
                search_ids(r#"stamp:"twist ending""#).await,
                vec![id_b.clone()],
                "every word, case-insensitively"
            );
            assert_eq!(
                search_ids(r#"stamp:"ending twist""#).await,
                vec![id_b.clone()],
                "in any order"
            );
            assert!(
                search_ids(r#"stamp:"ending" twist"#).await.is_empty(),
                "a word after the closing quote is an ordinary term, not stamp text"
            );
            assert_eq!(search_ids("stamp:fixture*ending").await, vec![id_b.clone()]);
            assert!(search_ids("artist:beta -has:stamp").await.is_empty());
            // The words must share one stamp: split across two stamps, they do not match.
            let other = stamps
                .create(
                    &ArchiveId(id_b.clone()),
                    5,
                    "Second Remark",
                    "20,20",
                    "",
                    "",
                    1_700_000_000_500,
                )
                .await
                .unwrap();
            assert!(search_ids(r#"stamp:"twist remark""#).await.is_empty());
            assert_eq!(
                search_ids(r#"stamp:"second remark""#).await,
                vec![id_b.clone()]
            );
            // Inside the quotes the search box's own operators apply, per stamp.
            assert_eq!(
                search_ids(r#"stamp:"nosuchword | remark""#).await,
                vec![id_b.clone()],
                "| is an OR"
            );
            assert!(
                search_ids(r#"stamp:"twist -ending""#).await.is_empty(),
                "the one stamp with twist also has ending"
            );
            assert_eq!(
                search_ids(r#"stamp:"remark -twist""#).await,
                vec![id_b.clone()],
                "- excludes within the same stamp, so Second Remark still matches"
            );
            assert_eq!(
                search_ids(r#"stamp:"(nosuchword | second) remark""#).await,
                vec![id_b.clone()],
                "parentheses group"
            );
            stamps.delete(&other).await.unwrap();
            // A stamp still listed on the archive but whose hash is gone (#102) is not a stamp.
            {
                let mut conn = archive_pool.get().await.unwrap();
                let _: () = deadpool_redis::redis::AsyncCommands::del(&mut conn, stamp.as_str())
                    .await
                    .unwrap();
            }
            assert!(search_ids("artist:beta has:stamp").await.is_empty());
            assert!(search_ids("stamp:twist").await.is_empty());
            {
                let mut conn = archive_pool.get().await.unwrap();
                let _: () = deadpool_redis::redis::AsyncCommands::hdel(&mut conn, &id_b, "stamps")
                    .await
                    .unwrap();
            }
        })
        .await;

        // `filename:` — the actual file name: the disk name under `_byname/` (percent-encoded names
        // match decoded too), the sidecar's `original_filename` under the hash layout. Boxed for the
        // same stack reason as the stamp block.
        Box::pin(async {
            let dir = std::env::temp_dir().join(format!("lrr-filename-{}", std::process::id()));
            let bucket = dir.join(&id_b[..2]);
            std::fs::create_dir_all(&bucket).unwrap();
            let hashed = bucket.join(format!("{id_b}.cbz"));
            std::fs::write(&hashed, b"").unwrap();
            std::fs::write(
                bucket.join(format!("{id_b}.json")),
                br#"{"original_filename":"Other Volume 02.cbz"}"#,
            )
            .unwrap();
            let mut conn = archive_pool.get().await.unwrap();
            let before_a: Option<String> =
                deadpool_redis::redis::AsyncCommands::hget(&mut conn, &id_a, "file")
                    .await
                    .unwrap();
            let before_b: Option<String> =
                deadpool_redis::redis::AsyncCommands::hget(&mut conn, &id_b, "file")
                    .await
                    .unwrap();
            let _: () = deadpool_redis::redis::AsyncCommands::hset(
                &mut conn,
                &id_a,
                "file",
                "/library/_byname/sub/%5BCircle%5D%20Fixture%20Book.zip",
            )
            .await
            .unwrap();
            let _: () = deadpool_redis::redis::AsyncCommands::hset(
                &mut conn,
                &id_b,
                "file",
                hashed.to_string_lossy().as_ref(),
            )
            .await
            .unwrap();
            drop(conn);
            // Every archive record is a grouped-search candidate, other tests' `.cbz` fixtures in
            // this shared Redis included; only these two are this block's business.
            let ours = |found: Vec<String>| -> Vec<String> {
                found
                    .into_iter()
                    .filter(|id| *id == id_a || *id == id_b)
                    .collect()
            };

            assert_eq!(
                ours(search_ids(r#"filename:"fixture book""#).await),
                vec![id_a.clone()]
            );
            assert_eq!(
                ours(search_ids("filename:%5bcircle%5d").await),
                vec![id_a.clone()]
            );
            assert_eq!(
                ours(search_ids(r#"filename:"volume 02""#).await),
                vec![id_b.clone()]
            );
            assert_eq!(ours(search_ids("filename:.cbz").await), vec![id_b.clone()]);
            assert!(ours(search_ids(r#"filename:"other -volume""#).await).is_empty());
            let mut both = vec![id_a.clone(), id_b.clone()];
            both.sort();
            assert_eq!(ours(search_ids(r#"filename:"book | volume""#).await), both);
            // The hash-layout disk name is the id, never the user's name…
            let by_disk_name: &'static str =
                Box::leak(format!("filename:{}", &id_b[..12]).into_boxed_str());
            assert!(ours(search_ids(by_disk_name).await).is_empty());
            // …unless there is no sidecar to say otherwise.
            std::fs::remove_file(bucket.join(format!("{id_b}.json"))).unwrap();
            assert_eq!(ours(search_ids(by_disk_name).await), vec![id_b.clone()]);

            let mut conn = archive_pool.get().await.unwrap();
            for (id, before) in [(&id_a, before_a), (&id_b, before_b)] {
                let _: () = match before {
                    Some(file) => {
                        deadpool_redis::redis::AsyncCommands::hset(&mut conn, id, "file", file)
                            .await
                            .unwrap()
                    }
                    None => deadpool_redis::redis::AsyncCommands::hdel(&mut conn, id, "file")
                        .await
                        .unwrap(),
                };
            }
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;

        // `phrase:` — ordered adjacency across the archive's whole text (title + tags), which no
        // quoting spelling can express. `id_a`'s title is "Orword Fixture" and `id_b`'s tag is
        // `series:orword`, so only a phrase check that spans whichever text holds the words can
        // see either; the synthetic phrases below are deliberately not real library content.
        assert!(search_ids(r#"phrase:"Orword Fixture""#)
            .await
            .contains(&id_a));
        assert!(!search_ids(r#"phrase:"Fixture Orword""#)
            .await
            .contains(&id_a));
        assert!(search_ids("phrase:FIXTURE").await.contains(&id_a));

        // `date_added:` comparison forms. The fixtures carry no `date_added` tag at all, so the
        // assertion is about the *shape* being recognized: `>=`/`<=`/`<`/`>` must resolve to a
        // range (an unrecognized token would instead fall through to a tag lookup and match
        // nothing here anyway, so each is checked against a bound that must include/exclude a
        // freshly-stamped archive).
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut aconn2 = archive_pool.get().await.unwrap();
        let _: () = aconn2
            .hset(
                &id_c,
                "tags",
                stored(format!("artist:gamma,date_added:{stamp}")),
            )
            .await
            .unwrap();
        crate::indexer::update_tag_indexes(
            &search_pool,
            &eq,
            &id_c,
            "artist:gamma",
            &format!("artist:gamma,date_added:{stamp}"),
        )
        .await
        .unwrap();
        assert_eq!(
            search_ids("artist:gamma date_added:>=1970-01-02").await,
            vec![id_c.clone()]
        );
        assert!(search_ids("artist:gamma date_added:<1970-01-02")
            .await
            .is_empty());
        assert_eq!(
            search_ids("artist:gamma date_added:>1970-01-02").await,
            vec![id_c.clone()]
        );
        assert!(search_ids("artist:gamma date_added:<=1969-12-31")
            .await
            .is_empty());

        // `has:split-suggestion` — the caller-supplied set. Unset (`None`, which is what a plain
        // `SearchParams::default()` gives) must match *nothing* rather than everything, and a set
        // supplied by the caller must be intersected with the rest of the query like any other leaf.
        assert!(search_ids("artist:alpha has:split-suggestion")
            .await
            .is_empty());
        let with_suggestion = SearchParams {
            filter: "artist:alpha has:split-suggestion".to_string(),
            split_suggestion_archive_ids: Some([id_a.clone()].into_iter().collect()),
            groupby_tanks: true,
            ..Default::default()
        };
        assert_eq!(
            search(
                &archive_pool,
                &search_pool,
                &eq,
                &bookmarks,
                &with_suggestion
            )
            .await
            .unwrap()
            .ids,
            vec![id_a.clone()]
        );
        let wrong_archive = SearchParams {
            filter: "artist:alpha has:split-suggestion".to_string(),
            split_suggestion_archive_ids: Some([id_b.clone()].into_iter().collect()),
            groupby_tanks: true,
            ..Default::default()
        };
        assert!(
            search(&archive_pool, &search_pool, &eq, &bookmarks, &wrong_archive)
                .await
                .unwrap()
                .ids
                .is_empty()
        );

        // `sortby=relevance` — opt-in, and the only sort whose order depends on the query. `orword`
        // matches id_a through its *title* and id_b through a *tag*, so a title hit outranking a tag
        // hit is exactly what this pins.
        let params = SearchParams {
            filter: "orword".to_string(),
            sortby: Some("relevance".to_string()),
            groupby_tanks: true,
            ..Default::default()
        };
        let ordered = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
            .await
            .unwrap()
            .ids;
        let position = |wanted: &str| ordered.iter().position(|id| id == wanted);
        assert!(
            position(&id_a) < position(&id_b),
            "a title hit must outrank a tag hit: {ordered:?}"
        );

        // `sortby=lastread` / `lastread_all` — reading order, both directions. `b` was opened
        // more recently than `a`; `c` was never opened at all. The plain key hides `c` (the
        // carousel's "continue reading" mode depends on that), `lastread_all` keeps it at the
        // back when descending and at the front when ascending.
        let _: () = aconn
            .hset(&id_a, "lastreadtime", 1_700_000_000_u64)
            .await
            .unwrap();
        let _: () = aconn
            .hset(&id_b, "lastreadtime", 1_700_000_900_u64)
            .await
            .unwrap();
        let cases = vec![
            (
                "lastread",
                true,
                vec![id_b.clone(), id_a.clone()],
                "newest read first, never-opened hidden",
            ),
            (
                "lastread",
                false,
                vec![id_a.clone(), id_b.clone()],
                "oldest read first",
            ),
            (
                "lastread_all",
                true,
                vec![id_b.clone(), id_a.clone(), id_c.clone()],
                "never-opened archive trails a descending reading order",
            ),
            (
                "lastread_all",
                false,
                vec![id_c.clone(), id_a.clone(), id_b.clone()],
                "never-opened archive leads an ascending reading order",
            ),
        ];
        for (sortby, desc, expected, why) in cases {
            let params = SearchParams {
                filter: "artist:alpha | artist:beta | artist:gamma".to_string(),
                sortby: Some(sortby.to_string()),
                order_desc: desc,
                groupby_tanks: true,
                ..Default::default()
            };
            let got = search(&archive_pool, &search_pool, &eq, &bookmarks, &params)
                .await
                .unwrap()
                .ids;
            assert_eq!(got, expected, "{why}");
        }

        // `category:` and `has:category` — one static category (by id and by name) plus one
        // *dynamic* one whose predicate must be evaluated as a nested query. Synthetic ids/names
        // keep this independent of any real library content; deleted again below so a repeat run
        // starts where this one did.
        let categories =
            lanrurugi_storage::repository::CategoryRepository::new(archive_pool.clone());
        let category_id = lanrurugi_core::ids::CategoryId("SET_9999000001".to_string());
        let dynamic_id = lanrurugi_core::ids::CategoryId("SET_9999000002".to_string());
        categories
            .create_or_replace(&lanrurugi_core::entities::Category {
                catid: category_id.clone(),
                name: "Fixture Static".to_string(),
                search: None,
                archives: vec![lanrurugi_core::ids::ArchiveId(id_b.clone())],
                pinned: false,
                visible_to_guest: false,
            })
            .await
            .unwrap();
        categories
            .create_or_replace(&lanrurugi_core::entities::Category {
                catid: dynamic_id.clone(),
                name: "Fixture Dynamic".to_string(),
                search: Some("artist:alpha".to_string()),
                archives: Vec::new(),
                pinned: false,
                visible_to_guest: false,
            })
            .await
            .unwrap();
        assert_eq!(
            search_ids("category:SET_9999000001").await,
            vec![id_b.clone()],
            "a static category is addressable by its id"
        );
        assert_eq!(
            search_ids(r#"category:"Fixture Static""#).await,
            vec![id_b.clone()],
            "…and by its name, quoted so the two words stay one pattern"
        );
        assert_eq!(
            search_ids(r#"category:"Fixture Dynamic""#).await,
            vec![id_a.clone()],
            "a dynamic category contributes its predicate's own result set"
        );
        // `has:category` is deliberately static-only: `id_b` is filed in the static one, while
        // `id_a` is only ever a *member of the dynamic category's result*, not of any stored list.
        let with_category = search_ids("has:category").await;
        assert!(with_category.contains(&id_b));
        assert!(!with_category.contains(&id_a));
        // Composes with the rest of the language, including negation.
        assert_eq!(
            search_ids("has:category -artist:beta").await,
            Vec::<String>::new()
        );
        // A value no category has is a plain `category:` tag, as metadata plugins write them.
        crate::indexer::update_tag_indexes(
            &search_pool,
            &eq,
            &id_c,
            "artist:gamma",
            "artist:gamma,category:fixture-ehcat",
        )
        .await
        .unwrap();
        assert_eq!(
            search_ids("category:fixture-ehcat").await,
            vec![id_c.clone()],
            "no category by that name: searched as a tag"
        );
        // Once a category carries that name too, the plain form means the category and the exact
        // form the tag.
        let clash_id = lanrurugi_core::ids::CategoryId("SET_9999000003".to_string());
        categories
            .create_or_replace(&lanrurugi_core::entities::Category {
                catid: clash_id.clone(),
                name: "fixture-ehcat".to_string(),
                search: None,
                archives: vec![lanrurugi_core::ids::ArchiveId(id_b.clone())],
                pinned: false,
                visible_to_guest: false,
            })
            .await
            .unwrap();
        assert_eq!(
            search_ids("category:fixture-ehcat").await,
            vec![id_b.clone()],
            "the plain form names the category"
        );
        assert_eq!(
            search_ids("category:fixture-ehcat$").await,
            vec![id_c.clone()],
            "the exact form names the tag"
        );
        categories.delete(&clash_id).await.unwrap();
        crate::indexer::update_tag_indexes(
            &search_pool,
            &eq,
            &id_c,
            "artist:gamma,category:fixture-ehcat",
            "artist:gamma",
        )
        .await
        .unwrap();
        categories.delete(&category_id).await.unwrap();
        categories.delete(&dynamic_id).await.unwrap();

        // `size:` with a binary suffix, and its natural range spelled as two conditions.
        assert_eq!(
            search_ids("artist:alpha size:>=1M").await,
            vec![id_a.clone()]
        );
        assert!(search_ids("artist:beta size:>=1M").await.is_empty());
        assert!(search_ids("size:>=100K size:<1M").await.contains(&id_c));

        // `read:` as a percentage of page count (c is 6/10 pages in).
        assert_eq!(
            search_ids("artist:gamma read:>=50%").await,
            vec![id_c.clone()]
        );
        assert!(search_ids("artist:gamma read:>=90%").await.is_empty());
        // An explicit `=` is the same claim as the bare number, on both `pages:` (page count) and
        // `read:` (page position) — c is a 10-page archive sitting 6 pages in.
        assert_eq!(
            search_ids("artist:gamma pages:=10").await,
            vec![id_c.clone()]
        );
        assert_eq!(search_ids("artist:gamma read:=6").await, vec![id_c.clone()]);
        assert!(search_ids("artist:gamma pages:=9").await.is_empty());

        // `in:tank` holds once a Tankoubon lists the archive — asserted through the ungrouped
        // entry point, since the default grouped one no longer has that id as a row at all.
        let mut sconn = search_pool.get().await.unwrap();
        let fixture_tank = "TANK_0088880001";
        let _: () = aconn
            .zadd_multiple(fixture_tank, &[(1, id_a.as_str())])
            .await
            .unwrap();
        assert_eq!(
            ids_for(
                &archive_pool,
                &search_pool,
                &eq,
                &bookmarks,
                "artist:alpha in:tank",
                false
            )
            .await,
            vec![id_a.clone()]
        );
        // ...while an unrelated attribute still matches it there: being folded is a statement
        // about Tankoubon membership, not about the archive's own state.
        assert_eq!(
            ids_for(
                &archive_pool,
                &search_pool,
                &eq,
                &bookmarks,
                "artist:alpha is:new",
                false
            )
            .await,
            vec![id_a.clone()]
        );

        let _: () = aconn.del(fixture_tank).await.unwrap();
        for id in [&id_a, &id_b, &id_c] {
            let _: () = aconn.del(id).await.unwrap();
        }
        let _: () = sconn.srem(NEW_KEY, &id_b).await.unwrap();
        let _: () = sconn.srem(NEW_KEY, &id_c).await.unwrap();
        for (id, title, tags) in [
            (&id_a, "Orword Fixture", "artist:alpha,female:milf"),
            (&id_b, "Second Fixture", "series:orword,artist:beta"),
            (&id_c, "Third Fixture", "artist:gamma"),
        ] {
            let _ = crate::indexer::remove_archive_index(&search_pool, &eq, id, title, tags).await;
        }
    }
}

#[cfg(test)]
mod local_instant_tests {
    use super::local_instant;
    use jiff::civil::date;

    #[test]
    fn a_midnight_skipped_by_daylight_saving_still_starts_the_day() {
        // Chile moved its clocks from 00:00 to 01:00 on 2026-09-06: that day has no midnight.
        let tz = lanrurugi_core::clock::time_zone("America/Santiago");
        let start = local_instant(date(2026, 9, 6).at(0, 0, 0, 0), &tz);
        assert_eq!(start, local_instant(date(2026, 9, 6).at(1, 0, 0, 0), &tz));
        assert!(start.is_some());
    }
}

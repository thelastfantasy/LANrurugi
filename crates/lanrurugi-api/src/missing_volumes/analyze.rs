//! The analysis itself. The model recognises — which series a title belongs to, which volume it is,
//! how far a series goes according to the hint or a page — and the server does the arithmetic, so
//! chunked answers merge cleanly and a gap is never miscounted (research.md §1–§3).

use std::collections::{BTreeMap, HashMap, HashSet};

use deadpool_redis::Pool;
use lanrurugi_llm::{CallSpec, FeatureId, LlmError, LlmErrorClass};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::page_text::{self, PageSource};

/// Titles per classification call.
pub const CHUNK: usize = 80;
/// Classification calls in flight at once.
const CONCURRENT_CHUNKS: usize = 3;
/// Series per review call.
const REVIEW_CHUNK: usize = 40;

/// One archive as the model sees it.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub creators: Vec<String>,
    pub series_tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ArchiveRef {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unclassified: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VolumeEntry {
    pub volume: f64,
    /// Last volume of an archive that holds several (a 第01-05巻 omnibus).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_to: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub archives: Vec<ArchiveRef>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GapKind {
    /// Between owned volumes, or before the first one.
    Gap,
    /// After the highest owned volume, up to the series' latest.
    Tail,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MissingRange {
    pub from: u32,
    pub to: u32,
    pub kind: GapKind,
    pub certain: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LatestSource {
    Hint,
    Page,
    Title,
    Guess,
}

impl LatestSource {
    fn is_certain(self) -> bool {
        !matches!(self, Self::Guess)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Latest {
    pub volume: u32,
    pub source: LatestSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SeriesGroup {
    pub name: String,
    pub volumes: Vec<VolumeEntry>,
    pub extras: Vec<ArchiveRef>,
    pub missing: Vec<MissingRange>,
    pub latest: Option<Latest>,
    pub confidence: Confidence,
    pub reason: String,
}

/// Another series of the same work that none of the selection belongs to — a sequel, side story or
/// spin-off the review came across.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RelatedWork {
    pub name: String,
    /// Volumes it has in all, when known.
    pub volumes: Option<u32>,
    pub source: Option<LatestSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub confidence: Confidence,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingVolumeReport {
    pub series: Vec<SeriesGroup>,
    pub related: Vec<RelatedWork>,
    pub standalone: Vec<ArchiveRef>,
    pub pages: Vec<PageSource>,
    pub searches: Vec<SearchRecord>,
    pub skipped: Vec<String>,
    pub total: usize,
}

/// Missing volumes as inclusive ranges (data-model "Gap rules"). Only whole volumes count; with no
/// whole volume owned there is nothing to measure against.
pub fn missing_ranges(owned: &[f64], latest: Option<&Latest>) -> Vec<MissingRange> {
    let whole: HashSet<u32> = owned
        .iter()
        .filter(|v| v.fract() == 0.0 && **v >= 1.0 && **v <= 10_000.0)
        .map(|v| *v as u32)
        .collect();
    let Some(&highest) = whole.iter().max() else {
        return Vec::new();
    };
    let upper = latest.map_or(highest, |l| l.volume.max(highest));
    let tail_certain = latest.is_some_and(|l| l.source.is_certain());
    let mut out: Vec<MissingRange> = Vec::new();
    for v in 1..=upper {
        if whole.contains(&v) {
            continue;
        }
        let kind = if v < highest {
            GapKind::Gap
        } else {
            GapKind::Tail
        };
        let certain = kind == GapKind::Gap || tail_certain;
        match out.last_mut() {
            Some(r) if r.to + 1 == v && r.kind == kind => r.to = v,
            _ => out.push(MissingRange {
                from: v,
                to: v,
                kind,
                certain,
            }),
        }
    }
    out
}

/// Every volume the entries cover, ranges expanded.
pub fn owned_volumes(volumes: &[VolumeEntry]) -> Vec<f64> {
    let mut out = Vec::new();
    for v in volumes {
        match v.volume_to {
            Some(to) => {
                let mut n = v.volume;
                while n <= to {
                    out.push(n);
                    n += 1.0;
                }
            }
            None => out.push(v.volume),
        }
    }
    out
}

/// Lowercased letters and digits only: series names the model spells slightly differently across
/// chunks still meet.
pub fn series_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// ---------------------------------------------------------------- step A: classification

#[derive(Debug, Clone, Deserialize)]
pub struct ClassifyAnswer {
    pub items: Vec<ClassifiedItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClassifiedItem {
    pub id: String,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub volume: Option<f64>,
    #[serde(default)]
    pub volume_to: Option<f64>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub extra: bool,
}

/// Every id once, nothing else.
pub fn validate_classify(answer: &ClassifyAnswer, ids: &[String]) -> Result<(), String> {
    let expected: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    for item in &answer.items {
        if !expected.contains(item.id.as_str()) {
            return Err(format!("未知的 id：{}，只能使用输入里的 id", item.id));
        }
        if !seen.insert(item.id.as_str()) {
            return Err(format!(
                "id {} 出现了不止一次，每个 id 只能出现一次",
                item.id
            ));
        }
    }
    let missing: Vec<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| !seen.contains(id))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "漏掉了这些 id：{}，每个 id 都必须出现",
            missing.join("、")
        ));
    }
    Ok(())
}

/// Where one archive landed after step A.
#[derive(Debug, Clone, PartialEq)]
pub enum Placement {
    Series {
        name: String,
        volume: Option<f64>,
        volume_to: Option<f64>,
        label: Option<String>,
        extra: bool,
    },
    Standalone,
    Unclassified,
}

/// Reads an answer leniently: unknown ids are ignored, a repeated id keeps its first placement, and
/// an id the answer never mentions is `Unclassified` (FR-014).
pub fn placements(answer: Option<&ClassifyAnswer>, ids: &[String]) -> Vec<Placement> {
    let mut by_id: HashMap<&str, &ClassifiedItem> = HashMap::new();
    for item in answer.map(|a| a.items.as_slice()).unwrap_or_default() {
        by_id.entry(item.id.as_str()).or_insert(item);
    }
    ids.iter()
        .map(|id| match by_id.get(id.as_str()) {
            None => Placement::Unclassified,
            Some(item) => match item.series.as_deref().map(str::trim) {
                Some(name) if !name.is_empty() => {
                    let volume = item.volume.filter(|v| v.is_finite() && *v > 0.0);
                    Placement::Series {
                        name: name.to_string(),
                        volume,
                        // Only a real range: whole volumes, ending after it starts, at most 200 long.
                        volume_to: item.volume_to.filter(|to| {
                            volume.is_some_and(|from| {
                                from.fract() == 0.0
                                    && to.fract() == 0.0
                                    && *to > from
                                    && *to - from <= 200.0
                            })
                        }),
                        label: item.label.clone().filter(|l| !l.trim().is_empty()),
                        extra: item.extra,
                    }
                }
                _ => Placement::Standalone,
            },
        })
        .collect()
}

/// Groups placed archives into series (merged by [`series_key`]) and the standalone list. Series
/// without any volume number collapse into standalone when they hold a single archive.
pub fn build_groups(
    candidates: &[Candidate],
    placed: &[Placement],
) -> (Vec<SeriesGroup>, Vec<ArchiveRef>) {
    struct Building {
        name: String,
        volumes: BTreeMap<(u64, u64), VolumeEntry>,
        extras: Vec<ArchiveRef>,
    }
    let mut series: BTreeMap<String, Building> = BTreeMap::new();
    let mut standalone: Vec<ArchiveRef> = Vec::new();
    for (candidate, placement) in candidates.iter().zip(placed) {
        let reference = |unclassified| ArchiveRef {
            id: candidate.id.clone(),
            title: candidate.title.clone(),
            unclassified,
        };
        match placement {
            Placement::Series {
                name,
                volume,
                volume_to,
                label,
                extra,
            } => {
                let group = series.entry(series_key(name)).or_insert_with(|| Building {
                    name: name.clone(),
                    volumes: BTreeMap::new(),
                    extras: Vec::new(),
                });
                match volume {
                    Some(v) if !extra => {
                        let entry = group
                            .volumes
                            .entry((
                                (v * 1000.0).round() as u64,
                                (volume_to.unwrap_or(*v) * 1000.0).round() as u64,
                            ))
                            .or_insert_with(|| VolumeEntry {
                                volume: *v,
                                volume_to: *volume_to,
                                label: label.clone(),
                                archives: Vec::new(),
                            });
                        entry.archives.push(reference(false));
                    }
                    _ => group.extras.push(reference(false)),
                }
            }
            Placement::Standalone => standalone.push(reference(false)),
            Placement::Unclassified => standalone.push(reference(true)),
        }
    }
    let mut groups = Vec::new();
    for (_, b) in series {
        if b.volumes.is_empty() && b.extras.len() == 1 {
            standalone.extend(b.extras);
            continue;
        }
        let volumes: Vec<VolumeEntry> = b.volumes.into_values().collect();
        let owned = owned_volumes(&volumes);
        groups.push(SeriesGroup {
            name: b.name,
            missing: missing_ranges(&owned, None),
            volumes,
            extras: b.extras,
            latest: None,
            confidence: Confidence::Low,
            reason: String::new(),
        });
    }
    (groups, standalone)
}

/// Asks once, with one repair round. When the repaired answer still fails validation, the last
/// parsed answer is returned with `false` so the caller can use what it got.
async fn ask_checked<T: DeserializeOwned + Clone>(
    pool: &Pool,
    spec: &CallSpec,
    system: &str,
    user: &str,
    max_tokens: u32,
    validate: impl Fn(&T) -> Result<(), String>,
) -> Result<(T, bool), LlmError> {
    let last: std::sync::Mutex<Option<T>> = std::sync::Mutex::new(None);
    let result =
        crate::repair::json_chat_checked::<T>(pool, spec, system, user, 0.0, max_tokens, |v| {
            *last.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone());
            validate(v)
        })
        .await;
    match result {
        Ok(checked) => Ok((checked.value, true)),
        Err(e) if e.class() == LlmErrorClass::Rejected => last
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .map(|v| (v, false))
            .ok_or(e),
        Err(e) => Err(e),
    }
}

/// Whether a model failure means the analysis cannot go on (provider down, stopped) rather than one
/// bad answer the system can work around.
pub fn is_fatal(e: &LlmError) -> bool {
    !matches!(
        e.class(),
        LlmErrorClass::Malformed | LlmErrorClass::Rejected
    )
}

/// Step A over every candidate: chunked, a few chunks at a time. `on_chunk` reports progress.
pub async fn classify(
    pool: &Pool,
    cancel: &CancellationToken,
    candidates: &[Candidate],
    on_chunk: impl Fn(usize, usize),
) -> Result<Vec<Placement>, LlmError> {
    let system = crate::llm_prompts::missing_volumes_classify_system();
    let chunks: Vec<&[Candidate]> = candidates.chunks(CHUNK).collect();
    let total = chunks.len();
    let mut out = Vec::with_capacity(candidates.len());
    for (window_index, window) in chunks.chunks(CONCURRENT_CHUNKS).enumerate() {
        let calls = window
            .iter()
            .map(|chunk| classify_chunk(pool, cancel, &system, chunk));
        for placed in futures_util::future::join_all(calls).await {
            out.extend(placed?);
        }
        on_chunk(
            (window_index * CONCURRENT_CHUNKS + window.len()).min(total),
            total,
        );
    }
    Ok(out)
}

async fn classify_chunk(
    pool: &Pool,
    cancel: &CancellationToken,
    system: &str,
    chunk: &[Candidate],
) -> Result<Vec<Placement>, LlmError> {
    let ids: Vec<String> = (1..=chunk.len()).map(|i| format!("a{i}")).collect();
    let items: Vec<_> = chunk
        .iter()
        .zip(&ids)
        .map(|(c, id)| {
            let mut item = json!({ "id": id, "title": c.title });
            if !c.creators.is_empty() {
                item["creators"] = json!(c.creators);
            }
            if !c.series_tags.is_empty() {
                item["series_tags"] = json!(c.series_tags);
            }
            item
        })
        .collect();
    let user = json!({ "items": items }).to_string();
    // Recognising volume numbers in titles needs little reasoning; low effort keeps chunks fast.
    let spec = CallSpec::new(FeatureId::MISSING_VOLUMES)
        .with_cancel(cancel.clone())
        .with_effort(lanrurugi_llm::ReasoningEffort::Low);
    // Generous: a reasoning model spends part of the budget before it answers, and a cut-off answer
    // costs a whole retry.
    let max_tokens = (90 * chunk.len() + 800).min(8000) as u32;
    let answer = ask_checked::<ClassifyAnswer>(pool, &spec, system, &user, max_tokens, |a| {
        validate_classify(a, &ids)
    })
    .await;
    match answer {
        Ok((answer, _)) => Ok(placements(Some(&answer), &ids)),
        Err(e) if !is_fatal(&e) => Ok(placements(None, &ids)),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------- step B: series review

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewAnswer {
    pub series: Vec<ReviewedSeries>,
    #[serde(default)]
    pub related: Vec<ReviewedRelated>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewedRelated {
    pub name: String,
    #[serde(default)]
    pub volumes: Option<f64>,
    #[serde(default)]
    pub source: Option<LatestSource>,
    #[serde(default)]
    pub page: Option<usize>,
    pub confidence: Confidence,
    #[serde(default)]
    pub reason: String,
}

/// Related works one review conversation may name.
const MAX_RELATED: usize = 12;

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewedSeries {
    pub id: String,
    #[serde(default)]
    pub latest: Option<f64>,
    #[serde(default)]
    pub source: Option<LatestSource>,
    #[serde(default)]
    pub page: Option<usize>,
    pub confidence: Confidence,
    #[serde(default)]
    pub reason: String,
}

pub fn validate_review(answer: &ReviewAnswer, ids: &[String], pages: usize) -> Result<(), String> {
    let expected: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    for s in &answer.series {
        if !expected.contains(s.id.as_str()) || !seen.insert(s.id.as_str()) {
            return Err(format!("系列 id {} 未知或重复", s.id));
        }
        if s.latest.is_some() && s.source.is_none() {
            return Err(format!("系列 {} 给出了 latest 却没有 source", s.id));
        }
        if s.source == Some(LatestSource::Page) && !s.page.is_some_and(|p| (1..=pages).contains(&p))
        {
            return Err(format!(
                "系列 {} 的 source 为 page，但 page 不是 1..={pages}",
                s.id
            ));
        }
    }
    if seen.len() != ids.len() {
        return Err("每个系列都必须出现一次".to_string());
    }
    if answer.related.len() > MAX_RELATED {
        return Err(format!("related 最多 {MAX_RELATED} 项"));
    }
    for r in &answer.related {
        if r.name.trim().is_empty() {
            return Err("related 里有一项没有 name".to_string());
        }
        if r.source == Some(LatestSource::Page) && !r.page.is_some_and(|p| (1..=pages).contains(&p))
        {
            return Err(format!(
                "related「{}」的 source 为 page，但 page 不是 1..={pages}",
                r.name
            ));
        }
    }
    Ok(())
}

/// A series name with case, spaces and ASCII punctuation ignored, for telling two spellings apart.
fn name_key(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Drops a related work whose name appears in the title of one of the selection's standalone works:
/// the user has it, it just did not form a series of its own.
pub fn drop_owned_related(related: &mut Vec<RelatedWork>, standalone: &[ArchiveRef]) {
    related.retain(|r| {
        let name = name_key(&r.name);
        !standalone
            .iter()
            .any(|a| name_key(&a.title).contains(&name))
    });
}

/// Adds the review's related works to `out`, leaving out any that is one of the selection's own
/// series or already listed: the model is told to, but a near-identical name is easy to miss.
pub fn add_related(
    out: &mut Vec<RelatedWork>,
    reviewed: &[ReviewedRelated],
    groups: &[SeriesGroup],
    pages: &[PageSource],
) {
    let key = name_key;
    for r in reviewed.iter().take(MAX_RELATED) {
        let name: String = r.name.trim().chars().take(200).collect();
        let k = key(&name);
        if k.is_empty()
            || groups.iter().any(|g| key(&g.name) == k)
            || out.iter().any(|o| key(&o.name) == k)
        {
            continue;
        }
        out.push(RelatedWork {
            name,
            volumes: r
                .volumes
                .filter(|v| (1.0..=10_000.0).contains(v))
                .map(|v| v.floor() as u32),
            source: r.source,
            url: (r.source == Some(LatestSource::Page))
                .then(|| r.page.and_then(|p| pages.get(p - 1)).map(|p| p.url.clone()))
                .flatten(),
            confidence: r.confidence,
            reason: r.reason.chars().take(600).collect(),
        });
    }
}

/// Applies one reviewed series to its group and recomputes the gaps with the latest volume.
pub fn apply_review(group: &mut SeriesGroup, reviewed: &ReviewedSeries, pages: &[PageSource]) {
    group.confidence = reviewed.confidence;
    group.reason = reviewed.reason.chars().take(600).collect();
    group.latest = match (reviewed.latest, reviewed.source) {
        (Some(v), Some(source)) if (1.0..=10_000.0).contains(&v) => Some(Latest {
            volume: v.floor() as u32,
            source,
            url: (source == LatestSource::Page)
                .then(|| {
                    reviewed
                        .page
                        .and_then(|p| pages.get(p - 1))
                        .map(|p| p.url.clone())
                })
                .flatten(),
        }),
        _ => None,
    };
    let owned = owned_volumes(&group.volumes);
    group.missing = missing_ranges(&owned, group.latest.as_ref());
}

/// Pages one analysis may read in all, the hint's own included.
pub const MAX_PAGES: usize = 8;
/// Web searches one analysis may run.
pub const MAX_SEARCHES: usize = 5;
/// Results per search.
const SEARCH_RESULTS: u8 = 8;
/// Reference sites any page of which the model may open by address, linked from a read page or
/// not: encyclopedias and the book catalogues and shops Japanese Wikipedia's ISBN page
/// (`特別:文献資料`) lists. `(host, path prefix)`; a host also covers its subdomains.
pub const TRUSTED_SITES: &[(&str, &str)] = &[
    ("wikipedia.org", ""),
    ("ndlsearch.ndl.go.jp", ""),
    ("calil.jp", ""),
    ("amazon.co.jp", ""),
    ("kinokuniya.co.jp", ""),
    ("www.google.com", "/books"),
    ("books.google.com", ""),
    ("books.google.co.jp", ""),
    ("honto.jp", ""),
    ("shopping.bookoff.co.jp", ""),
    ("honyaclub.com", ""),
    ("books.rakuten.co.jp", ""),
    ("hanmoto.com", ""),
    ("e-hon.ne.jp", ""),
    ("yodobashi.com", ""),
    ("worldcat.org", ""),
    ("anobii.com", ""),
    ("goodreads.com", ""),
    ("librarything.com", ""),
    ("openlibrary.org", ""),
    ("addall.com", ""),
    ("amazon.com", ""),
];

/// Whether `url` is on one of [`TRUSTED_SITES`].
pub fn is_trusted(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    TRUSTED_SITES.iter().any(|(site, prefix)| {
        (host == *site || host.ends_with(&format!(".{site}"))) && parsed.path().starts_with(prefix)
    })
}

/// Model turns per review batch: searches, fetches, the answer, and its one repair.
const MAX_TURNS: usize = 18;

/// One search the model ran, for the report.
#[derive(Debug, Clone, Serialize)]
pub struct SearchRecord {
    pub query: String,
    pub results: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The pages the review has read and the searches it ran, and which pages it may still open:
/// those named in the hint, found by a search, or linked from a page it read. The model chooses
/// among them but cannot make up an address, so a page's text cannot talk it into sending library
/// titles somewhere. Search queries go only to DeepSeek, which receives the titles anyway.
pub struct Research {
    pub pages: Vec<PageSource>,
    pub searches: Vec<SearchRecord>,
    offered: HashSet<String>,
    fetcher: page_text::Fetcher,
    /// Set when web search is allowed for this analysis.
    search: Option<Pool>,
}

impl Research {
    pub fn new(
        hint_urls: &[String],
        pages: Vec<PageSource>,
        fetcher: page_text::Fetcher,
        search: Option<Pool>,
    ) -> Self {
        let mut research = Self {
            pages: Vec::new(),
            searches: Vec::new(),
            offered: hint_urls.iter().map(|u| page_text::url_key(u)).collect(),
            fetcher,
            search,
        };
        for page in pages {
            research.add(page);
        }
        research
    }

    fn add(&mut self, page: PageSource) {
        for link in &page.links {
            self.offered.insert(page_text::url_key(&link.url));
        }
        self.pages.push(page);
    }

    fn budget_left(&self) -> usize {
        MAX_PAGES.saturating_sub(self.pages.len())
    }

    fn searches_left(&self) -> usize {
        if self.search.is_some() {
            MAX_SEARCHES.saturating_sub(self.searches.len())
        } else {
            0
        }
    }

    /// The tools still worth offering: a search while searches remain, a fetch while pages remain
    /// and there is (or may be found) something to open.
    fn tools(&self) -> Vec<lanrurugi_llm::Tool> {
        let mut tools = Vec::new();
        if self.searches_left() > 0 {
            tools.push(web_search_tool());
        }
        if self.budget_left() > 0 && (!self.offered.is_empty() || self.searches_left() > 0) {
            tools.push(fetch_page_tool());
        }
        tools
    }

    /// Runs one search for the model. The text it returns is the tool result.
    async fn search(&mut self, query: &str) -> String {
        let Some(pool) = self.search.clone() else {
            return "这次分析没有开启联网搜索。".to_string();
        };
        if self.searches_left() == 0 {
            return format!("已经搜索了 {MAX_SEARCHES} 次，达到上限，请根据已有信息作答。");
        }
        match lanrurugi_llm::web::search(&pool, query, SEARCH_RESULTS).await {
            Ok(results) => {
                self.searches.push(SearchRecord {
                    query: query.to_string(),
                    results: results.len(),
                    error: None,
                });
                if results.is_empty() {
                    return "没有搜索结果，可以换个说法再搜。".to_string();
                }
                let mut out =
                    format!("搜索「{query}」的结果（可以用 fetch_page 打开其中的网址）：\n");
                out.push_str(crate::llm_prompts::UNTRUSTED_FRAME_OPEN);
                out.push('\n');
                for (i, r) in results.iter().enumerate() {
                    self.offered.insert(page_text::url_key(&r.url));
                    let date = r
                        .date
                        .as_deref()
                        .map(|d| format!("（{d}）"))
                        .unwrap_or_default();
                    out.push_str(&format!(
                        "{}. {} → {}{date}\n{}\n",
                        i + 1,
                        r.title,
                        r.url,
                        r.summary
                    ));
                }
                out.push_str(crate::llm_prompts::UNTRUSTED_FRAME_CLOSE);
                out
            }
            Err(e) => {
                self.searches.push(SearchRecord {
                    query: query.to_string(),
                    results: 0,
                    error: Some(e.message().to_string()),
                });
                format!("搜索失败：{}", e.message())
            }
        }
    }

    /// Opens `url` for the model, or says why not. The text it returns is the tool result.
    async fn open(&mut self, url: &str) -> String {
        let key = page_text::url_key(url);
        if let Some(n) = self
            .pages
            .iter()
            .position(|p| page_text::url_key(&p.url) == key)
        {
            return format!("这个页面已经读过了，是第 {} 页，请直接使用。", n + 1);
        }
        if !self.offered.contains(&key) && !is_trusted(url) {
            self.pages.push(page_text::not_linked(url));
            return "不能打开：只能打开用户提示里给的网址、搜索结果里的网址、已读网页链接列表里的网址，或维基百科与常见书目网站上的网页。"
                .to_string();
        }
        if self.budget_left() == 0 {
            return format!("已经读了 {MAX_PAGES} 个网页，达到上限，请根据已有信息作答。");
        }
        let page = self.fetcher.fetch(url).await;
        let n = self.pages.len() + 1;
        let described = describe_page(n, &page);
        self.add(page);
        described
    }
}

/// One page as the model sees it: number, outcome, text and links, framed as untrusted content.
fn describe_page(n: usize, page: &PageSource) -> String {
    use crate::llm_prompts::{UNTRUSTED_FRAME_CLOSE, UNTRUSTED_FRAME_OPEN};
    let mut out = format!("第 {n} 页：{}\n", page.url);
    if page.text.is_empty() {
        out.push_str(&format!(
            "读取失败：{}\n",
            page.detail.as_deref().unwrap_or("unknown")
        ));
        return out;
    }
    out.push_str(UNTRUSTED_FRAME_OPEN);
    out.push('\n');
    out.push_str(&page.text);
    if !page.links.is_empty() {
        out.push_str("\n\n[页面上的链接]\n");
        for link in &page.links {
            out.push_str(&format!("- {} → {}\n", link.text, link.url));
        }
    }
    out.push('\n');
    out.push_str(UNTRUSTED_FRAME_CLOSE);
    out
}

fn web_search_tool() -> lanrurugi_llm::Tool {
    lanrurugi_llm::Tool::function(
        "web_search",
        "联网搜索，返回若干结果的标题、网址和摘要。支持 site:ja.wikipedia.org、\"精确短语\"、-排除词 等语法。",
        json!({
            "type": "object",
            "properties": { "query": { "type": "string", "description": "搜索词，最多 128 个字符" } },
            "required": ["query"],
        }),
    )
}

fn fetch_page_tool() -> lanrurugi_llm::Tool {
    lanrurugi_llm::Tool::function(
        "fetch_page",
        "打开一个网页，返回它的正文文字和页面上的链接。只能打开用户提示里给的网址、搜索结果里的网址、已读网页链接列表里的网址，或维基百科与常见书目网站上的网页。",
        json!({
            "type": "object",
            "properties": { "url": { "type": "string", "description": "要打开的完整网址" } },
            "required": ["url"],
        }),
    )
}

/// Step B: per series, how far it goes and why. The model may open pages (see [`Research`])
/// before answering. A failed answer leaves those groups at low confidence with no reason rather
/// than failing the analysis, unless the provider itself is down.
pub async fn review<P: ReviewProgress>(
    run: &ReviewRun<'_, P>,
    groups: &mut [SeriesGroup],
    hint: &str,
    research: &mut Research,
    related: &mut Vec<RelatedWork>,
) -> Result<(), LlmError> {
    let batches = groups.len().div_ceil(REVIEW_CHUNK).max(1);
    for (index, batch) in groups.chunks_mut(REVIEW_CHUNK).enumerate() {
        let share = Share {
            start: index as f32 / batches as f32,
            width: 1.0 / batches as f32,
        };
        let ids: Vec<String> = (1..=batch.len()).map(|i| format!("s{i}")).collect();
        let series: Vec<_> = batch
            .iter()
            .zip(&ids)
            .map(|(g, id)| {
                json!({
                    "id": id,
                    "name": g.name,
                    "owned": g.volumes.iter().map(|v| {
                        let mut owned = json!({ "volume": v.volume });
                        if let Some(to) = v.volume_to {
                            owned["volume_to"] = json!(to);
                        }
                        if let Some(label) = &v.label {
                            owned["label"] = json!(label);
                        }
                        owned
                    }).collect::<Vec<_>>(),
                    "titles": g.volumes.iter().flat_map(|v| v.archives.iter()).chain(g.extras.iter())
                        .take(6).map(|a| a.title.as_str()).collect::<Vec<_>>(),
                    "extras": g.extras.len(),
                })
            })
            .collect();
        let pages: Vec<String> = research
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| describe_page(i + 1, p))
            .collect();
        let user = format!(
            "{}\n\n已读网页（{} 个，最多还能再打开 {} 个；还能搜索 {} 次）：\n{}",
            json!({ "hint": hint, "series": series }),
            pages.len(),
            research.budget_left(),
            research.searches_left(),
            if pages.is_empty() {
                "（无）".to_string()
            } else {
                pages.join("\n\n")
            },
        );
        match review_batch(run, &ids, &user, research, batch.len(), share).await {
            Ok(Some(answer)) => {
                let by_id: HashMap<&str, &ReviewedSeries> =
                    answer.series.iter().map(|s| (s.id.as_str(), s)).collect();
                for (group, id) in batch.iter_mut().zip(&ids) {
                    if let Some(reviewed) = by_id.get(id.as_str()) {
                        apply_review(group, reviewed, &research.pages);
                    }
                }
                add_related(related, &answer.related, batch, &research.pages);
            }
            Ok(None) => tracing::info!("missing volumes: series review gave no usable answer"),
            Err(e) if !is_fatal(&e) => {
                tracing::info!(
                    class = e.class().as_str(),
                    "missing volumes: series review fell back"
                );
            }
            Err(e) => return Err(e),
        }
    }
    // A later batch's series may have been named as related by an earlier one.
    related.retain(|r| {
        !groups
            .iter()
            .any(|g| name_key(&g.name) == name_key(&r.name))
    });
    Ok(())
}

/// What every review conversation of one analysis shares.
pub struct ReviewRun<'a, P> {
    pub pool: &'a Pool,
    pub cancel: &'a CancellationToken,
    /// The language the model writes its reasons in.
    pub lang: &'a str,
    pub progress: &'a P,
}

/// What the review is doing, for the job's progress: the step (`review` while the model thinks,
/// `search`, `fetch`) and how far through the review it is, 0..1.
pub trait ReviewProgress {
    fn step(
        &self,
        step: &'static str,
        fraction: f32,
    ) -> impl std::future::Future<Output = ()> + Send;
}

/// One review conversation's slice of the whole review's progress.
#[derive(Clone, Copy)]
struct Share {
    start: f32,
    width: f32,
}

impl Share {
    /// Progress after `turns` model replies. How many a conversation takes is not known in advance,
    /// so each reply covers 30 % of what is left: it always moves, never reaches the end early.
    fn after(self, turns: usize) -> f32 {
        self.start + self.width * (1.0 - 0.7_f32.powi(turns as i32))
    }
}

/// One review conversation: page fetches as the model asks, then its JSON answer, checked, with one
/// repair. `None` when no usable answer came back within [`MAX_TURNS`]; a repaired answer that is
/// still imperfect is used for the series it does cover.
async fn review_batch<P: ReviewProgress>(
    run: &ReviewRun<'_, P>,
    ids: &[String],
    user: &str,
    research: &mut Research,
    series_count: usize,
    share: Share,
) -> Result<Option<ReviewAnswer>, LlmError> {
    use lanrurugi_llm::{Message, ToolChatResponse};
    let ReviewRun {
        pool,
        cancel,
        lang,
        progress,
    } = *run;
    let tools = research.tools();
    let system = crate::llm_prompts::missing_volumes_review_system(
        lang,
        tools.iter().any(|t| t.function.name == "fetch_page"),
        tools.iter().any(|t| t.function.name == "web_search"),
    );
    let spec = CallSpec::new(FeatureId::MISSING_VOLUMES).with_cancel(cancel.clone());
    let max_tokens = (400 * series_count + 1500).min(8000) as u32;
    let mut messages = vec![Message::system(system), Message::user(user)];
    let mut repaired = false;
    for turns in 0..MAX_TURNS {
        progress.step("review", share.after(turns)).await;
        let turn =
            lanrurugi_llm::tool_chat(pool, &spec, &messages, &tools, 0.0, max_tokens, true).await?;
        // Passed back with the assistant turn: a request carrying tools must include it.
        let reasoning = turn.reasoning;
        match turn.response {
            ToolChatResponse::ToolCalls(calls) => {
                messages
                    .push(Message::assistant_tool_calls(calls.clone()).with_reasoning(reasoning));
                for call in calls {
                    let args = serde_json::from_str::<serde_json::Value>(&call.function.arguments)
                        .unwrap_or_default();
                    let arg = |name: &str| args[name].as_str().map(str::to_string);
                    let result = match (call.function.name.as_str(), arg("url"), arg("query")) {
                        ("fetch_page", Some(url), _) => {
                            progress.step("fetch", share.after(turns + 1)).await;
                            research.open(&url).await
                        }
                        ("web_search", _, Some(query)) => {
                            progress.step("search", share.after(turns + 1)).await;
                            research.search(&query).await
                        }
                        _ => "未知的工具或缺少参数。".to_string(),
                    };
                    messages.push(Message::tool_result(call.id, result));
                }
            }
            ToolChatResponse::Content(text) => {
                let defect = match crate::repair::parse_json::<ReviewAnswer>(&text) {
                    Ok(answer) => match validate_review(&answer, ids, research.pages.len()) {
                        Ok(()) => return Ok(Some(answer)),
                        Err(_) if repaired => return Ok(Some(answer)),
                        Err(defect) => defect,
                    },
                    Err(_) if repaired => return Ok(None),
                    Err(e) => crate::llm_prompts::unparseable_defect(&e),
                };
                repaired = true;
                messages.push(Message::assistant(text).with_reasoning(reasoning));
                messages.push(Message::user(format!(
                    "上面的回答有问题：{defect}。请改正后只输出完整的 JSON。"
                )));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reviewed_related(name: &str) -> ReviewedRelated {
        ReviewedRelated {
            name: name.to_string(),
            volumes: Some(1.0),
            source: Some(LatestSource::Guess),
            page: None,
            confidence: Confidence::Medium,
            reason: String::new(),
        }
    }

    #[test]
    fn related_works_skip_the_selections_own_series_repeats_and_owned_standalones() {
        let group = SeriesGroup {
            name: "Series A".to_string(),
            volumes: Vec::new(),
            extras: Vec::new(),
            missing: Vec::new(),
            latest: None,
            confidence: Confidence::High,
            reason: String::new(),
        };
        let mut out = Vec::new();
        add_related(
            &mut out,
            &[
                reviewed_related("series a"),
                reviewed_related("Side Story"),
                reviewed_related("Side  story"),
                reviewed_related("Owned Extra"),
            ],
            &[group],
            &[],
        );
        let names: Vec<&str> = out.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Side Story", "Owned Extra"]);

        drop_owned_related(
            &mut out,
            &[ArchiveRef {
                id: "x".to_string(),
                title: "[Author] Owned Extra (complete)".to_string(),
                unclassified: false,
            }],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "Side Story");
        assert_eq!(out[0].volumes, Some(1));
    }

    fn latest(volume: u32, source: LatestSource) -> Latest {
        Latest {
            volume,
            source,
            url: None,
        }
    }

    fn range(from: u32, to: u32, kind: GapKind, certain: bool) -> MissingRange {
        MissingRange {
            from,
            to,
            kind,
            certain,
        }
    }

    #[test]
    fn gaps_between_and_before_owned_volumes_are_certain() {
        assert_eq!(
            missing_ranges(&[2.0, 3.0, 5.0, 8.0], None),
            vec![
                range(1, 1, GapKind::Gap, true),
                range(4, 4, GapKind::Gap, true),
                range(6, 7, GapKind::Gap, true),
            ]
        );
    }

    #[test]
    fn the_tail_follows_the_latest_volume_and_its_source() {
        let owned = [1.0, 2.0, 3.0];
        assert_eq!(
            missing_ranges(&owned, Some(&latest(5, LatestSource::Hint))),
            vec![range(4, 5, GapKind::Tail, true)]
        );
        assert_eq!(
            missing_ranges(&owned, Some(&latest(5, LatestSource::Guess))),
            vec![range(4, 5, GapKind::Tail, false)]
        );
        // A latest volume below what is owned opens nothing.
        assert!(missing_ranges(&owned, Some(&latest(2, LatestSource::Page))).is_empty());
    }

    #[test]
    fn fractional_volumes_do_not_open_gaps() {
        assert_eq!(
            missing_ranges(&[1.0, 2.5, 3.0], None),
            vec![range(2, 2, GapKind::Gap, true)]
        );
        assert!(missing_ranges(&[0.5], None).is_empty());
    }

    fn candidate(id: &str, title: &str) -> Candidate {
        Candidate {
            id: id.into(),
            title: title.into(),
            creators: vec![],
            series_tags: vec![],
        }
    }

    fn item(id: &str, series: Option<&str>, volume: Option<f64>) -> ClassifiedItem {
        ClassifiedItem {
            id: id.into(),
            series: series.map(Into::into),
            volume,
            volume_to: None,
            label: None,
            extra: false,
        }
    }

    #[test]
    fn validation_names_unknown_repeated_and_missing_ids() {
        let ids: Vec<String> = vec!["a1".into(), "a2".into()];
        let ok = ClassifyAnswer {
            items: vec![item("a1", None, None), item("a2", None, None)],
        };
        assert!(validate_classify(&ok, &ids).is_ok());
        let unknown = ClassifyAnswer {
            items: vec![item("a1", None, None), item("a9", None, None)],
        };
        assert!(validate_classify(&unknown, &ids)
            .unwrap_err()
            .contains("a9"));
        let repeated = ClassifyAnswer {
            items: vec![
                item("a1", None, None),
                item("a1", None, None),
                item("a2", None, None),
            ],
        };
        assert!(validate_classify(&repeated, &ids).is_err());
        let missing = ClassifyAnswer {
            items: vec![item("a1", None, None)],
        };
        assert!(validate_classify(&missing, &ids)
            .unwrap_err()
            .contains("a2"));
    }

    #[test]
    fn an_imperfect_answer_still_places_every_archive_once() {
        let ids: Vec<String> = vec!["a1".into(), "a2".into(), "a3".into()];
        let answer = ClassifyAnswer {
            items: vec![
                item("a1", Some("X"), Some(1.0)),
                item("a1", Some("Y"), Some(9.0)),
                item("a9", Some("Z"), None),
                item("a2", Some(" "), None),
            ],
        };
        let placed = placements(Some(&answer), &ids);
        assert_eq!(
            placed,
            vec![
                Placement::Series {
                    name: "X".into(),
                    volume: Some(1.0),
                    volume_to: None,
                    label: None,
                    extra: false
                },
                Placement::Standalone,
                Placement::Unclassified,
            ]
        );
        assert!(placements(None, &ids)
            .iter()
            .all(|p| *p == Placement::Unclassified));
    }

    #[test]
    fn chunks_merge_by_series_key_and_versions_share_a_volume() {
        let candidates = vec![
            candidate("1", "Foo 1"),
            candidate("2", "Foo 2"),
            candidate("2b", "Foo 2 (another translation)"),
            candidate("4", "FOO 4"),
            candidate("x", "Unrelated"),
            candidate("u", "Lost"),
        ];
        let series = |name: &str, v: f64| Placement::Series {
            name: name.into(),
            volume: Some(v),
            volume_to: None,
            label: None,
            extra: false,
        };
        let placed = vec![
            series("Foo", 1.0),
            series("Foo", 2.0),
            series("Foo", 2.0),
            series("FOO!", 4.0),
            Placement::Standalone,
            Placement::Unclassified,
        ];
        let (groups, standalone) = build_groups(&candidates, &placed);
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.volumes.len(), 3);
        assert_eq!(g.volumes[1].archives.len(), 2);
        assert_eq!(g.missing, vec![range(3, 3, GapKind::Gap, true)]);
        assert_eq!(standalone.len(), 2);
        assert!(standalone[1].unclassified);
    }

    #[test]
    fn an_omnibus_counts_every_volume_it_holds() {
        let ids: Vec<String> = vec!["a1".into(), "a2".into()];
        let mut omnibus = item("a1", Some("Foo"), Some(1.0));
        omnibus.volume_to = Some(5.0);
        let answer = ClassifyAnswer {
            items: vec![omnibus, item("a2", Some("Foo"), Some(8.0))],
        };
        let placed = placements(Some(&answer), &ids);
        let candidates = vec![
            candidate("a1", "Foo 第01-05巻"),
            candidate("a2", "Foo 第08巻"),
        ];
        let (groups, _) = build_groups(&candidates, &placed);
        assert_eq!(groups[0].volumes[0].volume_to, Some(5.0));
        assert_eq!(groups[0].missing, vec![range(6, 7, GapKind::Gap, true)]);
    }

    #[test]
    fn trusted_sites_cover_subdomains_and_their_path_only() {
        assert!(is_trusted("https://ja.wikipedia.org/wiki/Foo"));
        assert!(is_trusted("https://www.amazon.co.jp/dp/123"));
        assert!(is_trusted("https://www.google.com/books/edition/x"));
        assert!(!is_trusted("https://www.google.com/search?q=x"));
        assert!(!is_trusted("https://evilwikipedia.org/x"));
        assert!(!is_trusted("ftp://ja.wikipedia.org/x"));
    }

    #[test]
    fn a_review_sets_the_latest_volume_and_recomputes_the_tail() {
        let candidates = vec![candidate("1", "Foo 1"), candidate("2", "Foo 2")];
        let series = |v: f64| Placement::Series {
            name: "Foo".into(),
            volume: Some(v),
            volume_to: None,
            label: None,
            extra: false,
        };
        let (mut groups, _) = build_groups(&candidates, &[series(1.0), series(2.0)]);
        let pages = vec![PageSource {
            url: "https://example.org/foo".into(),
            status: super::super::page_text::PageStatus::Ok,
            detail: None,
            chars: 10,
            text: "全4巻".into(),
            links: Vec::new(),
        }];
        let reviewed = ReviewedSeries {
            id: "s1".into(),
            latest: Some(4.0),
            source: Some(LatestSource::Page),
            page: Some(1),
            confidence: Confidence::High,
            reason: "页面列出全 4 卷".into(),
        };
        let answer = ReviewAnswer {
            series: vec![reviewed.clone()],
            related: Vec::new(),
        };
        assert!(validate_review(&answer, &["s1".to_string()], 1).is_ok());
        assert!(validate_review(&answer, &["s1".to_string()], 0).is_err());
        apply_review(&mut groups[0], &reviewed, &pages);
        let g = &groups[0];
        assert_eq!(
            g.latest.as_ref().unwrap().url.as_deref(),
            Some("https://example.org/foo")
        );
        assert_eq!(g.missing, vec![range(3, 4, GapKind::Tail, true)]);
        assert_eq!(g.confidence, Confidence::High);
    }
}

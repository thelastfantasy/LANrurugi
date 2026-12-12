//! The analysis itself. The model recognises — which series a title belongs to, which volume it is,
//! how far a series goes according to the hint or a page — and the server does the arithmetic, so
//! chunked answers merge cleanly and a gap is never miscounted (research.md §1–§3).

use std::collections::{BTreeMap, HashMap, HashSet};

use deadpool_redis::Pool;
use lanrurugi_llm::{CallSpec, FeatureId, LlmError, LlmErrorClass};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::page_text::PageSource;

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

#[derive(Debug, Clone, Serialize)]
pub struct MissingVolumeReport {
    pub series: Vec<SeriesGroup>,
    pub standalone: Vec<ArchiveRef>,
    pub pages: Vec<PageSource>,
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
                Some(name) if !name.is_empty() => Placement::Series {
                    name: name.to_string(),
                    volume: item.volume.filter(|v| v.is_finite() && *v > 0.0),
                    label: item.label.clone().filter(|l| !l.trim().is_empty()),
                    extra: item.extra,
                },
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
        volumes: BTreeMap<u64, VolumeEntry>,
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
                            .entry((v * 1000.0).round() as u64)
                            .or_insert_with(|| VolumeEntry {
                                volume: *v,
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
        let owned: Vec<f64> = volumes.iter().map(|v| v.volume).collect();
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
    let spec = CallSpec::new(FeatureId::MISSING_VOLUMES).with_cancel(cancel.clone());
    let max_tokens = (45 * chunk.len() + 200) as u32;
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
}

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
    Ok(())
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
    let owned: Vec<f64> = group.volumes.iter().map(|v| v.volume).collect();
    group.missing = missing_ranges(&owned, group.latest.as_ref());
}

/// Step B: per series, how far it goes and why. A failed call leaves those groups at low
/// confidence with no reason rather than failing the analysis, unless the provider itself is down.
pub async fn review(
    pool: &Pool,
    cancel: &CancellationToken,
    groups: &mut [SeriesGroup],
    hint: &str,
    pages: &[PageSource],
    lang: &str,
) -> Result<(), LlmError> {
    let system = crate::llm_prompts::missing_volumes_review_system(lang);
    let page_texts: Vec<_> = pages
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.text.is_empty())
        .map(|(i, p)| json!({ "page": i + 1, "url": p.url, "text": p.text }))
        .collect();
    for batch in groups.chunks_mut(REVIEW_CHUNK) {
        let ids: Vec<String> = (1..=batch.len()).map(|i| format!("s{i}")).collect();
        let series: Vec<_> = batch
            .iter()
            .zip(&ids)
            .map(|(g, id)| {
                json!({
                    "id": id,
                    "name": g.name,
                    "owned": g.volumes.iter().map(|v| match &v.label {
                        Some(label) => json!({ "volume": v.volume, "label": label }),
                        None => json!({ "volume": v.volume }),
                    }).collect::<Vec<_>>(),
                    "titles": g.volumes.iter().flat_map(|v| v.archives.iter()).chain(g.extras.iter())
                        .take(6).map(|a| a.title.as_str()).collect::<Vec<_>>(),
                    "extras": g.extras.len(),
                })
            })
            .collect();
        let user = json!({ "hint": hint, "pages": page_texts, "series": series }).to_string();
        let spec = CallSpec::new(FeatureId::MISSING_VOLUMES).with_cancel(cancel.clone());
        let max_tokens = (220 * batch.len() + 200).min(8000) as u32;
        let answer = ask_checked::<ReviewAnswer>(pool, &spec, &system, &user, max_tokens, |a| {
            validate_review(a, &ids, pages.len())
        })
        .await;
        match answer {
            Ok((answer, _)) => {
                let by_id: HashMap<&str, &ReviewedSeries> =
                    answer.series.iter().map(|s| (s.id.as_str(), s)).collect();
                for (group, id) in batch.iter_mut().zip(&ids) {
                    if let Some(reviewed) = by_id.get(id.as_str()) {
                        apply_review(group, reviewed, pages);
                    }
                }
            }
            Err(e) if !is_fatal(&e) => {
                tracing::info!(
                    class = e.class().as_str(),
                    "missing volumes: series review fell back"
                );
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_review_sets_the_latest_volume_and_recomputes_the_tail() {
        let candidates = vec![candidate("1", "Foo 1"), candidate("2", "Foo 2")];
        let series = |v: f64| Placement::Series {
            name: "Foo".into(),
            volume: Some(v),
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

//! Deep duplicate scan (spec 034): pairs whose pages match, whatever their covers look like.
//!
//! Candidates come from identical page files (size + CRC32 from 031's fingerprint store, read from
//! the archive's directory without decoding) and from a few sampled pages' picture hashes; each
//! candidate is then aligned page by page. Every picture hash goes through the fingerprint store,
//! so a rescan decodes only archives whose file changed. The pure functions come first, the store
//! I/O after.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use lanrurugi_scanner::fingerprints::FingerprintStore;

use super::model::{EvidenceMethod, PairEvidence};

/// Where in a book the samples are taken; each is a run of [`SAMPLE_RUN`] pages, so two versions
/// offset by up to two pages still share a page in every run.
const SAMPLE_POSITIONS: [f64; 6] = [0.15, 0.30, 0.45, 0.60, 0.75, 0.90];
const SAMPLE_RUN: usize = 3;
/// Same as the manual comparison: two pages this close are the same picture.
const MATCH_DISTANCE: u32 = 6;
/// Fewer pages than this is too little evidence to call two archives the same.
const MIN_PAGES: usize = 4;
/// Identical page files two archives must share to be compared.
const MIN_SHARED_FILES: usize = 3;
/// A page file found in more archives than this is a stock page (blank, credits), not evidence.
const COMMON_FILE_LIMIT: usize = 8;
/// Sampled pages of one archive that must find a match in the other.
const MIN_SAMPLE_HITS: usize = 2;
/// Bit widths of the bands sampled hashes are bucketed by: seven bands, so two hashes at most
/// [`MATCH_DISTANCE`] apart always share one exactly.
const SAMPLE_BANDS: [u32; 7] = [9, 9, 9, 9, 9, 9, 10];
/// A band bucket bigger than this cannot discriminate; it is skipped like `detect`'s. Nine-bit bands
/// average a few hundred entries on a 10,000-book library, so the cap sits well above that.
const MAX_SAMPLE_BUCKET: usize = 4096;
/// Alignment is quadratic; pairs bigger than this are left to the manual comparison.
const MAX_ALIGNMENT_CELLS: usize = 4_000_000;
/// Measured on the development library: true duplicates cover 59–96 % of the shorter book (a heavy
/// re-encode moves a quarter of its pages past [`MATCH_DISTANCE`]); two unrelated books by one
/// artist reach roughly 13 % through chance near-matches.
const MIN_COVERAGE: f64 = 0.5;
const MIN_MATCHED: usize = 8;
/// Of the shorter archive's four quarters, how many must hold a match.
const MIN_QUARTERS: usize = 3;
const CONTAINMENT_COVERAGE: f64 = 0.9;
/// Page-count ratio from which a pair is not a duplicate: at most one archive contains the other.
const CONTAINMENT_RATIO: f64 = 1.5;
/// Archives per batch: progress and the stop check come between batches.
const BATCH: usize = 32;

/// Indices (0-based, ascending, unique) of the pages sampled from a book of `pages` pages; every
/// page of a short book.
pub fn sample_indices(pages: usize) -> Vec<usize> {
    if pages < MIN_PAGES {
        return Vec::new();
    }
    if pages <= SAMPLE_POSITIONS.len() * SAMPLE_RUN {
        return (0..pages).collect();
    }
    let mut out: Vec<usize> = Vec::new();
    for position in SAMPLE_POSITIONS {
        let centre = (position * (pages - 1) as f64).round() as usize;
        let start = centre
            .saturating_sub(SAMPLE_RUN / 2)
            .min(pages - SAMPLE_RUN);
        out.extend(start..start + SAMPLE_RUN);
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// A blank or flat page hashes to (nearly) all zeros or ones; such pages match each other across
/// unrelated books and say nothing.
fn informative(hash: u64) -> bool {
    (8..=56).contains(&hash.count_ones())
}

/// A still page's two hashes: 031's plain one, and 034's of the normalized content box (absent
/// when recorded before 034). Two pages compare by the nearer of the hashes both have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pic {
    pub plain: u64,
    pub normalized: Option<u64>,
}

impl Pic {
    fn kinds(self) -> [Option<u64>; 2] {
        [Some(self.plain), self.normalized].map(|h| h.filter(|h| informative(*h)))
    }

    /// The nearer of the two hashes' distances; `None` when no informative hash is shared.
    fn distance(self, other: Pic) -> Option<u32> {
        self.kinds()
            .into_iter()
            .zip(other.kinds())
            .filter_map(|(x, y)| Some((x? ^ y?).count_ones()))
            .min()
    }
}

fn ordered(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

/// Pairs sharing at least [`MIN_SHARED_FILES`] identical page files (`(size, crc32)`), ignoring
/// files found in more than [`COMMON_FILE_LIMIT`] archives.
pub fn identical_page_candidates(
    files: &HashMap<String, Vec<(u64, u32)>>,
) -> HashSet<(String, String)> {
    let mut holders: HashMap<(u64, u32), Vec<&str>> = HashMap::new();
    for (id, pages) in files {
        let unique: HashSet<&(u64, u32)> = pages.iter().collect();
        for key in unique {
            holders.entry(*key).or_default().push(id.as_str());
        }
    }
    let mut shared: HashMap<(String, String), usize> = HashMap::new();
    for ids in holders.values() {
        if ids.len() < 2 || ids.len() > COMMON_FILE_LIMIT {
            continue;
        }
        for (i, a) in ids.iter().enumerate() {
            for b in &ids[i + 1..] {
                *shared.entry(ordered(a, b)).or_default() += 1;
            }
        }
    }
    shared
        .into_iter()
        .filter(|(_, n)| *n >= MIN_SHARED_FILES)
        .map(|(pair, _)| pair)
        .collect()
}

/// Pairs where at least [`MIN_SAMPLE_HITS`] of one archive's sampled pages are within
/// [`MATCH_DISTANCE`] of a sampled page of the other, found through [`SAMPLE_BANDS`]. One-byte bands
/// would do too, but on a 10,000-book library every byte bucket outgrows [`MAX_SAMPLE_BUCKET`];
/// 16-bit ones stay small but miss the 4–6-bit re-encodes a real pair was made of.
pub fn sampled_candidates(samples: &HashMap<String, Vec<Pic>>) -> HashSet<(String, String)> {
    let ids: Vec<&String> = samples.keys().collect();
    // Bucket key: (hash kind, band, band bits); entry: (archive, sample, hash). Each kind is only
    // compared with its own kind.
    type Entry = (usize, usize, u64);
    let mut buckets: HashMap<(u8, u8, u16), Vec<Entry>> = HashMap::new();
    let bands: Vec<(u8, u32, u64)> = SAMPLE_BANDS
        .iter()
        .scan(0u32, |shift, width| {
            let band = (*shift, (1u64 << width) - 1);
            *shift += width;
            Some(band)
        })
        .enumerate()
        .map(|(i, (shift, mask))| (i as u8, shift, mask))
        .collect();
    for (index, id) in ids.iter().enumerate() {
        for (sample, pic) in samples[*id].iter().enumerate() {
            for (kind, hash) in pic.kinds().into_iter().enumerate() {
                let Some(hash) = hash else { continue };
                for (band, shift, mask) in &bands {
                    buckets
                        .entry((kind as u8, *band, ((hash >> shift) & mask) as u16))
                        .or_default()
                        .push((index, sample, hash));
                }
            }
        }
    }
    // Per pair (lower archive index first): its samples that found a match in the other.
    let mut hits: HashMap<(usize, usize), HashSet<usize>> = HashMap::new();
    for entries in buckets.values() {
        if entries.len() < 2 || entries.len() > MAX_SAMPLE_BUCKET {
            continue;
        }
        for (i, (ia, sa, ha)) in entries.iter().enumerate() {
            for (ib, sb, hb) in &entries[i + 1..] {
                if ia == ib || (ha ^ hb).count_ones() > MATCH_DISTANCE {
                    continue;
                }
                let (key, sample) = if ia < ib {
                    ((*ia, *ib), *sa)
                } else {
                    ((*ib, *ia), *sb)
                };
                hits.entry(key).or_default().insert(sample);
            }
        }
    }
    hits.into_iter()
        .filter(|(_, found)| found.len() >= MIN_SAMPLE_HITS)
        .map(|((a, b), _)| ordered(ids[a], ids[b]))
        .collect()
}

/// The longest order-preserving matching between two books' pages: `(page in a, page in b)`,
/// ascending. Unbanded, so a chapter found in the middle of an anthology still aligns. A page
/// without a usable hash (animated, unreadable, blank) matches nothing.
pub fn align(a: &[Option<Pic>], b: &[Option<Pic>]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 || n.saturating_mul(m) > MAX_ALIGNMENT_CELLS {
        return Vec::new();
    }
    let dist = |i: usize, j: usize| a[i]?.distance(b[j]?);
    // A re-scan's pages sit a little past MATCH_DISTANCE but still stand out; the same rule the
    // manual comparison uses.
    let distinct: HashSet<(usize, usize)> =
        lanrurugi_imgcompare::alignment::distinct_matches(n, m, dist, |_, _| true)
            .into_iter()
            .collect();
    let same = |i: usize, j: usize| {
        dist(i, j).is_some_and(|d| d <= MATCH_DISTANCE) || distinct.contains(&(i, j))
    };
    let width = m + 1;
    let mut best = vec![0u32; (n + 1) * width];
    for i in 1..=n {
        for j in 1..=m {
            best[i * width + j] = if same(i - 1, j - 1) {
                best[(i - 1) * width + j - 1] + 1
            } else {
                best[(i - 1) * width + j].max(best[i * width + j - 1])
            };
        }
    }
    let mut out = Vec::with_capacity(best[n * width + m] as usize);
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        if same(i - 1, j - 1) && best[i * width + j] == best[(i - 1) * width + j - 1] + 1 {
            out.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else if best[(i - 1) * width + j] >= best[i * width + j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    out.reverse();
    out
}

/// What a page alignment says about two archives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judgement {
    Duplicate,
    /// `a` holds (nearly) all of `b`'s pages, or the reverse.
    AContainsB,
    BContainsA,
}

/// Spec FR-005/FR-006: enough of the shorter archive matched, spread over the book; a much longer
/// partner makes it containment or nothing, never a duplicate.
pub fn judge(pages_a: usize, pages_b: usize, matches: &[(usize, usize)]) -> Option<Judgement> {
    let short = pages_a.min(pages_b);
    let long = pages_a.max(pages_b);
    if short < MIN_PAGES {
        return None;
    }
    let matched = matches.len();
    let short_is_a = pages_a <= pages_b;
    let quarters: HashSet<usize> = matches
        .iter()
        .map(|(i, j)| if short_is_a { *i } else { *j })
        .map(|page| page * 4 / short)
        .collect();
    if quarters.len() < MIN_QUARTERS {
        return None;
    }
    let coverage = matched as f64 / short as f64;
    if long as f64 / short as f64 >= CONTAINMENT_RATIO {
        if coverage < CONTAINMENT_COVERAGE {
            return None;
        }
        return Some(if short_is_a {
            Judgement::BContainsA
        } else {
            Judgement::AContainsB
        });
    }
    (coverage >= MIN_COVERAGE && matched >= MIN_MATCHED.min(short)).then_some(Judgement::Duplicate)
}

/// The stored evidence for a judged pair.
pub fn page_evidence(
    a: &str,
    b: &str,
    pages_a: usize,
    pages_b: usize,
    matched: usize,
    judgement: Judgement,
) -> PairEvidence {
    let coverage = |pages: usize| matched as f64 / pages.max(1) as f64;
    PairEvidence {
        a: a.to_string(),
        b: b.to_string(),
        // No cover distance stands behind this pair: the page share fills the similarity slot the
        // cards sort and colour by.
        distance: 64,
        similarity: coverage(pages_a.max(pages_b)),
        method: EvidenceMethod::Pages,
        pages_matched: Some(matched as u32),
        coverage_a: Some(coverage(pages_a)),
        coverage_b: Some(coverage(pages_b)),
        contains: match judgement {
            Judgement::Duplicate => None,
            Judgement::AContainsB => Some(a.to_string()),
            Judgement::BContainsA => Some(b.to_string()),
        },
        ..Default::default()
    }
}

/// A picture hash as 031 stores it; animations have no single hash to align.
fn still_hash(raw: &str) -> Option<Pic> {
    match crate::page_relocate::Picture::decode(raw)? {
        crate::page_relocate::Picture::Still { plain, normalized } => Some(Pic {
            plain: u64::from_be_bytes(plain),
            normalized: normalized.map(u64::from_be_bytes),
        }),
        crate::page_relocate::Picture::Animated { .. } => None,
    }
}

/// One archive the deep scan looks at.
#[derive(Debug, Clone)]
pub struct DeepInput {
    pub id: String,
    pub path: PathBuf,
}

/// What the fingerprint phase learned about the library.
#[derive(Debug, Default)]
pub struct Prepared {
    /// `(size, crc32)` of every page, per archive.
    pub files: HashMap<String, Vec<(u64, u32)>>,
    /// Sampled pages' hashes, per archive.
    pub samples: HashMap<String, Vec<Pic>>,
    /// Archives left out: books, unreadable or encrypted files, too few pages.
    pub skipped: usize,
    /// Pages decoded for this phase (0 on a rescan of unchanged archives).
    pub decoded: usize,
}

enum Prepared1 {
    Skipped,
    Ready {
        files: Vec<(u64, u32)>,
        samples: Vec<Pic>,
        decoded: usize,
    },
}

/// The pictures `names` still lack in `id`'s stored fingerprints.
fn missing_pictures(store: &FingerprintStore, input: &DeepInput, names: &[String]) -> usize {
    store
        .load(&input.id, &input.path)
        .map(|fp| {
            names
                .iter()
                .filter(|n| {
                    fp.page(n).is_some_and(|p| {
                        !p.phash
                            .as_deref()
                            .is_some_and(crate::page_relocate::picture_is_current)
                    })
                })
                .count()
        })
        .unwrap_or(names.len())
}

fn prepare_one(store: &FingerprintStore, input: &DeepInput) -> Prepared1 {
    if lanrurugi_scanner::archive_format::is_book(&input.path) {
        return Prepared1::Skipped;
    }
    let Ok(fp) = store.layer1(&input.id, &input.path) else {
        return Prepared1::Skipped;
    };
    if fp.pages.len() < MIN_PAGES {
        return Prepared1::Skipped;
    }
    let files = fp
        .pages
        .iter()
        .filter_map(|p| Some((p.size?, p.crc32?)))
        .collect();
    let names: Vec<String> = sample_indices(fp.pages.len())
        .into_iter()
        .map(|i| fp.pages[i].name.clone())
        .collect();
    let decoded = missing_pictures(store, input, &names);
    let Ok(pictures) = store.ensure_phash(
        &input.id,
        &input.path,
        &names,
        crate::page_relocate::picture_is_current,
        crate::page_relocate::picture_text,
    ) else {
        return Prepared1::Skipped;
    };
    let samples = names
        .iter()
        .filter_map(|n| still_hash(pictures.get(n)?))
        .collect();
    Prepared1::Ready {
        files,
        samples,
        decoded,
    }
}

type Progress<'a> = &'a (dyn Fn(usize, usize) + Send + Sync);

/// Fingerprint phase: page files and sampled pictures of every input, batch by batch on the shared
/// capped pool, stopping between batches when `cancel` fires.
pub async fn prepare(
    store: &FingerprintStore,
    inputs: Vec<DeepInput>,
    cancel: &tokio_util::sync::CancellationToken,
    progress: Progress<'_>,
) -> Result<Prepared, String> {
    let total = inputs.len();
    let mut out = Prepared::default();
    let mut done = 0;
    for batch in inputs.chunks(BATCH) {
        if cancel.is_cancelled() {
            return Err(super::SCAN_CANCELLED.to_string());
        }
        let store = Arc::new(store.clone());
        let results = lanrurugi_core::concurrency::parallel_map(batch.to_vec(), move |input| {
            let result = prepare_one(&store, &input);
            (input.id, result)
        })
        .await
        .map_err(|e| e.to_string())?;
        for (id, result) in results {
            match result {
                Prepared1::Skipped => out.skipped += 1,
                Prepared1::Ready {
                    files,
                    samples,
                    decoded,
                } => {
                    out.decoded += decoded;
                    out.files.insert(id.clone(), files);
                    out.samples.insert(id, samples);
                }
            }
        }
        done += batch.len();
        progress(done, total);
    }
    Ok(out)
}

/// Every page's hash of one archive, in page order, computing and storing those it lacks.
fn all_pages(store: &FingerprintStore, input: &DeepInput) -> Option<(Vec<Option<Pic>>, usize)> {
    let fp = store.layer1(&input.id, &input.path).ok()?;
    let names: Vec<String> = fp.pages.iter().map(|p| p.name.clone()).collect();
    let decoded = missing_pictures(store, input, &names);
    let pictures = store
        .ensure_phash(
            &input.id,
            &input.path,
            &names,
            crate::page_relocate::picture_is_current,
            crate::page_relocate::picture_text,
        )
        .ok()?;
    let hashes = names
        .iter()
        .map(|n| pictures.get(n).and_then(|raw| still_hash(raw)))
        .collect();
    Some((hashes, decoded))
}

/// What the verify phase found.
#[derive(Debug, Default)]
pub struct Verified {
    pub duplicates: Vec<PairEvidence>,
    pub containment: Vec<PairEvidence>,
    /// Pages decoded for this phase.
    pub decoded: usize,
}

/// Verify phase: every page of each archive in a candidate pair, then one alignment per pair.
/// Progress counts archives, then pairs, against their sum.
pub async fn verify(
    store: &FingerprintStore,
    pairs: Vec<(String, String)>,
    inputs: &HashMap<String, DeepInput>,
    cancel: &tokio_util::sync::CancellationToken,
    progress: Progress<'_>,
) -> Result<Verified, String> {
    let involved: Vec<DeepInput> = {
        let ids: HashSet<&String> = pairs.iter().flat_map(|(a, b)| [a, b]).collect();
        ids.into_iter()
            .filter_map(|id| inputs.get(id).cloned())
            .collect()
    };
    let total = involved.len() + pairs.len();
    let mut out = Verified::default();
    let mut pages: HashMap<String, Arc<Vec<Option<Pic>>>> = HashMap::new();
    let mut done = 0;
    for batch in involved.chunks(BATCH) {
        if cancel.is_cancelled() {
            return Err(super::SCAN_CANCELLED.to_string());
        }
        let store = Arc::new(store.clone());
        let results = lanrurugi_core::concurrency::parallel_map(batch.to_vec(), move |input| {
            let result = all_pages(&store, &input);
            (input.id, result)
        })
        .await
        .map_err(|e| e.to_string())?;
        for (id, result) in results {
            if let Some((hashes, decoded)) = result {
                out.decoded += decoded;
                pages.insert(id, Arc::new(hashes));
            }
        }
        done += batch.len();
        progress(done, total);
    }
    type Pages = Arc<Vec<Option<Pic>>>;
    let jobs: Vec<(String, String, Pages, Pages)> = pairs
        .into_iter()
        .filter_map(|(a, b)| {
            let (pa, pb) = (pages.get(&a)?.clone(), pages.get(&b)?.clone());
            Some((a, b, pa, pb))
        })
        .collect();
    for batch in jobs.chunks(BATCH * 8) {
        if cancel.is_cancelled() {
            return Err(super::SCAN_CANCELLED.to_string());
        }
        let results =
            lanrurugi_core::concurrency::parallel_map(batch.to_vec(), |(a, b, pa, pb)| {
                let matches = align(&pa, &pb);
                judge(pa.len(), pb.len(), &matches)
                    .map(|j| page_evidence(&a, &b, pa.len(), pb.len(), matches.len(), j))
            })
            .await
            .map_err(|e| e.to_string())?;
        for evidence in results.into_iter().flatten() {
            if evidence.contains.is_some() {
                out.containment.push(evidence);
            } else {
                out.duplicates.push(evidence);
            }
        }
        done += batch.len();
        progress(done.min(total), total);
    }
    Ok(out)
}

/// One group per containing archive: it and everything found inside it (an anthology and each copy
/// of each chapter it holds), so two copies of one chapter do not make two near-identical cards.
pub fn containment_groups(pairs: &[PairEvidence], now: i64) -> Vec<super::model::GroupRecord> {
    let mut by_container: std::collections::BTreeMap<&str, Vec<&PairEvidence>> =
        std::collections::BTreeMap::new();
    for pair in pairs {
        if let Some(container) = pair.contains.as_deref() {
            by_container.entry(container).or_default().push(pair);
        }
    }
    by_container
        .into_iter()
        .map(|(container, pairs)| {
            let mut members: Vec<String> = pairs
                .iter()
                .flat_map(|p| [p.a.clone(), p.b.clone()])
                .chain([container.to_string()])
                .collect();
            members.sort();
            members.dedup();
            super::model::GroupRecord {
                algorithm: super::detect::PAGES_ALGORITHM.to_string(),
                threshold: 0,
                built_at: now,
                members,
                pairs: pairs.into_iter().cloned().collect(),
                containment: true,
                ..Default::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A distinct, informative hash per page number.
    fn page(n: u64) -> u64 {
        // Spread bits so neighbouring numbers are far apart and roughly half the bits are set.
        n.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5555_5555_5555_5555
    }

    fn pic(plain: u64) -> Pic {
        Pic {
            plain,
            normalized: None,
        }
    }

    fn book(range: std::ops::Range<u64>) -> Vec<Option<Pic>> {
        range.map(|n| Some(pic(page(n)))).collect()
    }

    #[test]
    fn samples_are_runs_spread_over_the_book_and_short_books_are_sampled_whole() {
        assert!(sample_indices(3).is_empty());
        assert_eq!(sample_indices(10), (0..10).collect::<Vec<_>>());
        let s = sample_indices(160);
        assert_eq!(s.len(), 18);
        assert!(s.contains(&24) && s.contains(&143), "{s:?}");
        // Two versions one page apart still sample a common page in every run.
        let t: HashSet<usize> = sample_indices(162).into_iter().map(|i| i - 1).collect();
        let shared = s.iter().filter(|i| t.contains(i)).count();
        assert!(shared >= 6, "{shared}");
    }

    #[test]
    fn identical_files_need_three_shared_and_ignore_stock_pages() {
        let mut files: HashMap<String, Vec<(u64, u32)>> = HashMap::new();
        files.insert("a".into(), vec![(1, 1), (2, 2), (3, 3), (9, 9)]);
        files.insert("b".into(), vec![(1, 1), (2, 2), (3, 3)]);
        files.insert("c".into(), vec![(1, 1), (5, 5), (9, 9)]);
        let found = identical_page_candidates(&files);
        assert!(found.contains(&("a".into(), "b".into())));
        assert!(
            !found.contains(&("a".into(), "c".into())),
            "only two shared"
        );
        // A page in more than COMMON_FILE_LIMIT archives counts for nothing.
        let mut stock: HashMap<String, Vec<(u64, u32)>> = HashMap::new();
        for i in 0..=COMMON_FILE_LIMIT {
            stock.insert(format!("s{i}"), vec![(7, 7), (8, 8), (9, 9)]);
        }
        assert!(identical_page_candidates(&stock).is_empty());
    }

    #[test]
    fn sampled_pages_find_near_copies_but_not_a_single_shared_page() {
        let mut samples: HashMap<String, Vec<Pic>> = HashMap::new();
        samples.insert("a".into(), (0..18).map(|n| pic(page(n))).collect());
        // A heavily recompressed copy: every hash six bits off.
        samples.insert(
            "b".into(),
            (0..18)
                .map(|n| pic(page(n) ^ 0x8040_2010_0804_0000))
                .collect(),
        );
        // Shares only one page with `a`.
        samples.insert(
            "c".into(),
            (100..117).chain([3]).map(|n| pic(page(n))).collect(),
        );
        // A re-scan: plain hashes far off, the normalized ones close.
        let rescan = |n: u64| Pic {
            plain: page(n + 500),
            normalized: Some(page(n + 1000) ^ 0b11),
        };
        let original = |n: u64| Pic {
            plain: page(n),
            normalized: Some(page(n + 1000)),
        };
        samples.insert("d".into(), (0..18).map(original).collect());
        samples.insert("e".into(), (0..18).map(rescan).collect());
        let found = sampled_candidates(&samples);
        assert!(found.contains(&("a".into(), "b".into())));
        assert!(!found.contains(&("a".into(), "c".into())));
        assert!(found.contains(&("d".into(), "e".into())));
    }

    #[test]
    fn alignment_absorbs_an_inserted_page_and_finds_a_chapter_inside_an_anthology() {
        let a = book(0..160);
        let mut b = book(0..160);
        b.insert(5, Some(pic(page(999))));
        assert_eq!(align(&a, &b).len(), 160);
        let anthology = book(0..200);
        let chapter = book(120..150);
        let matches = align(&chapter, &anthology);
        assert_eq!(matches.len(), 30);
        assert_eq!(matches[0], (0, 120));
    }

    #[test]
    fn blank_and_missing_pages_match_nothing() {
        let a = vec![Some(pic(0)), None, Some(pic(u64::MAX))];
        let b = a.clone();
        assert!(align(&a, &b).is_empty());
    }

    #[test]
    fn judging_wants_coverage_spread_and_a_similar_length() {
        let full: Vec<(usize, usize)> = (0..146).map(|i| (i, i)).collect();
        assert_eq!(judge(162, 160, &full), Some(Judgement::Duplicate));
        // Front matter only: many pages, all in the first quarter.
        let front: Vec<(usize, usize)> = (0..30).map(|i| (i, i)).collect();
        assert_eq!(judge(160, 160, &front), None);
        // Spread out but too little of the book.
        let thin: Vec<(usize, usize)> = (0..160).step_by(4).map(|i| (i, i)).collect();
        assert_eq!(judge(160, 160, &thin), None);
        // A 30-page chapter inside a 200-page anthology.
        let chapter: Vec<(usize, usize)> = (0..30).map(|i| (i, 120 + i)).collect();
        assert_eq!(judge(30, 200, &chapter), Some(Judgement::BContainsA));
        assert_eq!(
            judge(
                200,
                30,
                &chapter.iter().map(|(i, j)| (*j, *i)).collect::<Vec<_>>()
            ),
            Some(Judgement::AContainsB)
        );
        // Much longer partner but only part of the chapter: neither.
        let partial: Vec<(usize, usize)> = (0..24).map(|i| (i, 120 + i)).collect();
        assert_eq!(judge(30, 200, &partial), None);
        // Too short to say.
        assert_eq!(judge(3, 3, &[(0, 0), (1, 1), (2, 2)]), None);
        // Short books need every page, not eight.
        let six: Vec<(usize, usize)> = (0..6).map(|i| (i, i)).collect();
        assert_eq!(judge(6, 6, &six), Some(Judgement::Duplicate));
    }

    #[test]
    fn evidence_names_the_container() {
        let e = page_evidence("x", "y", 30, 200, 30, Judgement::BContainsA);
        assert_eq!(e.contains.as_deref(), Some("y"));
        assert_eq!(e.method, EvidenceMethod::Pages);
        assert_eq!(e.coverage_a, Some(1.0));
        // `y` holds two copies of one chapter: one card, not two.
        let other_copy = page_evidence("z", "y", 32, 200, 31, Judgement::BContainsA);
        let groups = containment_groups(&[e, other_copy], 1);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].containment);
        assert_eq!(groups[0].members, vec!["x", "y", "z"]);
        assert_eq!(groups[0].pairs.len(), 2);
    }
}

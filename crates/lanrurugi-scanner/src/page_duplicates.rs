//! Within-archive duplicate page detection, owned by the scanner next to the shared page
//! fingerprint cache it reads. The HTTP layer only decides which archive to inspect and how to
//! present/deleting the result; the grouping policy lives here so any other page consumer can
//! reuse it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::archive_format::ArchiveFormatError;
use crate::fingerprints::{FingerprintStore, PageFingerprint, PageImageInfo, PagePicture};
use crate::picture::Picture;

pub type Result<T> = std::result::Result<T, ArchiveFormatError>;

/// Why the pages in a duplicate group were considered duplicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateReason {
    IdenticalBytes,
    SamePicture,
}

/// One page taking part in a duplicate group. The image facts (resolution, format, colour,
/// sharpness) are flattened into the page's JSON object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicatePage {
    pub page: u32,
    pub name: String,
    pub size: u64,
    pub crc32: Option<u32>,
    pub sha1: String,
    #[serde(flatten)]
    pub image: PageImageInfo,
}

/// Keep-first duplicate group: `keep` is the first page in page order, `duplicates` are the pages
/// suggested for removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateGroup {
    pub reason: DuplicateReason,
    pub keep: DuplicatePage,
    pub duplicates: Vec<DuplicatePage>,
}

/// The image-specific half of the detector: a caller supplies how to tell whether a cached picture
/// hash is current and how to compute a new one. Decoding/comparison use the shared [`Picture`].
pub trait PictureMatcher {
    fn is_current(&self, raw: &str) -> bool;
    fn compute(&self, bytes: &[u8]) -> Option<PagePicture>;
}

const VISUAL_MATCH_DISTANCE: u32 = 2;

/// Pages that could be byte-identical: same uncompressed size, narrowed by CRC32 when every
/// entry in that size group has one. No decompression happens here.
pub fn candidate_names(pages: &[PageFingerprint]) -> Vec<String> {
    let mut names = Vec::new();
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, page) in pages.iter().enumerate() {
        if let Some(size) = page.size {
            by_size.entry(size).or_default().push(index);
        }
    }
    for indexes in by_size.values() {
        if indexes.len() < 2 {
            continue;
        }
        let all_crc = indexes.iter().all(|&i| pages[i].crc32.is_some());
        if all_crc {
            let mut by_crc: HashMap<u32, Vec<usize>> = HashMap::new();
            for &index in indexes {
                if let Some(crc) = pages[index].crc32 {
                    by_crc.entry(crc).or_default().push(index);
                }
            }
            for same in by_crc.values().filter(|v| v.len() >= 2) {
                names.extend(same.iter().map(|&i| pages[i].name.clone()));
            }
        } else {
            names.extend(indexes.iter().map(|&i| pages[i].name.clone()));
        }
    }
    names
}

/// Groups confirmed by SHA-1: same size and same content hash.
pub fn exact_duplicate_indices(
    pages: &[PageFingerprint],
    hashes: &HashMap<String, [u8; 20]>,
) -> Vec<Vec<usize>> {
    let mut by_hash: HashMap<(u64, [u8; 20]), Vec<usize>> = HashMap::new();
    for (index, page) in pages.iter().enumerate() {
        let Some(size) = page.size else { continue };
        let Some(hash) = hashes.get(&page.name) else {
            continue;
        };
        by_hash.entry((size, *hash)).or_default().push(index);
    }
    let mut groups: Vec<Vec<usize>> = by_hash.into_values().filter(|v| v.len() >= 2).collect();
    for group in &mut groups {
        group.sort_unstable();
    }
    groups.sort_by_key(|v| v[0]);
    groups
}

/// Complete-linkage grouping of non-exact pages by picture similarity: a page joins a group only
/// when it is within [`VISUAL_MATCH_DISTANCE`] of every member, so a chain of similar but distinct
/// versions cannot merge two unrelated pages. Keep-first; single-page components are dropped.
pub fn visual_duplicate_indices<P, F>(
    indices: &[usize],
    pictures: &[Option<P>],
    distance: F,
) -> Vec<Vec<usize>>
where
    F: Fn(&P, &P) -> Option<u32>,
{
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for position in 0..indices.len() {
        let Some(picture) = pictures[position].as_ref() else {
            continue;
        };
        let target = groups.iter_mut().find(|group| {
            group.iter().all(|&member| {
                pictures[member]
                    .as_ref()
                    .and_then(|other| distance(picture, other))
                    .is_some_and(|d| d <= VISUAL_MATCH_DISTANCE)
            })
        });
        if let Some(group) = target {
            group.push(position);
        } else {
            groups.push(vec![position]);
        }
    }
    let mut out: Vec<Vec<usize>> = groups
        .into_iter()
        .filter(|group| group.len() >= 2)
        .map(|group| {
            group
                .into_iter()
                .map(|position| indices[position])
                .collect()
        })
        .collect();
    for group in &mut out {
        group.sort_unstable();
    }
    out.sort_by_key(|v| v[0]);
    out
}

/// Group an archive's pages into duplicate sets: exact byte duplicates first, then pages that
/// look like the same picture at another resolution/encoding. Reads the shared fingerprint cache
/// so every hash and image fact is computed at most once per archive.
pub fn duplicate_groups<M: PictureMatcher>(
    store: &FingerprintStore,
    archive_id: &str,
    archive: &Path,
    pages: &[PageFingerprint],
    matcher: &M,
) -> Result<Vec<DuplicateGroup>> {
    let candidate_names = candidate_names(pages);
    let mut hashes = if candidate_names.is_empty() {
        HashMap::new()
    } else {
        store.ensure_sha1(archive_id, archive, &candidate_names)?
    };
    let exact_groups = exact_duplicate_indices(pages, &hashes);
    let exact_members: HashSet<usize> = exact_groups.iter().flatten().copied().collect();
    let remaining: Vec<usize> = (0..pages.len())
        .filter(|index| !exact_members.contains(index))
        .collect();
    let mut images: HashMap<String, PageImageInfo> = HashMap::new();
    let mut visual_groups = Vec::new();
    if remaining.len() >= 2 {
        let names: Vec<String> = remaining
            .iter()
            .map(|&index| pages[index].name.clone())
            .collect();
        let raw = store.ensure_picture(
            archive_id,
            archive,
            &names,
            |raw| matcher.is_current(raw),
            |bytes| matcher.compute(bytes),
        )?;
        let pictures: Vec<Option<Picture>> = names
            .iter()
            .map(|name| raw.get(name).and_then(|p| Picture::decode(&p.phash)))
            .collect();
        for (name, picture) in &raw {
            images.insert(name.clone(), picture.image.clone());
        }
        visual_groups =
            visual_duplicate_indices(&remaining, &pictures, |a: &Picture, b: &Picture| {
                a.visual_distance(b)
            });
        if !visual_groups.is_empty() {
            let visual_names: Vec<String> = visual_groups
                .iter()
                .flatten()
                .map(|&index| pages[index].name.clone())
                .collect();
            let visual_hashes = store.ensure_sha1(archive_id, archive, &visual_names)?;
            hashes.extend(visual_hashes);
        }
    }
    let exact_keeps: Vec<String> = exact_groups
        .iter()
        .filter_map(|group| group.first())
        .map(|&index| pages[index].name.clone())
        .filter(|name| !images.contains_key(name))
        .collect();
    if !exact_keeps.is_empty() {
        let raw = store.ensure_picture(
            archive_id,
            archive,
            &exact_keeps,
            |raw| matcher.is_current(raw),
            |bytes| matcher.compute(bytes),
        )?;
        for (name, picture) in raw {
            images.insert(name, picture.image);
        }
    }
    for group in &exact_groups {
        let Some(keep_index) = group.first() else {
            continue;
        };
        let Some(info) = images.get(&pages[*keep_index].name).cloned() else {
            continue;
        };
        for &index in group {
            images
                .entry(pages[index].name.clone())
                .or_insert_with(|| info.clone());
        }
    }
    let mut all: Vec<(Vec<usize>, DuplicateReason)> = exact_groups
        .into_iter()
        .map(|group| (group, DuplicateReason::IdenticalBytes))
        .collect();
    all.extend(
        visual_groups
            .into_iter()
            .map(|group| (group, DuplicateReason::SamePicture)),
    );
    all.sort_by_key(|(indexes, _)| indexes[0]);
    Ok(build_groups_from_indices(pages, &all, &hashes, &images))
}

/// A rough preference score for which copy of the same picture to keep: more pixels, a sharper
/// decode and less encoding noise win. It is relative, not a physical quality measure.
fn quality_score(image: Option<&PageImageInfo>) -> f64 {
    let Some(info) = image else {
        return 0.0;
    };
    let (Some(width), Some(height)) = (info.width, info.height) else {
        return 0.0;
    };
    let pixels = f64::from(width) * f64::from(height);
    let sharpness = f64::from(info.sharpness.unwrap_or(0)).max(1.0);
    let noise = f64::from(info.noise.unwrap_or(0));
    pixels * sharpness / (1.0 + noise / 30.0)
}

/// Pick the index to keep: the first page for byte-identical pages, and the best-looking copy
/// (more pixels, sharper, cleaner) for same-picture groups, with page order breaking ties.
fn keep_index_for_group(
    pages: &[PageFingerprint],
    indexes: &[usize],
    reason: DuplicateReason,
    images: &HashMap<String, PageImageInfo>,
) -> usize {
    let first = *indexes.first().expect("duplicate group is non-empty");
    if reason != DuplicateReason::SamePicture {
        return first;
    }
    let mut best = first;
    let mut best_score = quality_score(images.get(&pages[first].name));
    for &index in &indexes[1..] {
        let score = quality_score(images.get(&pages[index].name));
        if score > best_score {
            best = index;
            best_score = score;
        }
    }
    best
}

fn build_groups_from_indices(
    pages: &[PageFingerprint],
    groups: &[(Vec<usize>, DuplicateReason)],
    hashes: &HashMap<String, [u8; 20]>,
    images: &HashMap<String, PageImageInfo>,
) -> Vec<DuplicateGroup> {
    groups
        .iter()
        .map(|(indexes, reason)| {
            let page_json = |index: usize| {
                let page = &pages[index];
                let sha1 = hashes.get(&page.name).map(hex).unwrap_or_default();
                DuplicatePage {
                    page: index as u32 + 1,
                    name: page.name.clone(),
                    size: page.size.unwrap_or(0),
                    crc32: page.crc32,
                    sha1,
                    image: images
                        .get(&page.name)
                        .cloned()
                        .unwrap_or_else(PageImageInfo::empty),
                }
            };
            let keep_index = keep_index_for_group(pages, indexes, *reason, images);
            let keep = page_json(keep_index);
            let duplicates = indexes
                .iter()
                .copied()
                .filter(|&index| index != keep_index)
                .map(page_json)
                .collect();
            DuplicateGroup {
                reason: *reason,
                keep,
                duplicates,
            }
        })
        .collect()
}

fn hex(bytes: &[u8; 20]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(40);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str, size: u64, crc: Option<u32>) -> PageFingerprint {
        PageFingerprint {
            name: name.to_string(),
            size: Some(size),
            crc32: crc,
            sha1: None,
            phash: None,
            image: None,
            image_checked: false,
        }
    }

    #[test]
    fn candidates_are_pages_sharing_a_size_and_crc() {
        let pages = vec![
            page("001.jpg", 10, Some(1)),
            page("002.jpg", 20, Some(2)),
            page("003.jpg", 10, Some(1)),
            page("004.jpg", 10, Some(1)),
            page("005.jpg", 20, Some(9)),
        ];
        let mut names = candidate_names(&pages);
        names.sort();
        assert_eq!(names, vec!["001.jpg", "003.jpg", "004.jpg"]);
    }

    #[test]
    fn a_size_class_without_crcs_falls_back_to_size_only() {
        let pages = vec![
            page("001.jpg", 10, None),
            page("002.jpg", 20, None),
            page("003.jpg", 10, None),
        ];
        let mut names = candidate_names(&pages);
        names.sort();
        assert_eq!(names, vec!["001.jpg", "003.jpg"]);
    }

    #[test]
    fn exact_groups_keep_the_first_page_and_confirm_equal_hashes() {
        let pages = vec![
            page("001.jpg", 10, Some(1)),
            page("002.jpg", 20, Some(2)),
            page("003.jpg", 10, Some(1)),
            page("004.jpg", 10, Some(1)),
            page("005.jpg", 20, Some(9)),
        ];
        let mut hashes = HashMap::new();
        hashes.insert("001.jpg".to_string(), [1u8; 20]);
        hashes.insert("002.jpg".to_string(), [2u8; 20]);
        hashes.insert("003.jpg".to_string(), [1u8; 20]);
        hashes.insert("004.jpg".to_string(), [1u8; 20]);
        hashes.insert("005.jpg".to_string(), [5u8; 20]);
        let groups = exact_duplicate_indices(&pages, &hashes);
        assert_eq!(groups, vec![vec![0, 2, 3]]);
    }

    #[test]
    fn equal_size_and_crc_but_different_bytes_are_not_duplicates() {
        let pages = vec![page("001.jpg", 10, Some(1)), page("002.jpg", 10, Some(1))];
        let mut hashes = HashMap::new();
        hashes.insert("001.jpg".to_string(), [1u8; 20]);
        hashes.insert("002.jpg".to_string(), [2u8; 20]);
        assert!(exact_duplicate_indices(&pages, &hashes).is_empty());
    }

    #[test]
    fn visual_groups_are_complete_linkage_and_keep_first() {
        let indices = vec![3usize, 35, 7, 39, 41];
        let pictures = vec![Some(0u32), Some(1), Some(0), Some(9), Some(3)];
        let groups = visual_duplicate_indices(&indices, &pictures, |a, b| Some(a.abs_diff(*b)));
        assert_eq!(groups, vec![vec![3, 7, 35]]);
    }

    #[test]
    fn the_better_looking_copy_is_suggested_for_keeping() {
        let pages = vec![
            page("small.jpg", 10, Some(1)),
            page("large.jpg", 10, Some(2)),
            page("noisy.jpg", 10, Some(3)),
        ];
        let info = |width: u32, height: u32, sharpness: u32, noise: u32| PageImageInfo {
            width: Some(width),
            height: Some(height),
            sharpness: Some(sharpness),
            noise: Some(noise),
            ..PageImageInfo::empty()
        };
        let mut images = HashMap::new();
        images.insert("small.jpg".to_string(), info(1000, 1500, 90, 20));
        images.insert("large.jpg".to_string(), info(2000, 3000, 92, 22));
        images.insert("noisy.jpg".to_string(), info(4000, 6000, 40, 80));
        let groups = build_groups_from_indices(
            &pages,
            &[(vec![0, 1, 2], DuplicateReason::SamePicture)],
            &HashMap::new(),
            &images,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].keep.name, "large.jpg");
        let dupes: Vec<&str> = groups[0]
            .duplicates
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(dupes, vec!["small.jpg", "noisy.jpg"]);

        let exact = build_groups_from_indices(
            &pages,
            &[(vec![0, 1], DuplicateReason::IdenticalBytes)],
            &HashMap::new(),
            &images,
        );
        assert_eq!(exact[0].keep.name, "small.jpg");
    }
}

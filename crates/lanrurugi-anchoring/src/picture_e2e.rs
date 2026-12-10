//! Relocation end to end on real pictures: synthetic manga pages ([`super::test_pages`]) are encoded
//! into zip archives, fingerprinted through [`FingerprintStore`] and relocated exactly as a revision
//! carry-over does. Each case is one way a newer revision differs from the old one; the marks have
//! to land on the same picture, by the tier that should find it.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use image::{ImageFormat, RgbImage};

use super::test_pages as tp;
use super::*;

const PAGES: u64 = 20;
const MARKS: [u32; 5] = [1, 5, 9, 14, 20];

type Entries = Vec<(String, Vec<u8>)>;

fn seq(n: usize) -> String {
    format!("{n:04}.jpg")
}

/// An archive of `seeds`' pages, each drawn by `draw`, encoded by `encode` and named by position.
fn book(
    seeds: &[u64],
    draw: impl Fn(u64) -> RgbImage,
    encode: impl Fn(&RgbImage) -> Vec<u8>,
    name: impl Fn(usize) -> String,
) -> Entries {
    seeds
        .iter()
        .enumerate()
        .map(|(i, seed)| (name(i + 1), encode(&draw(*seed))))
        .collect()
}

fn original() -> Entries {
    let seeds: Vec<u64> = (1..=PAGES).collect();
    book(&seeds, tp::page, |p| tp::jpeg(p, 92), seq)
}

struct Files {
    _dir: tempfile::TempDir,
    store: FingerprintStore,
    old: std::path::PathBuf,
    new: std::path::PathBuf,
}

fn files(old: &Entries, new: &Entries) -> Files {
    let dir = tempfile::tempdir().unwrap();
    let old_path = dir.path().join("old.zip");
    let new_path = dir.path().join("new.zip");
    std::fs::write(&old_path, tp::zip(old)).unwrap();
    std::fs::write(&new_path, tp::zip(new)).unwrap();
    let store = FingerprintStore::new(&dir.path().join("cache"));
    Files {
        _dir: dir,
        store,
        old: old_path,
        new: new_path,
    }
}

fn relocate_against(
    f: &Files,
    old_path: &Path,
    marks: &[u32],
    stored: &HashMap<u32, PageIdentity>,
    old_pictures: &HashMap<u32, Picture>,
) -> HashMap<u32, Placement> {
    let wanted: BTreeSet<u32> = marks.iter().copied().collect();
    let (anchors, names) = old_anchors(&f.store, "old-rev", old_path, &wanted, stored);
    let pages = new_pages(&f.store, "new-rev", &f.new, None);
    relocate_with(
        &anchors,
        names.as_deref(),
        old_pictures,
        &pages,
        |w| hash_new_pages(&f.store, "new-rev", &f.new, &pages, w),
        |w| picture_new_pages(&f.store, "new-rev", &f.new, &pages, w),
    )
}

fn carry(old: &Entries, new: &Entries, marks: &[u32]) -> HashMap<u32, Placement> {
    let f = files(old, new);
    let wanted: BTreeSet<u32> = marks.iter().copied().collect();
    let neighbours = neighbour_pictures(&f.store, "old-rev", &f.old, &wanted);
    relocate_against(&f, &f.old, marks, &HashMap::new(), &neighbours)
}

fn every_page() -> Vec<u32> {
    (1..=PAGES as u32).collect()
}

/// Every mark lands on `expected(mark)` by `tier`; `None` means it must be dropped.
fn assert_carried(
    out: &HashMap<u32, Placement>,
    marks: &[u32],
    expected: impl Fn(u32) -> Option<u32>,
    tier: Tier,
) {
    for &mark in marks {
        match expected(mark) {
            Some(page) => assert_eq!(
                out.get(&mark),
                Some(&Placement { page, tier }),
                "mark on page {mark}: {out:?}"
            ),
            None => assert!(
                !out.contains_key(&mark),
                "mark on page {mark} should be dropped, got {:?}",
                out.get(&mark)
            ),
        }
    }
}

#[test]
fn the_generated_pages_are_far_apart_from_each_other() {
    let pictures: Vec<Picture> = (1..=PAGES)
        .map(|seed| picture_hash(&tp::jpeg(&tp::page(seed), 92)).unwrap())
        .collect();
    for (i, a) in pictures.iter().enumerate() {
        for b in &pictures[i + 1..] {
            let d = a.distance(b).unwrap();
            assert!(d >= 16, "two different pages only {d} bits apart");
        }
    }
}

#[test]
fn identical_pages_under_new_names_follow_their_bytes() {
    let renamed: Entries = original()
        .into_iter()
        .enumerate()
        .map(|(i, (_, bytes))| (format!("img_{:03}.jpg", i + 1), bytes))
        .collect();
    let out = carry(&original(), &renamed, &MARKS);
    assert_carried(&out, &MARKS, Some, Tier::Content);
}

#[test]
fn a_re_encoded_revision_follows_the_picture() {
    let seeds: Vec<u64> = (1..=PAGES).collect();
    let new = book(&seeds, tp::page, |p| tp::jpeg(p, 70), seq);
    let out = carry(&original(), &new, &MARKS);
    assert_carried(&out, &MARKS, Some, Tier::Picture);
}

#[test]
fn an_upscaled_and_renamed_revision_follows_the_picture() {
    let seeds: Vec<u64> = (1..=PAGES).collect();
    let new = book(
        &seeds,
        |s| tp::scaled(&tp::page(s), 1.5),
        |p| tp::jpeg(p, 90),
        |n| format!("p{n}.jpg"),
    );
    let out = carry(&original(), &new, &MARKS);
    assert_carried(&out, &MARKS, Some, Tier::Picture);
}

#[test]
fn a_downscaled_revision_follows_the_picture() {
    let seeds: Vec<u64> = (1..=PAGES).collect();
    let new = book(
        &seeds,
        |s| tp::scaled(&tp::page(s), 0.6),
        |p| tp::jpeg(p, 85),
        seq,
    );
    let out = carry(&original(), &new, &MARKS);
    assert_carried(&out, &MARKS, Some, Tier::Picture);
}

#[test]
fn a_revision_in_another_format_follows_the_picture() {
    for format in [ImageFormat::Png, ImageFormat::WebP] {
        let seeds: Vec<u64> = (1..=PAGES).collect();
        let ext = if format == ImageFormat::Png {
            "png"
        } else {
            "webp"
        };
        let new = book(
            &seeds,
            tp::page,
            |p| tp::encoded(p, format),
            |n| format!("{n:03}.{ext}"),
        );
        let out = carry(&original(), &new, &MARKS);
        assert_carried(&out, &MARKS, Some, Tier::Picture);
    }
}

/// The case the picture tier exists for: pages inserted, everything re-encoded and renamed by
/// position, so a shared name is now a different picture.
#[test]
fn inserted_pages_shift_the_marks_with_their_pictures() {
    // New pages before old 3 and before old 10.
    let mut seeds: Vec<u64> = Vec::new();
    for s in 1..=PAGES {
        if s == 3 {
            seeds.push(1001);
        }
        if s == 10 {
            seeds.push(1002);
        }
        seeds.push(s);
    }
    let new = book(&seeds, tp::page, |p| tp::jpeg(p, 75), seq);
    let out = carry(&original(), &new, &MARKS);
    let shifted = |m: u32| Some(m + u32::from(m >= 3) + u32::from(m >= 10));
    assert_carried(&out, &MARKS, shifted, Tier::Picture);
}

#[test]
fn a_removed_page_drops_its_mark_and_the_rest_follow() {
    let seeds: Vec<u64> = (1..=PAGES).filter(|s| *s != 9).collect();
    let new = book(&seeds, tp::page, |p| tp::jpeg(p, 75), seq);
    let out = carry(&original(), &new, &MARKS);
    let moved = |m: u32| match m {
        9 => None,
        m if m > 9 => Some(m - 1),
        m => Some(m),
    };
    assert_carried(&out, &MARKS, moved, Tier::Picture);
}

#[test]
fn a_rescan_with_margins_and_paper_tone_follows_the_picture() {
    let seeds: Vec<u64> = (1..=PAGES).collect();
    let new = book(
        &seeds,
        |s| tp::scanned(&tp::page(s), 0.06, 232),
        |p| tp::jpeg(p, 85),
        |n| format!("scan{n:02}.jpg"),
    );
    let marks = every_page();
    let out = carry(&original(), &new, &marks);
    // One page of this scan lands 13 bits from its original, past the 12 that 034 measured as the
    // stand-out limit; with the count unchanged its page number still places it.
    for m in &marks {
        assert_eq!(
            out.get(m).map(|p| p.page),
            Some(*m),
            "mark on page {m}: {out:?}"
        );
    }
    let by_picture = out.values().filter(|p| p.tier == Tier::Picture).count();
    assert!(by_picture >= marks.len() - 1, "{out:?}");
}

#[test]
fn a_slightly_cropped_revision_follows_the_picture() {
    let seeds: Vec<u64> = (1..=PAGES).collect();
    let new = book(
        &seeds,
        |s| tp::cropped(&tp::page(s), 0.03),
        |p| tp::jpeg(p, 85),
        seq,
    );
    let marks = every_page();
    let out = carry(&original(), &new, &marks);
    assert_carried(&out, &marks, Some, Tier::Picture);
}

#[test]
fn a_brighter_revision_follows_the_picture() {
    let seeds: Vec<u64> = (1..=PAGES).collect();
    let new = book(
        &seeds,
        |s| tp::brightened(&tp::page(s), 25),
        |p| tp::jpeg(p, 85),
        seq,
    );
    let out = carry(&original(), &new, &MARKS);
    assert_carried(&out, &MARKS, Some, Tier::Picture);
}

/// A translation: balloons keep their place, their text changes; one page is also inserted so the
/// page number cannot be what places them.
#[test]
fn a_translated_revision_follows_the_picture() {
    let mut seeds: Vec<u64> = vec![1001];
    seeds.extend(1..=PAGES);
    let new = book(
        &seeds,
        |s| tp::page_with_text(s, s + 7777),
        |p| tp::jpeg(p, 85),
        seq,
    );
    let out = carry(&original(), &new, &MARKS);
    assert_carried(&out, &MARKS, |m| Some(m + 1), Tier::Picture);
}

/// The old file is gone (replaced in place, or deleted after the swap): the identities recorded
/// when each mark was made are all that is left, and they still find the pictures.
#[test]
fn identities_recorded_at_marking_time_relocate_without_the_old_file() {
    let mut seeds: Vec<u64> = vec![1001, 1002];
    seeds.extend(1..=PAGES);
    let new = book(
        &seeds,
        |s| tp::scaled(&tp::page(s), 1.25),
        |p| tp::jpeg(p, 80),
        seq,
    );
    let f = files(&original(), &new);
    let wanted: BTreeSet<u32> = MARKS.iter().copied().collect();
    let neighbours = neighbour_pictures(&f.store, "old-rev", &f.old, &wanted);
    let old_pages = new_pages(&f.store, "old-rev", &f.old, None);
    let stored: HashMap<u32, PageIdentity> = MARKS
        .iter()
        .map(|&m| {
            (
                m,
                page_identity(&f.store, "old-rev", &f.old, &old_pages, m).unwrap(),
            )
        })
        .collect();
    std::fs::remove_file(&f.old).unwrap();

    let out = relocate_against(&f, &f.old, &MARKS, &stored, &neighbours);
    assert_carried(&out, &MARKS, |m| Some(m + 2), Tier::Picture);
}

/// A page the new revision carries twice: the mark goes to the nearer copy, not the first one.
#[test]
fn a_duplicated_page_takes_the_nearer_copy() {
    let mut seeds: Vec<u64> = (1..=PAGES).collect();
    seeds.insert(1, 14); // an early copy of page 14, as a cover reuse would make
    let new = book(&seeds, tp::page, |p| tp::jpeg(p, 75), seq);
    let out = carry(&original(), &new, &[14]);
    assert_eq!(out.get(&14).map(|p| p.page), Some(15), "{out:?}");
}

/// A different work with another page count: nothing looks alike, nothing shares a size, and the
/// count differs, so every mark is dropped rather than guessed.
#[test]
fn an_unrelated_work_places_nothing() {
    let seeds: Vec<u64> = (5001..5001 + PAGES + 3).collect();
    let new = book(
        &seeds,
        tp::page,
        |p| tp::jpeg(p, 75),
        |n| format!("x{n}.jpg"),
    );
    let out = carry(&original(), &new, &MARKS);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn an_animation_follows_its_frames_across_a_rescale() {
    let old: Entries = vec![
        ("0001.jpg".into(), tp::jpeg(&tp::page(1), 92)),
        ("0002.gif".into(), tp::gif(2, 6, 1.0)),
        ("0003.jpg".into(), tp::jpeg(&tp::page(3), 92)),
    ];
    let new: Entries = vec![
        ("0001.jpg".into(), tp::jpeg(&tp::page(1001), 80)),
        ("0002.jpg".into(), tp::jpeg(&tp::page(1), 80)),
        ("0003.gif".into(), tp::gif(2, 6, 1.4)),
        ("0004.jpg".into(), tp::jpeg(&tp::page(3), 80)),
    ];
    let out = carry(&old, &new, &[2]);
    assert_eq!(
        out.get(&2),
        Some(&Placement {
            page: 3,
            tier: Tier::Picture
        }),
        "{out:?}"
    );
}

/// A re-scan that also gained a page: the page number cannot place anything, so every mark has to
/// be found by its picture, the farther re-scanned pages included.
#[test]
fn a_rescan_with_an_inserted_page_follows_every_picture() {
    let mut seeds: Vec<u64> = vec![1001];
    seeds.extend(1..=PAGES);
    let new = book(
        &seeds,
        |s| tp::scanned(&tp::scaled(&tp::page(s), 1.2), 0.05, 236),
        |p| tp::jpeg(p, 85),
        seq,
    );
    let marks = every_page();
    let out = carry(&original(), &new, &marks);
    assert_carried(&out, &marks, |m| Some(m + 1), Tier::Picture);
}

/// Without the old neighbours' pictures a farther match cannot be checked, so it is not taken:
/// nothing is placed on a guess.
#[test]
fn a_farther_match_needs_the_neighbours_to_be_taken() {
    let mut seeds: Vec<u64> = vec![1001];
    seeds.extend(1..=PAGES);
    let new = book(
        &seeds,
        |s| tp::scanned(&tp::page(s), 0.06, 232),
        |p| tp::jpeg(p, 85),
        seq,
    );
    let f = files(&original(), &new);
    // Page 7 of this re-scan is 13 bits from the original — past every picture threshold — and
    // page 1 is 10: placed only with the neighbours.
    let without = relocate_against(&f, &f.old, &[1], &HashMap::new(), &HashMap::new());
    assert!(without.get(&1).is_none_or(|p| p.page == 2), "{without:?}");
    let wanted = BTreeSet::from([1]);
    let neighbours = neighbour_pictures(&f.store, "old-rev", &f.old, &wanted);
    let with = relocate_against(&f, &f.old, &[1], &HashMap::new(), &neighbours);
    assert_eq!(
        with.get(&1),
        Some(&Placement {
            page: 2,
            tier: Tier::Picture
        })
    );
}

//! Finds a page again in another revision of the same work (#435): first by identical content,
//! then by how the picture looks (a perceptual hash, for a revision re-encoded at another
//! resolution), then by an entry name unique on both sides, then by page number only when the page
//! count is unchanged. Anything none of these place is dropped and counted, never put on a guessed
//! page. The picture tier sits above the name because sequentially named pages (`0001.jpg`…) are
//! named by position: once pages are inserted, a shared name is a different picture.
//!
//! Content is matched through the new archive's sizes (same bytes ⇒ same size): a size group with
//! no member proves the page is gone without reading a byte, and only the members of the anchor's
//! own size group are hashed. Perceptual hashes of the new revision are computed only when some
//! mark is still unplaced after that. [`relocate`] is pure; the I/O around it reads and fills the
//! page fingerprints (`lanrurugi_scanner::fingerprints`), so a page hashed once is never hashed
//! again.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use lanrurugi_core::entities::PageIdentity;
use lanrurugi_scanner::fingerprints::FingerprintStore;
use lanrurugi_scanner::patch::EffectivePage;
use serde::Serialize;

fn hash_image(image: &image::DynamicImage) -> [u8; 8] {
    lanrurugi_imgcompare::alignment::hash_bits(image)
}

pub use lanrurugi_scanner::picture::Picture;

/// Where in an animation its sample frames are taken: four moments spread across it. Frames up to
/// the last sample must all be decoded, which is why longer animations are skipped below.
const ANIMATION_SAMPLES: [f32; 4] = [0.0, 0.25, 0.5, 0.75];
/// Longer animations are not sampled at all (they get no picture and go by name or page number).
const ANIMATION_MAX_FRAMES: usize = 300;

pub type PageHash = [u8; 20];

/// Hamming distance (of 64 bits) within which two pictures count as the same page — the bound
/// `lanrurugi-imgcompare`'s own page alignment uses.
const PICTURE_MAX_DISTANCE: u32 = lanrurugi_imgcompare::alignment::MAX_HAMMING_DISTANCE;
/// How much closer the best picture match must be than any other page for it to count: blank
/// pages and near-identical panels sit a few bits apart, and those must not be told apart by noise.
const PICTURE_MARGIN: u32 = 4;
/// Added to the page-count difference to get how far from its old number a page's picture is
/// looked for, allowing for a few pages reordered or swapped without changing the count.
const PICTURE_SLACK: u32 = 5;
/// A re-scan (other resolution, crop, paper) moves a page a few bits further than a re-encode:
/// between [`PICTURE_MAX_DISTANCE`] and this, a match is taken only when it stands out on both
/// sides — the bounds 034 measured for duplicate pages (`alignment::distinct_matches`).
const DISTINCT_MAX_DISTANCE: u32 = lanrurugi_imgcompare::alignment::DISTINCT_MAX_DISTANCE;
const DISTINCT_MARGIN: u32 = lanrurugi_imgcompare::alignment::DISTINCT_MARGIN;
/// How many pages either side of a mark the old revision's pictures are kept for, so a stand-out
/// match can be checked against the marked page's neighbours (the pages it could be confused with).
pub const NEIGHBOURS: u32 = 8;
/// A page at least this far from the mark's picture is another picture: the name and page-number
/// tiers must not put the mark there. Same-page edits measured up to 13 bits; different pages 16+.
const PICTURE_OTHER_PAGE: u32 = 16;

/// How to find one old page again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageAnchor {
    pub page: u32,
    pub name: String,
    /// Uncompressed bytes; unknown for a patch page, a book's page, or a format that doesn't say.
    pub size: Option<u64>,
    pub sha1: Option<PageHash>,
    pub phash: Option<Picture>,
}

/// One page of the new revision, in reader order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPage {
    pub name: String,
    pub size: Option<u64>,
    /// Stored in the archive itself, so its SHA-1 means something (not a patch or book page).
    pub hashable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Content,
    Picture,
    Name,
    Page,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub page: u32,
    pub tier: Tier,
}

/// What one carry-over did: how many marks moved, how many were dropped, and by which tier.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct RelocationReport {
    pub moved: usize,
    pub dropped: usize,
    pub by_tier: TierCounts,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct TierCounts {
    pub content: usize,
    pub picture: usize,
    pub name: usize,
    pub page: usize,
}

impl RelocationReport {
    pub fn record(&mut self, placement: Option<Placement>) {
        match placement {
            None => self.dropped += 1,
            Some(p) => {
                self.moved += 1;
                match p.tier {
                    Tier::Content => self.by_tier.content += 1,
                    Tier::Picture => self.by_tier.picture += 1,
                    Tier::Name => self.by_tier.name += 1,
                    Tier::Page => self.by_tier.page += 1,
                }
            }
        }
    }
}

/// Where each anchor's page lands in `new_pages`, keyed by old page number. `old_names` is the old
/// revision's page list when it could be read: it decides whether a name is unique on the old side
/// and whether the page count changed (without it, the page-number tier never applies).
///
/// `hash` is called at most once, with every new page (1-based) some anchor needs compared, and
/// returns the SHA-1s it could compute. `picture` is called at most once too, only when an anchor
/// carrying a picture is still unplaced by content, with the hashable new pages within the
/// page-count difference (plus [`PICTURE_SLACK`]) of such an anchor — all of them when the old
/// count is unknown.
pub fn relocate<F, G>(
    anchors: &[PageAnchor],
    old_names: Option<&[String]>,
    new_pages: &[NewPage],
    hash: F,
    picture: G,
) -> HashMap<u32, Placement>
where
    F: FnOnce(&[u32]) -> HashMap<u32, PageHash>,
    G: FnOnce(&[u32]) -> HashMap<u32, Picture>,
{
    relocate_with(
        anchors,
        old_names,
        &HashMap::new(),
        new_pages,
        hash,
        picture,
    )
}

/// [`relocate`], given the old revision's pictures around the marks ([`neighbour_pictures`]):
/// with them, a re-scanned page a little past [`PICTURE_MAX_DISTANCE`] can still be placed when it
/// stands out against those neighbours too. Without them such a page is left to the later tiers.
pub fn relocate_with<F, G>(
    anchors: &[PageAnchor],
    old_names: Option<&[String]>,
    old_pictures: &HashMap<u32, Picture>,
    new_pages: &[NewPage],
    hash: F,
    picture: G,
) -> HashMap<u32, Placement>
where
    F: FnOnce(&[u32]) -> HashMap<u32, PageHash>,
    G: FnOnce(&[u32]) -> HashMap<u32, Picture>,
{
    let candidates: Vec<Vec<u32>> = anchors
        .iter()
        .map(|anchor| match (anchor.sha1, anchor.size) {
            (Some(_), Some(size)) => new_pages
                .iter()
                .enumerate()
                .filter(|(_, p)| p.hashable && p.size.is_none_or(|s| s == size))
                .map(|(i, _)| i as u32 + 1)
                .collect(),
            _ => Vec::new(),
        })
        .collect();
    let wanted: Vec<u32> = candidates
        .iter()
        .flatten()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let hashes = if wanted.is_empty() {
        HashMap::new()
    } else {
        hash(&wanted)
    };
    let by_content: Vec<Option<u32>> = anchors
        .iter()
        .zip(&candidates)
        .map(|(anchor, candidates)| {
            let sha1 = anchor.sha1?;
            let hits: Vec<u32> = candidates
                .iter()
                .copied()
                .filter(|n| hashes.get(n) == Some(&sha1))
                .collect();
            pick(anchor, &hits, new_pages)
        })
        .collect();

    // A page can only have moved about as far as the page count changed: 1000 → 1050 pages means
    // at most ~50 inserted, so a picture is looked for only that far from where the page was.
    let window = old_names.map(|old| old.len().abs_diff(new_pages.len()) as u32 + PICTURE_SLACK);
    let picture_candidates: Vec<Vec<u32>> = anchors
        .iter()
        .zip(&by_content)
        .map(|(anchor, placed)| {
            if placed.is_some() || anchor.phash.is_none() {
                return Vec::new();
            }
            new_pages
                .iter()
                .enumerate()
                .map(|(i, p)| (i as u32 + 1, p))
                .filter(|(n, p)| p.hashable && window.is_none_or(|w| n.abs_diff(anchor.page) <= w))
                .map(|(n, _)| n)
                .collect()
        })
        .collect();
    let wanted_pictures: Vec<u32> = picture_candidates
        .iter()
        .flatten()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let pictures = if wanted_pictures.is_empty() {
        HashMap::new()
    } else {
        picture(&wanted_pictures)
    };

    let count = |names: &mut dyn Iterator<Item = &String>, name: &str| {
        names.filter(|n| n.as_str() == name).count()
    };
    let mut out = HashMap::new();
    for ((anchor, by_content), picture_candidates) in
        anchors.iter().zip(by_content).zip(&picture_candidates)
    {
        let placement = by_content
            .map(|page| Placement {
                page,
                tier: Tier::Content,
            })
            .or_else(|| {
                let phash = anchor.phash.as_ref()?;
                picture_match(anchor, phash, picture_candidates, &pictures, new_pages)
                    .or_else(|| {
                        distinct_match(anchor, phash, picture_candidates, &pictures, old_pictures)
                    })
                    .map(|page| Placement {
                        page,
                        tier: Tier::Picture,
                    })
            })
            .or_else(|| {
                let mut new_iter = new_pages.iter().map(|p| &p.name);
                let unique_new = count(&mut new_iter, &anchor.name) == 1;
                let unique_old =
                    old_names.is_none_or(|old| count(&mut old.iter(), &anchor.name) <= 1);
                (unique_new && unique_old)
                    .then(|| new_pages.iter().position(|p| p.name == anchor.name))
                    .flatten()
                    .map(|i| Placement {
                        page: i as u32 + 1,
                        tier: Tier::Name,
                    })
                    .filter(|p| !other_picture(anchor, p.page, &pictures))
            })
            .or_else(|| {
                let old = old_names?;
                (old.len() == new_pages.len()
                    && anchor.page >= 1
                    && anchor.page as usize <= new_pages.len())
                .then_some(Placement {
                    page: anchor.page,
                    tier: Tier::Page,
                })
                .filter(|p| !other_picture(anchor, p.page, &pictures))
            });
        if let Some(placement) = placement {
            out.insert(anchor.page, placement);
        }
    }
    out
}

/// The candidate page that looks like the anchor's: within [`PICTURE_MAX_DISTANCE`], and clearly
/// closer than every other candidate at another distance. Several equally close pages (repeated
/// blank pages) are settled like duplicate content.
fn picture_match(
    anchor: &PageAnchor,
    phash: &Picture,
    candidates: &[u32],
    pictures: &HashMap<u32, Picture>,
    new_pages: &[NewPage],
) -> Option<u32> {
    let mut distances: Vec<(u32, u32)> = candidates
        .iter()
        .filter_map(|page| Some((phash.distance(pictures.get(page)?)?, *page)))
        .collect();
    distances.sort_unstable();
    let best = distances.first()?.0;
    if best > PICTURE_MAX_DISTANCE {
        return None;
    }
    let hits: Vec<u32> = distances
        .iter()
        .take_while(|(d, _)| *d == best)
        .map(|(_, page)| *page)
        .collect();
    let runner_up = distances.iter().find(|(d, _)| *d > best).map(|(d, _)| *d);
    if runner_up.is_some_and(|d| d < best + PICTURE_MARGIN) {
        return None;
    }
    pick(anchor, &hits, new_pages)
}

/// Name and page number only guess: a page whose picture is known and clearly another one is not
/// where the mark belongs (pages renamed by position after one was removed share a name with a
/// different picture).
fn other_picture(anchor: &PageAnchor, page: u32, pictures: &HashMap<u32, Picture>) -> bool {
    let (Some(mark), Some(there)) = (anchor.phash.as_ref(), pictures.get(&page)) else {
        return false;
    };
    mark.distance(there)
        .is_some_and(|d| d >= PICTURE_OTHER_PAGE)
}

/// A match between [`PICTURE_MAX_DISTANCE`] and [`DISTINCT_MAX_DISTANCE`] that stands out both
/// ways: the nearest new page by at least [`DISTINCT_MARGIN`], and nearer to the mark than to any of
/// the marked page's old neighbours by the same margin. Without neighbours nothing is taken.
fn distinct_match(
    anchor: &PageAnchor,
    phash: &Picture,
    candidates: &[u32],
    pictures: &HashMap<u32, Picture>,
    old_pictures: &HashMap<u32, Picture>,
) -> Option<u32> {
    let mut distances: Vec<(u32, u32)> = candidates
        .iter()
        .filter_map(|page| Some((phash.distance(pictures.get(page)?)?, *page)))
        .collect();
    distances.sort_unstable();
    let &(best, page) = distances.first()?;
    if best <= PICTURE_MAX_DISTANCE || best > DISTINCT_MAX_DISTANCE {
        return None;
    }
    if distances
        .get(1)
        .is_some_and(|(d, _)| d.saturating_sub(best) < DISTINCT_MARGIN)
    {
        return None;
    }
    let found = pictures.get(&page)?;
    let neighbours: Vec<u32> = old_pictures
        .iter()
        .filter(|(n, _)| **n != anchor.page)
        .filter_map(|(_, p)| p.distance(found))
        .collect();
    if neighbours.is_empty() {
        return None;
    }
    neighbours
        .iter()
        .all(|d| d.saturating_sub(best) >= DISTINCT_MARGIN)
        .then_some(page)
}

/// A page's [`Picture`] from its bytes; `None` when it can't be decoded. An animated GIF/WebP is
/// described by its frame count and four frames sampled across it — never by its first frame alone,
/// which is often black or a fade-in and would look like any other dark page. Any other animation
/// (APNG, animated AVIF or JPEG XL, multi-page TIFF, or one longer than [`ANIMATION_MAX_FRAMES`])
/// gets no picture at all and is left to the name and page-number tiers. A still is decoded small: the hash looks at
/// an 8×8 summary, so full resolution only costs time.
pub fn picture_hash(bytes: &[u8]) -> Option<Picture> {
    picture_and_image(bytes).map(|(picture, _)| picture)
}

fn picture_and_image(bytes: &[u8]) -> Option<(Picture, Option<image::DynamicImage>)> {
    use lanrurugi_scanner::animation;
    if let Some((frames, sampled)) =
        animation::sample_frames(bytes, &ANIMATION_SAMPLES, ANIMATION_MAX_FRAMES)
    {
        return Some((
            Picture::Animated {
                frames: frames as u32,
                samples: sampled
                    .into_iter()
                    .map(|f| hash_image(&image::DynamicImage::ImageRgba8(f)))
                    .collect(),
            },
            None,
        ));
    }
    if animation::is_animated_bytes(bytes) {
        return None;
    }
    let image = lanrurugi_scanner::image_decode::load_for_min_edge(bytes, 256).ok()?;
    let normalized = lanrurugi_imgcompare::alignment::hash_page_normalized(&image);
    let mut normalized_bytes = [0u8; 8];
    for (slot, byte) in normalized_bytes.iter_mut().zip(normalized.as_bytes()) {
        *slot = *byte;
    }
    Some((
        Picture::Still {
            plain: hash_image(&image),
            normalized: Some(normalized_bytes),
        },
        Some(image),
    ))
}

/// A page's picture fingerprint and its display facts (resolution, format, colour space,
/// sharpness/noise/contrast, DPI and whether it looks like a low-saturation scan), decoded once so
/// fingerprints and details share a cache.
pub fn picture_details(bytes: &[u8]) -> Option<lanrurugi_scanner::fingerprints::PagePicture> {
    use lanrurugi_scanner::fingerprints::{PageImageInfo, PagePicture};
    lanrurugi_scanner::image_decode::register_image_decoders();
    let header = image_header(bytes);
    let (picture, image) = picture_and_image(bytes)?;
    let mut info = PageImageInfo {
        width: header.width,
        height: header.height,
        format: header.format,
        color_space: header.color_space,
        bit_depth: header.bit_depth,
        sharpness: None,
        noise: None,
        contrast: None,
        dpi_x: header.dpi_x,
        dpi_y: header.dpi_y,
        scan_like: None,
    };
    if let Some(image) = image {
        // The Laplacian variance depends on resolution; normalizing to a common thumbnail makes
        // the score comparable between a 4000px scan and its 2000px re-encode.
        let thumbnail = image.thumbnail(512, 512);
        let luma = thumbnail.to_luma8();
        let (sharpness, noise, contrast) = luma_metrics(&luma);
        info.sharpness = Some(sharpness);
        info.noise = Some(noise);
        info.contrast = Some(contrast);
        info.scan_like = Some(is_scan_like(&image));
    }
    Some(PagePicture {
        phash: picture.encode(),
        image: info,
    })
}

/// Resolution-normalized sharpness, noise and contrast for a page thumbnail.
fn luma_metrics(gray: &image::GrayImage) -> (u32, u32, u32) {
    let (width, height) = gray.dimensions();
    let to_u32 = |value: f64| -> u32 {
        if value.is_finite() {
            value.round().clamp(0.0, u32::MAX as f64) as u32
        } else {
            0
        }
    };
    let count = (width as f64) * (height as f64);
    if width < 3 || height < 3 || count <= 0.0 {
        return (0, 0, 0);
    }
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    for pixel in gray.pixels() {
        let v = pixel[0] as f64;
        sum += v;
        sum_sq += v * v;
    }
    let mean = sum / count;
    let contrast = (sum_sq / count - mean * mean).max(0.0).sqrt();
    let mut laplacian = Vec::with_capacity(((width - 2) * (height - 2)) as usize);
    let mut lap_sum = 0.0_f64;
    let mut lap_sq = 0.0_f64;
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let center = gray.get_pixel(x, y)[0] as f64;
            let value = -4.0 * center
                + gray.get_pixel(x - 1, y)[0] as f64
                + gray.get_pixel(x + 1, y)[0] as f64
                + gray.get_pixel(x, y - 1)[0] as f64
                + gray.get_pixel(x, y + 1)[0] as f64;
            laplacian.push(value);
            lap_sum += value;
            lap_sq += value * value;
        }
    }
    let n = laplacian.len() as f64;
    let sharpness = if n > 0.0 {
        (lap_sq / n - (lap_sum / n).powi(2)).max(0.0)
    } else {
        0.0
    };
    let mut abs = laplacian;
    for value in &mut abs {
        *value = value.abs();
    }
    abs.sort_by(|a, b| a.total_cmp(b));
    let median = if abs.is_empty() {
        0.0
    } else {
        abs[abs.len() / 2]
    };
    // MAD-to-sigma factor for Gaussian noise.
    let noise = median * 1.4826;
    (to_u32(sharpness), to_u32(noise), to_u32(contrast))
}

/// A low-chroma picture (black-and-white or a tinted paper scan): the 95th percentile of the
/// per-pixel RGB channel spread stays below 28/255 on a 128px thumbnail.
fn is_scan_like(image: &image::DynamicImage) -> bool {
    let thumb = image.thumbnail(128, 128).to_rgb8();
    let mut spreads: Vec<u8> = Vec::with_capacity((thumb.width() * thumb.height()) as usize);
    for pixel in thumb.pixels() {
        let max = pixel[0].max(pixel[1]).max(pixel[2]);
        let min = pixel[0].min(pixel[1]).min(pixel[2]);
        spreads.push(max - min);
    }
    if spreads.is_empty() {
        return true;
    }
    spreads.sort_unstable();
    let p95 = spreads[(spreads.len() - 1) * 95 / 100];
    p95 <= 28
}

struct ImageHeader {
    width: Option<u32>,
    height: Option<u32>,
    format: Option<String>,
    color_space: Option<String>,
    bit_depth: Option<u8>,
    dpi_x: Option<u32>,
    dpi_y: Option<u32>,
}

fn image_header(bytes: &[u8]) -> ImageHeader {
    use image::{ColorType, ImageDecoder, ImageFormat, ImageReader};
    let empty = |format: Option<String>| ImageHeader {
        width: None,
        height: None,
        format,
        color_space: None,
        bit_depth: None,
        dpi_x: None,
        dpi_y: None,
    };
    let Ok(reader) = ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() else {
        return empty(None);
    };
    let format = reader.format().map(|f| match f {
        ImageFormat::Jpeg => "JPEG".to_string(),
        ImageFormat::Png => "PNG".to_string(),
        ImageFormat::Gif => "GIF".to_string(),
        ImageFormat::WebP => "WebP".to_string(),
        ImageFormat::Bmp => "BMP".to_string(),
        ImageFormat::Tiff => "TIFF".to_string(),
        ImageFormat::Avif => "AVIF".to_string(),
        ImageFormat::OpenExr => "OpenEXR".to_string(),
        ImageFormat::Qoi => "QOI".to_string(),
        ImageFormat::Tga => "TGA".to_string(),
        ImageFormat::Dds => "DDS".to_string(),
        ImageFormat::Ico => "ICO".to_string(),
        ImageFormat::Hdr => "HDR".to_string(),
        ImageFormat::Farbfeld => "Farbfeld".to_string(),
        ImageFormat::Pnm => "PNM".to_string(),
        other => other
            .extensions_str()
            .first()
            .map(|ext| ext.to_ascii_uppercase())
            .unwrap_or_else(|| format!("{other:?}").to_ascii_uppercase()),
    });
    let Ok(mut decoder) = reader.into_decoder() else {
        return empty(format);
    };
    let (width, height) = decoder.dimensions();
    let color = decoder.color_type();
    let (color_space, bit_depth) = match color {
        ColorType::L8 => ("grayscale", 8),
        ColorType::La8 => ("grayscale_alpha", 8),
        ColorType::Rgb8 => ("rgb", 8),
        ColorType::Rgba8 => ("rgba", 8),
        ColorType::L16 => ("grayscale", 16),
        ColorType::La16 => ("grayscale_alpha", 16),
        ColorType::Rgb16 => ("rgb", 16),
        ColorType::Rgba16 => ("rgba", 16),
        ColorType::Rgb32F => ("rgb", 32),
        ColorType::Rgba32F => ("rgba", 32),
        _ => ("unknown", 8),
    };
    let exif = decoder.exif_metadata().ok().flatten();
    let dpi = exif
        .as_deref()
        .and_then(exif_dpi)
        .or_else(|| jpeg_dpi(bytes))
        .or_else(|| png_dpi(bytes));
    let (dpi_x, dpi_y) = match dpi {
        Some((x, y)) => (Some(x), Some(y)),
        None => (None, None),
    };
    ImageHeader {
        width: Some(width),
        height: Some(height),
        format,
        color_space: Some(color_space.to_string()),
        bit_depth: Some(bit_depth),
        dpi_x,
        dpi_y,
    }
}

fn jpeg_dpi(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut index = 2usize;
    while index + 4 <= bytes.len() {
        if bytes[index] != 0xFF {
            break;
        }
        let mut marker_index = index + 1;
        while marker_index < bytes.len() && bytes[marker_index] == 0xFF {
            marker_index += 1;
        }
        if marker_index >= bytes.len() {
            break;
        }
        let marker = bytes[marker_index];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            index = marker_index + 1;
            continue;
        }
        if marker_index + 2 >= bytes.len() {
            break;
        }
        let length =
            u16::from_be_bytes([bytes[marker_index + 1], bytes[marker_index + 2]]) as usize;
        if length < 2 {
            break;
        }
        let start = marker_index + 3;
        let end = (marker_index + 1 + length).min(bytes.len());
        if start > end {
            break;
        }
        let segment = &bytes[start..end];
        if marker == 0xE0 && segment.starts_with(b"JFIF\0") && segment.len() >= 12 {
            let units = segment[7];
            let x = u16::from_be_bytes([segment[8], segment[9]]) as u32;
            let y = u16::from_be_bytes([segment[10], segment[11]]) as u32;
            let convert = |value: u32| -> Option<u32> {
                match units {
                    1 => Some(value),
                    2 => Some((value as f64 * 2.54).round() as u32),
                    _ => None,
                }
            };
            return convert(x).zip(convert(y));
        }
        index = marker_index + 1 + length;
    }
    None
}

fn png_dpi(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return None;
    }
    let mut index = 8usize;
    while index + 12 <= bytes.len() {
        let length = u32::from_be_bytes(bytes[index..index + 4].try_into().ok()?) as usize;
        let kind = &bytes[index + 4..index + 8];
        let data_start = index + 8;
        let data_end = data_start.checked_add(length)?;
        if data_end + 4 > bytes.len() {
            break;
        }
        if kind == b"pHYs" && length >= 9 {
            let x_ppm = u32::from_be_bytes(bytes[data_start..data_start + 4].try_into().ok()?);
            let y_ppm = u32::from_be_bytes(bytes[data_start + 4..data_start + 8].try_into().ok()?);
            let unit = bytes[data_start + 8];
            if unit == 1 {
                let convert = |value: u32| ((value as f64) * 0.0254).round() as u32;
                let x = convert(x_ppm);
                let y = convert(y_ppm);
                if x > 0 && y > 0 {
                    return Some((x, y));
                }
            }
        }
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        index = data_end + 4;
    }
    None
}

fn exif_dpi(raw: &[u8]) -> Option<(u32, u32)> {
    let raw = raw.strip_prefix(b"Exif\0\0").unwrap_or(raw);
    if raw.len() < 8 {
        return None;
    }
    let little = match (raw[0], raw[1]) {
        (b'I', b'I') => true,
        (b'M', b'M') => false,
        _ => return None,
    };
    let u16_at = |offset: usize| -> Option<u16> {
        let bytes: [u8; 2] = raw.get(offset..offset + 2)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let u32_at = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = raw.get(offset..offset + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    let mut x = None;
    let mut y = None;
    let mut unit = 2u32;
    for index in 0..count {
        let entry = ifd + 2 + index * 12;
        let tag = u16_at(entry)?;
        let kind = u16_at(entry + 2)?;
        let count = u32_at(entry + 4)?;
        let value_offset = entry + 8;
        match tag {
            0x011A => x = exif_rational(raw, little, kind, count, value_offset),
            0x011B => y = exif_rational(raw, little, kind, count, value_offset),
            0x0128 => {
                if let Some(value) = match kind {
                    3 => u16_at(value_offset).map(|v| v as u32),
                    4 => u32_at(value_offset),
                    _ => None,
                } {
                    unit = value;
                }
            }
            _ => {}
        }
    }
    let x = x?;
    let y = y?;
    if x <= 0.0 || y <= 0.0 {
        return None;
    }
    let (x, y) = if unit == 3 {
        (x * 2.54, y * 2.54)
    } else {
        (x, y)
    };
    let x = (x.round() as u32).max(1);
    let y = (y.round() as u32).max(1);
    Some((x, y))
}

fn exif_rational(
    raw: &[u8],
    little: bool,
    kind: u16,
    count: u32,
    value_offset: usize,
) -> Option<f64> {
    let u16_at = |offset: usize| -> Option<u16> {
        let bytes: [u8; 2] = raw.get(offset..offset + 2)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let u32_at = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = raw.get(offset..offset + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    match kind {
        5 if count >= 1 => {
            let offset = u32_at(value_offset)? as usize;
            let numerator = u32_at(offset)? as f64;
            let denominator = u32_at(offset + 4)? as f64;
            (denominator > 0.0).then_some(numerator / denominator)
        }
        4 if count == 1 => Some(u32_at(value_offset)? as f64),
        3 if count == 1 => Some(u16_at(value_offset)? as f64),
        _ => None,
    }
}

/// Whether a stored picture text is in the current form: a still recorded before 034 lacks its
/// normalized hash and is computed again the next time it is asked for.
pub fn picture_is_current(raw: &str) -> bool {
    raw.contains(':') || raw.contains('/')
}

/// [`picture_hash`] in the fingerprints' text form.
pub fn picture_text(bytes: &[u8]) -> Option<String> {
    picture_hash(bytes).map(|p| p.encode())
}

/// Among equally good matches: the only one; else those sharing the anchor's name, nearest page
/// first.
fn pick(anchor: &PageAnchor, hits: &[u32], new_pages: &[NewPage]) -> Option<u32> {
    match hits {
        [] => None,
        [only] => Some(*only),
        _ => {
            let named: Vec<u32> = hits
                .iter()
                .copied()
                .filter(|n| new_pages[*n as usize - 1].name == anchor.name)
                .collect();
            let pool = if named.is_empty() { hits } else { &named[..] };
            pool.iter()
                .copied()
                .min_by_key(|n| (n.abs_diff(anchor.page), *n))
        }
    }
}

// ---- I/O ----

/// The reader's page list (with patch pages marked); `None` when the archive can't be listed.
pub fn effective_pages(path: &Path, blake3: Option<&str>) -> Option<Vec<EffectivePage>> {
    match lanrurugi_scanner::archive_format::list_pages(path) {
        Ok(names) => Some(lanrurugi_scanner::patch::effective_pages(
            path, &names, blake3,
        )),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not list pages to relocate");
            None
        }
    }
}

/// The old revision's side: anchors for `wanted` pages, and its page names.
///
/// `stored` holds identities recorded earlier (a bookmark's or stamp's); one is used only while it
/// still agrees with the archive's page at that number by name and size, and otherwise taken again
/// from the file as it is now (#435 acceptance 16). Pages the archive no longer has keep a stored
/// identity if there is one. Only the few marked pages are hashed here.
pub fn old_anchors(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    wanted: &BTreeSet<u32>,
    stored: &HashMap<u32, PageIdentity>,
) -> (Vec<PageAnchor>, Option<Vec<String>>) {
    let Some(pages) = effective_pages(path, None) else {
        let anchors = stored
            .iter()
            .filter(|(page, _)| wanted.contains(page))
            .map(|(page, a)| from_stored(*page, a))
            .collect();
        return (anchors, None);
    };
    let fp = store.layer1(id, path).ok();
    let size_of = |name: &str| fp.as_ref().and_then(|f| f.page(name)?.size);

    let mut anchors = Vec::new();
    let mut to_hash: Vec<String> = Vec::new();
    let mut to_picture: Vec<String> = Vec::new();
    for &page in wanted {
        let Some(entry) = pages.get((page as usize).wrapping_sub(1)) else {
            if let Some(a) = stored.get(&page) {
                anchors.push(from_stored(page, a));
            }
            continue;
        };
        let name = entry.entry_name().to_string();
        let EffectivePage::Original(_) = entry else {
            anchors.push(PageAnchor {
                page,
                name,
                size: None,
                sha1: None,
                phash: None,
            });
            continue;
        };
        let size = size_of(&name);
        let current = stored
            .get(&page)
            .filter(|a| a.name == name && (a.size.is_none() || size.is_none() || a.size == size));
        let sha1 = current.and_then(|a| a.sha1.as_deref().and_then(sha1_from_hex));
        let phash = current.and_then(|a| a.phash.as_deref().and_then(Picture::decode));
        if sha1.is_none() {
            to_hash.push(name.clone());
        }
        if phash.is_none() {
            to_picture.push(name.clone());
        }
        anchors.push(PageAnchor {
            page,
            name,
            size,
            sha1,
            phash,
        });
    }
    if !to_hash.is_empty() {
        match store.ensure_sha1(id, path, &to_hash) {
            Ok(hashes) => {
                for anchor in anchors.iter_mut().filter(|a| a.sha1.is_none()) {
                    anchor.sha1 = hashes.get(&anchor.name).copied();
                }
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "could not hash old pages to relocate")
            }
        }
    }
    if !to_picture.is_empty() && !lanrurugi_scanner::archive_format::is_book(path) {
        match store.ensure_phash(id, path, &to_picture, picture_is_current, picture_text) {
            Ok(hashes) => {
                for anchor in anchors.iter_mut().filter(|a| a.phash.is_none()) {
                    anchor.phash = hashes.get(&anchor.name).and_then(|t| Picture::decode(t));
                }
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "could not picture-hash old pages to relocate")
            }
        }
    }
    let names = pages.iter().map(|p| p.entry_name().to_string()).collect();
    (anchors, Some(names))
}

fn from_stored(page: u32, anchor: &PageIdentity) -> PageAnchor {
    PageAnchor {
        page,
        name: anchor.name.clone(),
        size: anchor.size,
        sha1: anchor.sha1.as_deref().and_then(sha1_from_hex),
        phash: anchor.phash.as_deref().and_then(Picture::decode),
    }
}

/// The new revision's side: its pages with sizes from the fingerprints.
pub fn new_pages(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    blake3: Option<&str>,
) -> Vec<NewPage> {
    let pages = effective_pages(path, blake3).unwrap_or_default();
    let fp = store.layer1(id, path).ok();
    let book = lanrurugi_scanner::archive_format::is_book(path);
    pages
        .into_iter()
        .map(|p| {
            let original = matches!(p, EffectivePage::Original(_));
            let name = p.entry_name().to_string();
            NewPage {
                size: original.then(|| fp.as_ref()?.page(&name)?.size).flatten(),
                hashable: original && !book,
                name,
            }
        })
        .collect()
}

/// SHA-1s of the given 1-based new pages, through (and into) the fingerprints.
pub fn hash_new_pages(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    pages: &[NewPage],
    wanted: &[u32],
) -> HashMap<u32, PageHash> {
    let names: Vec<String> = wanted
        .iter()
        .filter_map(|n| Some(pages.get(*n as usize - 1)?.name.clone()))
        .collect();
    let hashes = match store.ensure_sha1(id, path, &names) {
        Ok(hashes) => hashes,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not hash new pages to relocate");
            return HashMap::new();
        }
    };
    wanted
        .iter()
        .filter_map(|n| {
            let page = pages.get(*n as usize - 1)?;
            Some((*n, *hashes.get(&page.name)?))
        })
        .collect()
}

/// Perceptual hashes of the given 1-based new pages, through (and into) the fingerprints.
pub fn picture_new_pages(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    pages: &[NewPage],
    wanted: &[u32],
) -> HashMap<u32, Picture> {
    let names: Vec<String> = wanted
        .iter()
        .filter_map(|n| Some(pages.get(*n as usize - 1)?.name.clone()))
        .collect();
    let hashes = match store.ensure_phash(id, path, &names, picture_is_current, picture_text) {
        Ok(hashes) => hashes,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not picture-hash new pages to relocate");
            return HashMap::new();
        }
    };
    wanted
        .iter()
        .filter_map(|n| {
            let page = pages.get(*n as usize - 1)?;
            Some((*n, Picture::decode(hashes.get(&page.name)?)?))
        })
        .collect()
}

/// The old revision's pictures within [`NEIGHBOURS`] pages of each marked page, for
/// [`relocate_with`]. Read while the old file still exists (a carry-over runs after it is deleted);
/// empty for a book or an unreadable file.
pub fn neighbour_pictures(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    marked: &BTreeSet<u32>,
) -> HashMap<u32, Picture> {
    if lanrurugi_scanner::archive_format::is_book(path) {
        return HashMap::new();
    }
    let Some(pages) = effective_pages(path, None) else {
        return HashMap::new();
    };
    let last = pages.len() as u32;
    let wanted: BTreeSet<u32> = marked
        .iter()
        .flat_map(|m| m.saturating_sub(NEIGHBOURS).max(1)..=(m + NEIGHBOURS).min(last))
        .filter(|n| matches!(pages[*n as usize - 1], EffectivePage::Original(_)))
        .collect();
    let names: Vec<String> = wanted
        .iter()
        .map(|n| pages[*n as usize - 1].entry_name().to_string())
        .collect();
    let hashes = match store.ensure_phash(id, path, &names, picture_is_current, picture_text) {
        Ok(hashes) => hashes,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not picture-hash old pages around the marks");
            return HashMap::new();
        }
    };
    wanted
        .into_iter()
        .zip(names)
        .filter_map(|(n, name)| Some((n, Picture::decode(hashes.get(&name)?)?)))
        .collect()
}

/// The identity of a new page found by identical content: the old anchor's size and hashes under
/// the new page's name, with nothing read from the archive.
pub fn carried_identity(old: &PageAnchor, pages: &[NewPage], page: u32) -> Option<PageIdentity> {
    let p = pages.get((page as usize).checked_sub(1)?)?;
    Some(PageIdentity {
        name: p.name.clone(),
        size: old.size.or(p.size),
        sha1: old.sha1.map(|h| to_hex(&h)),
        phash: old.phash.as_ref().map(Picture::encode),
    })
}

/// The identity a bookmark or stamp on `page` should carry.
pub fn page_identity(
    store: &FingerprintStore,
    id: &str,
    path: &Path,
    pages: &[NewPage],
    page: u32,
) -> Option<PageIdentity> {
    let p = pages.get((page as usize).checked_sub(1)?)?;
    let one = std::slice::from_ref(&p.name);
    let (sha1, phash) = if p.hashable {
        (
            store
                .ensure_sha1(id, path, one)
                .ok()
                .and_then(|h| h.get(&p.name).copied()),
            store
                .ensure_phash(id, path, one, picture_is_current, picture_text)
                .ok()
                .and_then(|h| h.get(&p.name).cloned()),
        )
    } else {
        (None, None)
    };
    Some(PageIdentity {
        name: p.name.clone(),
        size: p.size,
        sha1: sha1.map(|h| to_hex(&h)),
        phash,
    })
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex<const N: usize>(raw: &str) -> Option<[u8; N]> {
    if raw.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(raw.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn sha1_from_hex(raw: &str) -> Option<PageHash> {
    from_hex(raw)
}

#[cfg(any(test, feature = "test-pages"))]
pub mod test_pages;

#[cfg(test)]
mod picture_e2e;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn h(b: u8) -> PageHash {
        [b; 20]
    }

    fn page(name: &str, size: u64) -> NewPage {
        NewPage {
            name: name.into(),
            size: Some(size),
            hashable: true,
        }
    }

    fn anchor(page: u32, name: &str, size: u64, sha1: u8) -> PageAnchor {
        PageAnchor {
            page,
            name: name.into(),
            size: Some(size),
            sha1: Some(h(sha1)),
            phash: None,
        }
    }

    /// The picture callback for anchors without a picture: never called.
    fn no_pictures(_: &[u32]) -> HashMap<u32, Picture> {
        panic!("no anchor carries a picture, so none should be computed")
    }

    fn still(bits: u64) -> Picture {
        Picture::Still {
            plain: bits.to_be_bytes(),
            normalized: None,
        }
    }

    fn pictures(table: &[(u32, Picture)]) -> impl FnOnce(&[u32]) -> HashMap<u32, Picture> + '_ {
        move |_| table.iter().cloned().collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// A hash callback over a fixed table that records every page it was asked for.
    struct Hasher {
        table: HashMap<u32, PageHash>,
        asked: RefCell<Vec<u32>>,
        calls: RefCell<usize>,
    }

    impl Hasher {
        fn new(table: &[(u32, u8)]) -> Self {
            Self {
                table: table.iter().map(|(n, b)| (*n, h(*b))).collect(),
                asked: RefCell::new(Vec::new()),
                calls: RefCell::new(0),
            }
        }

        fn call(&self) -> impl FnOnce(&[u32]) -> HashMap<u32, PageHash> + '_ {
            move |wanted| {
                *self.calls.borrow_mut() += 1;
                self.asked.borrow_mut().extend_from_slice(wanted);
                wanted
                    .iter()
                    .filter_map(|n| Some((*n, *self.table.get(n)?)))
                    .collect()
            }
        }
    }

    /// Acceptance 1: no new page has the anchor's size ⇒ gone, and no page content is read.
    #[test]
    fn an_empty_size_group_reads_nothing() {
        let new = vec![page("a.jpg", 10), page("b.jpg", 20)];
        let hasher = Hasher::new(&[]);
        let out = relocate(
            &[anchor(1, "z.jpg", 99, 1)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert!(out.is_empty());
        assert_eq!(*hasher.calls.borrow(), 0);
    }

    /// Acceptance 2: same size, different bytes ⇒ not taken; falls to the name tier.
    #[test]
    fn a_lone_same_size_page_must_match_by_hash() {
        let new = vec![page("x.jpg", 50), page("0005.jpg", 70)];
        let hasher = Hasher::new(&[(1, 9), (2, 8)]);
        let out = relocate(
            &[anchor(3, "0005.jpg", 50, 1)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(
            out[&3],
            Placement {
                page: 2,
                tier: Tier::Name
            }
        );
        assert_eq!(*hasher.asked.borrow(), vec![1]);
    }

    /// Acceptance 3: only the size group is hashed; one hit wins; several prefer the same name,
    /// then the nearest page; none falls through.
    #[test]
    fn a_size_group_is_narrowed_by_hash_then_name_then_distance() {
        let new = vec![
            page("a.jpg", 50),
            page("b.jpg", 50),
            page("c.jpg", 60),
            page("d.jpg", 50),
        ];
        let hasher = Hasher::new(&[(1, 1), (2, 2), (4, 2)]);
        let out = relocate(
            &[anchor(1, "q.jpg", 50, 1)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(out[&1].page, 1);
        assert_eq!(
            *hasher.asked.borrow(),
            vec![1, 2, 4],
            "page 3 is not in the group"
        );

        let hasher = Hasher::new(&[(1, 1), (2, 2), (4, 2)]);
        let out = relocate(
            &[anchor(9, "d.jpg", 50, 2)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(out[&9].page, 4, "same name beats nearer page");

        let hasher = Hasher::new(&[(1, 1), (2, 2), (4, 2)]);
        let out = relocate(
            &[anchor(3, "zz.jpg", 50, 2)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(
            out[&3].page, 2,
            "tie on name: nearest page (2 and 4 both 1 away, lower wins)"
        );

        let hasher = Hasher::new(&[(1, 1), (2, 2), (4, 2)]);
        let out = relocate(
            &[anchor(3, "c.jpg", 50, 7)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(
            out[&3].tier,
            Tier::Name,
            "no hash hit falls to the name tier"
        );
    }

    /// Acceptance 4: duplicate content on both sides is not resolved by "first hit".
    #[test]
    fn duplicate_pages_do_not_take_the_first_hit() {
        let new = vec![
            page("01.jpg", 5),
            page("blank1.jpg", 5),
            page("02.jpg", 6),
            page("blank2.jpg", 5),
        ];
        let hasher = Hasher::new(&[(1, 3), (2, 0), (4, 0)]);
        let out = relocate(
            &[anchor(4, "blank2.jpg", 5, 0)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(out[&4].page, 4);
    }

    /// Acceptance 5: re-encoded pages (every size and hash changed, names and count kept) follow
    /// their names.
    #[test]
    fn reencoded_pages_follow_their_names() {
        let old = names(&["1.jpg", "2.jpg", "3.jpg"]);
        let new = vec![page("1.jpg", 11), page("2.jpg", 22), page("3.jpg", 33)];
        let anchors = [anchor(2, "2.jpg", 2, 2), anchor(3, "3.jpg", 3, 3)];
        let out = relocate(
            &anchors,
            Some(&old),
            &new,
            Hasher::new(&[]).call(),
            no_pictures,
        );
        assert_eq!(
            out[&2],
            Placement {
                page: 2,
                tier: Tier::Name
            }
        );
        assert_eq!(
            out[&3],
            Placement {
                page: 3,
                tier: Tier::Name
            }
        );
    }

    /// Acceptance 6: a renamed page follows its bytes.
    #[test]
    fn renamed_pages_follow_their_bytes() {
        let new = vec![page("p1.jpg", 1), page("p2.jpg", 2)];
        let hasher = Hasher::new(&[(1, 1), (2, 2)]);
        let out = relocate(
            &[anchor(2, "002.jpg", 2, 2)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(
            out[&2],
            Placement {
                page: 2,
                tier: Tier::Content
            }
        );
    }

    /// The case the old name-first order got wrong: ten pages inserted before 0499, whose name now
    /// belongs to a different image.
    #[test]
    fn content_beats_a_reused_name() {
        let old = names(&["0498.jpg", "0499.jpg"]);
        let new = vec![
            page("0498.jpg", 1),
            page("0499.jpg", 7),
            page("0509.jpg", 2),
        ];
        let hasher = Hasher::new(&[(3, 2)]);
        let out = relocate(
            &[anchor(2, "0499.jpg", 2, 2)],
            Some(&old),
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(
            out[&2],
            Placement {
                page: 3,
                tier: Tier::Content
            }
        );
    }

    /// Acceptance 7 and 8: the page-number tier only applies when the count is unchanged.
    #[test]
    fn page_numbers_hold_only_when_the_count_is_unchanged() {
        let anchors = [anchor(2, "gone.jpg", 9, 9)];
        let new = vec![page("x.jpg", 1), page("y.jpg", 2), page("z.jpg", 3)];
        let old_shorter = names(&["a", "b"]);
        let out = relocate(
            &anchors,
            Some(&old_shorter),
            &new,
            Hasher::new(&[]).call(),
            no_pictures,
        );
        assert!(out.is_empty(), "count changed: dropped, not guessed");

        let old_same = names(&["a", "b", "c"]);
        let out = relocate(
            &anchors,
            Some(&old_same),
            &new,
            Hasher::new(&[]).call(),
            no_pictures,
        );
        assert_eq!(
            out[&2],
            Placement {
                page: 2,
                tier: Tier::Page
            }
        );

        let out = relocate(&anchors, None, &new, Hasher::new(&[]).call(), no_pictures);
        assert!(out.is_empty(), "old count unknown: no page tier");
    }

    /// Acceptance 9: a book's pages have no size or hash, and still go by name or number.
    #[test]
    fn book_pages_use_name_and_number_only() {
        let book = |n: &str| NewPage {
            name: n.into(),
            size: None,
            hashable: false,
        };
        let anchors = [
            PageAnchor {
                page: 1,
                name: "0002.jpg".into(),
                size: None,
                sha1: None,
                phash: None,
            },
            PageAnchor {
                page: 3,
                name: "0009.jpg".into(),
                size: None,
                sha1: None,
                phash: None,
            },
        ];
        let old = names(&["0001.jpg", "0002.jpg", "0003.jpg"]);
        let new = vec![book("0001.jpg"), book("0002.jpg"), book("0003.jpg")];
        let hasher = Hasher::new(&[]);
        let out = relocate(&anchors, Some(&old), &new, hasher.call(), no_pictures);
        assert_eq!(
            out[&1],
            Placement {
                page: 2,
                tier: Tier::Name
            }
        );
        assert_eq!(
            out[&3],
            Placement {
                page: 3,
                tier: Tier::Page
            }
        );
        assert_eq!(*hasher.calls.borrow(), 0);
    }

    /// Acceptance 10: one replacement hashes each page at most once, however many anchors share it.
    #[test]
    fn each_page_is_hashed_at_most_once() {
        let new = vec![page("a", 5), page("b", 5), page("c", 6)];
        let hasher = Hasher::new(&[(1, 1), (2, 2), (3, 3)]);
        let anchors = [
            anchor(1, "a", 5, 1),
            anchor(2, "b", 5, 2),
            anchor(3, "c", 6, 3),
        ];
        let out = relocate(&anchors, None, &new, hasher.call(), no_pictures);
        assert_eq!(out.len(), 3);
        assert_eq!(*hasher.calls.borrow(), 1);
        assert_eq!(*hasher.asked.borrow(), vec![1, 2, 3]);
    }

    /// A name that occurs twice on either side is not evidence.
    #[test]
    fn duplicate_names_are_not_matched_by_name() {
        let new = vec![page("a/01.jpg", 1), page("01.jpg", 2), page("01.jpg", 3)];
        let anchors = [PageAnchor {
            page: 1,
            name: "01.jpg".into(),
            size: None,
            sha1: None,
            phash: None,
        }];
        let out = relocate(&anchors, None, &new, Hasher::new(&[]).call(), no_pictures);
        assert!(out.is_empty());

        let old = names(&["01.jpg", "01.jpg"]);
        let new = vec![page("01.jpg", 1)];
        let out = relocate(
            &anchors,
            Some(&old),
            &new,
            Hasher::new(&[]).call(),
            no_pictures,
        );
        assert!(out.is_empty());
    }

    /// An unknown new size (RAR/7z headers that don't say) keeps the page a candidate.
    #[test]
    fn an_unknown_size_is_always_a_candidate() {
        let new = vec![NewPage {
            name: "x".into(),
            size: None,
            hashable: true,
        }];
        let hasher = Hasher::new(&[(1, 4)]);
        let out = relocate(
            &[anchor(7, "y", 123, 4)],
            None,
            &new,
            hasher.call(),
            no_pictures,
        );
        assert_eq!(
            out[&7],
            Placement {
                page: 1,
                tier: Tier::Content
            }
        );
    }

    #[test]
    fn report_counts_by_tier() {
        let mut report = RelocationReport::default();
        report.record(Some(Placement {
            page: 1,
            tier: Tier::Content,
        }));
        report.record(Some(Placement {
            page: 1,
            tier: Tier::Page,
        }));
        report.record(None);
        assert_eq!(report.moved, 2);
        assert_eq!(report.dropped, 1);
        assert_eq!(
            report.by_tier,
            TierCounts {
                content: 1,
                picture: 0,
                name: 0,
                page: 1
            }
        );
    }

    /// A page found by content keeps the old hashes under its new name, nothing re-read.
    #[test]
    fn a_content_match_carries_the_old_identity_under_the_new_name() {
        let mut old = anchor(19, "Naruko_019.png", 2644183, 7);
        old.phash = Some(still(0x3e79));
        let new = vec![page("18_x.png", 1), page("19_Naruko_019.png", 2644183)];
        let identity = carried_identity(&old, &new, 2).unwrap();
        assert_eq!(identity.name, "19_Naruko_019.png");
        assert_eq!(identity.size, Some(2644183));
        assert_eq!(identity.sha1, Some(to_hex(&h(7))));
        assert_eq!(identity.phash, Some(still(0x3e79).encode()));
        assert_eq!(carried_identity(&old, &new, 3), None);
    }

    #[test]
    fn sha1_hex_round_trips() {
        let hash = [0xab; 20];
        assert_eq!(sha1_from_hex(&to_hex(&hash)), Some(hash));
        assert_eq!(sha1_from_hex("ab"), None);
    }

    /// The case the picture tier exists for: every page re-encoded at a higher resolution (no
    /// size or SHA-1 survives) and a page inserted at the front of sequentially named files, so
    /// the anchor's own name now belongs to a different picture.
    #[test]
    fn an_upscaled_page_follows_its_picture_not_its_reused_name() {
        let old = names(&["0001.jpg", "0002.jpg", "0003.jpg"]);
        let new = vec![
            page("0001.jpg", 31),
            page("0002.jpg", 32),
            page("0003.jpg", 33),
            page("0004.jpg", 34),
        ];
        let mut marked = anchor(2, "0002.jpg", 10, 2);
        marked.phash = Some(still(0xF0F0_F0F0_0000_0000));
        let table = [
            (1, still(0x0000_0000_FFFF_FFFF)),
            (2, still(0x0F0F_0F0F_0F0F_0F0F)),
            (3, still(0xF0F0_F0F0_0000_0001)),
            (4, still(0xFFFF_0000_FFFF_0000)),
        ];
        let hasher = Hasher::new(&[]);
        let out = relocate(&[marked], Some(&old), &new, hasher.call(), pictures(&table));
        assert_eq!(
            out[&2],
            Placement {
                page: 3,
                tier: Tier::Picture
            }
        );
        assert_eq!(
            *hasher.calls.borrow(),
            0,
            "no size matched, so no SHA-1 was read"
        );
    }

    /// 1000 → 1050 pages: a page is looked for within ~50 of where it was, so a look-alike far away
    /// is neither hashed nor taken.
    #[test]
    fn pictures_are_only_looked_for_within_the_page_count_change() {
        let old: Vec<String> = (1..=50).map(|n| format!("{n:04}.jpg")).collect();
        let new: Vec<NewPage> = (1..=60).map(|n| page(&format!("n{n}.jpg"), 99)).collect();
        let mut marked = anchor(5, "0005.jpg", 10, 5);
        marked.phash = Some(still(0));
        let asked = RefCell::new(Vec::new());
        let table = [(8, still(0b11)), (45, still(0))];
        let out = relocate(
            &[marked],
            Some(&old),
            &new,
            Hasher::new(&[]).call(),
            |wanted: &[u32]| {
                asked.borrow_mut().extend_from_slice(wanted);
                table.iter().cloned().collect()
            },
        );
        assert_eq!(
            out[&5],
            Placement {
                page: 8,
                tier: Tier::Picture
            }
        );
        let window = 10 + PICTURE_SLACK;
        assert_eq!(*asked.borrow(), (1..=5 + window).collect::<Vec<_>>());
    }

    /// Two pages about equally close (near-identical panels) are not told apart by noise.
    #[test]
    fn a_picture_match_without_a_clear_margin_is_not_taken() {
        let new = vec![page("x.jpg", 1), page("y.jpg", 2), page("0002.jpg", 3)];
        let mut marked = anchor(2, "0002.jpg", 10, 2);
        marked.phash = Some(still(0));
        let table = [(1, still(0b1)), (2, still(0b111))];
        let out = relocate(
            &[marked],
            None,
            &new,
            Hasher::new(&[]).call(),
            pictures(&table),
        );
        assert_eq!(
            out[&2].tier,
            Tier::Name,
            "ambiguous picture falls through to the name"
        );
    }

    /// Pictures are only computed for marks content did not place.
    #[test]
    fn pictures_are_not_computed_when_content_placed_everything() {
        let new = vec![page("a", 5)];
        let mut marked = anchor(1, "a", 5, 1);
        marked.phash = Some(still(0));
        let hasher = Hasher::new(&[(1, 1)]);
        let out = relocate(&[marked], None, &new, hasher.call(), no_pictures);
        assert_eq!(out[&1].tier, Tier::Content);
    }

    #[test]
    fn animations_compare_by_frame_count_and_every_sample() {
        let anim = |frames, samples: &[u64]| Picture::Animated {
            frames,
            samples: samples.iter().map(|b| b.to_be_bytes()).collect(),
        };
        let a = anim(24, &[0, 0xFF]);
        assert_eq!(a.distance(&anim(24, &[0b1, 0xFF])), Some(1));
        assert_eq!(
            a.distance(&anim(24, &[0, 0xFF00])),
            Some(16),
            "the worst sample counts"
        );
        assert_eq!(
            a.distance(&anim(30, &[0, 0xFF])),
            None,
            "different frame count"
        );
        assert_eq!(a.distance(&still(0)), None, "an animation is never a still");
        // A still whose hex starts with `a` is still a still (1 in 16 pages; read as a broken
        // animation before 034).
        for picture in [
            a,
            still(0x0123_4567_89AB_CDEF),
            still(0xA6E6_D8AA_9EB6_CE8E),
            Picture::Still {
                plain: 0xA6E6_D8AA_9EB6_CE8Eu64.to_be_bytes(),
                normalized: Some(0x0123_4567_89AB_CDEFu64.to_be_bytes()),
            },
        ] {
            assert_eq!(Picture::decode(&picture.encode()), Some(picture));
        }
        assert_eq!(Picture::decode("zz"), None);
        // The nearer hash decides; a mark recorded before 034 has only the plain one to offer.
        let rescan = |plain: u64, normalized: u64| Picture::Still {
            plain: plain.to_be_bytes(),
            normalized: Some(normalized.to_be_bytes()),
        };
        let page = rescan(0, 0xFF);
        assert_eq!(page.distance(&rescan(0xFFFF_FFFF, 0xFE)), Some(1));
        assert_eq!(page.distance(&still(0xFFFF_FFFF)), Some(32));
        assert!(!picture_is_current("0123456789abcdef"));
        assert!(picture_is_current(&page.encode()));
        assert!(picture_is_current("a24:0000000000000000"));
    }

    fn png(image: &image::RgbaImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image.clone())
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// A page drawn with a few shapes at `scale`, so the same drawing can be rendered at two sizes.
    fn drawing(scale: u32, flip: bool) -> image::RgbaImage {
        image::RgbaImage::from_fn(100 * scale, 200 * scale, |x, y| {
            let (x, y) = (x / scale, y / scale);
            let ink = (x > 20 && x < 70 && y > 30 && y < 60) || (y > 120 && (x + y) % 40 < 12);
            let ink = ink != (flip && y < 100);
            if ink {
                image::Rgba([20, 20, 20, 255])
            } else {
                image::Rgba([235, 235, 235, 255])
            }
        })
    }

    /// The premise of the picture tier, checked on real pixels: the same page rendered at 1.5× is
    /// within the match distance, a different page is not.
    #[test]
    fn a_page_rendered_larger_keeps_its_picture() {
        let small = picture_hash(&png(&drawing(2, false))).unwrap();
        let large = picture_hash(&png(&image::imageops::resize(
            &drawing(2, false),
            300,
            600,
            image::imageops::FilterType::Lanczos3,
        )))
        .unwrap();
        let other = picture_hash(&png(&drawing(2, true))).unwrap();
        assert!(small.distance(&large).unwrap() <= PICTURE_MAX_DISTANCE);
        assert!(small.distance(&other).unwrap() > PICTURE_MAX_DISTANCE + PICTURE_MARGIN);
    }

    fn gif(frames: &[image::RgbaImage]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            encoder
                .encode_frames(frames.iter().map(|f| image::Frame::new(f.clone())))
                .unwrap();
        }
        out
    }

    /// An animation that opens on a black frame is described by its frames, not that black frame:
    /// it never matches a black still, and a re-render at another size still matches.
    #[test]
    fn an_animation_is_not_its_first_frame() {
        let black = image::RgbaImage::from_pixel(100, 200, image::Rgba([0, 0, 0, 255]));
        let frames = |scale| {
            let mut frames = vec![image::imageops::resize(
                &black,
                100 * scale,
                200 * scale,
                image::imageops::FilterType::Nearest,
            )];
            frames.extend((0..5).map(|i| drawing(scale, i % 2 == 0)));
            frames
        };
        let animated = picture_hash(&gif(&frames(1))).unwrap();
        let Picture::Animated {
            frames: count,
            samples,
        } = &animated
        else {
            panic!("expected an animation, got {animated:?}");
        };
        assert_eq!((*count, samples.len()), (6, ANIMATION_SAMPLES.len()));
        let still_black = picture_hash(&png(&black)).unwrap();
        assert_eq!(animated.distance(&still_black), None);
        let larger = picture_hash(&gif(&frames(2))).unwrap();
        assert!(animated.distance(&larger).unwrap() <= PICTURE_MAX_DISTANCE);
    }
}

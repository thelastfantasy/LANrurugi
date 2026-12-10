//! Synthetic manga pages for end-to-end relocation tests: deterministic per seed (panels, tone,
//! figures, balloons with text strokes), plus the edits a real newer revision makes — re-encoding,
//! rescaling, another format, a scan's margins and paper tone, a crop, retouched balloons. Only for
//! tests (`cfg(test)` here, the `test-pages` feature for other crates' tests).

use std::io::{Cursor, Write};

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 900;

/// xorshift64*: enough randomness for drawing, stable across platforms and releases.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + (self.next() % u64::from(hi - lo + 1)) as u32
    }
}

fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32, v: u8) {
    for y in y0..y1.min(img.height()) {
        for x in x0..x1.min(img.width()) {
            img.put_pixel(x, y, Rgb([v, v, v]));
        }
    }
}

fn fill_ellipse(img: &mut RgbImage, cx: i64, cy: i64, rx: i64, ry: i64, v: u8, outline: bool) {
    let (rx, ry) = (rx.max(1), ry.max(1));
    for y in (cy - ry).max(0)..(cy + ry).min(i64::from(img.height())) {
        for x in (cx - rx).max(0)..(cx + rx).min(i64::from(img.width())) {
            let d = ((x - cx) * (x - cx)) as f64 / (rx * rx) as f64
                + ((y - cy) * (y - cy)) as f64 / (ry * ry) as f64;
            if d <= 1.0 {
                let edge = outline && d > 0.82;
                let px = if edge { 0 } else { v };
                img.put_pixel(x as u32, y as u32, Rgb([px, px, px]));
            }
        }
    }
}

/// Text in a balloon: short horizontal strokes, one per "line". `variant` rewrites the strokes the
/// way a translation does, leaving the balloon itself in place.
fn balloon_text(img: &mut RgbImage, rng: &mut Rng, cx: u32, cy: u32, rx: u32, ry: u32) {
    let lines = rng.range(2, 4);
    for i in 0..lines {
        let y = cy - ry / 2 + i * (ry / lines.max(1)) + 2;
        let len = rng.range(rx / 3, rx);
        let x0 = cx.saturating_sub(len / 2);
        fill_rect(img, x0, y, x0 + len, y + 3, 20);
    }
}

/// One page. Different seeds give different pages; `text_seed` only changes the balloon text.
pub fn page_with_text(seed: u64, text_seed: u64) -> RgbImage {
    let mut img = RgbImage::from_pixel(WIDTH, HEIGHT, Rgb([255, 255, 255]));
    let mut rng = Rng::new(seed);
    let mut balloons = Vec::new();
    let rows = rng.range(2, 4);
    let gutter = 10;
    let row_h = (HEIGHT - gutter * (rows + 1)) / rows;
    for r in 0..rows {
        let cols = rng.range(1, 3);
        let col_w = (WIDTH - gutter * (cols + 1)) / cols;
        for c in 0..cols {
            let x0 = gutter + c * (col_w + gutter);
            let y0 = gutter + r * (row_h + gutter);
            let (x1, y1) = (x0 + col_w, y0 + row_h);
            // Panel border, background tone, then figures.
            fill_rect(&mut img, x0, y0, x1, y1, 0);
            let bg = [255u8, 235, 210, 180][rng.range(0, 3) as usize];
            fill_rect(&mut img, x0 + 3, y0 + 3, x1 - 3, y1 - 3, bg);
            if rng.range(0, 2) == 0 {
                // Screentone: a dot grid over part of the panel.
                let (tx0, ty0) = (x0 + rng.range(4, col_w / 2), y0 + rng.range(4, row_h / 2));
                let step = rng.range(4, 8);
                let mut y = ty0;
                while y < y1 - 4 {
                    let mut x = tx0;
                    while x < x1 - 4 {
                        fill_rect(&mut img, x, y, x + 2, y + 2, 60);
                        x += step;
                    }
                    y += step;
                }
            }
            for _ in 0..rng.range(2, 5) {
                let cx = x0 + rng.range(10, col_w - 10);
                let cy = y0 + rng.range(10, row_h - 10);
                let shade = rng.range(0, 160) as u8;
                if rng.range(0, 1) == 0 {
                    fill_ellipse(
                        &mut img,
                        i64::from(cx),
                        i64::from(cy),
                        i64::from(rng.range(12, col_w / 3)),
                        i64::from(rng.range(12, row_h / 3)),
                        shade,
                        false,
                    );
                } else {
                    let (w, h) = (rng.range(10, col_w / 2), rng.range(10, row_h / 2));
                    fill_rect(
                        &mut img,
                        cx,
                        cy,
                        (cx + w).min(x1 - 3),
                        (cy + h).min(y1 - 3),
                        shade,
                    );
                }
            }
            if rng.range(0, 1) == 0 {
                let rx = rng.range(30, (col_w / 4).max(31));
                let ry = rng.range(20, (row_h / 5).max(21));
                let cx = x0 + rng.range(rx + 4, (col_w - rx - 4).max(rx + 4));
                let cy = y0 + rng.range(ry + 4, (row_h - ry - 4).max(ry + 4));
                balloons.push((cx, cy, rx, ry));
            }
        }
    }
    let mut text_rng = Rng::new(text_seed ^ 0xA5A5);
    for (cx, cy, rx, ry) in balloons {
        fill_ellipse(
            &mut img,
            i64::from(cx),
            i64::from(cy),
            i64::from(rx),
            i64::from(ry),
            255,
            true,
        );
        balloon_text(&mut img, &mut text_rng, cx, cy, rx, ry);
    }
    img
}

pub fn page(seed: u64) -> RgbImage {
    page_with_text(seed, seed)
}

pub fn jpeg(img: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(img)
        .expect("encode jpeg");
    out
}

pub fn encoded(img: &RgbImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut out, format)
        .expect("encode image");
    out.into_inner()
}

pub fn scaled(img: &RgbImage, factor: f32) -> RgbImage {
    let w = (img.width() as f32 * factor).round() as u32;
    let h = (img.height() as f32 * factor).round() as u32;
    image::imageops::resize(img, w, h, image::imageops::FilterType::Lanczos3)
}

/// A scan: the page on paper of `tone`, with `frac` of its size added as margin on every side.
pub fn scanned(img: &RgbImage, frac: f32, tone: u8) -> RgbImage {
    let mx = (img.width() as f32 * frac) as u32;
    let my = (img.height() as f32 * frac) as u32;
    let mut out = RgbImage::from_pixel(img.width() + 2 * mx, img.height() + 2 * my, Rgb([tone; 3]));
    for (x, y, p) in img.enumerate_pixels() {
        // Paper shows through the white of the page.
        let v = p[0].min(tone);
        out.put_pixel(x + mx, y + my, Rgb([v, v, v]));
    }
    out
}

/// `frac` of the width and height trimmed off, split evenly between the edges.
pub fn cropped(img: &RgbImage, frac: f32) -> RgbImage {
    let dx = (img.width() as f32 * frac / 2.0) as u32;
    let dy = (img.height() as f32 * frac / 2.0) as u32;
    image::imageops::crop_imm(img, dx, dy, img.width() - 2 * dx, img.height() - 2 * dy).to_image()
}

pub fn brightened(img: &RgbImage, by: i32) -> RgbImage {
    image::imageops::colorops::brighten(img, by)
}

/// An animated GIF of `frames` frames: the page drifting sideways, one pixel row per frame.
pub fn gif(seed: u64, frames: u32, factor: f32) -> Vec<u8> {
    let base = scaled(&page(seed), factor * 0.5);
    let mut out = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
        for i in 0..frames {
            let shifted = image::imageops::crop_imm(
                &base,
                i * 4,
                0,
                base.width() - frames * 4,
                base.height(),
            )
            .to_image();
            let rgba = DynamicImage::ImageRgb8(shifted).to_rgba8();
            encoder
                .encode_frame(image::Frame::new(rgba))
                .expect("encode gif frame");
        }
    }
    out
}

/// A stored (uncompressed) zip of `entries`, in order.
pub fn zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in entries {
        writer
            .start_file(name.as_str(), options)
            .expect("zip entry");
        writer.write_all(bytes).expect("zip write");
    }
    writer.finish().expect("zip finish").into_inner()
}

//! Golden images: a rendered frame compared with a file checked in under
//! `tests/golden/`. The files are lossless JPEG XL (`.jxl`): the pixels
//! come back exactly, in about four fifths of a PNG's bytes. GitHub and
//! most browsers don't show JPEG XL, so a failing comparison writes PNGs
//! beside the golden: `<name>.actual.png` (the frame) and
//! `<name>.diff.png` (where it differs, and by how much).
//!
//! `UPDATE_GOLDEN=1` writes the golden instead of comparing.

use std::path::Path;

/// How far a frame may be from its golden.
#[derive(Clone, Copy, Debug)]
pub struct Tolerance {
    /// The mean channel difference stays under this.
    pub mean: f64,
    /// A pixel is off when any channel differs by more than this.
    pub off_by: u8,
    /// The fraction of pixels off stays under this.
    pub off_fraction: f64,
}

impl Tolerance {
    /// Scenes on real data, drawn by whatever GPU the machine has: room
    /// for driver rounding and for an edge landing a pixel over.
    pub const SCENE: Self = Self { mean: 2.0, off_by: 32, off_fraction: 0.01 };
}

/// What a comparison found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Difference {
    pub mean: f64,
    pub off_fraction: f64,
    /// The largest channel difference.
    pub max: u8,
}

impl Difference {
    pub fn within(&self, tolerance: Tolerance) -> bool {
        self.mean < tolerance.mean && self.off_fraction < tolerance.off_fraction
    }
}

/// `rgba` (alpha ignored) as a lossless JPEG XL file of its colour.
pub fn encode(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    use zune_core::{bit_depth::BitDepth, colorspace::ColorSpace, options::EncoderOptions};
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut out = Vec::new();
    zune_jpegxl::JxlSimpleEncoder::new(&rgb, EncoderOptions::new(w as usize, h as usize, ColorSpace::RGB, BitDepth::Eight)).encode(&mut out).expect("JPEG XL encode");
    out
}

/// A golden file's pixels as RGBA (alpha 255), with its size.
pub fn decode(bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let image = jxl_oxide::JxlImage::builder().read(std::io::Cursor::new(bytes)).expect("a JPEG XL file");
    let (w, h) = (image.width(), image.height());
    let frame = image.render_frame(0).expect("its frame");
    let pixels = frame.image_all_channels();
    let channels = pixels.channels();
    assert!(channels >= 3, "a colour image");
    let rgba = pixels.buf().chunks_exact(channels).flat_map(|p| [level(p[0]), level(p[1]), level(p[2]), 255]).collect();
    (rgba, w, h)
}

fn level(sample: f32) -> u8 {
    (sample * 255.0).round().clamp(0.0, 255.0) as u8
}

/// How `rgba` differs from `want` (same size; alpha ignored).
pub fn difference(rgba: &[u8], want: &[u8], off_by: u8) -> Difference {
    let (mut sum, mut off, mut max) = (0u64, 0usize, 0u8);
    for (a, b) in rgba.chunks_exact(4).zip(want.chunks_exact(4)) {
        let worst = (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
        sum += (0..3).map(|i| a[i].abs_diff(b[i]) as u64).sum::<u64>();
        off += (worst > off_by) as usize;
        max = max.max(worst);
    }
    let pixels = (rgba.len() / 4).max(1);
    Difference { mean: sum as f64 / (pixels * 3) as f64, off_fraction: off as f64 / pixels as f64, max }
}

pub fn write_png(path: &Path, rgba: &[u8], w: u32, h: u32) {
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path).expect("create PNG")), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().expect("PNG header").write_image_data(rgba).expect("PNG data");
}

/// Where `rgba` differs from `want`, for a reviewer: grey where they
/// agree (the golden, dimmed), red where they don't, brighter the further
/// apart.
fn diff_image(rgba: &[u8], want: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4)
        .zip(want.chunks_exact(4))
        .flat_map(|(a, b)| {
            let worst = (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
            if worst == 0 {
                let grey = ((b[0] as u32 + b[1] as u32 + b[2] as u32) / 12) as u8;
                [grey, grey, grey, 255]
            } else {
                [96u8.saturating_add(worst.saturating_mul(4)), 0, 0, 255]
            }
        })
        .collect()
}

/// Whether this run records goldens instead of comparing with them.
pub fn recording() -> bool {
    std::env::var_os("UPDATE_GOLDEN").is_some()
}

/// Compares `rgba` with `<dir>/<name>.jxl`, or writes it (`UPDATE_GOLDEN=1`,
/// or no golden yet). `Err`: the frame is outside `tolerance`, with the
/// PNGs written for review; the message says by how much.
pub fn check(dir: &Path, name: &str, rgba: &[u8], w: u32, h: u32, tolerance: Tolerance) -> Result<(), String> {
    let path = dir.join(format!("{name}.jxl"));
    let (actual, diff) = (dir.join(format!("{name}.actual.png")), dir.join(format!("{name}.diff.png")));
    if recording() || !path.exists() {
        std::fs::create_dir_all(dir).expect("golden directory");
        std::fs::write(&path, encode(rgba, w, h)).expect("write golden");
        let _ = (std::fs::remove_file(&actual), std::fs::remove_file(&diff));
        eprintln!("golden image written: {}", path.display());
        return Ok(());
    }
    let (want, gw, gh) = decode(&std::fs::read(&path).expect("read golden"));
    if (gw, gh) != (w, h) {
        write_png(&actual, rgba, w, h);
        return Err(format!("{name}: the frame is {w}x{h}, its golden {gw}x{gh}; see {}", actual.display()));
    }
    let found = difference(rgba, &want, tolerance.off_by);
    if found.within(tolerance) {
        return Ok(());
    }
    let (actual, diff) = save_failure(dir, name, rgba, &want, w, h);
    Err(format!(
        "{name}: frame differs from its golden (mean channel diff {:.2}, {:.2}% pixels off by > {}, largest {}); see {} and {}, re-record with UPDATE_GOLDEN=1 if intended",
        found.mean,
        found.off_fraction * 100.0,
        tolerance.off_by,
        found.max,
        actual.display(),
        diff.display()
    ))
}

/// Saves a failing frame for review beside its golden: `<name>.actual.png`
/// and `<name>.diff.png` (the frame against `want`). Returns their paths.
pub fn save_failure(dir: &Path, name: &str, rgba: &[u8], want: &[u8], w: u32, h: u32) -> (std::path::PathBuf, std::path::PathBuf) {
    let (actual, diff) = (dir.join(format!("{name}.actual.png")), dir.join(format!("{name}.diff.png")));
    write_png(&actual, rgba, w, h);
    write_png(&diff, &diff_image(rgba, want), w, h);
    (actual, diff)
}

/// How far `rgba`'s average colour is from `want`'s: the largest of the
/// three channels' mean differences, signed ones, so rounding that goes
/// both ways cancels and a picture that is lighter or darker throughout
/// doesn't.
pub fn shift(rgba: &[u8], want: &[u8]) -> f64 {
    let mut sum = [0i64; 3];
    for (a, b) in rgba.chunks_exact(4).zip(want.chunks_exact(4)) {
        for c in 0..3 {
            sum[c] += a[c] as i64 - b[c] as i64;
        }
    }
    let pixels = (rgba.len() / 4).max(1) as f64;
    sum.iter().map(|s| (*s as f64 / pixels).abs()).fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise, a flat colour and a ramp come back from JPEG XL exactly, at
    /// odd sizes too (the encoder takes nothing narrower than 2 pixels).
    #[test]
    fn jpeg_xl_round_trips() {
        let mut seed = 0x2545_f491u32;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 24) as u8
        };
        for (w, h) in [(2u32, 2u32), (7, 3), (64, 64), (129, 65)] {
            let noisy: Vec<u8> = (0..w * h).flat_map(|_| [noise(), noise(), noise(), 255]).collect();
            let flat: Vec<u8> = (0..w * h).flat_map(|_| [10, 200, 30, 255]).collect();
            let ramp: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, 0, 255]).collect();
            for image in [noisy, flat, ramp] {
                assert_eq!(decode(&encode(&image, w, h)), (image, w, h), "{w}x{h}");
            }
        }
    }

    #[test]
    fn differences_are_measured() {
        let want = [10u8, 10, 10, 255, 10, 10, 10, 255];
        let got = [10u8, 10, 10, 255, 10, 50, 10, 255];
        let found = difference(&got, &want, 32);
        assert_eq!(found, Difference { mean: 40.0 / 6.0, off_fraction: 0.5, max: 40 });
        assert!(!found.within(Tolerance::SCENE));
        assert!(difference(&want, &want, 0).within(Tolerance { mean: f64::MIN_POSITIVE, off_by: 0, off_fraction: f64::MIN_POSITIVE }));
        assert_eq!(diff_image(&got, &want), [2, 2, 2, 255, 255, 0, 0, 255]);
        // One channel 40 up over two pixels; up and down the same cancels.
        assert_eq!(shift(&got, &want), 20.0);
        assert_eq!(shift(&[12, 10, 10, 255, 8, 10, 10, 255], &want), 0.0);
    }
}

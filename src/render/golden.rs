//! Golden images: a rendered frame compared with a file checked in under
//! `tests/golden/`. The files are PNGs (8-bit RGB, lossless), so GitHub and
//! any image viewer show them. A failing comparison writes two more beside
//! the golden: `<name>.actual.png` (the frame) and `<name>.diff.png` (where
//! it differs, and by how much).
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
    /// Scenes mostly of High water. The four wave normal maps are filtered
    /// a little differently by each GPU (Metal vs Vulkan: the mip level and
    /// the filter weights), and the water's refraction and sky reflection
    /// spread that over the surface as fine per-pixel noise. The base game's
    /// water spreads it most (its refraction doesn't shrink with depth):
    /// a mean of ~2.0 between Mac and Windows, with no shift (the signed
    /// mean stays under 0.5 and it averages out over 8x8 pixels). The
    /// pixels-off limit is still the guard.
    pub const WATER: Self = Self { mean: 2.5, ..Self::SCENE };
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

/// `rgba` (alpha ignored) as a PNG of its colour: 8-bit RGB, compressed
/// hard (a golden is written once and read on every run).
pub fn encode(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    enc.write_header().expect("PNG header").write_image_data(&rgb).expect("PNG data");
    out
}

/// A golden file's pixels as RGBA (alpha 255), with its size.
pub fn decode(bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect("a PNG file");
    let mut buf = vec![0; reader.output_buffer_size().expect("its size")];
    let info = reader.next_frame(&mut buf).expect("its frame");
    let channels = info.color_type.samples();
    let rgba = buf[..info.buffer_size()]
        .chunks_exact(channels)
        .flat_map(|p| if channels < 3 { [p[0], p[0], p[0], 255] } else { [p[0], p[1], p[2], 255] })
        .collect();
    (rgba, info.width, info.height)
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

/// Compares `rgba` with `<dir>/<name>.png`, or writes it (`UPDATE_GOLDEN=1`,
/// or no golden yet). `Err`: the frame is outside `tolerance`, with the
/// PNGs written for review; the message says by how much.
pub fn check(dir: &Path, name: &str, rgba: &[u8], w: u32, h: u32, tolerance: Tolerance) -> Result<(), String> {
    let path = dir.join(format!("{name}.png"));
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

    /// Noise, a flat colour and a ramp come back from a PNG exactly, at odd
    /// sizes too.
    #[test]
    fn png_round_trips() {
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

//! A scripted camera (`--bench-window`'s): a loop of keyframes of where the
//! main camera looks and how far out, keyed on the sim tick a frame draws,
//! so every run (any FPS, any machine) shows each tick from the same view.
//!
//! The time is the drawn tick, fractional (the frame's blend between the
//! last two snapshots, as the units are drawn), so the camera glides between
//! ticks rather than stepping once a tick. Between keys it follows a smooth
//! curve through them (a monotone cubic per coordinate: no stop at each key,
//! no overshoot past one), the zoom on a log scale.
//!
//! Render only: the frame sets the camera from [`at`] in place of
//! `--camera`'s fixed view (`frame::render_frame`); nothing reaches the sim.

/// One keyframe: at sim tick `tick`, the camera looks at (`x`, `z`) with
/// `zoom` (moho's: the ground across the view's longer side; the pitch
/// follows the zoom as a player's does).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub tick: u64,
    pub x: f32,
    pub z: f32,
    pub zoom: f32,
}

/// Shorthand for the bench presets' tables.
pub const fn key(tick: u64, x: f32, z: f32, zoom: f32) -> Key {
    Key { tick, x, z, zoom }
}

/// The view at `tick` (x, z, zoom) on the loop `keys`: in tick order from
/// the first, the last the first's view again, played over and over (its
/// period the last's tick less the first's). Before the first key, the
/// first. `None` for no keys.
pub fn at(keys: &[Key], tick: f64) -> Option<(f32, f32, f32)> {
    let first = keys.first()?;
    let last = keys.last()?;
    let period = last.tick.saturating_sub(first.tick) as f64;
    if keys.len() < 2 || period <= 0.0 || tick <= first.tick as f64 {
        return Some((first.x, first.z, first.zoom));
    }
    // The loop's points (the last is the first again) and their times.
    let n = keys.len() - 1;
    let t = (tick - first.tick as f64).rem_euclid(period);
    let time = |i: isize| -> f64 {
        let wraps = i.div_euclid(n as isize);
        (keys[i.rem_euclid(n as isize) as usize].tick - first.tick) as f64 + wraps as f64 * period
    };
    let point = |i: isize| -> [f64; 3] {
        let k = keys[i.rem_euclid(n as isize) as usize];
        [k.x as f64, k.z as f64, (k.zoom.max(1e-3) as f64).ln()]
    };
    let i = (0..n).rfind(|&i| time(i as isize) <= t).unwrap_or(0) as isize;
    let (t0, t1) = (time(i), time(i + 1));
    let h = t1 - t0;
    let s = (t - t0) / h;
    let (p0, p1) = (point(i), point(i + 1));
    let (pm, pp) = (point(i - 1), point(i + 2));
    let (hm, hp) = (t0 - time(i - 1), time(i + 2) - t1);
    let out: [f64; 3] = std::array::from_fn(|c| {
        let d = (p1[c] - p0[c]) / h;
        let m0 = slope((p0[c] - pm[c]) / hm, d, hm, h);
        let m1 = slope(d, (pp[c] - p1[c]) / hp, h, hp);
        hermite(p0[c], p1[c], m0 * h, m1 * h, s)
    });
    Some((out[0] as f32, out[1] as f32, out[2].exp() as f32))
}

/// A key's slope from the secants either side of it (`a` over `ha` ticks
/// before, `b` over `hb` after): Fritsch-Carlson's weighted harmonic mean,
/// zero where the path turns back or holds (so it never overshoots a key).
fn slope(a: f64, b: f64, ha: f64, hb: f64) -> f64 {
    if a * b <= 0.0 {
        return 0.0;
    }
    let (wa, wb) = (2.0 * hb + ha, hb + 2.0 * ha);
    (wa + wb) / (wa / a + wb / b)
}

fn hermite(p0: f64, p1: f64, m0: f64, m1: f64, s: f64) -> f64 {
    let (s2, s3) = (s * s, s * s * s);
    (2.0 * s3 - 3.0 * s2 + 1.0) * p0 + (s3 - 2.0 * s2 + s) * m0 + (-2.0 * s3 + 3.0 * s2) * p1 + (s3 - s2) * m1
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOP: [Key; 4] = [key(0, 0.0, 0.0, 100.0), key(10, 100.0, 50.0, 400.0), key(30, 100.0, 0.0, 400.0), key(40, 0.0, 0.0, 100.0)];

    fn close(a: (f32, f32, f32), b: (f32, f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-2 && (a.1 - b.1).abs() < 1e-2 && (a.2 - b.2).abs() < 1e-2
    }

    #[test]
    fn hits_each_key_and_loops() {
        assert_eq!(at(&[], 5.0), None);
        for k in LOOP {
            for lap in 0..3 {
                let v = at(&LOOP, (k.tick + lap * 40) as f64).unwrap();
                assert!(close(v, (k.x, k.z, k.zoom)), "{k:?} lap {lap}: {v:?}");
            }
        }
        assert!(close(at(&LOOP, 13.5).unwrap(), at(&LOOP, 93.5).unwrap()));
    }

    #[test]
    fn moves_smoothly_through_keys() {
        // No stop at key 10 on the way across: x still climbing either side
        // of it, z (which turns back there) without overshooting it.
        let x = |t: f64| at(&LOOP, t).unwrap().0;
        assert!(x(9.9) < x(10.0) && x(10.0) <= x(10.1));
        assert!((0..400).all(|i| at(&LOOP, i as f64 * 0.1).unwrap().1 <= 50.0 + 1e-3));
        // Between ticks: the camera has moved, the step small.
        let (a, b) = (x(4.0), x(4.5));
        assert!(b > a && b - a < 10.0);
        // The zoom halfway between 100 and 400 (log scale) is near 200.
        let zoom = at(&LOOP, 35.0).unwrap().2;
        assert!(zoom > 150.0 && zoom < 260.0, "{zoom}");
    }
}

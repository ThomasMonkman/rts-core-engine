//! A scripted camera (`--bench-window`'s): keyframes of where the main
//! camera looks and how far out, keyed on the sim tick a frame draws, so
//! every run (any FPS, any machine) shows each tick from the same view.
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

/// The view at `tick` (x, z, zoom): the keys (in tick order) eased between
/// (smoothstep, so pans start and stop gently), the zoom on a log scale (a
/// zoom from 100 to 1600 passes 400 halfway, as a wheel zooms). Before the
/// first key, the first; after the last, the last. `None` for no keys.
pub fn at(keys: &[Key], tick: u64) -> Option<(f32, f32, f32)> {
    let first = keys.first()?;
    let next = keys.iter().position(|k| k.tick > tick);
    let (a, b) = match next {
        None => {
            let last = keys.last()?;
            return Some((last.x, last.z, last.zoom));
        }
        Some(0) => return Some((first.x, first.z, first.zoom)),
        Some(i) => (keys[i - 1], keys[i]),
    };
    if tick == a.tick {
        return Some((a.x, a.z, a.zoom));
    }
    let t = (tick - a.tick) as f32 / (b.tick - a.tick) as f32;
    let t = t * t * (3.0 - 2.0 * t);
    let lerp = |p: f32, q: f32| p + (q - p) * t;
    let zoom = a.zoom * (b.zoom / a.zoom).powf(t);
    Some((lerp(a.x, b.x), lerp(a.z, b.z), zoom))
}

/// `cycle` (its ticks from 0) played from tick `start` over and over until
/// `until`: a long game's path from a few minutes of keys.
pub fn repeat(cycle: &[Key], start: u64, until: u64) -> Vec<Key> {
    let period = cycle.last().map_or(0, |k| k.tick);
    let mut out = Vec::new();
    if period == 0 {
        return cycle.to_vec();
    }
    let mut from = start;
    while from < until {
        // A cycle's first key is the last one's view, so each repeat after
        // the first skips it.
        let skip = usize::from(!out.is_empty());
        out.extend(cycle.iter().skip(skip).map(|k| Key { tick: from + k.tick, ..*k }));
        from += period;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: [Key; 3] = [key(10, 0.0, 0.0, 100.0), key(20, 100.0, 50.0, 400.0), key(40, 100.0, 50.0, 400.0)];

    #[test]
    fn holds_the_ends_and_hits_each_key() {
        assert_eq!(at(&[], 5), None);
        assert_eq!(at(&KEYS, 0), Some((0.0, 0.0, 100.0)));
        assert_eq!(at(&KEYS, 10), Some((0.0, 0.0, 100.0)));
        assert_eq!(at(&KEYS, 20), Some((100.0, 50.0, 400.0)));
        assert_eq!(at(&KEYS, 30), Some((100.0, 50.0, 400.0)));
        assert_eq!(at(&KEYS, 1000), Some((100.0, 50.0, 400.0)));
    }

    #[test]
    fn eases_and_zooms_on_a_log_scale() {
        // Halfway: halfway across, and the zoom's geometric mean.
        let (x, z, zoom) = at(&KEYS, 15).unwrap();
        assert!((x - 50.0).abs() < 1e-3 && (z - 25.0).abs() < 1e-3);
        assert!((zoom - 200.0).abs() < 1e-2, "{zoom}");
        // Eased: a tenth of the time in is well under a tenth of the way.
        let (x, ..) = at(&KEYS, 11).unwrap();
        assert!(x > 0.0 && x < 5.0, "{x}");
    }

    #[test]
    fn repeats_a_cycle() {
        let cycle = [key(0, 0.0, 0.0, 100.0), key(10, 1.0, 0.0, 200.0), key(20, 0.0, 0.0, 100.0)];
        let keys = repeat(&cycle, 5, 45);
        let ticks: Vec<u64> = keys.iter().map(|k| k.tick).collect();
        assert_eq!(ticks, [5, 15, 25, 35, 45]);
        assert_eq!(at(&keys, 35), Some((1.0, 0.0, 200.0)));
    }
}

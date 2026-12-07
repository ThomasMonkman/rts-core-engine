//! The minimap's picture, as moho draws a cartographic world view
//! (`WorldView:SetCartographic(true)`, which FAF's and the base game's
//! `minimap.lua` both set): the terrain in elevation tints with contour
//! lines, worked out on the CPU at the minimap's pixel size (the lines are a
//! pixel wide whatever the size) and drawn as one image.
//!
//! From the exe (FAF's `ForgedAlliance.exe`):
//! - The elevation texture (0x7d24f0, called from 0x7d20f0): half the
//!   heightmap's resolution, `(samples - 1) / 2` texels a side; texel (i, j)
//!   holds the height sample at `(trunc(i * (samples - 1) / (texels - 1)) - 1,
//!   ...)`, clamped (0x7d0f70 means to filter a plus of five samples, weights
//!   1-3-1, but reads the same sample nine times), normalised by the map's
//!   lowest and highest heights.
//! - The elevation tints (`hypsometricTexture`, 256 texels, texel i at
//!   i / 255): up to the deep-water level the map's deep-water colour, up to
//!   the surface its shore colour, above it its land start colour blended to
//!   its land end colour at the highest point (0x7d0e60, per channel,
//!   truncated). The map's contour colour is picked only below a level the
//!   deep one already covers, so never.
//! - The contour levels (`topographicTexture`, 256 texels): none up to the
//!   deep-water level; above it, the contour count's equal bands up to the
//!   highest point, each band's alpha `16 + 239 x (band + 1) / count`.
//! - `cartographic.fx` `TerrainPS0` samples both by the elevation (point,
//!   the elevation bilinear between the four texels round it), and
//!   `TerrainPS1` darkens a pixel by `16 x (alpha - mean of its 8 neighbours)`:
//!   a line on the upper side of each band edge.
//!
//! FAF's `cartographic.fx` adds a fallback for maps whose colours are all 0
//! (made with the Ozonex editor or the Neroxis generator): tints from
//! (0.45, 0.38, 0.41) to (0.80, 0.80, 0.68) by elevation and a band every
//! tenth of it. Drawn when the mounted shader has it.

/// The map's terrain as the cartographic view reads it, made once a
/// session (`MinimapPreview::take_new`).
pub struct Cartographic {
    /// The elevation texture, normalised (0 lowest, 1 highest), `texels`
    /// square (rows of `texels.0`).
    elevation: Vec<f32>,
    texels: (usize, usize),
    /// World units to texels (`terrainSizeCoeff`).
    to_texel: (f32, f32),
    tints: [[u8; 3]; 256],
    bands: [u8; 256],
    /// FAF's fallback for black tints (`cartographic.fx` F:154-168).
    fallback: bool,
}

impl Cartographic {
    /// From the heightmap (`(width + 1) x (height + 1)` samples of world
    /// height), the water's surface and deep levels (`None`: no water) and the
    /// map's minimap settings. `fallback`: the mounted `cartographic.fx` has
    /// FAF's tints for maps without colours.
    pub fn new(width: u32, height: u32, heights: &[f32], water: Option<(f32, f32)>, colors: &crate::engine::assets::scmap::MinimapColors, fallback: bool) -> Self {
        let (sw, sh) = (width as usize + 1, height as usize + 1);
        let (lo, hi) = heights.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &h| (lo.min(h), hi.max(h)));
        let scale = if hi - lo > 0.0 { 1.0 / (hi - lo) } else { 1.0 };
        let norm = |h: f32| (h - lo) * scale;
        let texels = (((sw - 1) / 2).max(2), ((sh - 1) / 2).max(2));
        let (step_x, step_z) = ((sw - 1) as f32 / (texels.0 - 1) as f32, (sh - 1) as f32 / (texels.1 - 1) as f32);
        let mut elevation = Vec::with_capacity(texels.0 * texels.1);
        for j in 0..texels.1 {
            let z = ((j as f32 * step_z) as i64 - 1).clamp(0, sh as i64 - 1) as usize;
            for i in 0..texels.0 {
                let x = ((i as f32 * step_x) as i64 - 1).clamp(0, sw as i64 - 1) as usize;
                elevation.push(norm(heights.get(z * sw + x).copied().unwrap_or(lo)));
            }
        }
        let to_texel = (texels.0 as f32 / (sw - 1).max(1) as f32, texels.1 as f32 / (sh - 1).max(1) as f32);
        // Without water the levels are the lowest point (moho's +0x38..+0x40).
        let (surface, deep) = water.map_or((0.0, 0.0), |(s, d)| (norm(s), norm(d)));
        let rgb = |c: u32| [(c >> 16) as u8, (c >> 8) as u8, c as u8];
        let mut tints = [[0u8; 3]; 256];
        for (i, t) in tints.iter_mut().enumerate() {
            let x = i as f32 / 255.0;
            *t = if water.is_some() && x <= deep {
                rgb(colors.deep_water)
            } else if water.is_some() && x <= surface {
                rgb(colors.shore)
            } else {
                let f = (x - surface) / (1.0 - surface);
                let (a, b) = (rgb(colors.land_start), rgb(colors.land_end));
                std::array::from_fn(|n| (a[n] as f32 + (b[n] as f32 - a[n] as f32) * f) as i32 as u8)
            };
        }
        let count = colors.contour_interval.clamp(1, 100) as usize;
        let band = (1.0 - deep) / count as f32;
        let levels: Vec<f32> = (0..count).scan(deep, |l, _| {
            *l += band;
            Some(*l)
        }).collect();
        let mut bands = [0u8; 256];
        for (i, a) in bands.iter_mut().enumerate() {
            let x = i as f32 / 255.0;
            if water.is_some() && x <= deep {
                continue;
            }
            let level = levels.iter().copied().find(|&l| l >= x).unwrap_or(1.0);
            *a = (((level - deep) / (1.0 - deep)) * 239.0 + 16.0).clamp(16.0, 255.0) as u8;
        }
        Self { elevation, texels, to_texel, tints, bands, fallback }
    }

    /// The elevation (0..1) at world (x, z), as `TerrainPS0` reads it.
    fn elevation_at(&self, x: f32, z: f32) -> f32 {
        let (u, v) = (x * self.to_texel.0, z * self.to_texel.1);
        let (i, j) = (u.floor(), v.floor());
        let (fu, fv) = (u - i, v - j);
        let (w, h) = self.texels;
        let at = |i: f32, j: f32| self.elevation[(j.clamp(0.0, (h - 1) as f32) as usize) * w + i.clamp(0.0, (w - 1) as f32) as usize];
        let top = at(i, j) + (at(i + 1.0, j) - at(i, j)) * fu;
        let bottom = at(i, j + 1.0) + (at(i + 1.0, j + 1.0) - at(i, j + 1.0)) * fu;
        (top + (bottom - top) * fv - 0.0001).clamp(0.0, 1.0)
    }

    /// The picture of world [0, `size.0`] x [0, `size.1`] at `w` x `h`
    /// pixels, RGBA (opaque).
    #[cfg(test)]
    pub fn image(&self, size: (f32, f32), w: u32, h: u32) -> Vec<u8> {
        self.region_image([0.0, 0.0, size.0, size.1], w, h)
    }

    /// The picture of world rectangle `world` (x0, z0, x1, z1) at `w` x `h`
    /// pixels, RGBA (opaque): the part of the map the minimap's camera
    /// shows, at the minimap's own pixels (the lines stay a pixel wide
    /// zoomed in, as the real game's).
    pub fn region_image(&self, world: [f32; 4], w: u32, h: u32) -> Vec<u8> {
        let (w, h) = (w.max(1) as usize, h.max(1) as usize);
        let size = (world[2] - world[0], world[3] - world[1]);
        // Pass 1 (`TerrainPS0`): tint and band alpha per pixel.
        let mut tint = vec![[0u8; 3]; w * h];
        let mut alpha = vec![0u8; w * h];
        for y in 0..h {
            let z = world[1] + (y as f32 + 0.5) / h as f32 * size.1;
            for x in 0..w {
                let e = self.elevation_at(world[0] + (x as f32 + 0.5) / w as f32 * size.0, z);
                let i = ((e * 256.0) as usize).min(255);
                let (mut c, mut a) = (self.tints[i], self.bands[i]);
                if self.fallback && c == [0, 0, 0] {
                    let (dark, light) = ([0.45, 0.38, 0.41], [0.80, 0.80, 0.68]);
                    c = std::array::from_fn(|n| ((dark[n] + (light[n] - dark[n]) * e) * 255.0).round() as u8);
                    a = (((e * 100.0 / 10.0) as i32 * 10) as f32 / 100.0 * 255.0).round() as u8;
                }
                tint[y * w + x] = c;
                alpha[y * w + x] = a;
            }
        }
        // Pass 2 (`TerrainPS1`): the band edges darkened.
        let mut out = vec![255u8; w * h * 4];
        let at = |x: isize, y: isize| alpha[(y.clamp(0, h as isize - 1) as usize) * w + x.clamp(0, w as isize - 1) as usize] as f32 / 255.0;
        for y in 0..h as isize {
            for x in 0..w as isize {
                let mut around = 0.0;
                for (dx, dy) in [(-1, -1), (-1, 0), (-1, 1), (0, 1), (1, 1), (1, 0), (1, -1), (0, -1)] {
                    around += at(x + dx, y + dy);
                }
                let line = (16.0 * (at(x, y) - 0.125 * around)).clamp(0.0, 1.0);
                let i = y as usize * w + x as usize;
                for n in 0..3 {
                    out[i * 4 + n] = ((tint[i][n] as f32 / 255.0 - line).max(0.0) * 255.0).round() as u8;
                }
            }
        }
        out
    }
}

/// The minimap's camera (moho's `MiniMap` camera, `GetCamera('MiniMap')`):
/// it looks straight down on `focus` and shows `zoom` world units across
/// the control's longer side (moho's zoom, as the world cameras'). Its reset
/// fits the map with a little room ([`fit_zoom`]); the wheel over the
/// minimap zooms it toward the cursor as the main camera's wheel does, and
/// its focus is kept over the map by the main camera's rule (FAF probe
/// `probe_gfx_minimapinput`: two notches took 1055 to 605.9 = 1055 x
/// 2^-0.8, the ground under the cursor stayed put, the focus clamped at
/// 729.9 = 1024 x (1 - 605.9 / 1055 / 2)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinimapCamera {
    /// World x, z it looks at.
    pub focus: [f32; 2],
    pub zoom: f32,
    /// The farthest zoom over the fit (`SetMaxZoomMult`; FAF's and the
    /// base game's `minimap.lua` set 1.0).
    pub max_zoom_mult: f32,
    /// A wheel zoom under way: its goal and the window pixel the cursor is
    /// on (the ground under it stays under it while zooming in).
    wheel: Option<(f32, Option<[f32; 2]>)>,
    /// The control's size it was last fitted to (`None`: not yet reset).
    fitted: Option<[f32; 2]>,
}

impl Default for MinimapCamera {
    fn default() -> Self {
        Self { focus: [0.0; 2], zoom: 1.0, max_zoom_mult: crate::render::camera::MAX_ZOOM_MULT, wheel: None, fitted: None }
    }
}

/// The minimap as the main thread's picks see it this frame: the control's
/// rectangle (window pixels, head 0), its camera, the map's size and the
/// icons drawn on it (bottom to top). A right click there orders at the
/// ground it shows, and the cursor over an icon rolls over its unit (FAF
/// probe `probe_gfx_minimapinput`: a move order at the clicked spot,
/// `GetRolloverInfo` the tank under the cursor).
#[derive(Clone, Debug, Default)]
pub struct MinimapPointer {
    pub rect: [f32; 4],
    pub camera: MinimapCamera,
    pub map: (f32, f32),
    pub icons: Vec<(u32, [f32; 4])>,
}

impl MinimapPointer {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.rect[0] && y >= self.rect[1] && x < self.rect[2] && y < self.rect[3]
    }

    /// The map point (x, z) under window pixel (x, y), on the map.
    pub fn ground(&self, x: f32, y: f32) -> [f32; 2] {
        let [wx, wz] = self.camera.to_world(self.rect, [x, y]);
        [wx.clamp(0.0, self.map.0), wz.clamp(0.0, self.map.1)]
    }
}

/// The minimap camera's reset zoom for a control of `size` pixels over a
/// `map`: the map's longer side (at the control's aspect) with a little
/// room, as the real game's (a 1024 map: 1054.96 at 894 x 872, 1276.72 at
/// 201 x 162, i.e. 1029 world units across the shorter side).
pub fn fit_zoom(size: [f32; 2], map: (f32, f32)) -> f32 {
    const ROOM: f32 = 1029.0 / 1024.0;
    let (w, h) = (size[0].max(1.0), size[1].max(1.0));
    let s = (w / (map.0 * ROOM)).min(h / (map.1 * ROOM));
    w.max(h) / s
}

impl MinimapCamera {
    /// The nearest zoom (the world cameras' `cam_NearZoom`).
    pub const MIN_ZOOM: f32 = crate::render::camera::NEAR_ZOOM;

    pub fn max_zoom(&self, size: [f32; 2], map: (f32, f32)) -> f32 {
        (fit_zoom(size, map) * self.max_zoom_mult).max(Self::MIN_ZOOM + 1.0)
    }

    /// Looks at the map's middle from the fit (moho's `Reset`, which FAF's
    /// `minimap.lua` calls a frame in, `CameraReset`).
    pub fn reset(&mut self, size: [f32; 2], map: (f32, f32)) {
        self.focus = [map.0 * 0.5, map.1 * 0.5];
        self.zoom = fit_zoom(size, map);
        self.wheel = None;
        self.fitted = Some(size);
    }

    /// `Reset` before the minimap has a size: done when it first shows.
    pub fn reset_when_shown(&mut self) {
        self.fitted = None;
        self.wheel = None;
    }

    /// The control is `size` this frame: reset the first time; when the
    /// size changes, the zoom keeps its share of the fit (the real game's
    /// minimap refits when resized: `probe_gfx_minimap`'s two sizes).
    pub fn fit(&mut self, size: [f32; 2], map: (f32, f32)) {
        match self.fitted {
            None => self.reset(size, map),
            Some(was) if was != size => {
                let share = self.zoom / fit_zoom(was, map);
                self.zoom = (fit_zoom(size, map) * share).clamp(Self::MIN_ZOOM, self.max_zoom(size, map));
                self.wheel = None;
                self.fitted = Some(size);
                self.clamp(size, map);
            }
            Some(_) => {}
        }
    }

    /// Screen pixels per world unit in a control of `size`.
    pub fn scale(&self, size: [f32; 2]) -> f32 {
        size[0].max(size[1]).max(1.0) / self.zoom.max(1e-3)
    }

    /// World (x, z) -> window pixel in control `rect`.
    pub fn to_screen(self, rect: [f32; 4], p: [f32; 2]) -> [f32; 2] {
        let s = self.scale([rect[2] - rect[0], rect[3] - rect[1]]);
        [(rect[0] + rect[2]) * 0.5 + (p[0] - self.focus[0]) * s, (rect[1] + rect[3]) * 0.5 + (p[1] - self.focus[1]) * s]
    }

    /// How high its eye sits for [`Self::view_proj`].
    pub const EYE_HEIGHT: f32 = 2000.0;

    /// A straight-down orthographic view-projection for a control of
    /// `size`: world (x, z) to the control's clip space as
    /// [`Self::to_screen`] places it (north up), for the interface's
    /// `Project` and picks on the minimap.
    pub fn view_proj(self, size: [f32; 2]) -> glam::Mat4 {
        let k = self.scale(size);
        let (hw, hh) = (size[0] * 0.5 / k, size[1] * 0.5 / k);
        let [fx, fz] = self.focus;
        let view = glam::camera::rh::view::look_at_mat4(glam::Vec3::new(fx, Self::EYE_HEIGHT, fz), glam::Vec3::new(fx, 0.0, fz), glam::Vec3::NEG_Z);
        glam::camera::rh::proj::directx::orthographic(-hw, hw, -hh, hh, 1.0, Self::EYE_HEIGHT * 2.0) * view
    }

    /// Window pixel in control `rect` -> world (x, z).
    pub fn to_world(self, rect: [f32; 4], p: [f32; 2]) -> [f32; 2] {
        let s = self.scale([rect[2] - rect[0], rect[3] - rect[1]]);
        [self.focus[0] + (p[0] - (rect[0] + rect[2]) * 0.5) / s, self.focus[1] + (p[1] - (rect[1] + rect[3]) * 0.5) / s]
    }

    /// Where the map shows in control `rect`: its corners' pixels (whole),
    /// clipped to the control (black bars beside a map that doesn't fill
    /// it). `None` when none of it shows.
    pub fn map_rect(&self, rect: [f32; 4], map: (f32, f32)) -> Option<[f32; 4]> {
        let [x0, y0] = self.to_screen(rect, [0.0, 0.0]);
        let [x1, y1] = self.to_screen(rect, [map.0, map.1]);
        let r = [x0.round().max(rect[0]), y0.round().max(rect[1]), x1.round().min(rect[2]), y1.round().min(rect[3])];
        (r[2] > r[0] && r[3] > r[1]).then_some(r)
    }

    /// Keeps the focus over the map, nearer its middle the further out (the
    /// world cameras' rule, moho 0x7b08b0).
    pub fn clamp(&mut self, size: [f32; 2], map: (f32, f32)) {
        let share = (self.zoom / self.max_zoom(size, map)).clamp(0.0, 1.0) * 0.5;
        self.focus[0] = self.focus[0].clamp(map.0 * share, map.0 - map.0 * share);
        self.focus[1] = self.focus[1].clamp(map.1 * share, map.1 - map.1 * share);
    }

    /// `SetMaxZoomMult`.
    pub fn set_max_zoom_mult(&mut self, mult: f32, size: [f32; 2], map: (f32, f32)) {
        self.max_zoom_mult = mult.max(0.1);
        self.zoom = self.zoom.min(self.max_zoom(size, map));
    }

    /// `SnapTo` / `MoveTo` (at once): look at `focus` from `zoom`.
    pub fn snap(&mut self, focus: Option<[f32; 2]>, zoom: Option<f32>, size: [f32; 2], map: (f32, f32)) {
        if let Some(f) = focus {
            self.focus = f;
        }
        if let Some(z) = zoom {
            self.zoom = z.clamp(Self::MIN_ZOOM, self.max_zoom(size, map));
        }
        self.wheel = None;
        self.clamp(size, map);
    }

    /// A middle drag `offset` pixels from where it was pressed, for one
    /// mouse move: the focus moves that offset's ground the other way.
    pub fn pan(&mut self, offset: [f32; 2], size: [f32; 2], map: (f32, f32)) {
        let s = self.scale(size);
        self.focus = [self.focus[0] - offset[0] / s, self.focus[1] - offset[1] / s];
        self.clamp(size, map);
    }

    /// The wheel turned `steps` notches (positive: in) over the minimap with
    /// the cursor at window pixel `cursor`: the zoom's goal scales by
    /// 2^(-`amount` x steps) (`cam_ZoomAmount`, as the world cameras').
    pub fn wheel(&mut self, steps: f32, amount: f32, cursor: [f32; 2], size: [f32; 2], map: (f32, f32)) {
        let goal = self.wheel.map_or(self.zoom, |(g, _)| g);
        let goal = (goal * (-amount * steps).exp2()).clamp(Self::MIN_ZOOM, self.max_zoom(size, map));
        self.wheel = Some((goal, Some(cursor)));
    }

    /// Whether a wheel zoom is under way.
    pub fn moving(&self) -> bool {
        self.wheel.is_some()
    }

    /// Eases a wheel zoom by `dt` seconds as the world cameras do
    /// ([`crate::render::camera::Camera::step_zoom`]); closing in keeps the
    /// ground under the cursor under it. The focus stays over the map.
    pub fn step(&mut self, dt: f32, rect: [f32; 4], map: (f32, f32)) {
        let size = [rect[2] - rect[0], rect[3] - rect[1]];
        if let Some((goal, cursor)) = self.wheel.take() {
            let (from, to) = (self.zoom.max(1e-3).log2(), goal.max(1e-3).log2());
            let gap = to - from;
            let step = (gap.abs() * crate::render::camera::ZOOM_SPEED_LARGE + crate::render::camera::ZOOM_SPEED_SMALL) * dt;
            let before = *self;
            if step >= gap.abs() {
                self.zoom = goal;
            } else {
                self.zoom = (from + step.copysign(gap)).exp2();
                self.wheel = Some((goal, cursor));
            }
            if let Some(c) = cursor.filter(|_| self.zoom < before.zoom) {
                let (was, now) = (before.to_world(rect, c), self.to_world(rect, c));
                self.focus = [self.focus[0] + was[0] - now[0], self.focus[1] + was[1] - now[1]];
            }
        }
        self.clamp(size, map);
    }
}

/// The minimap's fog: black at alpha 0.33 (moho's vision pass) on every
/// pixel of the `w` x `h` image of world rectangle `world` (x0, z0, x1, z1)
/// whose centre no circle (`[x, z, radius]`) holds, clear inside them. Into
/// `out` (RGBA, reused).
pub fn fog_image(out: &mut Vec<u8>, world: [f32; 4], w: u32, h: u32, circles: &[[f32; 3]]) {
    let (w, h) = (w as usize, h as usize);
    out.clear();
    out.extend(std::iter::repeat_n([0u8, 0, 0, (0.33f32 * 255.0).round() as u8], w * h).flatten());
    let size = (world[2] - world[0], world[3] - world[1]);
    let (sx, sz) = (w as f32 / size.0, h as f32 / size.1);
    for &[cx, cz, r] in circles {
        let (cx, cz) = (cx - world[0], cz - world[1]);
        let (y0, y1) = (((cz - r) * sz - 0.5).floor().max(0.0) as usize, (((cz + r) * sz - 0.5).ceil().max(0.0) as usize).min(h.saturating_sub(1)));
        let (x0, x1) = (((cx - r) * sx - 0.5).floor().max(0.0) as usize, (((cx + r) * sx - 0.5).ceil().max(0.0) as usize).min(w.saturating_sub(1)));
        for y in y0..=y1 {
            let dz = (y as f32 + 0.5) / sz - cz;
            for x in x0..=x1 {
                let dx = (x as f32 + 0.5) / sx - cx;
                if dx * dx + dz * dz <= r * r {
                    out[(y * w + x) * 4 + 3] = 0;
                }
            }
        }
    }
}

/// Range rings on the minimap (`ren_MinimapRanges`): `groups`
/// ([`super::scene::range_groups`] through the minimap's camera) drawn into
/// `out`, an RGBA image of `w` x `h` pixels showing `world` (x0, z0, x1, z1),
/// clear elsewhere. The main views' rule (`ranges.wesl`): a pixel is drawn
/// in its group's colour where it is inside some ring's radius but inside no
/// ring's radius less its line (overlapping rings show one outline), or on a
/// minimum range's line; later groups over earlier ones. A line is at least
/// a pixel wide.
pub fn range_image(out: &mut Vec<u8>, world: [f32; 4], w: u32, h: u32, groups: &[super::ranges::Group]) {
    let (w, h) = (w as usize, h as usize);
    out.clear();
    out.resize(w * h * 4, 0);
    if w == 0 || h == 0 {
        return;
    }
    let size = (world[2] - world[0], world[3] - world[1]);
    let (sx, sz) = (w as f32 / size.0, h as f32 / size.1);
    let pixel = (1.0 / sx).max(1.0 / sz);
    for g in groups {
        let rgba = [(g.color[0].clamp(0.0, 1.0) * 255.0).round() as u8, (g.color[1].clamp(0.0, 1.0) * 255.0).round() as u8, (g.color[2].clamp(0.0, 1.0) * 255.0).round() as u8, 255];
        // Each ring's radius, line, minimum radius and its line (world).
        let rings: Vec<([f32; 2], [f32; 4])> = g.rings.iter().map(|r| ([r.center_band[0], r.center_band[1]], [r.radii[0], r.radii[1].max(pixel), r.radii[2], r.radii[3].max(pixel)])).collect();
        let draws = |x: f32, z: f32| {
            let (mut inside, mut inner, mut min_line) = (false, false, false);
            for (c, r) in &rings {
                let d = ((x - c[0]).powi(2) + (z - c[1]).powi(2)).sqrt();
                inside |= d <= r[0];
                inner |= d <= r[0] - r[1];
                min_line |= r[2] > 0.0 && d <= r[2] && d >= r[2] - r[3];
            }
            (inside && !inner) || min_line
        };
        for (c, r) in &rings {
            // The pixels each ring's lines could cover: its outer circle's
            // box, rows skipping what lies inside both its lines.
            let reach = r[0];
            let (cx, cz) = (c[0] - world[0], c[1] - world[1]);
            let y0 = ((cz - reach) * sz - 0.5).floor().max(0.0) as usize;
            let y1 = ((((cz + reach) * sz - 0.5).ceil()).max(0.0) as usize).min(h - 1);
            let x0 = ((cx - reach) * sx - 0.5).floor().max(0.0) as usize;
            let x1 = ((((cx + reach) * sx - 0.5).ceil()).max(0.0) as usize).min(w - 1);
            if (cz + reach) * sz < 0.0 || (cx + reach) * sx < 0.0 || y0 > y1 || x0 > x1 {
                continue;
            }
            let hole = (r[0] - r[1]).max(0.0).min(if r[2] > 0.0 { r[2] - r[3] } else { f32::MAX });
            for y in y0..=y1 {
                let z = (y as f32 + 0.5) / sz + world[1];
                let dz = z - c[1];
                for x in x0..=x1 {
                    let px = (y * w + x) * 4;
                    if out[px..px + 4] == rgba {
                        continue;
                    }
                    let xw = (x as f32 + 0.5) / sx + world[0];
                    let d2 = (xw - c[0]).powi(2) + dz * dz;
                    if d2 > r[0] * r[0] || d2 < hole * hole {
                        continue;
                    }
                    if draws(xw, z) {
                        out[px..px + 4].copy_from_slice(&rgba);
                    }
                }
            }
        }
    }
}

/// The pixels of a one-pixel line from `a` to `b` (inclusive), as
/// `[x, y]` integer positions: the camera outline's slanted sides.
pub fn line_pixels(a: [f32; 2], b: [f32; 2]) -> Vec<[i32; 2]> {
    let (x0, y0, x1, y1) = (a[0].floor() as i32, a[1].floor() as i32, b[0].floor() as i32, b[1].floor() as i32);
    let n = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    (0..=n)
        .map(|k| {
            let t = k as f32 / n as f32;
            [(x0 as f32 + (x1 - x0) as f32 * t).round() as i32, (y0 as f32 + (y1 - y0) as f32 * t).round() as i32]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::assets::scmap::MinimapColors;

    fn setons() -> MinimapColors {
        MinimapColors { contour_interval: 24, deep_water: 0xff478cb5, contour: 0xff707070, shore: 0xff8cc9e0, land_start: 0xff75636b, land_end: 0xffceceb0 }
    }

    /// A slope from 0 to 50 along x: deep water, shore, then land tints
    /// blending to the land end colour at the top, as the exe fills them.
    #[test]
    fn tints_follow_the_water_levels_and_blend_up_the_land() {
        let (w, h) = (64u32, 4u32);
        let heights: Vec<f32> = (0..=h).flat_map(|_| (0..=w).map(|x| x as f32 / w as f32 * 50.0)).collect();
        let c = Cartographic::new(w, h, &heights, Some((17.5, 15.0)), &setons(), false);
        assert_eq!(c.tints[0], [0x47, 0x8c, 0xb5], "deep water");
        let shore = (16.0 / 50.0 * 255.0) as usize;
        assert_eq!(c.tints[shore], [0x8c, 0xc9, 0xe0], "shore");
        assert_eq!(c.tints[255], [0xce, 0xce, 0xb0], "land end at the top");
        // Bands: none under water, then 24 rising steps from 16 + 239 / 24.
        assert_eq!(c.bands[0], 0);
        assert_eq!(c.bands[255], 255);
        let steps: std::collections::BTreeSet<u8> = c.bands.iter().copied().filter(|&a| a > 0).collect();
        assert_eq!(steps.len(), 24);
        assert_eq!(*steps.iter().next().unwrap(), (16.0 + 239.0 / 24.0) as u8);
    }

    /// A band edge darkens the pixel on its upper side, not the lower.
    #[test]
    fn contour_lines_fall_on_the_upper_side_of_each_band_edge() {
        let (w, h) = (128u32, 8u32);
        let heights: Vec<f32> = (0..=h).flat_map(|_| (0..=w).map(|x| x as f32 / w as f32 * 50.0)).collect();
        let c = Cartographic::new(w, h, &heights, Some((17.5, 15.0)), &setons(), false);
        let img = c.image((w as f32, h as f32), 256, 16);
        let row: Vec<u8> = (0..256).map(|x| img[(8 * 256 + x) * 4 + 1]).collect();
        let dark = row.windows(2).filter(|p| p[1] + 20 < p[0]).count();
        assert!((14..=25).contains(&dark), "{dark} lines across the slope: {row:?}");
    }

    /// FAF's fallback for a map with no colours: grey-brown tints rising with
    /// the ground (a line at each tenth), where the base game's are black.
    #[test]
    fn maps_without_colours_get_fafs_tints_when_the_shader_has_them() {
        let heights: Vec<f32> = (0..=4).flat_map(|_| (0..=16).map(|x| x as f32)).collect();
        let none = MinimapColors::default();
        let faf = Cartographic::new(16, 4, &heights, None, &none, true).image((16.0, 4.0), 16, 4);
        let red: Vec<u8> = faf.chunks(4).take(16).map(|p| p[0]).collect();
        assert!(red[1] >= 110 && red[13] > 180 && red.contains(&0), "FAF fallback tints: {red:?}");
        let base = Cartographic::new(16, 4, &heights, None, &none, false).image((16.0, 4.0), 16, 4);
        assert!(base.chunks(4).all(|p| p[..3] == [0, 0, 0]), "the base game's shader leaves them black");
    }

    /// Fogged outside the circles, clear inside, a hard edge.
    /// Range rings: the outline of two overlapping rings (one line where
    /// they overlap, none inside either), a minimum range's line, the
    /// group's colour, and nothing elsewhere; a thinner line than a pixel
    /// still shows.
    #[test]
    fn range_image_draws_the_rings_outlines() {
        use crate::render::ranges::{Group, Ring};
        let ring = |x: f32, r: f32, line: f32, min: f32| Ring { center_band: [x, 50.0, 0.0, 0.0], radii: [r, line, min, line] };
        let groups = [Group { color: [1.0, 1.0, 0.0, 1.0], rings: vec![ring(40.0, 20.0, 2.0, 0.0), ring(60.0, 20.0, 2.0, 8.0)] }];
        let mut out = Vec::new();
        range_image(&mut out, [0.0, 0.0, 100.0, 100.0], 100, 100, &groups);
        fn px(out: &[u8], x: usize, y: usize) -> [u8; 4] {
            out[(y * 100 + x) * 4..(y * 100 + x) * 4 + 4].try_into().unwrap()
        }
        let yellow = [255, 255, 0, 255];
        assert_eq!(px(&out, 20, 50), yellow, "the left ring's far edge");
        assert_eq!(px(&out, 79, 50), yellow, "the right ring's far edge");
        assert_eq!(px(&out, 50, 50), [0; 4], "inside both: no line");
        assert_eq!(px(&out, 59, 50), [0; 4], "the left ring's edge lies inside the right ring");
        assert_eq!(px(&out, 53, 50), yellow, "the right ring's minimum range line");
        assert_eq!(px(&out, 5, 5), [0; 4], "clear elsewhere");
        let thin = [Group { color: [1.0, 0.0, 0.0, 1.0], rings: vec![ring(50.0, 30.0, 0.1, 0.0)] }];
        range_image(&mut out, [0.0, 0.0, 100.0, 100.0], 100, 100, &thin);
        assert_eq!(px(&out, 20, 50), [255, 0, 0, 255], "a line under a pixel wide still draws");
    }

    #[test]
    fn fog_clears_inside_the_vision_circles() {
        let mut img = Vec::new();
        fog_image(&mut img, [0.0, 0.0, 100.0, 100.0], 100, 100, &[[50.0, 50.0, 10.0]]);
        let a = |x: usize, y: usize| img[(y * 100 + x) * 4 + 3];
        assert_eq!(a(50, 50), 0);
        assert_eq!(a(58, 50), 0);
        assert_eq!(a(61, 50), 84);
        assert_eq!(a(5, 5), 84);
    }

    /// The real game's fit at two control sizes (FAF probe `probe_gfx_minimap`):
    /// its minimap camera's zoom (1054.96, 1276.72) and the map's pixels.
    #[test]
    fn the_map_fits_the_shorter_side_with_bars_beside_it() {
        let map = (1024.0, 1024.0);
        let mut c = MinimapCamera::default();
        let big = [813.0, 154.0, 1707.0, 1026.0];
        c.fit([894.0, 872.0], map);
        assert!((c.zoom - 1054.96).abs() < 0.05, "{}", c.zoom);
        assert_eq!(c.map_rect(big, map), Some([826.0, 156.0, 1694.0, 1024.0]));
        // Resized, the fit follows (the real game's 1276.72 at 201 x 162).
        let small = [23.0, 191.0, 224.0, 353.0];
        c.fit([201.0, 162.0], map);
        assert!((c.zoom - 1276.72).abs() < 0.05, "{}", c.zoom);
        // (The real game's map is 161 high here: a pixel's rounding.)
        let r = c.map_rect(small, map).unwrap();
        assert!((161.0..=162.0).contains(&(r[3] - r[1])), "{r:?}");
    }

    /// The interface's projection on the minimap lands where its icons do.
    #[test]
    fn the_minimaps_view_projection_matches_its_mapping() {
        let (map, rect) = ((1024.0, 512.0), [100.0, 50.0, 400.0, 250.0]);
        let mut c = MinimapCamera::default();
        c.fit([300.0, 200.0], map);
        c.snap(Some([300.0, 200.0]), Some(600.0), [300.0, 200.0], map);
        let m = c.view_proj([300.0, 200.0]);
        for p in [[300.0, 200.0], [100.0, 400.0], [700.0, 50.0]] {
            let clip = m * glam::Vec4::new(p[0], 30.0, p[1], 1.0);
            let (x, y) = ((clip.x / clip.w + 1.0) * 150.0 + rect[0], (1.0 - clip.y / clip.w) * 100.0 + rect[1]);
            let want = c.to_screen(rect, p);
            assert!((x - want[0]).abs() < 0.01 && (y - want[1]).abs() < 0.01, "{p:?}: {x} {y} vs {want:?}");
        }
    }

    /// Two wheel notches over (600, 300) on the reset minimap (FAF probe
    /// `probe_gfx_minimapinput`): zoom 605.9, focus (549.9, 421.8) (the
    /// ground under the cursor kept), then the focus clamped at 729.9.
    #[test]
    fn the_wheel_zooms_the_minimap_toward_the_cursor() {
        let (map, rect) = ((1024.0, 1024.0), [813.0, 154.0, 1707.0, 1026.0]);
        let size = [894.0, 872.0];
        let mut c = MinimapCamera { max_zoom_mult: 1.0, ..Default::default() };
        c.fit(size, map);
        let cursor = c.to_screen(rect, [600.0, 300.0]);
        c.wheel(2.0, 0.4, cursor, size, map);
        for _ in 0..200 {
            c.step(1.0 / 60.0, rect, map);
        }
        assert!(!c.moving());
        assert!((c.zoom - 605.9).abs() < 0.5, "{}", c.zoom);
        assert!((c.focus[0] - 549.6).abs() < 1.0 && (c.focus[1] - 421.8).abs() < 1.0, "{:?}", c.focus);
        let under = c.to_world(rect, cursor);
        assert!((under[0] - 600.0).abs() < 0.5 && (under[1] - 300.0).abs() < 0.5, "{under:?}");
        c.snap(Some([900.0, 900.0]), None, size, map);
        assert!((c.focus[0] - 729.9).abs() < 0.5 && (c.focus[1] - 729.9).abs() < 0.5, "{:?}", c.focus);
        // A middle drag 10 px left of the press, one move: 6.8 east.
        c.snap(Some([549.9, 421.8]), None, size, map);
        c.pan([-10.0, 0.0], size, map);
        assert!((c.focus[0] - 556.7).abs() < 0.1 && c.focus[1] == 421.8, "{:?}", c.focus);
        // Out past the fit: back to the whole map, centred.
        c.wheel(-6.0, 0.4, cursor, size, map);
        for _ in 0..200 {
            c.step(1.0 / 60.0, rect, map);
        }
        assert!((c.zoom - 1054.96).abs() < 0.05 && c.focus == [512.0, 512.0], "{} {:?}", c.zoom, c.focus);
    }
}

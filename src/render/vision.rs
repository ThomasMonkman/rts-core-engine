//! Fog of war's vision circles: the clear ground drawn as circles round the
//! view army's side's vision sources, as moho draws it, while what shows of
//! other armies still follows the sim's intel grids (`snapshot::fog`).
//!
//! Moho (MohoEngine.dll 0x103e5580, `vision.fx` `CastVision`, `frame.fx`
//! `Vision`): each frame it takes the circles of the session's vision tree
//! (one per user entity with vision whose army is the focus army or its
//! ally, at the entity's position and radius lerped between the last two
//! ticks; UserEntity::UpdateEntityData 0x1047b2ac, 0x103e4350) that reach
//! the terrain in view, and draws each as a 45-sided cylinder (unit circle
//! scaled by the radius, y -256 to 256; built at 0x103e5292) into the
//! stencil, z-fail counted, 4096 instances a draw; then blends black at
//! alpha 0.33 over every pixel no volume holds. So the edge is per pixel and
//! hard: a point of the frame is clear when its world xz lies in a circle.
//!
//! Here the shaders that fog the frame (`globals.wesl` `fog_factor`, and the
//! minimap's fog, `minimap.wesl`) test the point against the circles
//! directly. Per tick the entity table's job pairs each source's circle
//! with last tick's (`table::pair_vision`) and uploads the pairs; per frame
//! the GPU blends them by the frame's fraction (`vision_blend.wesl`). The
//! circles are binned into one grid over the ground they reach, the whole
//! map's, not a view's (the range overlays' binning, `ranges.rs`): a cell
//! wholly inside a circle is clear throughout, an empty one fogged, and an
//! edge cell lists the circles to test. That is done once a tick, not each
//! frame, with what each circle sweeps between the two ticks
//! (`vision_blend.wesl` `cs_sweep`): a cell is clear when it is inside a
//! circle the whole tick through, and lists every circle that reaches it at
//! any fraction; the frame's pixels are still tested against the frame's
//! own circles, so the picture is the same. (Binned each frame it was the
//! GPU's largest pass in a small window: three workgroups a circle, 1.2 to
//! 1.4 ms of a 2.8 ms frame for 100k entities on an RTX 2080 Ti.) So every
//! view and the minimap read the same grid, and the CPU does nothing per
//! frame but write the fraction. Not matched: the volumes' 45-gon (ours round, at most 0.25% of
//! the radius further out between its corners) and their height (moho's
//! leave ground above y 256 fogged).
//!
//! Presentation only.

use super::ranges::{self, Binner, Grid, Group, Ring, CELL_WORDS, MAX_LIST};
use super::table::{VisionPair, VisionTick};

const BLEND_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/vision_blend.wgsl"));

/// Cells of the vision grid at most.
const MAX_CELLS: usize = 1 << 18;
/// The volumes' height (`vision.fx` cylinders span y -256 to 256).
pub const BAND: [f32; 2] = [-256.0, 256.0];

/// The grid for a tick's circles (in the tick job): over every place the
/// blend can put them between the two ticks, which is what is binned
/// (`cs_sweep`'s rings, whose hundredth of a unit of slack these have
/// twice over, the GPU's arithmetic not being this one's to the bit).
pub fn tick_grid(pairs: &[VisionPair], group: &mut Group) -> VisionTick {
    if pairs.is_empty() {
        return VisionTick::default();
    }
    group.rings.clear();
    group.rings.extend(pairs.iter().map(|p| {
        let (dx, dz) = (p.to[0] - p.from[0], p.to[1] - p.from[1]);
        let reach = p.from[2].max(p.to[2]) + 0.5 * (dx * dx + dz * dz).sqrt() + 0.02;
        Ring { center_band: [(p.from[0] + p.to[0]) * 0.5, (p.from[1] + p.to[1]) * 0.5, BAND[0], BAND[1]], radii: [reach, 0.0, 0.0, 0.0] }
    }));
    let (grids, cells, bound) = ranges::grids(&[&*group], MAX_CELLS);
    VisionTick { count: pairs.len() as u32, grid: grids[0], cells: cells as u32, bound: bound.min(MAX_LIST) as u32 }
}

pub struct VisionCircles {
    binner: Binner,
    blend_layout: wgpu::BindGroupLayout,
    blend: wgpu::ComputePipeline,
    /// x = the frame's blend fraction, y = circles.
    blend_params: wgpu::Buffer,
    params: wgpu::Buffer,
    grid: wgpu::Buffer,
    /// What group 0 binds for the shaders (`globals.wesl`): the blended
    /// circles, the grid's cells, their lists.
    pub rings: wgpu::Buffer,
    pub cells: wgpu::Buffer,
    pub lists: wgpu::Buffer,
    /// What the binning reads: the ring each circle sweeps over the tick
    /// (`cs_sweep`), written when the tick is first drawn.
    sweep: wgpu::ComputePipeline,
    sweeps: wgpu::Buffer,
    bin_bind: wgpu::BindGroup,
    /// The table's ring of circle pairs, and a bind group per place for
    /// the blend and for the sweep.
    pairs: Option<[wgpu::Buffer; 3]>,
    blend_binds: Option<[[wgpu::BindGroup; 2]; 3]>,
    /// The committed tick's circles and the job that wrote them.
    tick: VisionTick,
    seq: u64,
    /// The committed tick's circles are in the grid ([`Self::bin`]).
    binned: std::cell::Cell<bool>,
}

impl VisionCircles {
    pub fn new(device: &wgpu::Device) -> Self {
        let binner = Binner::new(device, "vision: binning");
        let uniform = |label| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let (params, blend_params) = (uniform("vision: binning params"), uniform("vision: blend params"));
        let grid = ranges::storage(device, "vision: grid", std::mem::size_of::<Grid>() as u64);
        let (rings, cells, lists) = (ranges::storage(device, "vision: circles", 4096), ranges::storage(device, "vision: grid cells", 4096), ranges::storage(device, "vision: cell lists", 4096));
        let sweeps = ranges::storage(device, "vision: circles' sweeps", 4096);
        let bin_bind = binner.bind(device, "vision: binning", &params, &sweeps, &grid, &cells, &lists);
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let blend_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vision: blend"),
            entries: &[entry(0, wgpu::BufferBindingType::Uniform), entry(1, wgpu::BufferBindingType::Storage { read_only: true }), entry(2, wgpu::BufferBindingType::Storage { read_only: false })],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("vision: blend"), source: wgpu::ShaderSource::Wgsl(BLEND_SHADER.into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("vision: blend"), bind_group_layouts: &[Some(&blend_layout)], immediate_size: 0 });
        let blend = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some("vision: blend circles"), layout: Some(&layout), module: &shader, entry_point: Some("cs_blend"), compilation_options: Default::default(), cache: None });
        let sweep = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some("vision: circles' sweeps"), layout: Some(&layout), module: &shader, entry_point: Some("cs_sweep"), compilation_options: Default::default(), cache: None });
        Self { binner, blend_layout, blend, blend_params, params, grid, rings, cells, lists, sweep, sweeps, bin_bind, pairs: None, blend_binds: None, tick: VisionTick::default(), seq: 0, binned: Default::default() }
    }

    /// A tick's circles are the frames' from now on: its grid, and buffers
    /// big enough for its circles (`pairs`: the table's ring when its
    /// buffers were remade). True when one of group 0's was remade (it
    /// must be bound again).
    pub fn commit(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pairs: Option<&super::table::Ring>, seq: u64, tick: VisionTick) -> bool {
        (self.tick, self.seq) = (tick, seq);
        self.binned.set(false);
        if let Some(ring) = pairs {
            self.pairs = Some(ring.vision.clone());
            self.blend_binds = None;
        }
        if tick.count == 0 {
            return false;
        }
        let words = 1 + tick.cells as usize * CELL_WORDS;
        let circles = (tick.count as usize * std::mem::size_of::<Ring>()) as u64;
        let mut remade = ranges::fit(device, &mut self.rings, "vision: circles", circles);
        remade |= ranges::fit(device, &mut self.cells, "vision: grid cells", (words * 4) as u64);
        remade |= ranges::fit(device, &mut self.lists, "vision: cell lists", tick.bound as u64 * 4);
        if ranges::fit(device, &mut self.sweeps, "vision: circles' sweeps", circles) || remade {
            self.bin_bind = self.binner.bind(device, "vision: binning", &self.params, &self.sweeps, &self.grid, &self.cells, &self.lists);
            self.blend_binds = None;
        }
        if let (None, Some(pairs)) = (&self.blend_binds, &self.pairs) {
            self.blend_binds = Some(std::array::from_fn(|i| {
                // (The blend writes the frame's circles, the sweep the
                // binning's rings: the same pass over the same pairs.)
                [&self.rings, &self.sweeps].map(|out| {
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("vision: blend"),
                        layout: &self.blend_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: self.blend_params.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: pairs[i].as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 2, resource: out.as_entire_binding() },
                        ],
                    })
                })
            }));
        }
        queue.write_buffer(&self.grid, 0, bytemuck::bytes_of(&tick.grid));
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&[tick.count, 1, tick.cells, (self.lists.size() / 4).min(MAX_LIST as u64) as u32]));
        remade
    }

    /// The frame's blend fraction between the two ticks' circles.
    pub fn prepare(&self, queue: &wgpu::Queue, alpha: f32) {
        if self.tick.count > 0 {
            queue.write_buffer(&self.blend_params, 0, bytemuck::cast_slice(&[alpha.to_bits(), self.tick.count, 0, 0]));
        }
    }

    /// Blends the frame's circles (before any pass that fogs), and in the
    /// first frame of a tick bins what they sweep over it.
    pub fn bin(&self, encoder: &mut wgpu::CommandEncoder) {
        let Some(binds) = self.blend_binds.as_ref().filter(|_| self.tick.count > 0) else { return };
        let [blend, sweep] = &binds[(self.seq % 3) as usize];
        let first = !self.binned.replace(true);
        {
            let label = "vision: blend circles";
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(label), timestamp_writes: super::gpu_prof::compute_pass_writes(label) });
            pass.set_pipeline(&self.blend);
            pass.set_bind_group(0, blend, &[]);
            pass.dispatch_workgroups(self.tick.count.div_ceil(64), 1, 1);
            if first {
                pass.set_pipeline(&self.sweep);
                pass.set_bind_group(0, sweep, &[]);
                pass.dispatch_workgroups(self.tick.count.div_ceil(64), 1, 1);
            }
        }
        if first {
            self.binner.run(encoder, "vision: bin circles", &self.bin_bind, &self.cells, self.tick.count, 1 + self.tick.cells * CELL_WORDS as u32);
        }
    }

    /// The shaders' grid (`Globals::vision`, `vision_dims`): origin (world
    /// xz), cell size, circles (0: none, all fogged); cells across, down.
    pub fn globals(&self) -> ([f32; 4], [u32; 4]) {
        let g = &self.tick.grid;
        ([g.origin_cell[0], g.origin_cell[1], g.origin_cell[2], self.tick.count as f32], [g.dims[0], g.dims[1], 0, 0])
    }

    /// Circles in the committed tick.
    pub fn count(&self) -> u32 {
        self.tick.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The grid holds every circle wherever the blend puts it between the
    /// two ticks.
    #[test]
    fn the_ticks_grid_covers_both_ends_of_every_pair() {
        let pair = |a: [f32; 3], b: [f32; 3]| VisionPair { from: [a[0], a[1], a[2], 0.0], to: [b[0], b[1], b[2], 0.0] };
        let pairs = [pair([100.0, 100.0, 20.0], [130.0, 100.0, 26.0]), pair([400.0, 300.0, 32.0], [400.0, 300.0, 32.0])];
        let tick = tick_grid(&pairs, &mut Group::default());
        assert_eq!(tick.count, 2);
        let g = tick.grid;
        let (lo, cell) = ([g.origin_cell[0], g.origin_cell[1]], g.origin_cell[2]);
        let hi = [lo[0] + g.dims[0] as f32 * cell, lo[1] + g.dims[1] as f32 * cell];
        for p in &pairs {
            for c in [p.from, p.to] {
                assert!(c[0] - c[2] >= lo[0] && c[0] + c[2] <= hi[0] && c[1] - c[2] >= lo[1] && c[1] + c[2] <= hi[1], "{c:?} outside {lo:?}..{hi:?}");
            }
        }
        assert_eq!(tick.cells, g.dims[0] * g.dims[1]);
        assert_eq!(tick_grid(&[], &mut Group::default()).count, 0, "no circles: nothing binned, all fogged");
    }
}

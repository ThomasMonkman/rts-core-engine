//! Unit and prop models: each entity's LOD0 `.scm` mesh in its rest pose,
//! textured with its albedo and team-coloured through the specteam alpha
//! (FA's `mesh.fx`: `albedo.rgb = lerp(teamColor, albedo.rgb, 1 - specular.a)`).
//!
//! The sim names each mesh once (`Snapshot::new_meshes`: VFS paths of the
//! mesh and its textures). The first time an entity with that mesh is drawn,
//! a renderer worker reads and decodes the files off the render thread; the
//! render thread uploads finished loads, a few per frame. Until a model is
//! ready (or if it fails to load) its entities stay boxes.
//!
//! Textures upload block-compressed (DXT1/3/5 as BC1/2/3) when the GPU
//! samples BC, else decoded to RGBA8 on the worker.
//!
//! A draw has no instance buffer: the vertex shaders read each instance
//! from the entity table through the frame's lists (`frame_compute.rs`,
//! `shaders/mesh_data.wesl`). What the frame's compute passes need of the
//! store goes to the GPU as tables when it changes ([`Models::tables`]: the
//! mesh families with their levels of detail, the assets with their draw
//! ranges and techniques).
//!
//! Animated entities (snapshot pose ops: turrets, rotators, walk clips)
//! skin rigidly, one bone per vertex as FA does. Their bones are posed on
//! the GPU (`shaders/pose.wesl`) from the skeletons, clips and clip
//! bindings kept in the [`PoseStore`]; static instances skip skinning.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, RwLock};

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use super::frame_compute::{AssetRow, FamilyRow, LEVELS};

use crate::engine::api::mesh::{BuildShader, RenderAsset};
use crate::engine::assets::dds::{self, Format};
use crate::engine::assets::sca::{self, Clip};
use crate::engine::assets::scm::{self, MeshData};
use crate::engine::vfs::Vfs;

/// Most models uploaded in one frame (keeps first sight of a new army's
/// units from hitching a frame).
const UPLOADS_PER_FRAME: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MeshVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    bone: u32,
    /// Tangent frame and second texture coordinates (normal maps).
    tangent: [f32; 3],
    binormal: [f32; 3],
    uv1: [f32; 2],
}

const MESH: (&str, &str) = ("vs_mesh", "fs_mesh");

pub const SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/models.wgsl"));

const VERTEX_ATTRS: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Uint32, 11 => Float32x3, 12 => Float32x3, 13 => Float32x2];
/// Mesh vertices (also the shadow casters' input). Instances are read from
/// the entity table (`mesh_data.wesl`).
pub const VERTEX_LAYOUTS: [wgpu::VertexBufferLayout<'static>; 1] = [wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<MeshVertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &VERTEX_ATTRS }];

pub struct GpuModel {
    /// Where its vertices and indices sit in the store's geometry
    /// ([`Geometry`]): the chunk, the first vertex (the draw's base vertex)
    /// and the first index.
    chunk: u32,
    base_vertex: i32,
    first_index: u32,
    index_count: u32,
    textures: wgpu::BindGroup,
    pub wreck: bool,
    pub cutout: bool,
    pub effect: bool,
    /// Moho build-in technique, with its secondary texture (group 3).
    pub build: Option<BuildShader>,
    /// Tread bands scroll (`RenderAsset::scrolling`).
    pub scrolling: bool,
    /// Its vertices sway or swell (`RenderAsset::vertex_motion`).
    pub vertex_motion: crate::engine::api::mesh::VertexMotion,
    /// Its mesh blueprint's `SortOrder` (`RenderAsset::sort_order`).
    pub sort_order: i32,
    secondary: Option<wgpu::BindGroup>,
    pub shading: crate::engine::api::mesh::Shading,
    /// Its `ShaderName` where that is no technique of the games' own
    /// (`RenderAsset::technique`), and the mod technique drawing it.
    technique: Option<String>,
    mod_technique: Option<u32>,
    /// Farthest vertex from the origin (mesh units).
    pub radius: f32,
    pub skeleton: Arc<rts_core_engine::render_pose::Skeleton>,
    /// Where its skeleton is in the [`PoseStore`]'s data
    /// (`frame_compute::NONE`: it has no bones).
    pose_at: u32,
}

impl GpuModel {
    /// What its instances carry as their technique (`mesh_data.wesl`
    /// `MeshInstance::shading` x): its
    /// [`Shading`](crate::engine::api::mesh::Shading), or a mod's technique
    /// past them (`mod_shaders::FIRST`).
    pub fn technique_value(&self) -> f32 {
        self.mod_technique.map_or(self.shading as u8 as f32, |id| (super::mod_shaders::FIRST + id) as f32)
    }

    /// Its shader reads the mesh's age in ticks (moho's `time -
    /// material.x`): the effect techniques, and the UEF build cube, whose
    /// texture scrolls by it. (Any other technique's instances carry 0.)
    pub fn timed(&self) -> bool {
        self.shading.timed() || self.build == Some(BuildShader::UefBuildCube)
    }

    /// Casts no sun shadow: shield bubbles are see-through (moho's shield
    /// techniques have no shadow pass); nor the effect techniques but the
    /// cloaks; nor does the border round the map.
    pub fn shadowless(&self) -> bool {
        use crate::engine::api::mesh::Shading;
        self.effect || matches!(self.shading, Shading::NormalMappedGlow | Shading::MapImager | Shading::ShieldFill) || (self.shading.effect_only() && !self.shading.effect_casts_shadow()) || self.shading.is_shield()
    }

    /// Its row of the frame's asset table, as level `level` of `family`.
    fn row(&self, family: u32, level: u32) -> AssetRow {
        use super::frame_compute::asset as flag;
        let on = |on: bool, bit: u32| if on { bit } else { 0 };
        let flags = flag::READY
            | on(self.wreck, flag::WRECK)
            | on(self.cutout, flag::CUTOUT)
            | on(self.effect, flag::EFFECT)
            | on(self.scrolling, flag::SCROLLS)
            | on(self.build.is_some(), flag::BUILD)
            | on(self.build.is_none() && self.shading.is_shield(), flag::SHIELD)
            | on(self.shadowless(), flag::NO_SHADOW)
            | on(self.timed(), flag::TIMED)
            | (self.vertex_motion as u32) << flag::MOTION_SHIFT
            | self.build.map_or(0, |b| b as u32) << flag::STYLE_SHIFT
            | level << flag::LEVEL_SHIFT;
        AssetRow { index_count: self.index_count, first_index: self.first_index, base_vertex: self.base_vertex, flags, technique: self.technique_value(), shading: self.shading as u8 as f32, radius: self.radius, family }
    }
}

/// The skeletons, clips and clip bindings the GPU poses bones from
/// (`pose.wesl` documents the layout): one buffer of four-float words,
/// appended as models and clips load, and a small index (where each clip
/// is; which binding a family's skeleton has to a clip) rewritten when
/// either is added.
pub struct PoseStore {
    data: Vec<[f32; 4]>,
    uploaded: usize,
    buffer: wgpu::Buffer,
    index: wgpu::Buffer,
    index_stale: bool,
    /// Each clip's place in `data`, by clip index (`NONE`: not loaded).
    clips: Vec<u32>,
    /// (Family, clip) -> the binding's place in `data`.
    bindings: std::collections::BTreeMap<(u32, u32), u32>,
    /// Counts the times a buffer was remade (`Scene` binds them again).
    generation: u64,
}

impl PoseStore {
    fn new(device: &wgpu::Device) -> Self {
        Self { data: Vec::new(), uploaded: 0, buffer: Self::data_buffer(device, 1024), index: Self::index_buffer(device, 16), index_stale: true, clips: Vec::new(), bindings: Default::default(), generation: 0 }
    }

    fn data_buffer(device: &wgpu::Device, words: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor { label: Some("models: skeletons + clips"), size: words as u64 * 16, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    fn index_buffer(device: &wgpu::Device, words: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor { label: Some("models: clip index"), size: words as u64 * 4, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    /// The buffers the frame's pose pass binds, and a count of the times
    /// either was remade.
    pub fn buffers(&self) -> (&wgpu::Buffer, &wgpu::Buffer, u64) {
        (&self.buffer, &self.index, self.generation)
    }

    fn add_skeleton(&mut self, skeleton: &rts_core_engine::render_pose::Skeleton) -> u32 {
        if skeleton.is_empty() {
            return super::frame_compute::NONE;
        }
        let at = self.data.len() as u32;
        skeleton.pack(&mut self.data);
        at
    }

    fn add_clip(&mut self, index: u32, clip: &Clip) {
        if self.clips.len() <= index as usize {
            self.clips.resize(index as usize + 1, super::frame_compute::NONE);
        }
        self.clips[index as usize] = self.data.len() as u32;
        rts_core_engine::render_pose::pack_clip(clip, &mut self.data);
        self.index_stale = true;
    }

    fn add_binding(&mut self, family: u32, clip: u32, binding: &[Option<u32>]) {
        self.bindings.insert((family, clip), self.data.len() as u32);
        rts_core_engine::render_pose::pack_binding(binding, &mut self.data);
        self.index_stale = true;
    }

    /// The index as `pose.wesl` reads it: the clip count, the binding
    /// table's size, each clip's place, then the table (open addressed:
    /// family, clip, binding).
    fn index_words(&self) -> Vec<u32> {
        const NONE: u32 = super::frame_compute::NONE;
        let size = (self.bindings.len() * 2).next_power_of_two().max(1);
        let mut words = vec![self.clips.len() as u32, size as u32];
        words.extend_from_slice(&self.clips);
        let table = words.len();
        words.resize(table + size * 3, NONE);
        for (&(family, clip), &at) in &self.bindings {
            let mut h = (family.wrapping_mul(0x9E37_79B1) ^ clip.wrapping_mul(0x85EB_CA6B)) as usize & (size - 1);
            while words[table + h * 3] != NONE {
                h = (h + 1) & (size - 1);
            }
            words[table + h * 3..table + h * 3 + 3].copy_from_slice(&[family, clip, at]);
        }
        words
    }

    /// What was added since the last call, to the GPU.
    fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.data.len() as u64 * 16 > self.buffer.size() {
            self.buffer = Self::data_buffer(device, self.data.len().next_power_of_two());
            self.uploaded = 0;
            self.generation += 1;
        }
        if self.uploaded < self.data.len() {
            queue.write_buffer(&self.buffer, self.uploaded as u64 * 16, bytemuck::cast_slice(&self.data[self.uploaded..]));
            self.uploaded = self.data.len();
        }
        if std::mem::take(&mut self.index_stale) {
            let words = self.index_words();
            if words.len() as u64 * 4 > self.index.size() {
                self.index = Self::index_buffer(device, words.len().next_power_of_two());
                self.generation += 1;
            }
            queue.write_buffer(&self.index, 0, bytemuck::cast_slice(&words));
        }
    }
}

/// Every mesh's vertices and indices in a few big buffers, appended as the
/// meshes load (the store never unloads one), so a pass binds a chunk once
/// and a draw is its texture bind and a draw call: wgpu replays each
/// recorded command when the encoder is finished, which was most of the
/// frame's submit cost at five commands a draw.
struct Geometry {
    chunks: Vec<GeometryChunk>,
}

struct GeometryChunk {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// Vertices and indices used so far (the index count is kept even, so
    /// the next write is 4-byte aligned).
    vertex_used: u32,
    index_used: u32,
}

/// A chunk's capacity: 24 MB of vertices (68 bytes each), 4 MB of 16-bit
/// indices. A mesh is at most 65536 vertices (16-bit indices), so it always
/// fits a fresh chunk.
const CHUNK_VERTICES: u32 = 24 * 1024 * 1024 / std::mem::size_of::<MeshVertex>() as u32;
const CHUNK_INDICES: u32 = 2 * 1024 * 1024;

impl Geometry {
    /// Appends a mesh: (chunk, base vertex, first index).
    fn push(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, vertices: &[MeshVertex], indices: &[u16]) -> (u32, i32, u32) {
        debug_assert!(indices.len() % 2 == 0, "indices padded to an even count");
        let (nv, ni) = (vertices.len() as u32, indices.len() as u32);
        let fits = |c: &GeometryChunk| c.vertex_used + nv <= CHUNK_VERTICES && c.index_used + ni <= CHUNK_INDICES;
        let chunk = match self.chunks.iter().rposition(fits) {
            Some(i) => i,
            None => {
                let n = self.chunks.len();
                self.chunks.push(GeometryChunk {
                    vertices: device.create_buffer(&wgpu::BufferDescriptor { label: Some(&format!("models: vertices {n}")), size: CHUNK_VERTICES as u64 * std::mem::size_of::<MeshVertex>() as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
                    indices: device.create_buffer(&wgpu::BufferDescriptor { label: Some(&format!("models: indices {n}")), size: CHUNK_INDICES as u64 * 2, usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
                    vertex_used: 0,
                    index_used: 0,
                });
                self.chunks.len() - 1
            }
        };
        let c = &mut self.chunks[chunk];
        let (base_vertex, first_index) = (c.vertex_used, c.index_used);
        queue.write_buffer(&c.vertices, base_vertex as u64 * std::mem::size_of::<MeshVertex>() as u64, bytemuck::cast_slice(vertices));
        queue.write_buffer(&c.indices, first_index as u64 * 2, bytemuck::cast_slice(indices));
        c.vertex_used += nv;
        c.index_used += ni;
        (chunk as u32, base_vertex as i32, first_index)
    }
}

/// What a render pass has bound of the model store, so consecutive draws
/// skip the binds they share ([`Models::begin`] starts one).
pub struct Bound<'a> {
    data: super::frame_compute::MeshData<'a>,
    chunk: Option<u32>,
    mesh: Option<u32>,
    /// Group 2 is the CPU's authored instances (else the frame's lists).
    authored: Option<bool>,
}

/// See [`Models::view`].
pub struct ModelsView<'a> {
    force_lod: Option<u8>,
    assets: &'a [Option<RenderAsset>],
    slots: &'a [Slot],
    interface_slots: &'a [Slot],
    clips: &'a [ClipSlot],
    bindings: &'a std::collections::BTreeMap<(u32, u32), Arc<[Option<u32>]>>,
}

/// What placing something on a drawn mesh's bone reads of the models: the
/// store's view ([`ModelsView`]) on the present thread, an owned copy
/// ([`MeshLookup`]) in a tick's job.
pub trait Meshes: Sync {
    /// [`ModelsView::level`].
    fn level(&self, index: u32, distance: f32) -> Option<u32>;
    /// A loaded mesh's bounding radius.
    fn radius(&self, index: u32) -> Option<f32>;
    /// The skeleton that poses mesh family `family` ([`ModelsView::family_model`]'s).
    fn skeleton(&self, family: u32) -> Option<&rts_core_engine::render_pose::Skeleton>;
    /// [`ModelsView::clip_for`].
    fn clip_for(&self, mesh: u32, clip: u32) -> Option<(&Clip, &[Option<u32>])>;
}

impl Meshes for ModelsView<'_> {
    fn level(&self, index: u32, distance: f32) -> Option<u32> {
        ModelsView::level(self, index, distance)
    }
    fn radius(&self, index: u32) -> Option<f32> {
        self.ready(index).map(|m| m.radius)
    }
    fn skeleton(&self, family: u32) -> Option<&rts_core_engine::render_pose::Skeleton> {
        self.family_model(family).map(|m| m.skeleton.as_ref())
    }
    fn clip_for(&self, mesh: u32, clip: u32) -> Option<(&Clip, &[Option<u32>])> {
        ModelsView::clip_for(self, mesh, clip)
    }
}

/// The sim's meshes as [`Meshes`] reads them, owned: a tick's job places
/// effects on bones while the frames use the store ([`Models::lookup`]).
/// Skeletons, clips and bindings are shared with the store, not copied.
#[derive(Default)]
pub struct MeshLookup {
    force_lod: Option<u8>,
    /// Per mesh: its run of `levels` (start, count; none: not a family).
    lods: Vec<Option<(u32, u32)>>,
    /// (Cutoff, level's mesh), nearest first.
    levels: Vec<(f32, u32)>,
    /// Per mesh, once loaded: its radius and skeleton.
    ready: Vec<Option<(f32, Arc<rts_core_engine::render_pose::Skeleton>)>>,
    clips: Vec<Option<Arc<Clip>>>,
    bindings: std::collections::BTreeMap<(u32, u32), Arc<[Option<u32>]>>,
}

impl MeshLookup {
    fn levels_of(&self, index: u32) -> Option<&[(f32, u32)]> {
        let (start, count) = (*self.lods.get(index as usize)?)?;
        Some(&self.levels[start as usize..(start + count) as usize])
    }
}

impl Meshes for MeshLookup {
    fn level(&self, index: u32, distance: f32) -> Option<u32> {
        let Some(levels) = self.levels_of(index).filter(|l| !l.is_empty()) else { return Some(index) };
        if let Some(level) = self.force_lod {
            return Some(levels[(level as usize).min(levels.len() - 1)].1);
        }
        levels.iter().find(|(cutoff, _)| distance <= *cutoff).map(|&(_, m)| m)
    }
    fn radius(&self, index: u32) -> Option<f32> {
        Some(self.ready.get(index as usize)?.as_ref()?.0)
    }
    fn skeleton(&self, family: u32) -> Option<&rts_core_engine::render_pose::Skeleton> {
        let ready = |i: u32| self.ready.get(i as usize)?.as_ref().map(|r| r.1.as_ref());
        ready(family).or_else(|| self.levels_of(family).unwrap_or(&[]).iter().find_map(|&(_, level)| ready(level)))
    }
    fn clip_for(&self, mesh: u32, clip: u32) -> Option<(&Clip, &[Option<u32>])> {
        Some((self.clips.get(clip as usize)?.as_deref()?, self.bindings.get(&(mesh, clip))?.as_ref()))
    }
}

impl<'a> ModelsView<'a> {
    /// The first loaded level of mesh family `family`, nearest first: the
    /// model whose skeleton poses the family (its levels are rebound to
    /// their first's bones: `MeshData::rebind`).
    pub fn family_model(&self, family: u32) -> Option<&'a GpuModel> {
        let levels = self.assets.get(family as usize)?.as_ref().map_or(&[][..], |a| a.lods.as_slice());
        self.ready(family).or_else(|| levels.iter().find_map(|&(_, level)| self.ready(level)))
    }

    /// The level of detail of mesh family `index` drawn at `distance` along
    /// the view from the camera (the mesh blueprint's `LODCutoff`s): that
    /// level's mesh, `None` beyond the last cutoff (not drawn). The CPU's
    /// twin of `table.wesl` `mesh_level`.
    pub fn level(&self, index: u32, distance: f32) -> Option<u32> {
        let Some(a) = self.assets.get(index as usize).and_then(Option::as_ref) else { return Some(index) };
        if a.lods.is_empty() {
            return Some(index);
        }
        if let Some(level) = self.force_lod {
            return Some(a.lods[(level as usize).min(a.lods.len() - 1)].1);
        }
        a.lods.iter().find(|(cutoff, _)| distance <= *cutoff).map(|&(_, m)| m)
    }

    fn slot(&self, index: u32) -> Option<&'a Slot> {
        match index.checked_sub(INTERFACE_BASE) {
            Some(k) => self.interface_slots.get(k as usize),
            None => self.slots.get(index as usize),
        }
    }

    pub fn ready(&self, index: u32) -> Option<&'a GpuModel> {
        match self.slot(index) {
            Some(Slot::Ready(m)) => Some(m),
            _ => None,
        }
    }

    pub fn failed(&self, index: u32) -> bool {
        matches!(self.slot(index), Some(Slot::Failed))
    }

    /// Clip `clip` and its binding to mesh family `mesh`'s skeleton, once
    /// both are loaded and bound.
    pub fn clip_for(&self, mesh: u32, clip: u32) -> Option<(&'a Clip, &'a [Option<u32>])> {
        let Some(ClipSlot::Ready(c)) = self.clips.get(clip as usize) else { return None };
        Some((c.as_ref(), self.bindings.get(&(mesh, clip))?.as_ref()))
    }
}

enum ClipSlot {
    Idle(String),
    Loading,
    Ready(Arc<Clip>),
    Failed,
}

enum Slot {
    /// Named by the sim, not drawn yet.
    Idle,
    Loading,
    Ready(GpuModel),
    Failed,
}

/// A worker's result.
enum Done {
    Model(Loaded),
    Clip(u32, std::io::Result<Clip>),
}

/// A worker's decoded files.
struct Loaded {
    index: u32,
    /// `None`: its textures only, loaded again for a ready model (the
    /// Texture Detail changed).
    mesh: Option<std::io::Result<MeshData>>,
    /// Uploaded by the loader ([`super::texture_load`]).
    albedo: Option<wgpu::TextureView>,
    specteam: Option<wgpu::TextureView>,
    normals: Option<wgpu::TextureView>,
    secondary: Option<wgpu::TextureView>,
    lookup: Option<wgpu::TextureView>,
    /// The levels its textures were loaded without (`ren_MipSkipLevels`
    /// when the load started).
    skip: u32,
}

pub struct Models {
    assets: Vec<Option<RenderAsset>>,
    slots: Vec<Slot>,
    /// Meshes the interface draws by path (`AddCommandFeedbackBlip`,
    /// `WorldMesh`), indexed from [`INTERFACE_BASE`] so the sim's indices
    /// never meet them.
    interface_assets: Vec<RenderAsset>,
    interface_slots: Vec<Slot>,
    interface_index: std::collections::HashMap<(String, String, u8), u32>,
    vfs: Option<Arc<RwLock<Vfs>>>,
    /// `eng_ForceLOD`: every mesh drawn at this level of detail (its last
    /// where it has fewer), whatever the camera's distance.
    pub force_lod: Option<u8>,
    /// Bounding boxes (mesh space, rest pose: min xyz, max xyz) of the sim's
    /// meshes loaded since last taken ([`Models::take_new_bounds`]): the
    /// main thread's picking and drag selection test them.
    new_bounds: Vec<(u32, [f32; 6])>,
    /// Every sim mesh's bounds loaded so far (same form), by mesh index:
    /// selection brackets are centred on them.
    bounds: Vec<Option<[f32; 6]>>,
    /// For the loaders, which upload their textures themselves.
    gpu: (wgpu::Device, wgpu::Queue),
    /// The textures many models share (lookup, build), loaded once.
    shared: super::texture_load::Cache,
    /// Every texture goes through `shared`, which another head's models
    /// load through too (each head's scene has its own models; their
    /// textures are loaded once between them).
    share_all: bool,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    clips: Vec<ClipSlot>,
    /// Each clip's file, by clip index (a clip changed on disk loads again).
    clip_paths: Vec<String>,
    /// Per (mesh family, clip): each bone of the family's skeleton's clip
    /// bone.
    bindings: std::collections::BTreeMap<(u32, u32), Arc<[Option<u32>]>>,
    /// The last [`MeshLookup`] made, and what it was made of (`version`,
    /// `posing`, `force_lod`).
    lookup: Option<(u64, u64, Option<u8>, Arc<MeshLookup>)>,
    /// Counts the clips loaded and bound (what `version` doesn't count of
    /// what a [`MeshLookup`] holds).
    posing: u64,
    /// (Family, clip) pairs pose ops have named that aren't bound yet (the
    /// clip or the family's model still loading).
    unbound: Vec<(u32, u32)>,
    /// The skeletons, clips and bindings on the GPU.
    pub pose: PoseStore,
    /// Counts the changes to what [`Models::tables`] gives.
    version: u64,
    /// Draw calls this frame (the status bar; `Scene::draw` resets it).
    pub draws: std::cell::Cell<u32>,
    geometry: Geometry,
    /// Group 2 of the pipelines (`FrameCompute::mesh_layout`).
    mesh_layout: wgpu::BindGroupLayout,
    /// Meshes / albedo textures that failed to load (render-state tests).
    failures: Vec<String>,
    /// The GPU samples BC1-3 directly.
    bc: bool,
    /// `ren_MipSkipLevels`: each texture's largest levels left out at load.
    skip: u32,
    pub(super) layout: wgpu::BindGroupLayout,
    /// What the pipelines are built over, kept to build them again when
    /// the mounted files bring mesh techniques of their own.
    globals_layout: wgpu::BindGroupLayout,
    formats: (wgpu::TextureFormat, wgpu::TextureFormat),
    /// The mods' techniques linked into the pipelines' shader.
    mod_shaders: super::mod_shaders::ModShaders,
    sampler: wgpu::Sampler,
    /// Stand-ins for a texture that failed to load: white albedo, no team
    /// colour / specular.
    white: wgpu::TextureView,
    plain_spec: wgpu::TextureView,
    /// A flat normal map (FA reads x from green, y from alpha).
    flat_normals: wgpu::TextureView,
    /// Closed meshes (back faces culled) and alpha-tested two-sided ones.
    pub pipeline: wgpu::RenderPipeline,
    pub cutout_pipeline: wgpu::RenderPipeline,
    /// The same two for the water's reflection pass: the scene mirrored in
    /// the water's surface (so front faces wind the other way), written
    /// whole, alpha included (the water's mask of what is reflected).
    pub mirror_pipeline: wgpu::RenderPipeline,
    pub mirror_cutout_pipeline: wgpu::RenderPipeline,
    /// Effect overlays: two-sided, blended, no depth writes.
    pub effect_pipeline: wgpu::RenderPipeline,
    /// The build placement ghost (FAF's `UnitPlace` technique).
    pub place_pipeline: wgpu::RenderPipeline,
    /// Build-in techniques: pass 0 (depth written), pass 1 overlays (equal
    /// depth passes, none written), and the UEF build cube (no depth writes).
    secondary_layout: wgpu::BindGroupLayout,
    pub build_pipeline: wgpu::RenderPipeline,
    pub build_overlay_pipeline: wgpu::RenderPipeline,
    /// The same, blending the overlay's alpha into the glow (UEF, Cybran:
    /// `AlphaBlend_SrcAlpha_InvSrcAlpha_Write_RGBA`).
    pub build_overlay_glow_pipeline: wgpu::RenderPipeline,
    pub build_cube_pipeline: wgpu::RenderPipeline,
    /// The cube at Low Fidelity (`UEFBuildCube_LowFidelity`): its block sets
    /// no depth state, so the depth stays written (the structure inside it
    /// fails the depth test: the real game's Low cube hides it).
    pub build_cube_low_pipeline: wgpu::RenderPipeline,
    /// Shield bubbles (`fs_shield`): blended, the Cybran second pass, and
    /// the additive Seraphim one.
    pub shield_pipeline: wgpu::RenderPipeline,
    /// `ShieldFill`: the bubbles' front faces into the depth, no colour.
    pub shield_fill_pipeline: wgpu::RenderPipeline,
    pub shield_offset_pipeline: wgpu::RenderPipeline,
    pub shield_add_pipeline: wgpu::RenderPipeline,
    /// Effect techniques after the water (see [`Models::effect_pipeline`]).
    effect_pipelines: [wgpu::RenderPipeline; 7],
}

/// The models' pipelines: one set per shader module (the built-in one, or it
/// with mods' techniques linked in).
struct Pipelines {
    pipeline: wgpu::RenderPipeline,
    cutout_pipeline: wgpu::RenderPipeline,
    mirror_pipeline: wgpu::RenderPipeline,
    mirror_cutout_pipeline: wgpu::RenderPipeline,
    effect_pipeline: wgpu::RenderPipeline,
    place_pipeline: wgpu::RenderPipeline,
    build_pipeline: wgpu::RenderPipeline,
    build_overlay_pipeline: wgpu::RenderPipeline,
    build_overlay_glow_pipeline: wgpu::RenderPipeline,
    build_cube_pipeline: wgpu::RenderPipeline,
    build_cube_low_pipeline: wgpu::RenderPipeline,
    shield_pipeline: wgpu::RenderPipeline,
    shield_fill_pipeline: wgpu::RenderPipeline,
    shield_offset_pipeline: wgpu::RenderPipeline,
    shield_add_pipeline: wgpu::RenderPipeline,
    effect_pipelines: [wgpu::RenderPipeline; 7],
}

/// The pipelines of the models' shader `wgsl`, over the models' bind group
/// layouts.
#[allow(clippy::too_many_arguments)]
fn pipelines(device: &wgpu::Device, wgsl: &str, globals: &wgpu::BindGroupLayout, layout: &wgpu::BindGroupLayout, mesh_layout: &wgpu::BindGroupLayout, secondary_layout: &wgpu::BindGroupLayout, format: wgpu::TextureFormat, depth: wgpu::TextureFormat) -> Pipelines {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("models: shader"), source: wgpu::ShaderSource::Wgsl(wgsl.into()) });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("models: pipeline layout"), bind_group_layouts: &[Some(globals), Some(layout), Some(mesh_layout)], immediate_size: 0 });
    let build_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("models: build pipeline layout"),
        bind_group_layouts: &[Some(globals), Some(layout), Some(mesh_layout), Some(secondary_layout)],
        immediate_size: 0,
    });
    use super::globals::GlowWrite;
    let blended_pipeline = |label: &str, layout: &wgpu::PipelineLayout, cull: Option<wgpu::Face>, depth_write: bool, compare: wgpu::CompareFunction, blend: wgpu::BlendState, glow: GlowWrite, (vs, fs): (&str, &str)| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(vs),
            buffers: &VERTEX_LAYOUTS,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fs),
            targets: &super::globals::scene_targets(format, Some(blend), glow),
            compilation_options: Default::default(),
        }),
        // Triangles wind counter-clockwise about their stored normals in
        // this (right-handed) view.
        primitive: wgpu::PrimitiveState { front_face: wgpu::FrontFace::Ccw, cull_mode: cull, ..Default::default() },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let pipeline_with = |label: &str, layout: &wgpu::PipelineLayout, cull: Option<wgpu::Face>, depth_write: bool, compare: wgpu::CompareFunction, glow: GlowWrite, entry: (&str, &str)| blended_pipeline(label, layout, cull, depth_write, compare, wgpu::BlendState::ALPHA_BLENDING, glow, entry);
    let pipeline = |label, cull, depth_write, glow, entry| pipeline_with(label, &pipeline_layout, cull, depth_write, wgpu::CompareFunction::Less, glow, entry);
    let build_pipeline = pipeline_with("models: build", &build_layout, Some(wgpu::Face::Back), true, wgpu::CompareFunction::Less, GlowWrite::Keep, ("vs_build", "fs_build"));
    let build_overlay_pipeline = pipeline_with("models: build overlay", &build_layout, Some(wgpu::Face::Back), false, wgpu::CompareFunction::LessEqual, GlowWrite::Keep, ("vs_build", "fs_build_overlay"));
    let build_overlay_glow_pipeline = pipeline_with("models: build overlay (glow)", &build_layout, Some(wgpu::Face::Back), false, wgpu::CompareFunction::LessEqual, GlowWrite::Blend(wgpu::BlendState::ALPHA_BLENDING), ("vs_build", "fs_build_overlay"));
    let build_cube_pipeline = pipeline_with("models: UEF build cube", &build_layout, Some(wgpu::Face::Back), false, wgpu::CompareFunction::LessEqual, GlowWrite::Keep, ("vs_build", "fs_build"));
    let build_cube_low_pipeline = pipeline_with("models: UEF build cube (Low)", &build_layout, Some(wgpu::Face::Back), true, wgpu::CompareFunction::LessEqual, GlowWrite::Keep, ("vs_build", "fs_build"));
    // Shields (moho's scheme, `mesh.fx` ~7501-7713): each bubble's
    // second, depth-only mesh (`MeshZ`, technique `ShieldFill`,
    // `SortOrder` 999) writes its front faces into the depth first;
    // then every shield's colour pass (`SortOrder` 1000) draws both
    // faces, blended, writing no depth (`Rasterizer_Cull_None`,
    // `Depth_Enable_LessEqual_Write_None`). So only the outer surface
    // of overlapping bubbles shows, once: no rims inside other bubbles,
    // no doubled tint. The Seraphim bubble adds
    // (`AlphaBlend_SrcAlpha_One`). (Their alpha blends into the glow
    // too: `Write_RGBA`.)
    let shield_pipeline = pipeline_with("models: shield", &pipeline_layout, None, false, wgpu::CompareFunction::LessEqual, GlowWrite::Blend(wgpu::BlendState::ALPHA_BLENDING), ("vs_mesh", "fs_shield"));
    let shield_offset_pipeline = pipeline_with("models: shield offset", &pipeline_layout, None, false, wgpu::CompareFunction::LessEqual, GlowWrite::Blend(wgpu::BlendState::ALPHA_BLENDING), ("vs_shield_offset", "fs_shield"));
    // `ShieldFill`: `AlphaBlend_Disable_Write_None`, `Rasterizer_Cull_CW`
    // (front faces), `Depth_Enable` (LessEqual, writing).
    let shield_fill_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("models: shield fill (depth only)"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_mesh"), buffers: &VERTEX_LAYOUTS, compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_fill"),
            targets: &[
                Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::empty() }),
                Some(wgpu::ColorTargetState { format: super::globals::GLOW_FORMAT, blend: None, write_mask: wgpu::ColorWrites::empty() }),
            ],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState { front_face: wgpu::FrontFace::Ccw, cull_mode: Some(wgpu::Face::Back), ..Default::default() },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let shield_add_pipeline = {
        let add = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("models: shield (additive)"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_mesh"), buffers: &VERTEX_LAYOUTS, compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_shield"),
                // `AlphaBlend_SrcAlpha_One_Write_RGB`: no alpha write,
                // so nothing goes into the glow (bloom).
                targets: &super::globals::scene_targets(format, Some(add), GlowWrite::Keep),
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { front_face: wgpu::FrontFace::Ccw, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    // Effect techniques after the water, by `EffectPass` (`fs_effect`).
    let effect_pipelines = {
        use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as O, CompareFunction as Z};
        let alpha = wgpu::BlendState::ALPHA_BLENDING;
        let add = wgpu::BlendState { color: C { src_factor: F::SrcAlpha, dst_factor: F::One, operation: O::Add }, alpha: C { src_factor: F::Zero, dst_factor: F::One, operation: O::Add } };
        let premultiplied = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let fx = ("vs_mesh", "fs_effect");
        let back = Some(wgpu::Face::Back);
        [
            blended_pipeline("models: effect alpha", &pipeline_layout, back, false, Z::LessEqual, alpha, GlowWrite::Keep, fx),
            blended_pipeline("models: effect alpha + depth", &pipeline_layout, back, true, Z::Less, alpha, GlowWrite::Keep, fx),
            blended_pipeline("models: effect alpha two-sided", &pipeline_layout, None, false, Z::LessEqual, alpha, GlowWrite::Blend(alpha), fx),
            blended_pipeline("models: effect additive", &pipeline_layout, back, false, Z::LessEqual, add, GlowWrite::Blend(add), fx),
            blended_pipeline("models: effect premultiplied", &pipeline_layout, back, false, Z::LessEqual, premultiplied, GlowWrite::Blend(premultiplied), fx),
            blended_pipeline("models: effect overlay", &pipeline_layout, back, false, Z::LessEqual, alpha, GlowWrite::Blend(alpha), ("vs_overlay", "fs_effect")),
            // `Depth_Disable`, `Write_RGB`: order feedback over everything.
            blended_pipeline("models: order feedback", &pipeline_layout, back, false, Z::Always, alpha, GlowWrite::Keep, ("vs_feedback", "fs_effect")),
        ]
    };
    Pipelines {
    // Opaque meshes write their glow; alpha-tested and effect meshes
    // keep what's behind (`Write_RGB`).
    pipeline: pipeline("models: opaque", Some(wgpu::Face::Back), true, GlowWrite::Replace, MESH),
    cutout_pipeline: pipeline("models: cutout", None, true, GlowWrite::Keep, MESH),
    mirror_pipeline: blended_pipeline("models: opaque, mirrored in the water", &pipeline_layout, Some(wgpu::Face::Front), true, wgpu::CompareFunction::Less, wgpu::BlendState::REPLACE, GlowWrite::Keep, MESH),
    mirror_cutout_pipeline: blended_pipeline("models: cutout, mirrored in the water", &pipeline_layout, None, true, wgpu::CompareFunction::Less, wgpu::BlendState::REPLACE, GlowWrite::Keep, MESH),
    effect_pipeline: pipeline("models: effect (no technique)", None, false, GlowWrite::Keep, MESH),
    // `UnitPlace_LowFidelity`: blended, back faces culled, depth
    // tested and written (`Depth_Enable_Less`), so the ghost shows
    // its outer surface only; the alpha blended too (`Write_RGBA`).
    place_pipeline: pipeline("models: placement ghost", Some(wgpu::Face::Back), true, GlowWrite::Blend(wgpu::BlendState::ALPHA_BLENDING), ("vs_place", "fs_place")),
    build_pipeline,
    build_overlay_pipeline,
    build_overlay_glow_pipeline,
    build_cube_pipeline,
    build_cube_low_pipeline,
    shield_pipeline,
    shield_fill_pipeline,
    shield_offset_pipeline,
    shield_add_pipeline,
    effect_pipelines,
    }
}
/// A 1x1 texture of one colour (a stand-in where a texture is missing).
pub(super) fn solid(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, rgba: [u8; 4], format: wgpu::TextureFormat) -> wgpu::TextureView {
    let tex = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &rgba,
    );
    tex.create_view(&wgpu::TextureViewDescriptor { label: Some(label), ..Default::default() })
}

/// The GPU format a `.dds` of `format` is sampled as.
pub(super) fn texture_format(format: Format, srgb: bool) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as F;
    match (format, srgb) {
        (Format::Bc1, true) => F::Bc1RgbaUnormSrgb,
        (Format::Bc1, false) => F::Bc1RgbaUnorm,
        (Format::Bc2, true) => F::Bc2RgbaUnormSrgb,
        (Format::Bc2, false) => F::Bc2RgbaUnorm,
        (Format::Bc3, true) => F::Bc3RgbaUnormSrgb,
        (Format::Bc3, false) => F::Bc3RgbaUnorm,
        (Format::Bc7, true) => F::Bc7RgbaUnormSrgb,
        (Format::Bc7, false) => F::Bc7RgbaUnorm,
        (Format::Rgba8, true) => F::Rgba8UnormSrgb,
        (Format::Rgba8, false) => F::Rgba8Unorm,
        (Format::Bgra8, true) => F::Bgra8UnormSrgb,
        (Format::Bgra8, false) => F::Bgra8Unorm,
    }
}

/// Uploads a decoded `.dds` (all its levels).
pub(super) fn upload_texture(device: &wgpu::Device, queue: &wgpu::Queue, t: &dds::Texture, srgb: bool, label: &str) -> Option<wgpu::TextureView> {
    let format = texture_format(t.format, srgb);
    // BC textures must be whole blocks.
    if t.format.is_compressed() && (t.width % 4 != 0 || t.height % 4 != 0) {
        return None;
    }
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: t.width, height: t.height, depth_or_array_layers: 1 },
        mip_level_count: t.levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: super::texture_load::USAGE,
        view_formats: &[],
    });
    for (l, data) in t.levels.iter().enumerate() {
        let (w, h) = ((t.width >> l).max(1), (t.height >> l).max(1));
        let (row, rows, extent) = if t.format.is_compressed() {
            let block = if t.format == Format::Bc1 { 8 } else { 16 };
            (w.div_ceil(4) * block, h.div_ceil(4), (w.next_multiple_of(4), h.next_multiple_of(4)))
        } else {
            (w * 4, h, (w, h))
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: l as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(rows) },
            wgpu::Extent3d { width: extent.0, height: extent.1, depth_or_array_layers: 1 },
        );
    }
    Some(tex.create_view(&wgpu::TextureViewDescriptor { label: Some(label), ..Default::default() }))
}

/// The models' texture sampler (`ren_MipSkipLevels` leaves levels out at
/// load instead: [`Models::set_mip_skip`]): trilinear, no anisotropy, as
/// `mesh.fx`'s samplers state (`MinFilter = LINEAR`). (Anisotropic
/// filtering left the UEF shield's 32-fold tiled noise grainier than the
/// real game draws it.)
fn model_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("models: sampler"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

/// A model's textures (albedo, spec-team, normals, lookup) with `sampler`.
fn texture_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, views: &[wgpu::TextureView; 4], name: &str) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(&format!("model textures: {name}")),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&views[0]) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[1]) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&views[2]) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&views[3]) },
        ],
    })
}

/// A build-in technique's secondary texture with `sampler`.
fn secondary_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, view: &wgpu::TextureView, name: &str) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(&format!("model build texture: {name}")),
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) }],
    })
}

/// First index of the interface's meshes ([`Models::interface_mesh`]).
pub const INTERFACE_BASE: u32 = 1 << 30;

/// Reads one model's files and uploads its textures (worker thread).
/// `base`: for a far level of detail, its LOD0's `.scm`, whose bones the
/// mesh is rebound to ([`MeshData::rebind`]).
#[allow(clippy::too_many_arguments)]
fn load(gpu: &(wgpu::Device, wgpu::Queue), shared: &super::texture_load::Cache, share_all: bool, vfs: &RwLock<Vfs>, index: u32, asset: &RenderAsset, base: Option<&str>, bc: bool, skip: u32, with_mesh: bool) -> Loaded {
    let _s = rts_core_engine::prof_span!("load model");
    let read = |path: &str| vfs.read().ok().and_then(|v| v.read(path).ok());
    let mut mesh = with_mesh.then(|| match read(&asset.mesh) {
        Some(b) => scm::read_mesh(&b),
        None => Err(std::io::Error::new(std::io::ErrorKind::NotFound, asset.mesh.clone())),
    });
    if let (Some(Ok(m)), Some(base)) = (&mut mesh, base.filter(|b| !b.eq_ignore_ascii_case(&asset.mesh)))
        && let Some(Ok(bones)) = read(base).map(|b| scm::read_bones(&b))
    {
        m.rebind(bones);
    }
    // The model's own textures' GPU copies go in one submit (shared ones
    // are submitted as they load, before another model can use them).
    let mut encoder = gpu.0.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(&format!("upload: model textures {}", asset.mesh)) });
    let loaded = {
        let Ok(vfs) = vfs.read() else { return Loaded { index, mesh, albedo: None, specteam: None, normals: None, secondary: None, lookup: None, skip } };
        let shared = |path: &str, srgb: bool, label: &str| shared.load(&gpu.0, &gpu.1, &vfs, path, srgb, bc, skip, label);
        let mut texture = |path: &str, srgb: bool, label: &str| if share_all { shared(path, srgb, label) } else { super::texture_load::load_into(&gpu.0, &gpu.1, &mut encoder, &vfs, path, srgb, bc, skip, label) };
        Loaded {
            index,
            albedo: texture(&asset.albedo, true, "albedo"),
            specteam: texture(&asset.specteam, false, "specteam"),
            normals: texture(&asset.normals, false, "normals"),
            secondary: asset.secondary.as_deref().and_then(|p| shared(p, true, "build secondary")),
            lookup: asset.lookup.as_deref().and_then(|p| shared(p, false, "lookup")),
            mesh,
            skip,
        }
    };
    gpu.1.submit([encoder.finish()]);
    loaded
}

impl Models {
    /// The sim's meshes' bounds loaded since the last call (see `new_bounds`).
    pub fn take_new_bounds(&mut self) -> Vec<(u32, [f32; 6])> {
        std::mem::take(&mut self.new_bounds)
    }

    /// A sim mesh's bounds (mesh space, rest pose: min xyz, max xyz), once
    /// it has loaded.
    pub fn bounds(&self, index: u32) -> Option<[f32; 6]> {
        self.bounds.get(index as usize).copied().flatten()
    }

    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, globals: &wgpu::BindGroupLayout, mesh_layout: &wgpu::BindGroupLayout, format: wgpu::TextureFormat, depth: wgpu::TextureFormat) -> Self {
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("models: textures layout"),
            entries: &[tex_entry(0), tex_entry(1), wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None }, tex_entry(3), tex_entry(4)],
        });
        let sampler = model_sampler(device);
        let secondary_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("models: build texture layout"),
            entries: &[tex_entry(0), wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None }],
        });
        let p = pipelines(device, SHADER, globals, &layout, mesh_layout, &secondary_layout, format, depth);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        Self {
            clips: Vec::new(),
            clip_paths: Vec::new(),
            bindings: Default::default(),
            lookup: None,
            posing: 0,
            unbound: Vec::new(),
            pose: PoseStore::new(device),
            version: 0,
            draws: Default::default(),
            geometry: Geometry { chunks: Vec::new() },
            mesh_layout: mesh_layout.clone(),
            failures: Vec::new(),
            assets: Vec::new(),
            slots: Vec::new(),
            interface_assets: Vec::new(),
            interface_slots: Vec::new(),
            interface_index: Default::default(),
            vfs: None,
            force_lod: None,
            new_bounds: Vec::new(),
            bounds: Vec::new(),
            gpu: (device.clone(), queue.clone()),
            shared: Default::default(),
            share_all: false,
            done_tx,
            done_rx,
            bc: device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
            skip: 0,
            white: solid(device, queue, "models: white (missing albedo)", [255; 4], wgpu::TextureFormat::Rgba8UnormSrgb),
            plain_spec: solid(device, queue, "models: black (missing spec / lookup)", [0; 4], wgpu::TextureFormat::Rgba8Unorm),
            flat_normals: solid(device, queue, "models: flat normals (missing)", [128, 128, 255, 128], wgpu::TextureFormat::Rgba8Unorm),
            layout,
            globals_layout: globals.clone(),
            formats: (format, depth),
            mod_shaders: Default::default(),
            sampler,
            pipeline: p.pipeline,
            cutout_pipeline: p.cutout_pipeline,
            mirror_pipeline: p.mirror_pipeline,
            mirror_cutout_pipeline: p.mirror_cutout_pipeline,
            effect_pipeline: p.effect_pipeline,
            place_pipeline: p.place_pipeline,
            secondary_layout,
            build_pipeline: p.build_pipeline,
            build_overlay_pipeline: p.build_overlay_pipeline,
            build_overlay_glow_pipeline: p.build_overlay_glow_pipeline,
            build_cube_pipeline: p.build_cube_pipeline,
            build_cube_low_pipeline: p.build_cube_low_pipeline,
            shield_pipeline: p.shield_pipeline,
            shield_fill_pipeline: p.shield_fill_pipeline,
            shield_offset_pipeline: p.shield_offset_pipeline,
            shield_add_pipeline: p.shield_add_pipeline,
            effect_pipelines: p.effect_pipelines,
        }
    }

    /// Takes the mounted files' mesh techniques (`mod_shaders::load`): the
    /// pipelines are built again from the shader with them linked in (or
    /// from the built-in one, when there were some and now are none), and
    /// the loaded meshes that name one draw with it.
    pub fn set_mod_shaders(&mut self, device: &wgpu::Device, mods: super::mod_shaders::ModShaders) {
        if mods == self.mod_shaders {
            return;
        }
        let p = pipelines(device, mods.wgsl.as_deref().unwrap_or(SHADER), &self.globals_layout, &self.layout, &self.mesh_layout, &self.secondary_layout, self.formats.0, self.formats.1);
        self.pipeline = p.pipeline;
        self.cutout_pipeline = p.cutout_pipeline;
        self.mirror_pipeline = p.mirror_pipeline;
        self.mirror_cutout_pipeline = p.mirror_cutout_pipeline;
        self.effect_pipeline = p.effect_pipeline;
        self.place_pipeline = p.place_pipeline;
        self.build_pipeline = p.build_pipeline;
        self.build_overlay_pipeline = p.build_overlay_pipeline;
        self.build_overlay_glow_pipeline = p.build_overlay_glow_pipeline;
        self.build_cube_pipeline = p.build_cube_pipeline;
        self.build_cube_low_pipeline = p.build_cube_low_pipeline;
        self.shield_pipeline = p.shield_pipeline;
        self.shield_fill_pipeline = p.shield_fill_pipeline;
        self.shield_offset_pipeline = p.shield_offset_pipeline;
        self.shield_add_pipeline = p.shield_add_pipeline;
        self.effect_pipelines = p.effect_pipelines;
        for slot in self.slots.iter_mut().chain(&mut self.interface_slots) {
            if let Slot::Ready(model) = slot {
                model.mod_technique = model.technique.as_deref().and_then(|name| mods.id(name));
            }
        }
        self.mod_shaders = mods;
        self.version += 1;
    }

    /// The pipeline an effect technique's after-water pass draws with.
    pub fn effect_pipeline(&self, pass: crate::engine::api::mesh::EffectPass) -> &wgpu::RenderPipeline {
        use crate::engine::api::mesh::EffectPass as P;
        &self.effect_pipelines[match pass {
            P::Alpha => 0,
            P::AlphaWrite => 1,
            P::AlphaTwoSided => 2,
            P::Add => 3,
            P::Premultiplied => 4,
            P::Overlay => 5,
            P::Feedback => 6,
        }]
    }

    /// Takes the sim's newly named meshes (and the VFS, once).
    pub fn receive(&mut self, vfs: Option<Arc<std::sync::RwLock<crate::engine::vfs::Vfs>>>, clips: Vec<(u32, String)>, meshes: Vec<(u32, crate::engine::api::mesh::RenderAsset)>) {
        if let Some(v) = vfs {
            self.vfs = Some(v);
        }
        for (i, path) in clips {
            let i = i as usize;
            if self.clips.len() <= i {
                self.clips.resize_with(i + 1, || ClipSlot::Failed);
            }
            if self.clip_paths.len() <= i {
                self.clip_paths.resize_with(i + 1, String::new);
            }
            self.clip_paths[i] = path.clone();
            self.clips[i] = ClipSlot::Idle(path);
        }
        for (i, asset) in meshes {
            let i = i as usize;
            if self.assets.len() <= i {
                self.assets.resize_with(i + 1, || None);
                self.slots.resize_with(i + 1, || Slot::Idle);
            }
            self.assets[i] = Some(asset);
            self.version += 1;
        }
    }

    /// The sim's meshes as a tick's job reads them ([`MeshLookup`]): made
    /// again only when a mesh was named or loaded, a clip loaded or bound,
    /// or the forced level changed.
    pub fn lookup(&mut self) -> Arc<MeshLookup> {
        if let Some((version, posing, force, made)) = &self.lookup
            && (*version, *posing, *force) == (self.version, self.posing, self.force_lod)
        {
            return made.clone();
        }
        let mut made = MeshLookup { force_lod: self.force_lod, bindings: self.bindings.clone(), ..Default::default() };
        for asset in &self.assets {
            made.lods.push(asset.as_ref().map(|a| {
                let start = made.levels.len() as u32;
                made.levels.extend_from_slice(&a.lods);
                (start, a.lods.len() as u32)
            }));
        }
        made.ready = self.slots.iter().map(|s| if let Slot::Ready(m) = s { Some((m.radius, m.skeleton.clone())) } else { None }).collect();
        made.clips = self.clips.iter().map(|c| if let ClipSlot::Ready(c) = c { Some(c.clone()) } else { None }).collect();
        let made = Arc::new(made);
        self.lookup = Some((self.version, self.posing, self.force_lod, made.clone()));
        made
    }

    /// Counts the changes to what [`Models::tables`] gives: a mesh named,
    /// loaded, failed or set to load again, the mods' techniques.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The levels of detail of mesh family `index` as the frame's passes
    /// take them: (cutoff, asset) nearest first, each asset once (a level
    /// whose mesh isn't there keeps drawing the one before: its cutoff is
    /// that one's), `LEVELS` at most (the nearest, and the last). One
    /// level that always draws for a mesh without levels.
    pub fn levels(&self, index: u32) -> Vec<(f32, u32)> {
        let lods = self.asset(index).map_or(&[][..], |a| a.lods.as_slice());
        let mut levels: Vec<(f32, u32)> = Vec::with_capacity(lods.len().max(1));
        for &(cutoff, asset) in lods {
            match levels.last_mut() {
                Some(last) if last.1 == asset => last.0 = cutoff,
                _ => levels.push((cutoff, asset)),
            }
        }
        if levels.is_empty() {
            levels.push((f32::MAX, index));
        }
        if levels.len() > LEVELS {
            let last = levels[levels.len() - 1];
            levels.truncate(LEVELS - 1);
            levels.push(last);
        }
        levels
    }

    /// The store as the frame's compute passes read it
    /// (`frame_compute.rs`): a family per sim mesh (its levels of detail;
    /// none for a mesh that is another's level) and an asset per mesh (the
    /// sim's by index, then the interface's). `first_only`: every family
    /// draws at its first level whatever the distance (tests that read
    /// bones); `eng_ForceLOD` likewise picks one level.
    pub fn tables(&self, first_only: bool) -> (Vec<FamilyRow>, Vec<AssetRow>) {
        const NONE: u32 = super::frame_compute::NONE;
        let n = self.assets.len();
        let mut families = vec![FamilyRow::zeroed(); n];
        let mut assets = vec![AssetRow { family: NONE, ..Default::default() }; n + self.interface_slots.len()];
        let mut is_level = vec![false; n];
        for (i, a) in self.assets.iter().enumerate() {
            for &(_, level) in a.as_ref().map_or(&[][..], |a| a.lods.as_slice()) {
                if level as usize != i && (level as usize) < n {
                    is_level[level as usize] = true;
                }
            }
        }
        for i in (0..n).filter(|&i| self.assets[i].is_some() && !is_level[i]) {
            let index = i as u32;
            let mut levels = self.levels(index);
            let past = if first_only || self.force_lod.is_some() { f32::MAX } else { levels[levels.len() - 1].0 };
            if first_only {
                levels = vec![(f32::MAX, index)];
            } else if let Some(forced) = self.force_lod {
                // The forced level, with the first to stand in while it
                // loads (never picked itself: nothing is that near).
                let level = levels[(forced as usize).min(levels.len() - 1)].1;
                levels = if level == index { vec![(f32::MAX, index)] } else { vec![(f32::MIN, index), (f32::MAX, level)] };
            }
            let row = &mut families[i];
            for (k, &(cutoff, asset)) in levels.iter().enumerate() {
                (row.cutoffs[k], row.assets[k]) = (cutoff, asset);
                if let Some(m) = self.ready(asset) {
                    assets[asset as usize] = m.row(index, k as u32);
                } else if let Some(a) = assets.get_mut(asset as usize) {
                    a.family = index;
                }
            }
            let skeleton = self.view().family_model(index);
            row.meta = [levels.len() as u32, skeleton.map_or(NONE, |m| m.pose_at), skeleton.map_or(0, |m| m.skeleton.len() as u32), 0];
            row.past = [past, 0.0, 0.0, 0.0];
        }
        for (k, slot) in self.interface_slots.iter().enumerate() {
            if let Slot::Ready(m) = slot {
                assets[n + k] = m.row(NONE, 0);
            }
        }
        (families, assets)
    }

    /// Where mesh `index` is in the asset table ([`Models::tables`]).
    pub fn asset_index(&self, index: u32) -> u32 {
        match index.checked_sub(INTERFACE_BASE) {
            Some(k) => self.assets.len() as u32 + k,
            None => index,
        }
    }

    /// Pose ops named these (family, clip) pairs for the first time: each
    /// clip is loaded and bound to the family's skeleton
    /// ([`Models::bind_pending`]).
    pub fn want_clips(&mut self, pairs: &[(u32, u32)]) {
        self.unbound.extend_from_slice(pairs);
    }

    /// Binds the (family, clip) pairs waiting whose clip and model are
    /// loaded by now, and sends what the pose store gained to the GPU.
    pub fn bind_pending(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let mut waiting = std::mem::take(&mut self.unbound);
        waiting.retain(|&(family, clip)| {
            self.request_clip(clip);
            let clip_ready = match self.clips.get(clip as usize) {
                Some(ClipSlot::Ready(c)) => c.clone(),
                // (Gone or failed: never bound.)
                Some(ClipSlot::Failed) | None => return false,
                _ => return true,
            };
            let Some(model) = self.view().family_model(family) else {
                // (Waits for the model, unless it never loads.)
                return !self.view().failed(family);
            };
            let binding = model.skeleton.bind(&clip_ready);
            if self.pose.clips.get(clip as usize).is_none_or(|&at| at == super::frame_compute::NONE) {
                self.pose.add_clip(clip, &clip_ready);
            }
            self.pose.add_binding(family, clip, &binding);
            self.bindings.insert((family, clip), binding.into());
            self.posing += 1;
            false
        });
        self.unbound = waiting;
        self.pose.flush(device, queue);
    }

    /// Files changed on disk (`--enable-disk-watch`; lowercase VFS paths):
    /// every model using one as its mesh or a texture, and every clip from
    /// one, loads again when next drawn (a model is a box until then).
    pub fn reload(&mut self, changed: &[String]) {
        // (A texture's `.bc7.dds` override counts as the texture.)
        let hit = |p: &str| {
            let p = crate::engine::vfs::normalise(p);
            !p.is_empty() && changed.iter().any(|c| *c == p || dds::bc7_sibling(&p).as_deref() == Some(c.as_str()))
        };
        for p in changed {
            self.shared.forget(p);
        }
        let uses = |a: &RenderAsset| {
            [a.mesh.as_str(), &a.albedo, &a.specteam, &a.normals].into_iter().chain(a.secondary.as_deref()).chain(a.lookup.as_deref()).any(hit)
        };
        let stale: Vec<u32> = (0..self.assets.len() as u32)
            .chain((0..self.interface_assets.len() as u32).map(|k| INTERFACE_BASE + k))
            .filter(|&i| self.asset(i).is_some_and(uses))
            .collect();
        for &i in &stale {
            if let Some(slot) = self.slot_mut(i)
                && matches!(slot, Slot::Ready(_) | Slot::Failed) {
                *slot = Slot::Idle;
            }
        }
        let stale_clips: Vec<u32> = (0..self.clip_paths.len() as u32).filter(|&c| hit(&self.clip_paths[c as usize])).collect();
        for &c in &stale_clips {
            if matches!(self.clips[c as usize], ClipSlot::Ready(_) | ClipSlot::Failed) {
                self.clips[c as usize] = ClipSlot::Idle(self.clip_paths[c as usize].clone());
            }
        }
        if !stale.is_empty() || !stale_clips.is_empty() {
            // (Their bindings are made again from the new files. A family
            // is stale with any of its levels: its skeleton may be one's.)
            let stale_family = |f: u32| stale.contains(&f) || self.asset(f).is_some_and(|a| a.lods.iter().any(|l| stale.contains(&l.1)));
            let again: Vec<(u32, u32)> = self.bindings.keys().copied().filter(|&(m, c)| stale_family(m) || stale_clips.contains(&c)).collect();
            for key in &again {
                self.bindings.remove(key);
                self.pose.bindings.remove(key);
            }
            for &c in &stale_clips {
                if let Some(at) = self.pose.clips.get_mut(c as usize) {
                    *at = super::frame_compute::NONE;
                }
            }
            self.pose.index_stale = true;
            self.unbound.extend(again);
            self.posing += 1;
            self.version += 1;
            tracing::info!(models = stale.len(), clips = stale_clips.len(), "disk watch: reloading models");
        }
    }

    /// Starts loading every level of detail of every known mesh (tests:
    /// LOD meshes otherwise load only when the camera needs them).
    #[allow(dead_code)]
    pub fn request_all_lods(&mut self) {
        let levels: Vec<u32> = self.assets.iter().flatten().flat_map(|a| a.lods.iter().map(|l| l.1)).collect();
        for l in levels {
            let _ = self.get(l);
        }
    }

    /// The texture detail in use (`set_mip_skip`).
    #[cfg(test)]
    pub fn mip_skip(&self) -> u32 {
        self.skip
    }

    /// `ren_MipSkipLevels`: every texture loads without its `skip` largest
    /// levels, as moho's do, so they never take GPU memory (a 2048 texture
    /// at 1 takes a quarter). A change loads every ready model's textures
    /// again, each drawn with its old ones until the new are in.
    pub fn set_mip_skip(&mut self, skip: u32) {
        if skip == self.skip {
            return;
        }
        self.skip = skip;
        self.shared.keep_skip(skip);
        let loaded: Vec<u32> = (0..self.slots.len() as u32).chain((0..self.interface_slots.len() as u32).map(|k| INTERFACE_BASE + k)).filter(|&i| matches!(self.slot(i), Some(Slot::Ready(_)))).collect();
        tracing::info!(skip, models = loaded.len(), "texture detail: reloading the drawn models' textures");
        for i in loaded {
            self.spawn_load(i, false);
        }
        // (A failed one may load at another detail: it's tried again.)
        for slot in self.slots.iter_mut().chain(&mut self.interface_slots) {
            if matches!(slot, Slot::Failed) {
                *slot = Slot::Idle;
            }
        }
        self.version += 1;
    }

    /// Loads every texture through `cache` from now on: a second head's
    /// models share it, so each texture is in GPU memory once.
    pub fn share_textures(&mut self, cache: super::texture_load::Cache) {
        self.shared = cache;
        self.share_all = true;
    }

    /// The texture cache shared with another head, if any.
    pub fn texture_share(&self) -> Option<super::texture_load::Cache> {
        self.share_all.then(|| self.shared.clone())
    }

    /// The model for mesh `index`, starting its load on first request.
    pub fn get(&mut self, index: u32) -> Option<&GpuModel> {
        match self.slot(index)? {
            Slot::Ready(_) => {}
            Slot::Idle => {
                if self.spawn_load(index, true) {
                    *self.slot_mut(index)? = Slot::Loading;
                }
                return None;
            }
            Slot::Loading | Slot::Failed => return None,
        }
        match self.slot(index)? {
            Slot::Ready(m) => Some(m),
            _ => None,
        }
    }

    /// Starts loading mesh `index` on a worker (`with_mesh`, else only its
    /// textures); false if it can't (no VFS or asset). The slot is left as
    /// it is.
    fn spawn_load(&self, index: u32, with_mesh: bool) -> bool {
        let (Some(vfs), Some(asset)) = (self.vfs.clone(), self.asset(index).cloned()) else { return false };
        // A far level of detail: the LOD0 mesh it belongs to.
        let base = self.assets.iter().enumerate().find_map(|(i, a)| a.as_ref().filter(|a| i as u32 != index && a.lods.iter().any(|l| l.1 == index)).map(|a| a.mesh.clone()));
        let (tx, bc, skip, gpu, shared, share_all) = (self.done_tx.clone(), self.bc, self.skip, self.gpu.clone(), self.shared.clone(), self.share_all);
        rayon::spawn(move || {
            let _ = tx.send(Done::Model(load(&gpu, &shared, share_all, &vfs, index, &asset, base.as_deref(), bc, skip, with_mesh)));
        });
        true
    }

    /// The model index of an interface mesh by its files and technique,
    /// registering it on first use (loaded like the sim's, when first
    /// drawn).
    pub fn interface_mesh(&mut self, mesh: &str, albedo: &str, shading: crate::engine::api::mesh::Shading) -> u32 {
        let key = (mesh.to_lowercase(), albedo.to_lowercase(), shading as u8);
        if let Some(&i) = self.interface_index.get(&key) {
            return i;
        }
        let i = INTERFACE_BASE + self.interface_assets.len() as u32;
        // The border round the map shades with its spec and normal maps,
        // named after its mesh (`map-border_squ_uef_lod0.scm` ->
        // `map-border_squ_uef_specteam.dds`).
        let named = |suffix: &str| match (shading, key.0.strip_suffix("_lod0.scm")) {
            (crate::engine::api::mesh::Shading::MapImager, Some(stem)) => format!("{stem}{suffix}"),
            _ => String::new(),
        };
        let (specteam, normals) = (named("_specteam.dds"), named("_normalsts.dds"));
        self.interface_assets.push(RenderAsset {
            technique: None,
            mesh: key.0.clone(),
            albedo: key.1.clone(),
            specteam,
            wreck: false,
            cutout: false,
            effect: false,
            build: None,
            secondary: None,
            lookup: None,
            normals,
            shading,
            scrolling: false,
            vertex_motion: Default::default(),
            sort_order: 0,
            lods: Vec::new(),
        });
        self.interface_slots.push(Slot::Idle);
        self.interface_index.insert(key, i);
        self.version += 1;
        i
    }

    fn asset(&self, index: u32) -> Option<&RenderAsset> {
        match index.checked_sub(INTERFACE_BASE) {
            Some(k) => self.interface_assets.get(k as usize),
            None => self.assets.get(index as usize)?.as_ref(),
        }
    }

    fn slot(&self, index: u32) -> Option<&Slot> {
        match index.checked_sub(INTERFACE_BASE) {
            Some(k) => self.interface_slots.get(k as usize),
            None => self.slots.get(index as usize),
        }
    }

    fn slot_mut(&mut self, index: u32) -> Option<&mut Slot> {
        match index.checked_sub(INTERFACE_BASE) {
            Some(k) => self.interface_slots.get_mut(k as usize),
            None => self.slots.get_mut(index as usize),
        }
    }

    /// The game's file system (from the first snapshot).
    pub fn vfs(&self) -> Option<&Arc<RwLock<Vfs>>> {
        self.vfs.as_ref()
    }

    /// Something is still loading (models or clips).
    #[allow(dead_code)]
    pub fn loading(&self) -> bool {
        self.slots.iter().chain(&self.interface_slots).any(|s| matches!(s, Slot::Loading)) || self.clips.iter().any(|c| matches!(c, ClipSlot::Loading))
    }

    /// Assets that failed to load, so far.
    #[allow(dead_code)]
    pub fn failures(&self) -> &[String] {
        &self.failures
    }

    /// Starts loading clip `index` if it isn't yet.
    pub fn request_clip(&mut self, index: u32) {
        let Some(slot) = self.clips.get_mut(index as usize) else { return };
        let ClipSlot::Idle(path) = slot else { return };
        let Some(vfs) = self.vfs.clone() else { return };
        let path = std::mem::take(path);
        *slot = ClipSlot::Loading;
        let tx = self.done_tx.clone();
        rayon::spawn(move || {
            let _s = rts_core_engine::prof_span!("load clip");
            let clip = vfs
                .read()
                .ok()
                .and_then(|v| v.read(&path).ok())
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, path.clone()))
                .and_then(|b| sca::read_clip(&b));
            let _ = tx.send(Done::Clip(index, clip));
        });
    }

    /// A read-only view of the store to share across threads (the store
    /// itself can't be: its loader channel): the particles' placing reads
    /// skeletons and clips through it.
    pub fn view(&self) -> ModelsView<'_> {
        ModelsView { force_lod: self.force_lod, assets: &self.assets, slots: &self.slots, interface_slots: &self.interface_slots, clips: &self.clips, bindings: &self.bindings }
    }

    /// The model for mesh `index` if it is loaded (no load request).
    pub fn ready(&self, index: u32) -> Option<&GpuModel> {
        match self.slot(index) {
            Some(Slot::Ready(m)) => Some(m),
            _ => None,
        }
    }

    /// Uploads finished loads (a few per frame).
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let _s = rts_core_engine::prof_span!("upload models");
        for _ in 0..UPLOADS_PER_FRAME {
            let l = match self.done_rx.try_recv() {
                Ok(Done::Model(l)) => l,
                Ok(Done::Clip(i, clip)) => {
                    self.posing += 1;
                    self.clips[i as usize] = match clip {
                        Ok(c) => ClipSlot::Ready(Arc::new(c)),
                        Err(e) => {
                            tracing::debug!("clip {i}: {e}");
                            self.failures.push(format!("clip {i}: {e}"));
                            ClipSlot::Failed
                        }
                    };
                    continue;
                }
                Err(_) => break,
            };
            let index = l.index;
            // Started before the Texture Detail changed: load it again.
            if l.skip != self.skip {
                if !self.spawn_load(index, l.mesh.is_some())
                    && let Some(slot) = self.slot_mut(index)
                {
                    *slot = Slot::Idle;
                }
                continue;
            }
            let asset = self.asset(index).cloned();
            let asset = asset.as_ref();
            let (wreck, cutout, effect) = asset.map_or((false, false, false), |a| (a.wreck, a.cutout, a.effect));
            let build = asset.and_then(|a| a.build);
            let Some(mesh) = l.mesh else {
                // New textures for a ready model.
                let (textures, secondary) = self.texture_groups(device, asset, build.is_some(), [l.albedo, l.specteam, l.normals, l.lookup], l.secondary);
                if let Some(Slot::Ready(m)) = self.slot_mut(index) {
                    (m.textures, m.secondary) = (textures, secondary);
                }
                continue;
            };
            let loaded = match mesh {
                Ok(mesh) if !mesh.indices.is_empty() => {
                    if index < INTERFACE_BASE {
                        let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
                        for p in &mesh.positions {
                            for k in 0..3 {
                                b[k] = b[k].min(p[k]);
                                b[k + 3] = b[k + 3].max(p[k]);
                            }
                        }
                        self.new_bounds.push((index, b));
                        if self.bounds.len() <= index as usize {
                            self.bounds.resize(index as usize + 1, None);
                        }
                        self.bounds[index as usize] = Some(b);
                    }
                    let verts: Vec<MeshVertex> = (0..mesh.positions.len())
                        .map(|v| MeshVertex {
                            position: mesh.positions[v],
                            normal: mesh.normals[v],
                            uv: mesh.uvs[v],
                            bone: mesh.bone[v] as u32,
                            tangent: mesh.tangents[v],
                            binormal: mesh.binormals[v],
                            uv1: mesh.uvs1[v],
                        })
                        .collect();
                    // Index buffers are copied in 4-byte units.
                    let mut indices = mesh.indices.clone();
                    if indices.len() % 2 == 1 {
                        indices.push(0);
                    }
                    let (textures, secondary) = self.texture_groups(device, asset, build.is_some(), [l.albedo, l.specteam, l.normals, l.lookup], l.secondary);
                    let (chunk, base_vertex, first_index) = self.geometry.push(device, queue, &verts, &indices);
                    let skeleton = Arc::new(rts_core_engine::render_pose::Skeleton::new(&mesh.bones));
                    Slot::Ready(GpuModel {
                        pose_at: self.pose.add_skeleton(&skeleton),
                        chunk,
                        base_vertex,
                        first_index,
                        index_count: mesh.indices.len() as u32,
                        textures,
                        wreck,
                        cutout,
                        effect,
                        build,
                        secondary,
                        shading: asset.map_or(Default::default(), |a| a.shading),
                        mod_technique: asset.and_then(|a| a.technique.as_deref()).and_then(|name| self.mod_shaders.id(name)),
                        technique: asset.and_then(|a| a.technique.clone()),
                        scrolling: asset.is_some_and(|a| a.scrolling),
                        vertex_motion: asset.map_or(Default::default(), |a| a.vertex_motion),
                        sort_order: asset.map_or(0, |a| a.sort_order),
                        radius: mesh.positions.iter().map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()).fold(0.0, f32::max),
                        skeleton,
                    })
                }
                Ok(_) => {
                    self.failures.push(format!("mesh {} (empty)", asset.map_or("?", |a| a.mesh.as_str())));
                    Slot::Failed
                }
                Err(e) => {
                    tracing::debug!("model {}: {e}", asset.map_or("?", |a| a.mesh.as_str()));
                    self.failures.push(format!("mesh {}: {e}", asset.map_or("?", |a| a.mesh.as_str())));
                    Slot::Failed
                }
            };
            if let Some(slot) = self.slot_mut(index) {
                *slot = loaded;
            }
            self.version += 1;
        }
        self.pose.flush(device, queue);
    }

    /// A loaded model's texture bind groups (and its build secondary's, if
    /// it has a build-in technique), fallbacks standing in for those that
    /// failed: `views` are its albedo, spec-team, normals and lookup.
    fn texture_groups(&mut self, device: &wgpu::Device, asset: Option<&RenderAsset>, build: bool, views: [Option<wgpu::TextureView>; 4], secondary: Option<wgpu::TextureView>) -> (wgpu::BindGroup, Option<wgpu::BindGroup>) {
        let name = asset.map_or("?", |a| a.mesh.as_str());
        let [albedo, spec, normals, lookup] = views;
        if albedo.is_none() {
            let path = asset.map_or("?", |a| a.albedo.as_str());
            tracing::warn!("model {name}: albedo {path} not found (white stand-in)");
            self.failures.push(format!("albedo {path}"));
        }
        let views = [
            albedo.unwrap_or_else(|| self.white.clone()),
            spec.unwrap_or_else(|| self.plain_spec.clone()),
            normals.unwrap_or_else(|| self.flat_normals.clone()),
            lookup.unwrap_or_else(|| self.plain_spec.clone()),
        ];
        let textures = texture_group(device, &self.layout, &self.sampler, &views, name);
        let secondary = build.then(|| {
            if secondary.is_none() {
                self.failures.push(format!("secondary {}", asset.and_then(|a| a.secondary.as_deref()).unwrap_or("?")));
            }
            let view = secondary.unwrap_or_else(|| self.white.clone());
            secondary_group(device, &self.secondary_layout, &self.sampler, &view, name)
        });
        (textures, secondary)
    }

    /// Starts drawing models from the frame's mesh data: the returned state
    /// tracks what the pass has bound. Call again after a pipeline of
    /// another layout (water, particles, the order lines) has been used in
    /// the pass, with group 0.
    pub fn begin<'a>(&'a self, data: super::frame_compute::MeshData<'a>) -> Bound<'a> {
        Bound { data, chunk: None, mesh: None, authored: None }
    }

    /// Binds what a draw of model `index` needs that the last draw in
    /// `bound` did not: its geometry's chunk, its textures, and group 2
    /// (the frame's lists, or the CPU's `authored` instances).
    fn bind<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, bound: &mut Bound<'a>, index: u32, authored: bool) -> Option<&'a GpuModel> {
        let m = self.ready(index)?;
        if bound.authored != Some(authored) {
            pass.set_bind_group(2, if authored { bound.data.authored } else { bound.data.lists }, &[]);
            bound.authored = Some(authored);
        }
        if bound.chunk != Some(m.chunk) {
            let c = &self.geometry.chunks[m.chunk as usize];
            pass.set_vertex_buffer(0, c.vertices.slice(..));
            pass.set_index_buffer(c.indices.slice(..), wgpu::IndexFormat::Uint16);
            bound.chunk = Some(m.chunk);
        }
        if bound.mesh != Some(index) {
            pass.set_bind_group(1, &m.textures, &[]);
            if let Some(s) = &m.secondary {
                pass.set_bind_group(3, s, &[]);
            }
            bound.mesh = Some(index);
        }
        self.draws.set(self.draws.get() + 1);
        Some(m)
    }

    /// Draws model `index`'s bucket of world view `view`'s mesh list `list`
    /// (pipeline already set): the instances the frame's compute passes
    /// listed for it, none if none.
    pub fn draw_bucket<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, bound: &mut Bound<'a>, index: u32, view: usize, list: usize) {
        if self.bind(pass, bound, index, false).is_some() {
            pass.draw_indexed_indirect(bound.data.args, bound.data.bucket(view, list, index));
        }
    }

    /// Draws the authored instances `range` (`FrameCompute::set_authored`)
    /// of model `index` (pipeline already set).
    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, bound: &mut Bound<'a>, index: u32, range: std::ops::Range<u32>) {
        if let Some(m) = self.bind(pass, bound, index, true) {
            pass.draw_indexed(m.first_index..m.first_index + m.index_count, m.base_vertex, range);
        }
    }
}

#[cfg(test)]
#[path = "shader_lab.rs"]
mod shader_lab;

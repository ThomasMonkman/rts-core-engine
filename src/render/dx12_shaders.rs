//! DX12 shaders compiled when the Windows package is built, so a DX12
//! device skips DXC as it makes each pipeline: on an RTX 2080 Ti the
//! renderer is ready 0.9 s after launch (as on Vulkan), not 3.4-3.6 s.
//!
//! wgpu's DX12 backend writes each pipeline stage as HLSL with naga, from
//! the module, the entry point, the pipeline layout's registers (its
//! `naga_options`), the pipeline's constants and, for a vertex stage, the
//! fragment stage it feeds, then compiles it with DXC. [`stage_hlsl`]
//! writes the same HLSL: [`naga_options`] is wgpu-hal 29.0.3's
//! `create_pipeline_layout` register assignment (every binding in space 0,
//! one register range per kind running across the groups in order;
//! samplers through the per-group index buffer in space 255 and the
//! sampler heap; the special constants, first vertex / first instance /
//! workgroups, at the next `b` register). A pipeline layout's root signature
//! is wgpu's either way, made from the layout alone, as are the special
//! constants it sets for a draw (wgpu's indirect call validation writes them
//! for an indirect one: the mesh lists depend on its first instance), so
//! DXIL compiled from that HLSL fits it exactly as a runtime compile does.
//!
//! - `--precompile-dx12-shaders` ([`precompile`]) makes every pipeline the
//!   renderer makes on wgpu's noop device, recording each stage's HLSL,
//!   compiles each with the DXC release's `dxc.exe` as wgpu would (`-HV
//!   2018 -no-warnings -Ges`, optimised), with its source and debug info
//!   embedded (`-Zi -Qembed_debug`: a PIX capture shows the HLSL), and
//!   packs them into `dx12-shaders.bin` (`hardware::DX12_SHADERS_FILE`),
//!   each keyed by a hash of its HLSL, entry point and target, with a
//!   checksum (a damaged copy compiles at run time).
//! - At run time, on a DX12 device given the set (`hardware::graphics`:
//!   DXC beside the program, no `WGPU_DEBUG`, no
//!   `RTS_DX12_SHADERS=compile`), [`render_pipeline`] / [`compute_pipeline`]
//!   write each stage's HLSL again and, when every stage's hash is in the
//!   set, make the pipeline from passthrough modules
//!   (`Features::PASSTHROUGH_SHADERS`, the descriptor's `dxil`). Otherwise
//!   (a mod's shaders, a shader the set predates) wgpu compiles it as
//!   before, logged. So a stale set is never used.
//! - Every module, bind group layout and pipeline layout is made through
//!   `render::shader_module` / `bind_group_layout` / `pipeline_layout`,
//!   which note their sources here for a tracked device (nothing for any
//!   other: Vulkan, Metal, DX12 without a set).
//!
//! The set is for shader model 6.0 ([`SHADER_MODEL`]), and wgpu is capped
//! there while a set is beside the program (`hardware::instance`): every
//! adapter wgpu offers with DXC runs 6.0, so one set fits every one, and
//! the engine needs nothing later models add.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use wgpu::naga;
use wgpu::naga::back::hlsl;

/// The shader model the set is compiled for: the lowest DXC targets, which
/// every DX12 adapter wgpu offers with DXC runs.
pub const SHADER_MODEL: hlsl::ShaderModel = hlsl::ShaderModel::V6_0;
/// [`SHADER_MODEL`]'s minor version, as the set's header has it.
const SHADER_MODEL_MINOR: u32 = 0;

/// DXC's arguments past the source, entry point and target: wgpu-hal
/// 29.0.3's `compile_dxc` (HLSL 2018, no warnings, strict; no `-O`: DXC's
/// `-O3`), then the source and debug info embedded in the DXIL.
#[cfg_attr(not(windows), allow(dead_code))]
pub const DXC_ARGS: &[&str] = &["-HV", "2018", "-no-warnings", "-Ges", "-Zi", "-Qembed_debug"];

/// One stage of a pipeline as DXC compiles it.
#[derive(Clone, Debug)]
pub struct Shader {
    /// The module's label (`render::shader_label`).
    pub label: String,
    /// The entry point's WGSL name.
    pub wgsl_entry: String,
    /// The entry point's HLSL name (naga's; DXC's `-E`).
    pub entry: String,
    /// DXC's target (`-T`): `vs_6_0`, `ps_6_0`, `cs_6_0`.
    pub profile: String,
    pub hlsl: Arc<str>,
    /// [`key`] of the three above.
    pub key: u128,
}

/// What identifies a compiled shader: its HLSL, entry point and target.
pub fn key(profile: &str, entry: &str, hlsl: &str) -> u128 {
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    for part in [profile, entry, hlsl] {
        h.update(part.as_bytes());
        h.update(&[0]);
    }
    h.digest128()
}

/// A WGSL module's source, parsed when a pipeline first needs it.
struct Source {
    label: String,
    wgsl: String,
    parsed: OnceLock<Result<(naga::Module, naga::valid::ModuleInfo), String>>,
}

impl Source {
    fn parsed(&self) -> Result<&(naga::Module, naga::valid::ModuleInfo), String> {
        self.parsed
            .get_or_init(|| {
                let module = naga::front::wgsl::parse_str(&self.wgsl).map_err(|e| e.emit_to_string(&self.wgsl))?;
                let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).map_err(|e| e.emit_to_string(&self.wgsl))?;
                Ok((module, info))
            })
            .as_ref()
            .map_err(|e| format!("{}: {e}", self.label))
    }
}

/// A bind group layout's entries; a pipeline layout's groups (`None`: an
/// empty one, which wgpu leaves out).
type Entries = Arc<[wgpu::BindGroupLayoutEntry]>;
type Layout = Arc<[Option<Entries>]>;

/// A loaded set, and what a device took from it.
struct Set {
    data: Vec<u8>,
    /// Key to the blob's place in `data` and its checksum.
    blobs: HashMap<u128, (std::ops::Range<usize>, u64)>,
    /// The passthrough modules made, by key (a stage many pipelines share
    /// is one module).
    modules: Mutex<HashMap<u128, wgpu::ShaderModule>>,
    precompiled: AtomicU32,
    compiled: AtomicU32,
    /// Time spent writing HLSL to look the stages up.
    check_ns: AtomicU64,
}

/// Where a tracked device's pipelines take their DX12 shaders from.
enum Job {
    /// The set, where it has them (the game on DX12).
    Use(Set),
    /// Nowhere: each stage's HLSL is recorded (`--precompile-dx12-shaders`,
    /// on the noop device).
    Record(Mutex<Vec<Result<Shader, String>>>),
}

struct Tracked {
    device: u64,
    job: Job,
    modules: Mutex<HashMap<u64, Arc<Source>>>,
    bind_group_layouts: Mutex<HashMap<u64, Entries>>,
    pipeline_layouts: Mutex<HashMap<u64, Layout>>,
    /// The stages written so far, by what they were written from.
    written: Mutex<HashMap<u64, Result<Shader, String>>>,
}

/// The tracked devices (in practice one: the game's).
static TRACKED: Mutex<Vec<Arc<Tracked>>> = Mutex::new(Vec::new());
/// Whether any device is tracked: everything else does nothing more than
/// read this.
static ANY: AtomicBool = AtomicBool::new(false);

/// A wgpu object's identity (wgpu's `Hash` for its objects is the object's,
/// not its contents'). A dropped object's may come back for a new one,
/// which is noted afresh as it's made.
fn id<T: Hash>(object: &T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    object.hash(&mut h);
    h.finish()
}

/// A device's identity, when it is one that can be tracked: DX12 (the
/// game's) or the noop device (recording). wgpu's ids are unique within an
/// instance (the game has one); the backend keeps any other device (a
/// test's Metal or Vulkan one, in the same process) out.
fn device_id(device: &wgpu::Device) -> Option<u64> {
    // SAFETY: the hal device is only asked for, to tell the backend.
    let noop = unsafe { device.as_hal::<wgpu::hal::api::Noop>() }.is_some();
    #[cfg(windows)]
    // SAFETY: as above.
    let dx12 = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }.is_some();
    #[cfg(not(windows))]
    let dx12 = false;
    (noop || dx12).then(|| id(device))
}

fn tracked(device: &wgpu::Device) -> Option<Arc<Tracked>> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    let device = device_id(device)?;
    TRACKED.lock().expect("tracked devices").iter().find(|t| t.device == device).cloned()
}

fn track(device: &wgpu::Device, job: Job) {
    let tracked = Arc::new(Tracked { device: device_id(device).expect("a DX12 or noop device"), job, modules: Default::default(), bind_group_layouts: Default::default(), pipeline_layouts: Default::default(), written: Default::default() });
    let mut all = TRACKED.lock().expect("tracked devices");
    all.retain(|t| t.device != tracked.device);
    all.push(tracked);
    ANY.store(true, Ordering::Release);
}

/// `device` takes its pipelines' shaders from the set in `path`, where it
/// has them. `Err`: the file isn't a set this program can use (the device
/// compiles every shader, as without one).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn use_set(device: &wgpu::Device, path: &std::path::Path) -> Result<usize, String> {
    use_bytes(device, std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)
}

/// [`use_set`] from the set's bytes.
fn use_bytes(device: &wgpu::Device, data: Vec<u8>) -> Result<usize, String> {
    let blobs = read_set(&data)?;
    let count = blobs.len();
    track(device, Job::Use(Set { data, blobs, modules: Default::default(), precompiled: AtomicU32::new(0), compiled: AtomicU32::new(0), check_ns: AtomicU64::new(0) }));
    Ok(count)
}

/// Stops tracking `device` (a test's device, before the next).
#[cfg(test)]
fn untrack(device: &wgpu::Device) {
    let device = device_id(device).expect("a noop device");
    TRACKED.lock().expect("tracked devices").retain(|t| t.device != device);
}

/// The stages `device`'s pipelines took from the set and the ones compiled
/// at run time, and the milliseconds spent checking (`None`: the device
/// doesn't use a set).
pub fn summary(device: &wgpu::Device) -> Option<(u32, u32, f64)> {
    let tracked = tracked(device)?;
    let Job::Use(set) = &tracked.job else { return None };
    Some((set.precompiled.load(Ordering::Relaxed), set.compiled.load(Ordering::Relaxed), set.check_ns.load(Ordering::Relaxed) as f64 / 1e6))
}

/// Notes a WGSL module's source (`render::shader_module`).
pub fn note_module(device: &wgpu::Device, module: &wgpu::ShaderModule, label: &str, wgsl: &str) {
    if let Some(t) = tracked(device) {
        let source = Arc::new(Source { label: label.to_owned(), wgsl: wgsl.to_owned(), parsed: OnceLock::new() });
        t.modules.lock().expect("modules").insert(id(module), source);
    }
}

/// Notes a bind group layout's entries (`render::bind_group_layout`).
pub fn note_bind_group_layout(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, entries: &[wgpu::BindGroupLayoutEntry]) {
    if let Some(t) = tracked(device) {
        // (In binding order, as wgpu keeps them.)
        let mut entries = entries.to_vec();
        entries.sort_by_key(|e| e.binding);
        t.bind_group_layouts.lock().expect("bind group layouts").insert(id(layout), entries.into());
    }
}

/// Notes a pipeline layout's groups (`render::pipeline_layout`). One with
/// immediates, or a group not noted, isn't: its pipelines compile at run
/// time.
pub fn note_pipeline_layout(device: &wgpu::Device, layout: &wgpu::PipelineLayout, desc: &wgpu::PipelineLayoutDescriptor) {
    let Some(t) = tracked(device) else { return };
    if desc.immediate_size != 0 {
        return;
    }
    let groups = {
        let known = t.bind_group_layouts.lock().expect("bind group layouts");
        desc.bind_group_layouts
            .iter()
            .map(|g| match g {
                None => Some(None),
                Some(g) => known.get(&id(*g)).map(|e| (!e.is_empty()).then(|| e.clone())),
            })
            .collect::<Option<Vec<_>>>()
    };
    if let Some(groups) = groups {
        t.pipeline_layouts.lock().expect("pipeline layouts").insert(id(layout), groups.into());
    }
}

/// The HLSL options wgpu-hal 29.0.3's DX12 backend writes a pipeline
/// layout's stages with (`Device::create_pipeline_layout`'s
/// `naga_options`, as wgpu-core calls it: no immediates, the special
/// constants on). `None` for what it doesn't cover (storage buffers with a
/// dynamic offset, binding arrays, external textures, acceleration
/// structures: nothing of ours uses them): such a layout's pipelines
/// compile at run time.
fn naga_options(layout: &[Option<Entries>]) -> Option<hlsl::Options> {
    use wgpu::{BindingType, BufferBindingType};
    let mut binding_map = hlsl::BindingMap::default();
    let mut sampler_buffer_binding_map = hlsl::SamplerIndexBufferBindingMap::default();
    let (mut cbv, mut srv, mut uav) = (hlsl::BindTarget::default(), hlsl::BindTarget::default(), hlsl::BindTarget::default());
    for (group, entries) in layout.iter().enumerate() {
        let Some(entries) = entries else { continue };
        let group = group as u32;
        // The views' descriptor table: a register each, by kind.
        for entry in entries.iter() {
            if entry.count.is_some() {
                return None;
            }
            let target = match entry.ty {
                BindingType::Sampler(_) | BindingType::Buffer { ty: BufferBindingType::Uniform, has_dynamic_offset: true, .. } => continue,
                BindingType::Buffer { has_dynamic_offset: true, .. } => return None,
                BindingType::Buffer { ty: BufferBindingType::Uniform, .. } => &mut cbv,
                BindingType::Buffer { ty: BufferBindingType::Storage { read_only: true }, .. } | BindingType::Texture { .. } => &mut srv,
                BindingType::Buffer { ty: BufferBindingType::Storage { read_only: false }, .. } | BindingType::StorageTexture { .. } => &mut uav,
                BindingType::ExternalTexture | BindingType::AccelerationStructure { .. } => return None,
            };
            binding_map.insert(naga::ResourceBinding { group, binding: entry.binding }, *target);
            target.register += 1;
        }
        // Samplers: their index in the group, read from the group's index
        // buffer (the next SRV) into the sampler heap.
        let mut samplers = 0;
        for entry in entries.iter().filter(|e| matches!(e.ty, BindingType::Sampler(_))) {
            binding_map.insert(naga::ResourceBinding { group, binding: entry.binding }, hlsl::BindTarget { space: 255, register: samplers, ..Default::default() });
            samplers += 1;
        }
        if samplers != 0 {
            sampler_buffer_binding_map.insert(hlsl::SamplerIndexBufferKey { group }, srv);
            srv.register += 1;
        }
        // Uniform buffers with a dynamic offset: a root CBV each.
        for entry in entries.iter().filter(|e| matches!(e.ty, BindingType::Buffer { ty: BufferBindingType::Uniform, has_dynamic_offset: true, .. })) {
            binding_map.insert(naga::ResourceBinding { group, binding: entry.binding }, hlsl::BindTarget { restrict_indexing: true, ..cbv });
            cbv.register += 1;
        }
    }
    Some(hlsl::Options {
        shader_model: SHADER_MODEL,
        binding_map,
        fake_missing_bindings: false,
        special_constants_binding: Some(cbv),
        immediates_target: None,
        sampler_heap_target: hlsl::SamplerHeapBindTargets {
            standard_samplers: hlsl::BindTarget { space: 0, register: 0, ..Default::default() },
            comparison_samplers: hlsl::BindTarget { space: 0, register: 2048, ..Default::default() },
        },
        sampler_buffer_binding_map,
        dynamic_storage_buffer_offsets_targets: Default::default(),
        external_texture_binding_map: Default::default(),
        zero_initialize_workgroup_memory: true,
        restrict_indexing: true,
        force_loop_bounding: true,
        ray_query_initialization_tracking: true,
    })
}

/// A stage's entry point: the one named, else the module's only one for
/// the stage (as wgpu finds it).
fn entry_point<'a>(module: &'a naga::Module, stage: naga::ShaderStage, named: Option<&'a str>) -> Result<&'a str, String> {
    if let Some(named) = named {
        return Ok(named);
    }
    let mut of_stage = module.entry_points.iter().filter(|e| e.stage == stage);
    match (of_stage.next(), of_stage.next()) {
        (Some(only), None) => Ok(&only.name),
        _ => Err(format!("no single {stage:?} entry point")),
    }
}

/// A pipeline stage as wgpu-hal's DX12 backend writes it for DXC
/// (`Device::load_shader`): `fragment`, a vertex stage's fragment stage.
#[allow(clippy::too_many_arguments)]
fn stage_hlsl(options: &hlsl::Options, source: &Source, stage: naga::ShaderStage, entry: Option<&str>, constants: &[(&str, f64)], zero_initialize_workgroup_memory: bool, fragment: Option<(&Source, Option<&str>)>) -> Result<Shader, String> {
    let (module, info) = source.parsed()?;
    let wgsl_entry = entry_point(module, stage, entry)?;
    let fragment = match fragment {
        Some((source, entry)) => {
            let module = &source.parsed()?.0;
            let entry = entry_point(module, naga::ShaderStage::Fragment, entry)?;
            Some(hlsl::FragmentEntryPoint::new(module, entry).ok_or_else(|| format!("{}: no fragment entry point {entry}", source.label))?)
        }
        None => None,
    };
    let mut overrides = naga::back::PipelineConstants::default();
    for (name, value) in constants {
        overrides.insert((*name).to_owned(), *value);
    }
    let (module, info) = naga::back::pipeline_constants::process_overrides(module, info, Some((stage, wgsl_entry)), &overrides).map_err(|e| format!("{} {wgsl_entry}: {e}", source.label))?;
    let mut changed;
    let options = if zero_initialize_workgroup_memory == options.zero_initialize_workgroup_memory {
        options
    } else {
        changed = options.clone();
        changed.zero_initialize_workgroup_memory = zero_initialize_workgroup_memory;
        &changed
    };
    let pipeline = hlsl::PipelineOptions { entry_point: Some((stage, wgsl_entry.to_owned())) };
    let mut hlsl = String::new();
    let mut reflection = hlsl::Writer::new(&mut hlsl, options, &pipeline).write(&module, &info, fragment.as_ref()).map_err(|e| format!("{} {wgsl_entry}: {e}", source.label))?;
    let entry = match reflection.entry_point_names.pop() {
        Some(Ok(name)) if reflection.entry_point_names.is_empty() => name,
        other => return Err(format!("{} {wgsl_entry}: {other:?}", source.label)),
    };
    let profile = format!("{}_{}", stage.to_hlsl_str(), SHADER_MODEL.to_str());
    Ok(Shader { label: source.label.clone(), wgsl_entry: wgsl_entry.to_owned(), key: key(&profile, &entry, &hlsl), entry, profile, hlsl: hlsl.into() })
}

impl Tracked {
    fn module(&self, module: &wgpu::ShaderModule) -> Result<Arc<Source>, String> {
        self.modules.lock().expect("modules").get(&id(module)).cloned().ok_or_else(|| "a module not made by render::shader_module".into())
    }

    fn options(&self, layout: Option<&wgpu::PipelineLayout>) -> Result<hlsl::Options, String> {
        let layout = layout.ok_or("no explicit pipeline layout")?;
        let groups = self.pipeline_layouts.lock().expect("pipeline layouts").get(&id(layout)).cloned().ok_or("a pipeline layout not made by render::pipeline_layout")?;
        naga_options(&groups).ok_or_else(|| "a layout with dynamic storage offsets, binding arrays or external textures".into())
    }

    /// [`stage_hlsl`] for a stage of a pipeline over `layout`, written once
    /// per distinct stage (pipelines share them: the models' `vs_mesh` feeds
    /// a dozen).
    fn shader(&self, layout: Option<&wgpu::PipelineLayout>, module: &wgpu::ShaderModule, stage: naga::ShaderStage, entry: Option<&str>, compile: &wgpu::PipelineCompilationOptions, fragment: Option<(&wgpu::ShaderModule, Option<&str>)>) -> Result<Shader, String> {
        let layout = layout.ok_or("no explicit pipeline layout")?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (id(layout), id(module), stage, entry, compile.zero_initialize_workgroup_memory, fragment.map(|(m, e)| (id(m), e))).hash(&mut h);
        for (name, value) in compile.constants {
            (name, value.to_bits()).hash(&mut h);
        }
        let input = h.finish();
        if let Some(done) = self.written.lock().expect("written").get(&input) {
            return done.clone();
        }
        let written = (|| {
            let options = self.options(Some(layout))?;
            let source = self.module(module)?;
            let fragment = fragment.map(|(m, e)| self.module(m).map(|source| (source, e))).transpose()?;
            stage_hlsl(&options, &source, stage, entry, compile.constants, compile.zero_initialize_workgroup_memory, fragment.as_ref().map(|(s, e)| (&**s, *e)))
        })();
        self.written.lock().expect("written").insert(input, written.clone());
        written
    }

    fn render_shaders(&self, desc: &wgpu::RenderPipelineDescriptor) -> Result<Vec<Shader>, String> {
        let fragment = desc.fragment.as_ref();
        let mut shaders = vec![self.shader(desc.layout, desc.vertex.module, naga::ShaderStage::Vertex, desc.vertex.entry_point, &desc.vertex.compilation_options, fragment.map(|f| (f.module, f.entry_point)))?];
        if let Some(f) = fragment {
            shaders.push(self.shader(desc.layout, f.module, naga::ShaderStage::Fragment, f.entry_point, &f.compilation_options, None)?);
        }
        Ok(shaders)
    }

    fn compute_shaders(&self, desc: &wgpu::ComputePipelineDescriptor) -> Result<Vec<Shader>, String> {
        Ok(vec![self.shader(desc.layout, desc.module, naga::ShaderStage::Compute, desc.entry_point, &desc.compilation_options, None)?])
    }

    /// The passthrough modules for `shaders` from the set (`None`: not all
    /// of them are in it), counted; recorded, when recording.
    fn take(&self, device: &wgpu::Device, label: Option<&str>, stages: usize, shaders: Result<Vec<Shader>, String>, started: std::time::Instant) -> Option<Vec<wgpu::ShaderModule>> {
        match &self.job {
            Job::Record(list) => {
                let mut list = list.lock().expect("recorded");
                match shaders {
                    Ok(shaders) => list.extend(shaders.into_iter().map(Ok)),
                    Err(e) => list.push(Err(format!("{}: {e}", label.unwrap_or("?")))),
                }
                None
            }
            Job::Use(set) => {
                let modules = shaders.and_then(|shaders| shaders.iter().map(|s| set.module(device, s)).collect::<Result<Vec<_>, _>>());
                set.check_ns.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                match modules {
                    Ok(modules) => {
                        set.precompiled.fetch_add(stages as u32, Ordering::Relaxed);
                        Some(modules)
                    }
                    Err(why) => {
                        set.compiled.fetch_add(stages as u32, Ordering::Relaxed);
                        tracing::info!(target: "graphics", pipeline = label.unwrap_or("?"), why, "DX12 shaders compiled at run time: no precompiled match");
                        None
                    }
                }
            }
        }
    }
}

impl Set {
    /// The passthrough module for `shader`, when the set has it, whole.
    fn module(&self, device: &wgpu::Device, shader: &Shader) -> Result<wgpu::ShaderModule, String> {
        let mut modules = self.modules.lock().expect("modules");
        if let Some(module) = modules.get(&shader.key) {
            return Ok(module.clone());
        }
        let (at, check) = self.blobs.get(&shader.key).ok_or_else(|| format!("{} {} isn't in the set", shader.label, shader.wgsl_entry))?;
        let blob = &self.data[at.clone()];
        if xxhash_rust::xxh3::xxh3_64(blob) != *check {
            return Err(format!("{} {}: the set's copy is damaged", shader.label, shader.wgsl_entry));
        }
        let label = format!("{}.{}", shader.label, shader.wgsl_entry);
        // SAFETY: the DXIL is DXC's compile of the HLSL wgpu would write for
        // this stage of this pipeline (`shader.key` is a hash of exactly
        // that HLSL): the same entry point, inputs, outputs and registers,
        // so it fits the pipeline layout's root signature as wgpu's own
        // compile does.
        let module = unsafe { device.create_shader_module_passthrough(wgpu::ShaderModuleDescriptorPassthrough { label: Some(&label), dxil: Some(std::borrow::Cow::Borrowed(blob)), ..Default::default() }) };
        modules.insert(shader.key, module.clone());
        Ok(module)
    }
}

/// A render pipeline made from the set's shaders (`None`: `device` doesn't
/// use a set, or it hasn't all of the pipeline's: make it as usual).
pub fn render_pipeline(device: &wgpu::Device, desc: &wgpu::RenderPipelineDescriptor) -> Option<wgpu::RenderPipeline> {
    let tracked = tracked(device)?;
    let started = std::time::Instant::now();
    let stages = 1 + desc.fragment.is_some() as usize;
    let shaders = tracked.render_shaders(desc);
    let entries: Vec<String> = shaders.as_ref().map(|s| s.iter().map(|s| s.wgsl_entry.clone()).collect()).unwrap_or_default();
    let modules = tracked.take(device, desc.label, stages, shaders, started)?;
    let mut desc = desc.clone();
    // (Passthrough modules name their entry point; DX12 doesn't read it.)
    desc.vertex.module = &modules[0];
    desc.vertex.entry_point = Some(&entries[0]);
    if let Some(fragment) = desc.fragment.as_mut() {
        fragment.module = &modules[1];
        fragment.entry_point = Some(&entries[1]);
    }
    Some(device.create_render_pipeline(&desc))
}

/// A compute pipeline made from the set's shader ([`render_pipeline`]).
pub fn compute_pipeline(device: &wgpu::Device, desc: &wgpu::ComputePipelineDescriptor) -> Option<wgpu::ComputePipeline> {
    let tracked = tracked(device)?;
    let started = std::time::Instant::now();
    let shaders = tracked.compute_shaders(desc);
    let entry = shaders.as_ref().map(|s| s[0].wgsl_entry.clone()).unwrap_or_default();
    let modules = tracked.take(device, desc.label, 1, shaders, started)?;
    let mut desc = desc.clone();
    desc.module = &modules[0];
    desc.entry_point = Some(&entry);
    Some(device.create_compute_pipeline(&desc))
}

/// The set's blobs by key, from its bytes (`hardware::DX12_SHADERS_MAGIC`,
/// the shader model, the count; then each blob's key (16 bytes), offset
/// and length (`u32`s) and XXH3-64 checksum, all little-endian; then the
/// blobs).
fn read_set(data: &[u8]) -> Result<HashMap<u128, (std::ops::Range<usize>, u64)>, String> {
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")) as usize).ok_or("cut short");
    if data.get(..8) != Some(&rts_core_engine::hardware::DX12_SHADERS_MAGIC[..]) {
        return Err("not a DX12 shader set".into());
    }
    if word(8)? as u32 != SHADER_MODEL_MINOR {
        return Err(format!("a set for shader model 6.{}, not 6.{SHADER_MODEL_MINOR}", word(8)?));
    }
    let count = word(12)?;
    let mut blobs = HashMap::with_capacity(count);
    for i in 0..count {
        let at = 16 + i * INDEX_ENTRY;
        let key = u128::from_le_bytes(data.get(at..at + 16).ok_or("cut short")?.try_into().expect("16 bytes"));
        let (offset, len) = (word(at + 16)?, word(at + 20)?);
        let check = u64::from_le_bytes(data.get(at + 24..at + 32).ok_or("cut short")?.try_into().expect("8 bytes"));
        if offset.checked_add(len).is_none_or(|end| end > data.len()) {
            return Err("a blob past the end".into());
        }
        blobs.insert(key, (offset..offset + len, check));
    }
    Ok(blobs)
}

/// The bytes of a blob's index entry.
const INDEX_ENTRY: usize = 32;

/// A set's bytes for `blobs` (key, DXIL), as [`read_set`] reads them.
fn write_set(blobs: &[(u128, Vec<u8>)]) -> Vec<u8> {
    let mut out = rts_core_engine::hardware::DX12_SHADERS_MAGIC.to_vec();
    out.extend(SHADER_MODEL_MINOR.to_le_bytes());
    out.extend((blobs.len() as u32).to_le_bytes());
    let mut offset = 16 + blobs.len() * INDEX_ENTRY;
    for (key, blob) in blobs {
        out.extend(key.to_le_bytes());
        out.extend((offset as u32).to_le_bytes());
        out.extend((blob.len() as u32).to_le_bytes());
        out.extend(xxhash_rust::xxh3::xxh3_64(blob).to_le_bytes());
        offset += blob.len();
    }
    for (_, blob) in blobs {
        out.extend(blob);
    }
    out
}

/// Every stage of every pipeline the renderer makes at start-up, as HLSL
/// for DX12 (one per key, in key order): the renderer made on wgpu's noop
/// device, as the game makes it on Windows (a plain `Bgra8Unorm` surface).
pub fn record_every_stage() -> Result<Vec<Shader>, String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::NOOP,
        backend_options: wgpu::BackendOptions { noop: wgpu::NoopBackendOptions { enable: true }, ..Default::default() },
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).map_err(|e| format!("no noop adapter: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("DX12 shader recording"),
        required_features: super::required_features(&adapter),
        required_limits: super::required_limits(&adapter),
        ..Default::default()
    }))
    .map_err(|e| format!("no noop device: {e}"))?;
    track(&device, Job::Record(Mutex::new(Vec::new())));
    let format = wgpu::TextureFormat::Bgra8Unorm;
    let scene = super::scene::Scene::new(&device, &queue, format, 1280, 720);
    let mut ui = super::ui::UiRenderer::new(&device, format, &super::ui::target_view_formats(format));
    ui.set_table_layout(&device, scene.compute.icon_layout());
    let tracked = tracked(&device).expect("tracked above");
    let Job::Record(list) = &tracked.job else { unreachable!("recording") };
    let recorded = std::mem::take(&mut *list.lock().expect("recorded"));
    let device_id = id(&device);
    TRACKED.lock().expect("tracked devices").retain(|t| t.device != device_id);
    // (A pipeline whose stages can't be written would compile at run time
    // in every game: fix that rather than ship without it.)
    let failed: Vec<String> = recorded.iter().filter_map(|r| r.as_ref().err().cloned()).collect();
    if !failed.is_empty() {
        return Err(format!("pipelines whose DX12 shaders can't be written as HLSL:\n{}", failed.join("\n")));
    }
    let mut shaders: Vec<Shader> = recorded.into_iter().map(|r| r.expect("checked")).collect();
    shaders.sort_by_key(|s| s.key);
    shaders.dedup_by_key(|s| s.key);
    Ok(shaders)
}

/// `--precompile-dx12-shaders`: compiles every stage ([`record_every_stage`])
/// with `dxc` (the DXC release's `dxc.exe`) into the set `out`, writing
/// the HLSL into `<out>.hlsl/` beside it first (kept, to look at). DXC
/// runs in that folder on file names alone, so the debug info names no
/// folder of the building machine. What it did, or why it failed.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn precompile(dxc: &std::path::Path, out: &std::path::Path) -> Result<String, String> {
    use rayon::prelude::*;
    let started = std::time::Instant::now();
    let shaders = record_every_stage()?;
    let work = out.with_extension("hlsl");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let compiled: Vec<Result<(u128, Vec<u8>), String>> = shaders
        .par_iter()
        .map(|s| {
            let name = format!("{}.{}.{:08x}", s.label, s.wgsl_entry, s.key as u32);
            let (source, dxil) = (format!("{name}.hlsl"), format!("{name}.dxil"));
            std::fs::write(work.join(&source), s.hlsl.as_bytes()).map_err(|e| format!("{source}: {e}"))?;
            let run = std::process::Command::new(dxc)
                .current_dir(&work)
                .arg(&source)
                .args(["-E", &s.entry, "-T", &s.profile])
                .args(DXC_ARGS)
                .args(["-Fo", &dxil])
                .output()
                .map_err(|e| format!("{}: {e}", dxc.display()))?;
            if !run.status.success() {
                return Err(format!("{source}: {}", String::from_utf8_lossy(&run.stderr).trim()));
            }
            let blob = std::fs::read(work.join(&dxil)).map_err(|e| format!("{dxil}: {e}"))?;
            Ok((s.key, blob))
        })
        .collect();
    let failed: Vec<&String> = compiled.iter().filter_map(|r| r.as_ref().err()).collect();
    if !failed.is_empty() {
        return Err(format!("{} of {} shaders failed:\n{}", failed.len(), shaders.len(), failed.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")));
    }
    let blobs: Vec<(u128, Vec<u8>)> = compiled.into_iter().map(|r| r.expect("checked")).collect();
    let set = write_set(&blobs);
    std::fs::write(out, &set).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(format!("{} shaders ({} bytes) into {} in {:.1} s", blobs.len(), set.len(), out.display(), started.elapsed().as_secs_f64()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test's noop device at a time: each is its own instance's, and
    /// wgpu's ids are only unique within an instance.
    static NOOP_DEVICES: Mutex<()> = Mutex::new(());

    fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
        wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None }
    }

    fn texture() -> wgpu::BindingType {
        wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }
    }

    fn buffer(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
        wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None }
    }

    /// wgpu-hal 29.0.3's register assignment: space 0, each kind's
    /// registers running on across the groups, a group's sampler index
    /// buffer the SRV after its views, the special constants the next CBV.
    #[test]
    fn registers_run_on_across_the_groups_as_wgpu_hal_assigns_them() {
        use wgpu::BufferBindingType::*;
        let g0: Entries = vec![entry(0, buffer(Uniform)), entry(1, texture()), entry(2, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)), entry(3, buffer(Storage { read_only: true }))].into();
        let g2: Entries = vec![entry(0, buffer(Storage { read_only: false })), entry(1, texture()), entry(2, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison)), entry(3, buffer(Uniform))].into();
        let options = naga_options(&[Some(g0), None, Some(g2)]).expect("covered");
        let at = |group, binding| {
            let t = options.binding_map[&naga::ResourceBinding { group, binding }];
            (t.space, t.register)
        };
        assert_eq!([at(0, 0), at(0, 1), at(0, 3)], [(0, 0), (0, 0), (0, 1)], "b0, t0, t1");
        assert_eq!(at(0, 2), (255, 0), "the group's first sampler");
        assert_eq!(options.sampler_buffer_binding_map[&hlsl::SamplerIndexBufferKey { group: 0 }].register, 2, "t2: after the group's views");
        assert_eq!([at(2, 0), at(2, 1), at(2, 3)], [(0, 0), (0, 3), (0, 1)], "u0, t3, b1");
        assert_eq!(at(2, 2), (255, 0));
        assert_eq!(options.sampler_buffer_binding_map[&hlsl::SamplerIndexBufferKey { group: 2 }].register, 4);
        let special = options.special_constants_binding.expect("on");
        assert_eq!((special.space, special.register), (0, 2), "b2");
        assert_eq!((options.sampler_heap_target.comparison_samplers.space, options.sampler_heap_target.comparison_samplers.register), (0, 2048));
        // A uniform buffer with a dynamic offset: a root CBV, after the
        // group's table and samplers.
        let dynamic = |ty| wgpu::BindingType::Buffer { ty, has_dynamic_offset: true, min_binding_size: None };
        let g: Entries = vec![entry(0, dynamic(Uniform)), entry(1, buffer(Uniform))].into();
        let options = naga_options(&[Some(g)]).expect("covered");
        let t = options.binding_map[&naga::ResourceBinding { group: 0, binding: 0 }];
        assert_eq!((t.register, t.restrict_indexing), (1, true), "b1, after b0");
        assert_eq!(options.special_constants_binding.expect("on").register, 2);
        // What it doesn't cover.
        let g: Entries = vec![entry(0, dynamic(Storage { read_only: true }))].into();
        assert!(naga_options(&[Some(g)]).is_none());
    }

    /// [`naga_options`] and [`DXC_ARGS`] are wgpu-hal 29.0.3's: a new
    /// wgpu-hal means comparing them with its `dx12/device.rs`
    /// `create_pipeline_layout` and `dx12/shader_compilation.rs`
    /// `compile_dxc` again (the HLSL keys catch a changed shader, not a
    /// changed register scheme), then updating this.
    #[test]
    fn the_register_scheme_is_the_wgpu_hal_it_was_copied_from() {
        let lock = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock")).expect("Cargo.lock");
        let version = lock.split("[[package]]").find(|p| p.contains("name = \"wgpu-hal\"")).and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = "))).expect("wgpu-hal in Cargo.lock");
        assert_eq!(version, "\"29.0.3\"", "check render/dx12_shaders.rs against the new wgpu-hal");
    }

    #[test]
    fn a_set_reads_back_as_written() {
        let blobs = vec![(1u128 << 100 | 7, vec![1, 2, 3]), (42, vec![]), (u128::MAX, vec![9; 10])];
        let bytes = write_set(&blobs);
        let read = read_set(&bytes).expect("a set");
        for (key, blob) in &blobs {
            assert_eq!(&bytes[read[key].0.clone()], &blob[..]);
            assert_eq!(read[key].1, xxhash_rust::xxh3::xxh3_64(blob));
        }
        assert!(read_set(&bytes[..bytes.len() - 1]).is_err(), "cut short");
        let mut other = bytes.clone();
        other[8] = 6;
        assert!(read_set(&other).is_err(), "another shader model");
    }

    /// Every stage of every pipeline the renderer makes at start-up writes
    /// as HLSL (what `--precompile-dx12-shaders` compiles), on any machine.
    #[test]
    fn every_start_up_stage_writes_as_hlsl() {
        let _one = NOOP_DEVICES.lock().unwrap_or_else(|e| e.into_inner());
        let shaders = record_every_stage().expect("recorded");
        // (`RTS_DX12_HLSL=<folder>`: write them there, to look at.)
        if let Ok(dir) = std::env::var("RTS_DX12_HLSL") {
            for s in &shaders {
                std::fs::write(std::path::Path::new(&dir).join(format!("{}.{}.{:08x}.hlsl", s.label, s.wgsl_entry, s.key as u32)), s.hlsl.as_bytes()).expect("written");
            }
        }
        // (104 entry points in 22 modules when this was written; some
        // vertex stages twice, for different fragment stages.)
        assert!(shaders.len() >= 90, "only {} stages: {:?}", shaders.len(), shaders.iter().map(|s| format!("{} {}", s.label, s.wgsl_entry)).collect::<Vec<_>>());
        for s in &shaders {
            assert!(s.hlsl.contains(&s.entry), "{} {}", s.label, s.wgsl_entry);
            assert!(s.profile.ends_with("_6_0"), "{}", s.profile);
        }
        // The water's stage is recorded as DX12 makes it: a fragment's
        // position w is the clip w there (`globals::frag_w`).
        let water = shaders.iter().find(|s| s.label == "terrain.shader" && s.wgsl_entry == "fs_water").expect("the water's fragment stage");
        assert!(water.hlsl.contains("static const bool FRAG_W_IS_CLIP_W = true;"), "{}", water.hlsl);
        // The vertex stages read the special constants where the layout's
        // root signature puts them.
        assert!(shaders.iter().any(|s| s.hlsl.contains("_NagaConstants: register(b")));
    }

    /// A device given a set that hasn't a pipeline's shaders makes the
    /// pipeline as wgpu compiles it, counted.
    #[test]
    fn a_pipeline_the_set_has_not_compiles_at_run_time() {
        let _one = NOOP_DEVICES.lock().unwrap_or_else(|e| e.into_inner());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::NOOP,
            backend_options: wgpu::BackendOptions { noop: wgpu::NoopBackendOptions { enable: true }, ..Default::default() },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("noop adapter");
        let (device, _queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("noop device");
        use_bytes(&device, write_set(&[(1, vec![0; 4])])).expect("a set");
        let wgsl = "@group(0) @binding(0) var<storage, read_write> out: array<u32>;\n@compute @workgroup_size(1) fn cs_one() { out[0] = 1u; }";
        let module = crate::render::shader_module(&device, "test: one", wgsl);
        let entries = [entry(0, buffer(wgpu::BufferBindingType::Storage { read_only: false }))];
        let group = crate::render::bind_group_layout(&device, &wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries });
        let layout = crate::render::pipeline_layout(&device, &wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&group)], immediate_size: 0 });
        let _pipeline = crate::render::compute_pipeline(&device, &wgpu::ComputePipelineDescriptor { label: Some("one"), layout: Some(&layout), module: &module, entry_point: Some("cs_one"), compilation_options: Default::default(), cache: None });
        let (precompiled, compiled, _) = summary(&device).expect("tracked");
        assert_eq!((precompiled, compiled), (0, 1));
        // The stage it looked for: what the generator would have compiled.
        let tracked = tracked(&device).expect("tracked");
        let shader = &tracked.compute_shaders(&wgpu::ComputePipelineDescriptor { label: None, layout: Some(&layout), module: &module, entry_point: None, compilation_options: Default::default(), cache: None }).expect("HLSL")[0];
        assert_eq!((shader.wgsl_entry.as_str(), shader.profile.as_str()), ("cs_one", "cs_6_0"));
        assert!(shader.hlsl.contains("register(u0)"), "{}", shader.hlsl);
        untrack(&device);
    }
}

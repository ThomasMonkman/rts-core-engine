//! What the machine is made of, for `--bench`'s report: the GPU the game
//! would draw with, and the memory's type and speed. Results on one machine
//! only compare with another's when these are known too.
//!
//! - **GPU**: the adapter wgpu picks, as the renderer asks for it
//!   (`render::state`), without a window. Every platform.
//! - **Memory**: the firmware's SMBIOS memory-device records on Windows and
//!   Linux (Linux lets only root read them), `system_profiler` on macOS
//!   (Apple silicon gives the type but no speed). Whatever can't be read is
//!   left out.
//!
//! Each lookup takes tens to hundreds of milliseconds (a graphics instance, a
//! firmware table, a child process): call them once, outside anything timed.

/// The memory modules' type ("DDR4", "LPDDR5") and the speed they run at
/// (MHz), each as far as the machine tells.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Ram {
    pub kind: Option<String>,
    pub mhz: Option<u32>,
}

/// The name of the GPU the game would use (the high-performance one), or
/// `None` without a usable graphics adapter.
pub fn gpu() -> Option<String> {
    let (_, adapter) = pollster::block_on(windowless_adapter()).ok()?;
    let name = adapter.get_info().name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// The memory's type and speed.
pub fn ram() -> Ram {
    platform_ram().unwrap_or_default()
}

#[cfg(windows)]
fn platform_ram() -> Option<Ram> {
    use windows_sys::Win32::System::SystemInformation::GetSystemFirmwareTable;
    const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
    // SAFETY: a null buffer of size 0 asks for the size needed.
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
    let mut raw = vec![0u8; size as usize];
    // SAFETY: `raw` is `size` bytes long.
    let got = unsafe { GetSystemFirmwareTable(RSMB, 0, raw.as_mut_ptr(), size) };
    if got == 0 || got > size {
        return None;
    }
    // `RawSMBIOSData`: four version bytes and a u32 length, then the table.
    Some(ram_from_smbios(raw.get(8..got as usize)?))
}

#[cfg(target_os = "linux")]
fn platform_ram() -> Option<Ram> {
    std::fs::read("/sys/firmware/dmi/tables/DMI").ok().map(|table| ram_from_smbios(&table))
}

#[cfg(target_os = "macos")]
fn platform_ram() -> Option<Ram> {
    let out = std::process::Command::new("/usr/sbin/system_profiler").args(["SPMemoryDataType", "-json"]).output().ok()?;
    Some(ram_from_profiler(&serde_json::from_slice(&out.stdout).ok()?))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn platform_ram() -> Option<Ram> {
    None
}

/// The type and speed of the fitted modules in an SMBIOS structure table
/// (the memory-device records, type 17). With modules at different speeds,
/// the slowest: the one the rest are held to.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn ram_from_smbios(table: &[u8]) -> Ram {
    const MEMORY_DEVICE: u8 = 17;
    const END_OF_TABLE: u8 = 127;
    let u16_at = |s: &[u8], at: usize| s.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let mut ram = Ram::default();
    let mut rest = table;
    // Each structure: type, length, handle (u16), the fields up to `length`,
    // then its strings, ending with two NULs.
    while let [kind, len, ..] = *rest {
        let len = len as usize;
        if len < 4 || len > rest.len() || kind == END_OF_TABLE {
            break;
        }
        let fields = &rest[..len];
        // Size (0x0C): 0 is an empty slot.
        if kind == MEMORY_DEVICE && u16_at(fields, 0x0C).is_some_and(|size| size != 0) {
            if ram.kind.is_none() {
                ram.kind = fields.get(0x12).and_then(|t| memory_type(*t)).map(str::to_string);
            }
            // The speed it's configured to run at (0x20, SMBIOS 2.7), else
            // the most it can (0x15); 0 is unknown, 0xFFFF "see elsewhere".
            let known = |mhz: u16| mhz != 0 && mhz != 0xFFFF;
            if let Some(mhz) = u16_at(fields, 0x20).filter(|m| known(*m)).or_else(|| u16_at(fields, 0x15).filter(|m| known(*m))) {
                ram.mhz = Some(ram.mhz.map_or(u32::from(mhz), |slowest| slowest.min(u32::from(mhz))));
            }
        }
        let strings = &rest[len..];
        let Some(end) = strings.windows(2).position(|w| w == [0, 0]) else { break };
        rest = &strings[end + 2..];
    }
    ram
}

/// SMBIOS's memory-device type codes, for the kinds a machine that runs the
/// game could have.
fn memory_type(code: u8) -> Option<&'static str> {
    Some(match code {
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => return None,
    })
}

/// The type and speed in `system_profiler SPMemoryDataType -json`'s output:
/// the first `dimm_type` and the slowest `dimm_speed` ("2667 MHz") found at
/// any depth (Intel Macs list each module under its slot; Apple silicon has
/// one entry and no speed).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn ram_from_profiler(json: &serde_json::Value) -> Ram {
    fn walk(v: &serde_json::Value, ram: &mut Ram) {
        match v {
            serde_json::Value::Array(items) => items.iter().for_each(|i| walk(i, ram)),
            serde_json::Value::Object(fields) => {
                for (key, value) in fields {
                    match (key.as_str(), value.as_str()) {
                        // An empty slot's type reads "empty".
                        ("dimm_type", Some(kind)) if ram.kind.is_none() && kind.contains("DDR") => ram.kind = Some(kind.trim().to_string()),
                        ("dimm_speed", Some(speed)) => {
                            if let Some(mhz) = speed.split_whitespace().next().and_then(|n| n.parse::<u32>().ok()).filter(|m| *m > 0) {
                                ram.mhz = Some(ram.mhz.map_or(mhz, |slowest| slowest.min(mhz)));
                            }
                        }
                        _ => walk(value, ram),
                    }
                }
            }
            _ => {}
        }
    }
    let mut ram = Ram::default();
    walk(json, &mut ram);
    ram
}

/// A graphics API the renderer can draw through (`--gpu-backend`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuBackend {
    Vulkan,
    Dx12,
    Metal,
}

impl GpuBackend {
    /// The backends this build has, the default first (`Cargo.toml`'s wgpu
    /// features per platform).
    pub const AVAILABLE: &'static [GpuBackend] = if cfg!(target_os = "macos") {
        &[GpuBackend::Metal]
    } else if cfg!(windows) {
        &[GpuBackend::Vulkan, GpuBackend::Dx12]
    } else {
        &[GpuBackend::Vulkan]
    };

    pub fn name(self) -> &'static str {
        match self {
            GpuBackend::Vulkan => "vulkan",
            GpuBackend::Dx12 => "dx12",
            GpuBackend::Metal => "metal",
        }
    }

    /// `auto` (`None`: the default order) or one of this build's backends.
    pub fn parse(s: &str) -> Result<Option<Self>, String> {
        let wanted = s.trim().to_ascii_lowercase();
        if wanted == "auto" {
            return Ok(None);
        }
        let known = match wanted.as_str() {
            "vulkan" | "vk" => GpuBackend::Vulkan,
            "dx12" | "d3d12" => GpuBackend::Dx12,
            "metal" | "mtl" => GpuBackend::Metal,
            _ => return Err(format!("{s}: not a graphics backend (this build has: auto, {})", Self::available_names())),
        };
        if !Self::AVAILABLE.contains(&known) {
            return Err(format!("{s}: not in this build (it has: auto, {})", Self::available_names()));
        }
        Ok(Some(known))
    }

    /// This build's backends, as `--gpu-backend` takes them.
    pub fn available_names() -> String {
        Self::AVAILABLE.iter().map(|b| b.name()).collect::<Vec<_>>().join(", ")
    }

    fn backends(self) -> wgpu::Backends {
        match self {
            GpuBackend::Vulkan => wgpu::Backends::VULKAN,
            GpuBackend::Dx12 => wgpu::Backends::DX12,
            GpuBackend::Metal => wgpu::Backends::METAL,
        }
    }
}

static GPU_BACKEND: std::sync::OnceLock<Option<GpuBackend>> = std::sync::OnceLock::new();

/// `--gpu-backend`'s choice (`None`: auto), once, before anything asks for
/// a graphics instance.
pub fn choose_gpu_backend(choice: Option<GpuBackend>) {
    let _ = GPU_BACKEND.set(choice);
}

/// Where the backend choice came from, for the log: `--gpu-backend dx12`,
/// `WGPU_BACKEND=vulkan`, or `auto`.
pub fn gpu_backend_asked() -> String {
    match (GPU_BACKEND.get().copied().flatten(), std::env::var("WGPU_BACKEND")) {
        (Some(chosen), _) => format!("--gpu-backend {}", chosen.name()),
        (None, Ok(env)) => format!("WGPU_BACKEND={env}"),
        (None, Err(_)) => "auto".into(),
    }
}

/// The backend sets to look for an adapter in, in order: the first that
/// has one is the game's. `--gpu-backend` names one backend; else
/// `WGPU_BACKEND` names wgpu's set; else this build's default, then its
/// others (Windows: Vulkan, and DX12 only on a machine with no Vulkan
/// adapter).
fn backend_sets() -> Vec<wgpu::Backends> {
    match (GPU_BACKEND.get().copied().flatten(), wgpu::Backends::from_env()) {
        (Some(chosen), _) => vec![chosen.backends()],
        (None, Some(env)) => vec![env],
        (None, None) => GpuBackend::AVAILABLE.iter().map(|b| b.backends()).collect(),
    }
}

/// An instance over `backends` with wgpu's environment variables applied
/// (`WGPU_DEBUG=1`: pass labels and debug groups go to the driver as
/// markers, so a GPU profiler like Nsight times each one), its indirect
/// call validation as `validate` says (`None`: wgpu's own choice), and
/// DX12's shader compiler `dx12` (`None`: wgpu's, from `WGPU_DX12_COMPILER`).
fn instance(backends: wgpu::Backends, validate: Option<bool>, dx12: Option<&wgpu::Dx12Compiler>) -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    descriptor.backends = backends;
    if let Some(on) = validate {
        descriptor.flags.set(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL, on);
    }
    if let Some(compiler) = dx12 {
        descriptor.backend_options.dx12.shader_compiler = compiler.clone();
        if let (wgpu::Dx12Compiler::DynamicDxc { .. }, Some(set)) = (compiler, dx12_shader_set()) {
            // SAFETY: the token only caps the shader model wgpu compiles
            // for (a device's own, when lower, still wins), and nothing we
            // ask for needs more: `--precompile-dx12-shaders` compiled
            // every shader for it.
            descriptor.backend_options.dx12.force_shader_model = unsafe { wgpu::ForceShaderModelToken::with_shader_model(wgpu::DxcShaderModel::from_parts(6, set.shader_model)) };
        }
    }
    wgpu::Instance::new(descriptor)
}

/// The precompiled DX12 shaders' file: beside the program in the Windows
/// packages, made by `--precompile-dx12-shaders` (`render/dx12_shaders.rs`).
pub const DX12_SHADERS_FILE: &str = "dx12-shaders.bin";
/// The file's first bytes: the format and its version. Then the shader
/// model's minor version (6.x) and the number of shaders, as `u32`s (LE).
pub const DX12_SHADERS_MAGIC: [u8; 8] = *b"RTSDXIL1";

/// A precompiled DX12 shader set ([`DX12_SHADERS_FILE`]).
#[derive(Clone, Debug)]
pub struct Dx12ShaderSet {
    pub path: std::path::PathBuf,
    /// Its shader model's minor version: 6.x.
    pub shader_model: u32,
    /// How many shaders it holds.
    pub shaders: u32,
}

/// `path`'s header, when it is a shader set (`None`: no file, or not one).
pub fn read_dx12_shader_set(path: &std::path::Path) -> Option<Dx12ShaderSet> {
    use std::io::Read;
    let mut header = [0u8; 16];
    std::fs::File::open(path).ok()?.read_exact(&mut header).ok()?;
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("4 bytes"));
    (header[..8] == DX12_SHADERS_MAGIC).then(|| Dx12ShaderSet { path: path.to_owned(), shader_model: word(8), shaders: word(12) })
}

/// The precompiled DX12 shaders beside the program (looked up once).
/// While there is a set, wgpu compiles any DX12 shader it still has to
/// (mods', its own) for the set's shader model as well, so a pipeline is
/// the same whichever way its shaders came.
fn dx12_shader_set() -> Option<&'static Dx12ShaderSet> {
    static SET: std::sync::OnceLock<Option<Dx12ShaderSet>> = std::sync::OnceLock::new();
    SET.get_or_init(|| read_dx12_shader_set(&std::env::current_exe().ok()?.parent()?.join(DX12_SHADERS_FILE))).as_ref()
}

/// Whether a DX12 device takes its shaders from the precompiled `set`
/// (`Some`: the set's file) rather than compiling each as it makes a
/// pipeline, and why, for the `graphics` log line. `compiler`: the one the
/// instance was given ([`dx12_compiler_for`]); `debug`: the instance has
/// `InstanceFlags::DEBUG` (`WGPU_DEBUG=1`, or a debug build: wgpu then
/// compiles with debug info and no optimisation); `env`:
/// `RTS_DX12_SHADERS`, whose `compile` turns the set off. Only with the
/// DXC beside the program: the set is DXIL for DXC's shader model (FXC
/// writes HLSL for 5.1).
fn dx12_shaders_for(set: Option<&Dx12ShaderSet>, compiler: Option<&wgpu::Dx12Compiler>, debug: bool, env: Option<&str>) -> (Option<std::path::PathBuf>, String) {
    let Some(set) = set else { return (None, format!("compiled at run time: no {DX12_SHADERS_FILE} beside the program")) };
    if env.is_some_and(|v| v.eq_ignore_ascii_case("compile")) {
        return (None, "compiled at run time: RTS_DX12_SHADERS=compile".into());
    }
    if debug {
        return (None, "compiled at run time: wgpu's debug flag (WGPU_DEBUG=1, or a debug build)".into());
    }
    if !matches!(compiler, Some(wgpu::Dx12Compiler::DynamicDxc { .. })) {
        return (None, format!("compiled at run time: not with the {DXC_DLL} beside the program"));
    }
    (Some(set.path.clone()), format!("precompiled: {} in {DX12_SHADERS_FILE} (shader model 6.{})", set.shaders, set.shader_model))
}

/// DXC's file name: the Windows packages ship it beside the program
/// (`dev/package/package-windows.ps1`).
pub const DXC_DLL: &str = "dxcompiler.dll";

/// The shader compiler wgpu's DX12 backend is given (`None`: wgpu's own
/// setting), and why, for the `graphics` log line. `env`:
/// `WGPU_DX12_COMPILER`, when set; `dxc_beside`: [`DXC_DLL`] beside the
/// program, when it's there.
///
/// - `WGPU_DX12_COMPILER` (`fxc`, `dxc`, `auto`, ...) wins: wgpu reads it.
/// - DXC beside the program, by its full path: on an RTX 2080 Ti, 4-8 s
///   to the renderer being ready and a 2-3 s first frame (Vulkan: 1 s and
///   none). Not wgpu's `Auto`, which loads any `dxcompiler.dll` the DLL
///   search finds (an older Windows SDK's on `PATH`).
/// - Else FXC (Windows' own `d3dcompiler_47.dll`): 12.4 s to ready and a
///   7-8 s first frame (same GPU).
fn dx12_compiler_for(env: Option<&str>, dxc_beside: Option<&std::path::Path>) -> (Option<wgpu::Dx12Compiler>, String) {
    match (env, dxc_beside) {
        (Some(env), _) => (None, format!("WGPU_DX12_COMPILER={env}")),
        (None, Some(dll)) => (Some(wgpu::Dx12Compiler::DynamicDxc { dxc_path: dll.to_string_lossy().into_owned() }), format!("dxc ({DXC_DLL} beside the program)")),
        (None, None) => (Some(wgpu::Dx12Compiler::Fxc), format!("fxc (no {DXC_DLL} beside the program)")),
    }
}

/// [`dx12_compiler_for`] for this process (looked up once).
fn dx12_compiler() -> &'static (Option<wgpu::Dx12Compiler>, String) {
    static CHOICE: std::sync::OnceLock<(Option<wgpu::Dx12Compiler>, String)> = std::sync::OnceLock::new();
    CHOICE.get_or_init(|| {
        let env = std::env::var("WGPU_DX12_COMPILER").ok();
        let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(DXC_DLL))).filter(|dll| dll.is_file());
        dx12_compiler_for(env.as_deref(), beside.as_deref())
    })
}

/// Qualcomm's PCI vendor id (Adreno).
pub const VENDOR_QUALCOMM: u32 = 0x5143;

/// Whether wgpu validates indirect calls on an adapter
/// (`InstanceFlags::VALIDATION_INDIRECT_CALL`: a compute pass of wgpu's own
/// copies each indirect draw's arguments, checked, into a buffer the draw
/// then reads), and why. `env`: `WGPU_VALIDATION_INDIRECT_CALL`, when set.
///
/// - **DX12: on, whatever `env` says.** That pass is also what hands the
///   shader an indirect draw's first instance there (HLSL's `SV_InstanceID`
///   starts at 0 whatever the arguments say), and the meshes' and icons'
///   lists are read by instance index (`render/frame_compute.rs`).
/// - **Qualcomm on Vulkan: off**, unless `env` turns it on. Indirect draws
///   that go through the pass draw nothing on Adreno's Vulkan drivers
///   (Adreno X1-45 on Windows: every unit invisible in 0.5.0, drawn with
///   the variable at 0; gfx-rs/wgpu #11388, #8801 on Adreno 740 / 650).
///   The arguments are our own compute passes' (`mesh_compute.wesl`
///   `cs_mesh_args`), so the validation checks nothing a user supplies.
/// - Anything else: on (wgpu's default), unless `env` says otherwise.
pub fn indirect_validation(backend: wgpu::Backend, vendor: u32, env: Option<bool>) -> (bool, &'static str) {
    match (backend, env) {
        (wgpu::Backend::Dx12, Some(false)) => (true, "on: DX12 needs it for first_instance (WGPU_VALIDATION_INDIRECT_CALL=0 ignored)"),
        (wgpu::Backend::Dx12, _) => (true, "on: DX12 needs it for first_instance"),
        (_, Some(true)) => (true, "on: WGPU_VALIDATION_INDIRECT_CALL"),
        (_, Some(false)) => (false, "off: WGPU_VALIDATION_INDIRECT_CALL"),
        (wgpu::Backend::Vulkan, None) if vendor == VENDOR_QUALCOMM => (false, "off: Qualcomm's Vulkan driver draws nothing through it"),
        (_, None) => (true, "on: the default"),
    }
}

/// `WGPU_VALIDATION_INDIRECT_CALL` as wgpu reads it (`0`: off, anything
/// else: on).
fn indirect_validation_env() -> Option<bool> {
    std::env::var("WGPU_VALIDATION_INDIRECT_CALL").ok().map(|v| v != "0")
}

/// The adapter the game draws with, and the instance it came from.
pub struct Graphics {
    pub instance: wgpu::Instance,
    /// The window's surface, when one was asked for.
    pub surface: Option<wgpu::Surface<'static>>,
    pub adapter: wgpu::Adapter,
    /// [`indirect_validation`]'s answer for the adapter: what the instance
    /// was made with.
    pub indirect_validation: (bool, &'static str),
    /// The DX12 shader compiler the instance was given and why
    /// ([`dx12_compiler_for`]; `None`: the adapter isn't DX12).
    pub dx12_compiler: Option<String>,
    /// DX12: the precompiled shaders' file when the device is to take its
    /// shaders from it, and why, for the log ([`dx12_shaders_for`];
    /// `None`: the adapter isn't DX12).
    pub dx12_shaders: Option<(Option<std::path::PathBuf>, String)>,
    /// The DX12 shader compiler the instance was made with (a device made
    /// again after a loss, [`graphics_again`], keeps it).
    pub dx12: Option<wgpu::Dx12Compiler>,
}

/// [`Graphics::dx12_compiler`] and [`Graphics::dx12_shaders`] for an
/// adapter on `backend` from an instance made with `dx12`.
fn dx12_choice(backend: wgpu::Backend, dx12: Option<&wgpu::Dx12Compiler>, why: String) -> (Option<String>, Option<(Option<std::path::PathBuf>, String)>) {
    if backend != wgpu::Backend::Dx12 {
        return (None, None);
    }
    let debug = wgpu::InstanceDescriptor::new_without_display_handle_from_env().flags.contains(wgpu::InstanceFlags::DEBUG);
    (Some(why), Some(dx12_shaders_for(dx12_shader_set(), dx12, debug, std::env::var("RTS_DX12_SHADERS").ok().as_deref())))
}

/// The first of the backend sets ([`backend_sets`]) with an adapter (the
/// high-performance GPU; one that can draw to `surface`'s surface when it
/// makes one); `Err`: what was tried.
///
/// Indirect call validation is an instance's setting but depends on the
/// adapter ([`indirect_validation`]), so the adapter is found first, and
/// when its answer isn't the instance's, looked for again in an instance
/// made with it.
pub async fn graphics(surface: impl Fn(&wgpu::Instance) -> Result<Option<wgpu::Surface<'static>>, String>) -> Result<Graphics, String> {
    async fn attempt(instance: wgpu::Instance, surface: &impl Fn(&wgpu::Instance) -> Result<Option<wgpu::Surface<'static>>, String>) -> Result<(wgpu::Instance, Option<wgpu::Surface<'static>>, wgpu::Adapter), String> {
        let made = surface(&instance)?;
        let options = wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, compatible_surface: made.as_ref(), force_fallback_adapter: false };
        let adapter = instance.request_adapter(&options).await.map_err(|e| e.to_string())?;
        Ok((instance, made, adapter))
    }
    let env = indirect_validation_env();
    let mut tried = Vec::new();
    for backends in backend_sets() {
        // (A first guess that is right for all but Qualcomm's Vulkan.)
        let guess = backends.contains(wgpu::Backends::DX12) || env.unwrap_or(true);
        let (mut dx12, mut dx12_why) = dx12_compiler().clone();
        let mut found = attempt(instance(backends, Some(guess), dx12.as_ref()), &surface).await;
        if found.is_err() && backends.contains(wgpu::Backends::DX12) && matches!(dx12, Some(wgpu::Dx12Compiler::DynamicDxc { .. })) {
            // A DXC that doesn't load (or isn't DXC) leaves the instance
            // without DX12: FXC instead.
            tracing::warn!(target: "graphics", "no DX12 adapter with the {DXC_DLL} beside the program (does it load?): trying FXC, slow to start");
            (dx12, dx12_why) = (Some(wgpu::Dx12Compiler::Fxc), format!("fxc (no DX12 adapter with the {DXC_DLL} beside the program)"));
            found = attempt(instance(backends, Some(guess), dx12.as_ref()), &surface).await;
        }
        let mut found = match found {
            Ok(found) => found,
            Err(e) => {
                tried.push(format!("{backends:?}: {e}"));
                continue;
            }
        };
        let info = found.2.get_info();
        let decided = indirect_validation(info.backend, info.vendor, env);
        if decided.0 != guess {
            // The same adapter again: only its own backend.
            drop(found);
            found = match attempt(instance(wgpu::Backends::from(info.backend), Some(decided.0), dx12.as_ref()), &surface).await {
                Ok(found) => found,
                Err(e) => {
                    tried.push(format!("{:?} again: {e}", info.backend));
                    continue;
                }
            };
        }
        let (instance, surface, adapter) = found;
        let (dx12_compiler, dx12_shaders) = dx12_choice(info.backend, dx12.as_ref(), dx12_why);
        return Ok(Graphics { instance, surface, adapter, indirect_validation: decided, dx12_compiler, dx12_shaders, dx12 });
    }
    Err(format!("no usable graphics adapter (this build has: {}; tried {})", GpuBackend::available_names(), tried.join("; ")))
}

/// What a device made again goes back to ([`graphics_again`]): the
/// instance the lost one came from, its backend, its indirect call
/// validation and its DX12 shader compiler (and why, for the log).
pub struct Kept {
    pub instance: wgpu::Instance,
    pub backend: wgpu::Backend,
    pub indirect_validation: (bool, &'static str),
    pub dx12: Option<wgpu::Dx12Compiler>,
    pub dx12_why: Option<String>,
}

/// The adapter for a device made again after a loss, and how it was found
/// (for the log). The lost device's own instance first: the same backends
/// and flags, and nothing new asked of a driver that has just been reset
/// (after a real reset on Windows, a second Vulkan instance in the process
/// came up with no backend at all, so no surface could be made). If that
/// instance gives no adapter for the window, or one that needs the other
/// indirect call validation, a new instance over the same backend with the
/// same validation; and last the choice from the start ([`graphics`]).
/// `Err`: what each try said.
pub async fn graphics_again(kept: &Kept, surface: impl Fn(&wgpu::Instance) -> Result<Option<wgpu::Surface<'static>>, String>) -> Result<(Graphics, &'static str), String> {
    let env = indirect_validation_env();
    let mut tried = Vec::new();
    let fresh = || instance(wgpu::Backends::from(kept.backend), Some(kept.indirect_validation.0), kept.dx12.as_ref());
    for how in ["the same instance", "a new instance"] {
        let instance = if how == "the same instance" { kept.instance.clone() } else { fresh() };
        let found = match surface(&instance) {
            Ok(made) => {
                let options = wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, compatible_surface: made.as_ref(), force_fallback_adapter: false };
                instance.request_adapter(&options).await.map(|adapter| (made, adapter)).map_err(|e| e.to_string())
            }
            Err(e) => Err(e),
        };
        match found {
            Ok((surface, adapter)) => {
                let info = adapter.get_info();
                let decided = indirect_validation(info.backend, info.vendor, env);
                if decided.0 == kept.indirect_validation.0 {
                    let (dx12_compiler, dx12_shaders) = dx12_choice(info.backend, kept.dx12.as_ref(), kept.dx12_why.clone().unwrap_or_default());
                    return Ok((Graphics { instance, surface, adapter, indirect_validation: decided, dx12_compiler, dx12_shaders, dx12: kept.dx12.clone() }, how));
                }
                tried.push(format!("{how}: {} ({:?}) needs the other indirect call validation", info.name, info.backend));
            }
            Err(e) => tried.push(format!("{how}: {e}")),
        }
    }
    match graphics(surface).await {
        Ok(found) => Ok((found, "chosen afresh")),
        Err(e) => Err(format!("{}; {e}", tried.join("; "))),
    }
}

/// [`graphics`] without a window.
pub async fn windowless_adapter() -> Result<(wgpu::Instance, wgpu::Adapter), String> {
    graphics(|_| Ok(None)).await.map(|g| (g.instance, g.adapter))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A memory-device record of `len` bytes: `size` (MB), a type code, the
    /// most it can run at and the speed it's configured for.
    fn device(len: usize, size: u16, kind: u8, speed: u16, configured: u16) -> Vec<u8> {
        let mut s = vec![0u8; len];
        s[0] = 17;
        s[1] = len as u8;
        s[0x0C..0x0E].copy_from_slice(&size.to_le_bytes());
        s[0x12] = kind;
        s[0x15..0x17].copy_from_slice(&speed.to_le_bytes());
        if len >= 0x22 {
            s[0x20..0x22].copy_from_slice(&configured.to_le_bytes());
        }
        s.extend_from_slice(b"DIMM 1\0Maker\0\0");
        s
    }

    #[test]
    fn smbios_gives_the_type_and_the_speed_the_modules_run_at() {
        // A BIOS record first (other types are stepped over), an empty slot,
        // then two modules: both can do 3600, one is set to 3200.
        let mut table = vec![0u8, 5, 0, 0, 0];
        table.extend_from_slice(b"Vendor\0\0");
        table.extend(device(0x28, 0, 0x02, 0, 0));
        table.extend(device(0x28, 16384, 0x1A, 3600, 3600));
        table.extend(device(0x28, 16384, 0x1A, 3600, 3200));
        table.extend([127, 4, 0, 0, 0, 0]);
        assert_eq!(ram_from_smbios(&table), Ram { kind: Some("DDR4".into()), mhz: Some(3200) });
    }

    #[test]
    fn smbios_before_2_7_has_only_the_speed_it_can_run_at() {
        let table = device(0x1B, 8192, 0x18, 1600, 0);
        assert_eq!(ram_from_smbios(&table), Ram { kind: Some("DDR3".into()), mhz: Some(1600) });
    }

    #[test]
    fn a_broken_smbios_table_gives_what_was_read() {
        assert_eq!(ram_from_smbios(&[]), Ram::default());
        assert_eq!(ram_from_smbios(&[17, 200, 0]), Ram::default());
        // A record with no end to its strings: read, then the walk stops.
        let mut table = device(0x28, 16384, 0x22, 5600, 5600);
        table.truncate(table.len() - 2);
        assert_eq!(ram_from_smbios(&table), Ram { kind: Some("DDR5".into()), mhz: Some(5600) });
    }

    #[test]
    fn profiler_reads_apple_silicon_and_intel_macs() {
        let apple = serde_json::json!({ "SPMemoryDataType": [{ "dimm_manufacturer": "Maker", "dimm_type": "LPDDR5", "SPMemoryDataType": "64 GB" }] });
        assert_eq!(ram_from_profiler(&apple), Ram { kind: Some("LPDDR5".into()), mhz: None });
        let intel = serde_json::json!({ "SPMemoryDataType": [{ "_items": [
            { "_name": "BANK 0/ChannelA-DIMM0", "dimm_size": "empty", "dimm_speed": "empty", "dimm_type": "empty" },
            { "_name": "BANK 1/ChannelB-DIMM0", "dimm_size": "16 GB", "dimm_speed": "2667 MHz", "dimm_type": "DDR4" },
            { "_name": "BANK 2/ChannelA-DIMM1", "dimm_size": "16 GB", "dimm_speed": "2400 MHz", "dimm_type": "DDR4" },
        ] }] });
        assert_eq!(ram_from_profiler(&intel), Ram { kind: Some("DDR4".into()), mhz: Some(2400) });
    }
}

#[cfg(test)]
mod backend_tests {
    use super::GpuBackend;

    #[test]
    fn a_backend_parses_only_when_the_build_has_it() {
        assert_eq!(GpuBackend::parse("auto"), Ok(None));
        for &b in GpuBackend::AVAILABLE {
            assert_eq!(GpuBackend::parse(&b.name().to_uppercase()), Ok(Some(b)));
        }
        let missing = if cfg!(target_os = "macos") { "dx12" } else { "metal" };
        let e = GpuBackend::parse(missing).unwrap_err();
        assert!(e.contains("not in this build") && e.contains(GpuBackend::AVAILABLE[0].name()), "{e}");
        assert!(GpuBackend::parse("gl").unwrap_err().contains("not a graphics backend"));
    }

    #[test]
    fn indirect_validation_follows_the_adapter() {
        use super::{indirect_validation as decide, VENDOR_QUALCOMM as QUALCOMM};
        use wgpu::Backend::{Dx12, Metal, Vulkan};
        const NVIDIA: u32 = 0x10de;
        // DX12 needs the pass, whatever the vendor or the variable.
        for vendor in [NVIDIA, QUALCOMM] {
            for env in [None, Some(true), Some(false)] {
                assert!(decide(Dx12, vendor, env).0, "dx12 {vendor:04x} {env:?}");
            }
        }
        assert!(decide(Dx12, QUALCOMM, Some(false)).1.contains("ignored"));
        // Qualcomm's Vulkan driver: off unless asked for.
        assert!(!decide(Vulkan, QUALCOMM, None).0);
        assert!(decide(Vulkan, QUALCOMM, Some(true)).0);
        assert!(!decide(Vulkan, QUALCOMM, Some(false)).0);
        // Everything else: wgpu's default, or the variable.
        for backend in [Vulkan, Metal] {
            assert!(decide(backend, NVIDIA, None).0);
            assert!(decide(backend, NVIDIA, Some(true)).0);
            assert!(!decide(backend, NVIDIA, Some(false)).0);
        }
        assert!(decide(Metal, QUALCOMM, None).0, "only its Vulkan driver");
    }

    #[test]
    fn dx12_uses_the_dxc_beside_the_program_else_fxc() {
        // (`Dx12Compiler` has no `PartialEq`.)
        let choose = |env: Option<&str>, beside: Option<&std::path::Path>| {
            let (compiler, why) = super::dx12_compiler_for(env, beside);
            (format!("{compiler:?}"), why)
        };
        let dll = std::path::Path::new("game").join(super::DXC_DLL);
        // DXC by its full path, not wgpu's search for any dxcompiler.dll.
        let (compiler, why) = choose(None, Some(dll.as_path()));
        assert_eq!(compiler, format!("{:?}", Some(wgpu::Dx12Compiler::DynamicDxc { dxc_path: dll.to_string_lossy().into_owned() })));
        assert!(why.starts_with("dxc"), "{why}");
        let (compiler, why) = choose(None, None);
        assert_eq!(compiler, format!("{:?}", Some(wgpu::Dx12Compiler::Fxc)));
        assert!(why.starts_with("fxc"), "{why}");
        // The variable wins, read by wgpu.
        for beside in [None, Some(dll.as_path())] {
            assert_eq!(choose(Some("fxc"), beside), ("None".to_string(), "WGPU_DX12_COMPILER=fxc".to_string()));
        }
    }

    #[test]
    fn dx12_takes_precompiled_shaders_only_with_the_dxc_beside_and_no_debug() {
        let set = super::Dx12ShaderSet { path: std::path::Path::new("game").join(super::DX12_SHADERS_FILE), shader_model: 0, shaders: 3 };
        let dxc = wgpu::Dx12Compiler::DynamicDxc { dxc_path: super::DXC_DLL.into() };
        let fxc = wgpu::Dx12Compiler::Fxc;
        let decide = super::dx12_shaders_for;
        let (used, why) = decide(Some(&set), Some(&dxc), false, None);
        assert_eq!(used.as_deref(), Some(set.path.as_path()));
        assert!(why.starts_with("precompiled: 3"), "{why}");
        let off = [
            decide(None, Some(&dxc), false, None),
            decide(Some(&set), Some(&dxc), false, Some("compile")),
            decide(Some(&set), Some(&dxc), true, None),
            decide(Some(&set), Some(&fxc), false, None),
            decide(Some(&set), None, false, None),
        ];
        for (used, why) in off {
            assert!(used.is_none() && why.starts_with("compiled at run time: "), "{why}");
        }
        // Anything else in the variable leaves them on.
        assert!(decide(Some(&set), Some(&dxc), false, Some("1")).0.is_some());
    }

    #[test]
    fn a_dx12_shader_set_is_known_by_its_header() {
        let dir = std::env::temp_dir().join(format!("rts-dx12-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(super::DX12_SHADERS_FILE);
        let mut bytes = super::DX12_SHADERS_MAGIC.to_vec();
        bytes.extend(6u32.to_le_bytes());
        bytes.extend(104u32.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        let set = super::read_dx12_shader_set(&path).expect("a set");
        assert_eq!((set.shader_model, set.shaders), (6, 104));
        bytes[0] = b'X';
        std::fs::write(&path, &bytes).unwrap();
        assert!(super::read_dx12_shader_set(&path).is_none(), "not a set");
        assert!(super::read_dx12_shader_set(&dir.join("missing")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// The entity table's layouts (`render/table.rs`, `render/frame_compute.rs`)
// and the rules every pass reading it shares, so the pass that lists what a
// view shows and the shader that draws it can't disagree. No bindings here:
// each user binds the buffers it reads and passes values in.

// One entity for one tick (`table::Row`, 80 bytes). Last tick's values are
// the same slot of the previous tick's buffer.
struct Row {
    position: vec3<f32>,
    flags: u32,
    rotation: vec4<f32>,
    scale: vec3<f32>,
    // Its mesh family (the mesh blueprint); NONE without one.
    mesh: u32,
    blueprint: u32,
    health_build: u32,
    work_shield: u32,
    mesh_tick: u32,
    // xy = tread scroll, z = its block of the pose ops (NONE: no ops),
    // w = half width and depth (f16s); xyz = the launch point when
    // LAUNCHED.
    extra: vec4<u32>,
};

// `table::flags`.
const ALIVE: u32 = 1u;
const NEW: u32 = 2u;
const KIND_SHIFT: u32 = 2u;
const SIGHTING_SHIFT: u32 = 5u;
const ICONIC: u32 = 0x80u;
const BAR: u32 = 0x100u;
const ATTACHED: u32 = 0x200u;
const IN_BUILDER: u32 = 0x400u;
const BUILDING: u32 = 0x800u;
const ARMY_SHIFT: u32 = 12u;
const NAMED: u32 = 0x100000u;
const FAKE: u32 = 0x200000u;
const LAUNCHED: u32 = 0x400000u;
// The fuel ratio, 9 bits from FUEL_SHIFT: 0..FUEL_FULL, FUEL_NONE: none.
const FUEL_SHIFT: u32 = 23u;
const FUEL_FULL: u32 = 510u;
const FUEL_NONE: u32 = 511u;

// `table::badges`: the top bits of `mesh_tick`, over the tick itself.
const BADGE_PAUSED: u32 = 0x40000000u;
const BADGE_STUNNED: u32 = 0x80000000u;
const MESH_TICK: u32 = 0x3fffffffu;

const KIND_UNIT: u32 = 0u;
const KIND_STRUCTURE: u32 = 1u;
const KIND_PROJECTILE: u32 = 3u;
const SIGHTING_SEEN: u32 = 0u;
const SIGHTING_BLIP: u32 = 1u;
const SIGHTING_IDENTIFIED: u32 = 3u;

const NONE: u32 = 0xffffffffu;

// The helpers below take a row's fields, never a `Row`: a struct loaded
// whole from a buffer and passed by value reads the members after a `vec3`
// four bytes late on Qualcomm's Vulkan drivers (Adreno X1 on Windows,
// Adreno 6xx on Android; gfx-rs/wgpu#10621), and `Row` has two (`flags`,
// `mesh`). `no_function_takes_a_struct_with_a_packed_vec3` holds the
// shaders to it.
fn row_kind(flags: u32) -> u32 { return (flags >> KIND_SHIFT) & 7u; }
fn row_sighting(flags: u32) -> u32 { return (flags >> SIGHTING_SHIFT) & 3u; }
fn row_army(flags: u32) -> u32 { return (flags >> ARMY_SHIFT) & 0xffu; }

// An entity as the frame draws it, blended between the two ticks (the
// blend pass writes one per slot, 96 bytes; the few the CPU authors, ghosts
// and the interface's meshes, have the same form): the world matrix's
// three rows (the position is their w) and what the mesh passes read per
// instance.
struct Instance {
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    // rgb = the team colour (negative: none), a = the fraction built (0
    // for a projectile).
    color: vec4<f32>,
    // xy = tread scroll, z = health, w = ticks since it took its mesh.
    misc: vec4<f32>,
    // x = its first bone matrix in the palette (NONE: rest pose), y = its
    // army's band of the Seraphim falloff ramp (NONE: none), z = 1 for a
    // unit under construction, w = a lifetime in seconds as float bits (the
    // interface's timed meshes).
    bits: vec4<u32>,
};

fn instance_position(i: Instance) -> vec3<f32> {
    return vec3<f32>(i.m0.w, i.m1.w, i.m2.w);
}

// What a frame's passes share (`frame_compute::FrameUniform`).
struct Frame {
    // x = the blend fraction between the two ticks, y = the strategic
    // icons' scale (`ui_StrategicIconScale`), z = physical pixels per
    // interface pixel, w = the interface atlas's size in texels.
    blend: vec4<f32>,
    // x = slots, y = icon order entries, z = the hovered icon's slot
    // (NONE), w = option bits (OPTION_*).
    counts: vec4<u32>,
    // x = words per icon list, y = visible entries per view, z = the land
    // contact's icon entry (a fake with no icon of its own), w = where the
    // projectiles' icons start in the blueprint table.
    lists: vec4<u32>,
    // x = mesh order entries, y = words per mesh list, z = world views
    // with mesh lists (the first so many cull views), w = mesh assets.
    meshes: vec4<u32>,
    // x = the game tick the frame shows, with its fraction (a mesh's age
    // counts from it).
    time: vec4<f32>,
    // x = mesh families, y and z = the pause and the stun badge's icon
    // entries (NONE: no texture), w = 1 when some unit has a badge.
    tables: vec4<u32>,
    // The lifebars' rule (`bar_shown`): x = BARS_* bits, y = the slot of
    // the unit under the cursor (NONE).
    bars: vec4<u32>,
    // A bit per army (0 to 127, then 128 to 255): the player's own and
    // its allies'.
    allies_low: vec4<u32>,
    allies_high: vec4<u32>,
};

// Lifebars are drawn at all (moho's `ui_RenderUnitBars`); attached units'
// too (the profile's `show_attached_unit_lifebars`); enemies' in sight too
// (`UI_ForceLifbarsOnEnemy`); the player observes (every army's show).
const BARS_ON: u32 = 1u;
const BARS_ATTACHED: u32 = 2u;
const BARS_FORCE_ENEMY: u32 = 4u;
const BARS_OBSERVER: u32 = 8u;
// View depth from which lifebars aren't drawn (moho's `ui_LifebarLOD`;
// `overlays::LIFEBAR_LOD`).
const LIFEBAR_LOD: f32 = 200.0;
// World units a lifebar may reach from its unit (its width, its offset):
// a unit that far outside a view is still listed.
const BAR_REACH: f32 = 16.0;

// Always Show Strategic Icons.
const OPTION_ALWAYS_ICONS: u32 = 1u;
// Meshes are never culled and always at their first level (tests that read
// every entity's bones).
const OPTION_NO_CULL: u32 = 2u;
// No instance reads the bone palette: every mesh in its rest pose
// (`RTS_GFX_DEBUG=rest-pose`, `render::gfx_debug`).
const OPTION_REST_POSE: u32 = 4u;

// The cull views of a frame: the world views, then the minimap.
const VIEWS: u32 = 5u;
// Icon lists per view: FA's four layers, bottom first, then the icon under
// the cursor (drawn over every layer), then the projectiles' (drawn first,
// under every unit's: `frame_compute.wesl` `ICON_LIST_ORDER`). And one that
// is no icon's: the view's lifebars (`bar_shown`), listed by the same
// passes over the same order and drawn under the icons (`icons.wesl`
// `vs_bar`); an entry can be in it and in one of the icons' lists.
const ICON_LISTS: u32 = 7u;
const BAR_LIST: u32 = 6u;
const HOVERED_LIST: u32 = 4u;
const SELECTED_LIST: u32 = 3u;
const PROJECTILE_LIST: u32 = 5u;
// Zoom from which projectiles show as icons (moho's
// `UI_StrategicProjectileLOD`; `overlays::STRATEGIC_PROJECTILE_ZOOM`).
const PROJECTILE_ICON_ZOOM: f32 = 128.0;

// Sun shadow cascades (`globals::CASCADES`), a world view's mesh lists (the
// view's own, then one per cascade), and the levels of detail a mesh
// family has at most.
const CASCADES: u32 = 3u;
const MESH_LISTS: u32 = 4u;
const LEVELS: u32 = 4u;
// World units a mesh may lie outside a view and still be listed
// (interpolation and animation slack).
const CULL_MARGIN: f32 = 12.0;

const VIEW_WORLD: u32 = 0u;
const VIEW_MINIMAP: u32 = 1u;
const VIEW_OFF: u32 = 2u;

// A camera the frame lists entities for (`frame_compute::CullView`, 512
// bytes: a uniform's dynamic offset picks one).
struct CullView {
    view_proj: mat4x4<f32>,
    // Where it draws in the frame (window pixels: left, top, right,
    // bottom), and what its icons are clipped to.
    rect: vec4<f32>,
    clip: vec4<f32>,
    // The LOD plane: the metric of point p is dot(xyz, p) + w
    // (`camera::LodPlane`).
    lod: vec4<f32>,
    // x = zoom, y = pixels past the clip rectangle an icon's centre may be,
    // z = the camera's LOD scale (`SC_CameraScaleLOD`: `lod` includes it;
    // the lifebars' size doesn't).
    params: vec4<f32>,
    // x = VIEW_*, y = its index.
    kind: vec4<u32>,
    // The frustum's planes facing in (normalised: a sphere of radius r at p
    // is outside one where dot(xyz, p) + w < -r).
    planes: array<vec4<f32>, 6>,
    // Per sun shadow cascade: the sun view's x and y rows, and the square
    // it covers there (centre x, y, half size): `shadows::Cascades`.
    cascade_x: array<vec4<f32>, CASCADES>,
    cascade_y: array<vec4<f32>, CASCADES>,
    cascade_area: array<vec4<f32>, CASCADES>,
    // x = cascades in use (0: no sun shadows).
    @size(128) shadow: vec4<u32>,
};

// World position -> window pixels through `v` (`camera::Projector`); z = 0
// behind the camera.
fn view_pixel(v: CullView, p: vec3<f32>) -> vec3<f32> {
    let clip = v.view_proj * vec4<f32>(p, 1.0);
    if (clip.w <= 0.0) {
        return vec3<f32>(0.0);
    }
    let ndc = clip.xy / clip.w;
    let size = v.rect.zw - v.rect.xy;
    return vec3<f32>((ndc.x * 0.5 + 0.5) * size.x + v.rect.x, (0.5 - ndc.y * 0.5) * size.y + v.rect.y, 1.0);
}

// A view's frustum against a sphere.
fn in_frustum(v: CullView, centre: vec3<f32>, radius: f32) -> bool {
    for (var i = 0u; i < 6u; i++) {
        if (dot(v.planes[i].xyz, centre) + v.planes[i].w < -radius) {
            return false;
        }
    }
    return true;
}

// Whether `v` shows the lifebar of the entity in `slot`, drawn at `at`:
// moho's rule (MohoEngine.dll 0x10420869-0x10420911; `overlays::bar_visible`
// with `overlays::LIFEBAR_LOD` is the CPU's twin). A unit or structure that
// can carry one (`BAR`: `scene::shows_bar`), bars on, in a world view,
// nearer than the LOD in view depth and not past its mesh's last cutoff
// (`cutoff`: there the view shows its icon alone); the player's own and
// allied units
// (every unit when observing), or an enemy in sight that is forced or
// under the cursor; one attached to another only with the option on.
fn bar_shown(f: Frame, v: CullView, flags: u32, mesh: u32, slot: u32, at: vec3<f32>, cutoff: f32) -> bool {
    if ((flags & (ALIVE | BAR)) != (ALIVE | BAR) || v.kind.x != VIEW_WORLD || (f.bars.x & BARS_ON) == 0u) {
        return false;
    }
    if ((flags & ATTACHED) != 0u && (f.bars.x & BARS_ATTACHED) == 0u) {
        return false;
    }
    let army = row_army(flags);
    let word = select(f.allies_low, f.allies_high, army >= 128u)[(army >> 5u) & 3u];
    let allied = (word & (1u << (army & 31u))) != 0u;
    let enemy_shown = row_sighting(flags) == SIGHTING_SEEN && ((f.bars.x & BARS_FORCE_ENEMY) != 0u || slot == f.bars.y);
    if ((f.bars.x & BARS_OBSERVER) == 0u && !allied && !enemy_shown) {
        return false;
    }
    let metric = dot(v.lod.xyz, at) + v.lod.w;
    if (mesh != NONE && metric > cutoff && (f.counts.w & OPTION_NO_CULL) == 0u) {
        return false;
    }
    return metric / max(length(v.lod.xyz), 1e-6) < LIFEBAR_LOD;
}

// The badges `v` shows on an entity (BADGE_* bits of its `mesh_tick`), over
// its strategic icon, or alone where the view shows none (zoomed in): moho's
// rule (MohoEngine.dll 0x10420632..0x104209e5). The pause badge is for the
// player's own and allied units (every unit when observing), the stun one for
// any unit in sight.
fn badges_shown(f: Frame, v: CullView, flags: u32, mesh_tick: u32) -> u32 {
    let has = mesh_tick & (BADGE_PAUSED | BADGE_STUNNED);
    if (has == 0u || (flags & ALIVE) == 0u || v.kind.x == VIEW_OFF || row_sighting(flags) != SIGHTING_SEEN) {
        return 0u;
    }
    let army = row_army(flags);
    let word = select(f.allies_low, f.allies_high, army >= 128u)[(army >> 5u) & 3u];
    let friendly = (f.bars.x & BARS_OBSERVER) != 0u || (word & (1u << (army & 31u))) != 0u;
    return select(has & BADGE_STUNNED, has, friendly);
}

// A blueprint's strategic icon (`frame_compute::BlueprintRow`): its own
// icon's entry and its contact shape's (NONE: none), the zoom it fades in
// from (negative: none), its draw layer. After the blueprints
// (`Frame::lists.w`), the projectiles' icons by index: `full` the texture's
// entry (NONE: a plain square), `fade_zoom` its size in interface pixels
// (0: no icon).
struct Blueprint {
    full: u32,
    contact: u32,
    fade_zoom: f32,
    layer: u32,
};

// An icon's four states in the interface atlas (rest, over, selected,
// selected + over): x = left | top << 16, y = width | height << 16 (texels;
// width 0: the state has no texture).
struct IconEntry {
    states: array<vec2<u32>, 4>,
};

// A mesh family (a mesh blueprint with its levels of detail;
// `frame_compute::FamilyRow`), by `Row::mesh`.
struct Family {
    // Each level's cutoff along the view (`LODCutoff`), nearest first.
    cutoffs: vec4<f32>,
    // Each level's mesh asset.
    assets: vec4<u32>,
    // x = levels (0: no such mesh), y = its skeleton in the pose data
    // (NONE: none loaded), z = its bones.
    info: vec4<u32>,
    // x = the last cutoff (huge: never past it): past it a view shows the
    // icon alone.
    past: vec4<f32>,
};

// A family this tick is a `vec4<u32>` (`frame_compute::FamilyTick`): x =
// where its entities start in the mesh order, y = how many, z = its first
// bone matrix in the palette (NONE: no skeleton yet).

// A mesh asset (one level of detail of a family; `frame_compute::AssetRow`).
struct Asset {
    index_count: u32,
    first_index: u32,
    base_vertex: u32,
    // ASSET_* bits, with its vertex motion, build style and level in its
    // family (the shifts below).
    flags: u32,
    // What its instances carry as their technique (`GpuModel::
    // technique_value`), and its `Shading`.
    technique: f32,
    shading: f32,
    // Its farthest vertex from the origin (mesh units).
    radius: f32,
    family: u32,
};

const ASSET_READY: u32 = 1u;
const ASSET_WRECK: u32 = 2u;
const ASSET_CUTOUT: u32 = 4u;
const ASSET_EFFECT: u32 = 8u;
const ASSET_SCROLLS: u32 = 16u;
const ASSET_BUILD: u32 = 32u;
const ASSET_SHIELD: u32 = 64u;
// Casts no sun shadow (shields, most effect techniques).
const ASSET_NO_SHADOW: u32 = 128u;
// Its shader reads the mesh's age (others' instances carry 0).
const ASSET_TIMED: u32 = 0x40000u;
const ASSET_MOTION_SHIFT: u32 = 8u;
const ASSET_STYLE_SHIFT: u32 = 12u;
const ASSET_LEVEL_SHIFT: u32 = 16u;

// One pose op for both ticks (`render_pose::OpRecord`, 32 bytes), floats as
// bits: `pose.wesl` reads them. The first record of an entity's block is
// its header: a.x = the records after it, a.y = its place among its
// family's posed entities (its run of the palette).
struct OpRecord {
    a: vec4<u32>,
    b: vec4<u32>,
};

// The level of detail `v` draws an entity's mesh at (NONE: no mesh there):
// - a radar or sonar contact, or a unit seen before and on radar now (a
//   structure shows as remembered): never the mesh;
// - past its family's last cutoff along the view (at this tick's
//   position): none (moho shows nothing there but the icon); else the
//   first level whose cutoff is beyond it.
// `scene::mesh_level` is the CPU's twin (effects follow the bones of what
// is drawn).
fn mesh_level(f: Frame, v: CullView, flags: u32, position: vec3<f32>, fam: Family) -> u32 {
    let sighting = row_sighting(flags);
    if (sighting == SIGHTING_BLIP || (sighting == SIGHTING_IDENTIFIED && row_kind(flags) != KIND_STRUCTURE)) {
        return NONE;
    }
    if ((f.counts.w & OPTION_NO_CULL) != 0u) {
        return select(NONE, 0u, fam.info.x > 0u);
    }
    let metric = dot(v.lod.xyz, position) + v.lod.w;
    for (var l = 0u; l < fam.info.x; l++) {
        if (metric <= fam.cutoffs[l]) {
            return l;
        }
    }
    return NONE;
}

// What a view shows of an entity's strategic icon.
struct IconShow {
    // Its icon entry; NONE: not shown (a projectile's: its plain square).
    entry: u32,
    shown: bool,
    alpha: f32,
    // The list it draws in (`ICON_LISTS`) and the state's texture.
    list: u32,
    state: u32,
    // The contacts' grey, not its army's colour.
    grey: bool,
    // A projectile's icon.
    projectile: bool,
};

// The strategic icon `v` shows for an entity: its row this tick, its
// blueprint's icon, its mesh family's last LOD cutoff (`cutoff`: huge when
// it has none) and whether it is selected or under the cursor.
// - A radar or sonar contact: its blueprint's contact shape, grey, at any
//   zoom, on the bottom layer (its own layer would give its kind away).
// - A unit seen before and on radar now: its own icon at any zoom.
// - A unit or structure: its icon once the view is past the mesh's last
//   cutoff at its position, or zoomed out past the blueprint's
//   `IconFadeInZoom`, fading in over the next 15% of zoom; with Always Show
//   Strategic Icons, at any zoom.
// - A jammer's fake: the jammer's contact shape (the land one without).
// - A projectile with an icon (`bp` is the icon's row): zoomed out past
//   moho's `UI_StrategicProjectileLOD`, a plain square or its texture,
//   under the units' icons (moho's `UI_forceWeaponsToYellow`,
//   MohoEngine.dll 0x104272f0).
// The minimap shows every army's units and structures at any zoom, with no
// `_over` state.
fn icon_shown(f: Frame, v: CullView, flags: u32, position: vec3<f32>, mesh: u32, bp: Blueprint, cutoff: f32, selected: bool, hovered: bool) -> IconShow {
    var o: IconShow;
    o.entry = NONE;
    o.shown = false;
    o.alpha = 1.0;
    o.list = 0u;
    o.state = 0u;
    o.grey = false;
    o.projectile = false;
    if ((flags & ALIVE) == 0u || v.kind.x == VIEW_OFF) {
        return o;
    }
    let minimap = v.kind.x == VIEW_MINIMAP;
    let named = (flags & NAMED) != 0u;
    let kind = row_kind(flags);
    if (kind == KIND_PROJECTILE) {
        if (named && v.params.x >= PROJECTILE_ICON_ZOOM && bp.fade_zoom > 0.0) {
            o.entry = bp.full;
            o.shown = true;
            o.list = PROJECTILE_LIST;
            o.projectile = true;
        }
        return o;
    }
    if ((flags & FAKE) != 0u) {
        if (!minimap) {
            o.entry = select(f.lists.z, bp.contact, named);
            o.grey = true;
        }
        o.shown = o.entry != NONE;
        return o;
    }
    if (!named) {
        return o;
    }
    let sighting = row_sighting(flags);
    if (minimap) {
        if (kind > KIND_STRUCTURE || row_army(flags) == 0u) {
            return o;
        }
        if (sighting == SIGHTING_BLIP) {
            o.entry = bp.contact;
            o.grey = true;
            o.shown = o.entry != NONE;
            return o;
        }
        o.entry = bp.full;
        o.list = select(bp.layer, SELECTED_LIST, selected);
        o.state = select(0u, 2u, selected);
        o.shown = o.entry != NONE;
        return o;
    }
    if (sighting == SIGHTING_BLIP) {
        o.entry = bp.contact;
        o.grey = true;
    } else if (sighting == SIGHTING_IDENTIFIED && kind != KIND_STRUCTURE) {
        o.entry = bp.full;
        o.list = bp.layer;
    } else if ((flags & ICONIC) != 0u) {
        let past = mesh != NONE && dot(v.lod.xyz, position) + v.lod.w > cutoff;
        if (!past && (f.counts.w & OPTION_ALWAYS_ICONS) == 0u) {
            if (bp.fade_zoom < 0.0 || v.params.x < bp.fade_zoom) {
                return o;
            }
            o.alpha = clamp((v.params.x - bp.fade_zoom) / max(bp.fade_zoom * 0.15, 1.0), 0.0, 1.0);
        }
        o.entry = bp.full;
        o.list = bp.layer;
    } else {
        return o;
    }
    if (selected) {
        o.list = SELECTED_LIST;
    }
    if (hovered) {
        o.list = HOVERED_LIST;
    }
    o.state = select(0u, 2u, selected) + select(0u, 1u, hovered);
    o.shown = o.entry != NONE;
    return o;
}

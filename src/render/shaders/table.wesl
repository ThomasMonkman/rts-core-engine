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
    // xy = tread scroll, z = first pose op, w = half width and depth
    // (f16s); xyz = the launch point when LAUNCHED.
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

const KIND_UNIT: u32 = 0u;
const KIND_STRUCTURE: u32 = 1u;
const SIGHTING_BLIP: u32 = 1u;
const SIGHTING_IDENTIFIED: u32 = 3u;

const NONE: u32 = 0xffffffffu;

fn row_kind(r: Row) -> u32 { return (r.flags >> KIND_SHIFT) & 7u; }
fn row_sighting(r: Row) -> u32 { return (r.flags >> SIGHTING_SHIFT) & 3u; }
fn row_army(r: Row) -> u32 { return (r.flags >> ARMY_SHIFT) & 0xffu; }

// An entity as the frame draws it, blended between the two ticks (the
// blend pass writes one per slot, 80 bytes): the world matrix's three rows
// (the position is their w), then two words the mesh passes fill when they
// draw from here (team colour and its fourth component; scroll, the mesh's
// age, the ramp band).
struct Instance {
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    color: vec4<f32>,
    misc: vec4<f32>,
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
    // (NONE), w = option bits (1: Always Show Strategic Icons).
    counts: vec4<u32>,
    // x = words per icon list, y = visible entries per view, z = the land
    // contact's icon entry (a fake with no icon of its own).
    lists: vec4<u32>,
};

// The cull views of a frame: the world views, then the minimap.
const VIEWS: u32 = 5u;
// Icon lists per view: FA's four layers, bottom first, then the icon under
// the cursor (drawn over every layer).
const ICON_LISTS: u32 = 5u;
const HOVERED_LIST: u32 = 4u;
const SELECTED_LIST: u32 = 3u;

const VIEW_WORLD: u32 = 0u;
const VIEW_MINIMAP: u32 = 1u;
const VIEW_OFF: u32 = 2u;

// A camera the frame lists entities for (`frame_compute::CullView`, 256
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
    // x = zoom, y = pixels past the clip rectangle an icon's centre may be.
    params: vec4<f32>,
    // x = VIEW_*, y = its index.
    @size(128) kind: vec4<u32>,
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

// A blueprint's strategic icon (`frame_compute::BlueprintRow`): its own
// icon's entry and its contact shape's (NONE: none), the zoom it fades in
// from (negative: none), its draw layer.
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

// What a view shows of an entity's strategic icon.
struct IconShow {
    // Its icon entry; NONE: not shown.
    entry: u32,
    alpha: f32,
    // The list it draws in (`ICON_LISTS`) and the state's texture.
    list: u32,
    state: u32,
    // The contacts' grey, not its army's colour.
    grey: bool,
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
// The minimap shows every army's units and structures at any zoom, with no
// `_over` state.
fn icon_shown(f: Frame, v: CullView, row: Row, bp: Blueprint, cutoff: f32, selected: bool, hovered: bool) -> IconShow {
    var o: IconShow;
    o.entry = NONE;
    o.alpha = 1.0;
    o.list = 0u;
    o.state = 0u;
    o.grey = false;
    if ((row.flags & ALIVE) == 0u || v.kind.x == VIEW_OFF) {
        return o;
    }
    let minimap = v.kind.x == VIEW_MINIMAP;
    let named = (row.flags & NAMED) != 0u;
    if ((row.flags & FAKE) != 0u) {
        if (!minimap) {
            o.entry = select(f.lists.z, bp.contact, named);
            o.grey = true;
        }
        return o;
    }
    if (!named) {
        return o;
    }
    let kind = row_kind(row);
    let sighting = row_sighting(row);
    if (minimap) {
        if (kind > KIND_STRUCTURE || row_army(row) == 0u) {
            return o;
        }
        if (sighting == SIGHTING_BLIP) {
            o.entry = bp.contact;
            o.grey = true;
            return o;
        }
        o.entry = bp.full;
        o.list = select(bp.layer, SELECTED_LIST, selected);
        o.state = select(0u, 2u, selected);
        return o;
    }
    if (sighting == SIGHTING_BLIP) {
        o.entry = bp.contact;
        o.grey = true;
    } else if (sighting == SIGHTING_IDENTIFIED && kind != KIND_STRUCTURE) {
        o.entry = bp.full;
        o.list = bp.layer;
    } else if ((row.flags & ICONIC) != 0u) {
        let past = row.mesh != NONE && dot(v.lod.xyz, row.position) + v.lod.w > cutoff;
        if (!past && (f.counts.w & 1u) == 0u) {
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
    return o;
}

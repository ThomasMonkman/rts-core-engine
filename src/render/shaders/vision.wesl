// Fog of war's vision circles (`render/vision.rs`) as every shader that
// fogs reads them: the frame's circles (blended between the two ticks by
// `vision_blend.wesl`), binned over the whole map into one grid
// (`ranges_grid`'s layout), so the world views (`globals.wesl` `in_vision`)
// and the minimap (`minimap.wesl`) ask the same question of the same data.
// Bindings 12 to 14 of group 0, wherever this is imported.
import package::ranges_grid::{Ring, CELL_WORDS, OVERFLOW};

@group(0) @binding(12) var<storage, read> vision_rings: array<Ring>;
@group(0) @binding(13) var<storage, read> vision_cells: array<u32>;
@group(0) @binding(14) var<storage, read> vision_lists: array<u32>;

fn in_circle(r: Ring, xz: vec2<f32>) -> bool {
    let d = xz - r.center_band.xy;
    return dot(d, d) <= r.radii.x * r.radii.x;
}

// Is world `xz` inside one of the vision circles (moho's vision volumes,
// `vision.fx` `CastVision`)? `grid`: the grid's origin (world xz), cell
// size and the number of circles (0: none, nothing is in vision); `dims`:
// its cells across and down. A covered cell is inside a circle throughout,
// an empty one in none; an edge cell tests the circles it lists.
fn in_vision_at(xz: vec2<f32>, grid: vec4<f32>, dims: vec4<u32>) -> bool {
    let count = u32(grid.w);
    if (count == 0u) { return false; }
    let at = floor((xz - grid.xy) / grid.z);
    if (any(at < vec2<f32>(0.0)) || any(at >= vec2<f32>(dims.xy))) { return false; }
    let base = 1u + (u32(at.y) * dims.x + u32(at.x)) * CELL_WORDS;
    if (vision_cells[base] != 0u) { return true; }
    let n = vision_cells[base + 1u];
    let start = vision_cells[base + 2u];
    var inside = false;
    if (n == 0u) {
        return false;
    } else if (start == OVERFLOW) {
        for (var k = 0u; k < count && !inside; k++) {
            inside = in_circle(vision_rings[k], xz);
        }
    } else {
        // (Never past the lists, whatever the counts say.)
        let end = min(start + min(n, count), arrayLength(&vision_lists));
        for (var k = start; k < end && !inside; k++) {
            inside = in_circle(vision_rings[vision_lists[k]], xz);
        }
    }
    return inside;
}

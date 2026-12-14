// Records written into a table's buffer where they changed
// (`render/table.rs` `Scatter`): the tick job uploads the changed records
// of a delta ring packed together, each after its index, and one invocation
// per record copies it to its place. For changes spread thinly over a large
// buffer (the pose ops: a few of every entity's block each tick), where
// neither a write per run nor the whole buffer is cheap.
//
// `patches[0]` is the words in a record (W); then per record its index and
// its W words.
@group(0) @binding(0) var<storage, read> patches: array<u32>;
@group(0) @binding(1) var<storage, read_write> records: array<u32>;

@compute @workgroup_size(64) fn cs_scatter(@builtin(global_invocation_id) id: vec3<u32>) {
    let words = patches[0];
    // (A record is a few words: anything else is not a patch list.)
    if (words == 0u || words > 64u) {
        return;
    }
    let src = 1u + id.x * (words + 1u);
    if (src + words >= arrayLength(&patches)) {
        return;
    }
    let dst = patches[src] * words;
    for (var k = 0u; k < words; k++) {
        records[dst + k] = patches[src + 1u + k];
    }
}

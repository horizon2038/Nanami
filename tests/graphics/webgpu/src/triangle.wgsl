@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let x = select(-1.0, 1.0, i == 1u);
    let y = select(1.0, -1.0, i == 2u);
    return vec4f(x, y, 0, 1);
}

@fragment
fn fragment() -> @location(0) vec4f {
    return vec4f(0, 1, 0, 1);
}

@group(0) @binding(0) var<storage, read_write> pixels: array<u32>;

@compute @workgroup_size(64)
fn compute(@builtin(global_invocation_id) id: vec3u) {
    pixels[id.x] ^= id.x;
}

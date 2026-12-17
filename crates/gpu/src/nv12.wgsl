@group(0) @binding(2) var<storage, read_write> planes: array<u32>;

fn yuv(x: u32, y: u32) -> vec3<f32> {
    let c = textureLoad(accum, vec2<u32>(x, y), 0).rgb;
    let rgb = vec3<f32>(srgb_lut_channel(c.r), srgb_lut_channel(c.g), srgb_lut_channel(c.b));
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    return vec3<f32>(16.0 + 219.0 * luma, (rgb.b - luma) / 1.8556, (rgb.r - luma) / 1.5748);
}

fn pack_codes(v: vec4<f32>) -> u32 {
    let c = vec4<u32>(v + vec4<f32>(0.5));
    return c.x | (c.y << 8u) | (c.z << 16u) | (c.w << 24u);
}

@compute @workgroup_size(8, 8)
fn resolve_nv12(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(accum, 0);
    let x = id.x * 4u;
    let y = id.y * 2u;
    if x >= size.x || y >= size.y { return; }
    let pitch = ((size.x + 255u) / 256u) * 64u;
    let x2 = min(x + 2u, size.x - 2u);
    let a = yuv(x, y);
    let b = yuv(x + 1u, y);
    let c = yuv(x2, y);
    let d = yuv(x2 + 1u, y);
    let e = yuv(x, y + 1u);
    let f = yuv(x + 1u, y + 1u);
    let g = yuv(x2, y + 1u);
    let h = yuv(x2 + 1u, y + 1u);
    planes[y * pitch + id.x] = pack_codes(vec4<f32>(a.x, b.x, c.x, d.x));
    planes[(y + 1u) * pitch + id.x] = pack_codes(vec4<f32>(e.x, f.x, g.x, h.x));
    let uv = vec4<f32>((a + b + e + f).yz, (c + d + g + h).yz);
    planes[(size.y + id.y) * pitch + id.x] = pack_codes(vec4<f32>(128.0) + 56.0 * uv);
}

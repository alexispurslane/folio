fn premultiply(color: vec4<f32>) -> vec4<f32> {
    return vec4(color.xyz * color.a, color.a);
}

fn unpack_color(data: vec2<u32>) -> vec4<f32> {
    return premultiply(unpack_u32(data));
}

// IEEE 754-2008 binary16 -> binary32 decode using pure u32 bit operations.
// Avoids WGSL `unpack2x16float`, which wgpu/naga 27 rejects on GPUs without
// `Capabilities::SHADER_FLOAT16_IN_FLOAT32` (such as OpenGL ES 3.0 and Android
// Emulator / SwiftShader Vulkan drivers).
fn unpack_f16(h: u32) -> f32 {
    let sign = (h & 0x8000u) << 16u;
    let exp = (h >> 10u) & 0x1Fu;
    let mant = h & 0x03FFu;
    if (exp == 0u) {
        if (mant == 0u) {
            return bitcast<f32>(sign);
        }
        let mag = f32(mant) * 5.960464477539063e-8;
        return select(mag, -mag, sign != 0u);
    }
    if (exp == 31u) {
        return bitcast<f32>(sign | 0x7F800000u | (mant << 13u));
    }
    let f32_exp = (exp + 112u) << 23u;
    return bitcast<f32>(sign | f32_exp | (mant << 13u));
}

fn unpack_u32(data: vec2<u32>) -> vec4<f32> {
    let g = unpack_f16(data.x & 0xFFFFu);
    let r = unpack_f16((data.x >> 16u) & 0xFFFFu);
    let a = unpack_f16(data.y & 0xFFFFu);
    let b = unpack_f16((data.y >> 16u) & 0xFFFFu);

    return vec4<f32>(r, g, b, a);
}

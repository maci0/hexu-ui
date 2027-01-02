@group(0) @binding(0) var captured: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let points = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(points[index], 0.0, 1.0);
}

@fragment
fn fragment(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let max_coord = max(vec2<i32>(textureDimensions(captured, 0)) - vec2<i32>(1), vec2<i32>(0));
    return textureLoad(captured, clamp(vec2<i32>(pixel.xy), vec2<i32>(0), max_coord), 0);
}

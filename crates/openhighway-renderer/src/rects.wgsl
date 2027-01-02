struct Transform {
    // Position in pixels = position * scale + offset
    scale: vec2<f32>,
    offset: vec2<f32>,
    viewport: vec2<f32>,
}

@group(0) @binding(0) var<uniform> transform: Transform;

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) color: vec4<f32>,
}

@vertex
fn vs_main(
    @builtin(vertex_index) index: u32,
    @location(0) bounds: vec4<f32>,
    @location(1) color: vec4<f32>,
) -> Vertex {
    let a = bounds.xy * transform.scale + transform.offset;
    let b = bounds.zw * transform.scale + transform.offset;
    // Whole pixels, so that thin shapes do not fall between pixel centers.
    let low = clamp(floor(min(a, b)), vec2(0.0), transform.viewport);
    let high = clamp(ceil(max(a, b)), vec2(0.0), transform.viewport);
    // Corners of a triangle strip.
    let corner = vec2(f32(index & 1u), f32(index >> 1u));
    let pixel = mix(low, high, corner);
    let ndc = pixel / transform.viewport * vec2(2.0, -2.0) + vec2(-1.0, 1.0);
    return Vertex(vec4(ndc, 0.0, 1.0), color);
}

@fragment
fn fs_main(vertex: Vertex) -> @location(0) vec4<f32> {
    return vertex.color;
}

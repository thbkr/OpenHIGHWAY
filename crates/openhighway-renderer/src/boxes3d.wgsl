// Draws the boxes of a `Viewport3dScene`. Everything that a user changes while looking at a region is in
// this uniform: the buffers with the boxes stay as they are. `Viewport3dScene::visible_box` and `cpu3d.rs`
// do the same on the CPU and have to be changed together with this.
struct View {
    view_projection: mat4x4<f32>,
    clip_min: vec3<f32>,
    z_scale: f32,
    clip_max: vec3<f32>,
    explode_step: f32,
    // A bit for each layer.
    layer_mask: vec4<u32>,
    // Width of the edges, and the height of the highest layer. In micrometers on the screen.
    bevel: f32,
    height: f32,
}

@group(0) @binding(0) var<uniform> view: View;

const LAYER_INDEX: u32 = 0xFFu;
const MAX_LAYERS: u32 = 128u;
const BIT_OVERLAY: u32 = 0x200u;
const BIT_SUBSTRATE: u32 = 0x400u;
const BIT_HEATMAP: u32 = 0x800u;
const TOP_LAYER_SHIFT: u32 = 16u;

struct Fragment {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // From zero to one.
    @location(1) height: f32,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(3) @interpolate(flat) normal: vec3<f32>,
    // Of the face, in micrometers on the screen.
    @location(4) @interpolate(flat) size: vec2<f32>,
    @location(5) @interpolate(flat) flags: u32,
    // One where a plane has cut through the box.
    @location(6) @interpolate(flat) cut_face: f32,
}

fn lift(layer: u32) -> f32 {
    return select(0.0, view.explode_step * f32(layer), layer < MAX_LAYERS);
}

fn is_visible(flags: u32) -> bool {
    let layer = flags & LAYER_INDEX;
    if (flags & BIT_OVERLAY) != 0u || layer >= MAX_LAYERS {
        return true;
    }
    return ((view.layer_mask[layer / 32u] >> (layer % 32u)) & 1u) != 0u;
}

// Less than this is rounding.
fn is_beyond(position: vec3<f32>, plane: vec3<f32>) -> vec3<bool> {
    return position > plane + 1e-4 + abs(plane) * 5e-7;
}

@vertex
fn vs_main(
    @builtin(vertex_index) index: u32,
    @location(0) box_min: vec3<f32>,
    @location(1) box_max: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) flags: u32,
) -> Fragment {
    var fragment: Fragment;
    // All corners at one place outside of the picture: nothing is drawn.
    fragment.position = vec4(2.0, 2.0, 2.0, 1.0);
    if !is_visible(flags) {
        return fragment;
    }

    let bottom = flags & LAYER_INDEX;
    let top = select(bottom, (flags >> TOP_LAYER_SHIFT) & LAYER_INDEX, (flags & BIT_OVERLAY) != 0u);
    var low = box_min + vec3(0.0, 0.0, lift(bottom));
    var high = box_max + vec3(0.0, 0.0, lift(top));
    // The floor does not belong to the layers that are cut in height.
    let is_floor = (flags & (BIT_SUBSTRATE | BIT_HEATMAP)) != 0u;
    let can_cut = vec3(true, true, !is_floor);
    let is_cut_low = select(vec3(false), is_beyond(-low, -view.clip_min), can_cut);
    let is_cut_high = select(vec3(false), is_beyond(high, view.clip_max), can_cut);
    low = select(low, max(low, view.clip_min), can_cut);
    high = select(high, min(high, view.clip_max), can_cut);
    low.z *= view.z_scale;
    high.z *= view.z_scale;
    if !all(low < high) {
        return fragment;
    }

    // Two triangles for each face, counterclockwise as seen from outside.
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
        vec2(0.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0),
    );
    let face = index / 6u;
    let axis = face / 2u;
    let is_high = (face & 1u) == 1u;
    var uv = corners[index % 6u];
    if !is_high {
        uv.x = 1.0 - uv.x;
    }
    let u_axis = (axis + 1u) % 3u;
    let v_axis = (axis + 2u) % 3u;
    // Not all platforms can write to a component with a variable index.
    let axes = vec3(0u, 1u, 2u);
    let is_normal = axes == vec3(axis);
    let across = select(vec3(uv.x), vec3(uv.y), axes == vec3(v_axis));
    let share = select(across, vec3(select(0.0, 1.0, is_high)), is_normal);
    // Not `mix`, which may miss the upper end.
    let position = select(low, high, share > vec3(0.5));
    let size = high - low;
    let is_cut = select(is_cut_low, is_cut_high, vec3(is_high));

    fragment.position = view.view_projection * vec4(position, 1.0);
    fragment.uv = uv;
    fragment.height = clamp(position.z / view.height, 0.0, 1.0);
    fragment.color = color;
    fragment.normal = select(vec3(0.0), vec3(select(-1.0, 1.0, is_high)), is_normal);
    fragment.size = vec2(size[u_axis], size[v_axis]);
    fragment.flags = flags;
    fragment.cut_face = select(0.0, 1.0, any(select(vec3(false), is_cut, is_normal)));
    return fragment;
}

const KEY_LIGHT: vec3<f32> = vec3(0.4187, -0.2991, 0.8574);
const FILL_LIGHT: vec3<f32> = vec3(-0.7318, 0.5750, 0.3659);

fn light(normal: vec3<f32>) -> vec3<f32> {
    let sky = normal.z * 0.5 + 0.5;
    let ambient = mix(vec3(0.30, 0.30, 0.36), vec3(0.50, 0.53, 0.60), sky);
    let key = max(dot(normal, KEY_LIGHT), 0.0) * vec3(0.62, 0.60, 0.56);
    let fill = max(dot(normal, FILL_LIGHT), 0.0) * vec3(0.20, 0.24, 0.32);
    return ambient + key + fill;
}

// One at the edges of a face, and zero from `width` on.
fn edge(distance: f32, start: f32, width: f32) -> f32 {
    return 1.0 - smoothstep(start * width, width, distance);
}

fn surface(f: Fragment) -> vec4<f32> {
    let inner = min(f.uv, 1.0 - f.uv) * f.size;
    let distance = min(inner.x, inner.y);
    let shorter = min(f.size.x, f.size.y);

    if (f.flags & BIT_OVERLAY) != 0u {
        // It glows, so the light does not matter.
        let rim = edge(distance, 0.5, min(0.12 * shorter, 3.0 * view.bevel));
        let color = f.color.rgb * (0.92 + 0.08 * f.normal.z);
        return vec4(mix(color, vec3(1.0), 0.45 * rim), mix(f.color.a, 1.0, 0.9 * rim));
    }
    if (f.flags & BIT_HEATMAP) != 0u {
        return vec4(f.color.rgb * (0.9 + 0.1 * f.normal.z), f.color.a);
    }
    var color = f.color.rgb * light(f.normal) * mix(0.80, 1.06, f.height);
    color *= 1.0 - 0.28 * edge(distance, 0.0, min(0.10 * shorter, view.bevel));
    if f.cut_face > 0.5 {
        let rim = edge(distance, 0.6, min(0.20 * shorter, 2.0 * view.bevel));
        color = mix(color * 1.12 + 0.06, vec3(1.0, 0.97, 0.82), 0.8 * rim);
    }
    return vec4(color, f.color.a);
}

@fragment
fn fs_opaque(f: Fragment) -> @location(0) vec4<f32> {
    return vec4(surface(f).rgb, 1.0);
}

@fragment
fn fs_translucent(f: Fragment) -> @location(0) vec4<f32> {
    return surface(f);
}

// Layers that would hide the vias in X-ray mode.
@fragment
fn fs_xray(f: Fragment) -> @location(0) vec4<f32> {
    let gray = dot(surface(f).rgb, vec3(0.299, 0.587, 0.114));
    return vec4(mix(vec3(0.46, 0.54, 0.66), vec3(gray), 0.45), 0.16);
}

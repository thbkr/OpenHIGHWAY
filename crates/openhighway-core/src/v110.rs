//! v1.1.0 shared contracts for GPU-Accelerated 3D IC Layout & DRC/Via Pillar Viewer:
//! 1. Physically accurate PDK 3D metal/via stackup metadata (`LayoutStackInfo`, `StackLayer3d`)
//! 2. Interactive 3D instanced viewport rendering with cross-section slicing, Z-exaggeration,
//!    exploded metal layers, X-ray via isolation, and 3D signoff/DRC/Via-Pillar overlays
//! 3. Vertical Via Pillar detection & single-cut EM/yield risk analysis (`ViaPillarResponse`)
//! 4. 3D ray-box click picking (`Pick3dRequest`, `Pick3dHit`, `Pick3dResponse`)
//! 5. Native & headless 3D PNG snapshot export (`SaveLayout3dPngRequest`, `SaveLayout3dPngResponse`)

use serde::{Deserialize, Serialize};

use crate::LayoutHeatmap;

// --- 1. PDK 3D Metal Stackup Metadata ---

/// Physical material classification used for 3D Z-stack ordering, lighting, and opacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerMaterial3d {
    Substrate,
    Well,
    Diffusion,
    Poly,
    Contact,
    Via,
    Metal,
    Mim,
    Passivation,
    Boundary,
    Other,
}

/// 3D elevation, thickness, and rendering metadata for one layer present in a layout document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StackLayer3d {
    pub gds_layer: u16,
    pub gds_datatype: u16,
    pub name: String,
    /// Mirrors `LayerInfo.category` (`"routing"`, `"via"`, `"device"`, `"cells"`, `"boundary"`, `"other"`).
    pub category: String,
    pub material: LayerMaterial3d,
    /// Bottom elevation above the silicon surface in micrometers (unexaggerated physical Z).
    pub z_min_um: f64,
    /// Top elevation above the silicon surface in micrometers (`>= z_min_um`).
    pub z_max_um: f64,
    /// Physical layer thickness in micrometers (`z_max_um - z_min_um`).
    pub thickness_um: f64,
    /// Default display color as `#RRGGBB`.
    pub color_hex: String,
    /// Default 3D opacity (`0.0..=1.0`).
    pub opacity: f32,
    /// Monotonic bottom-to-top stack order (`0` at substrate/well, increasing upward).
    pub stack_order: u32,
    /// For contacts and vias, the `[lower_layer, upper_layer]` names connected by this cut layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connects_layers: Option<[String; 2]>,
}

/// Complete 3D physical stackup resolved for a loaded layout document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutStackInfo {
    pub document_id: String,
    /// Detected PDK family (`"sky130"`, `"ihp-sg13g2"`, `"gf180mcu"`, `"asap7"`, `"nangate45"`), or `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdk: Option<String>,
    /// `"pdk_builtin"` when matched against a built-in PDK process stack, or `"generic_inferred"`.
    pub stack_source: String,
    /// Maximum unexaggerated physical stack height in micrometers across all layers.
    pub total_height_um: f64,
    /// Layers ordered bottom-to-top by `stack_order`.
    pub layers: Vec<StackLayer3d>,
}

// --- 2. 3D Camera, Slicing & Instanced Frame Rendering ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection3d {
    #[default]
    Perspective,
    Orthographic,
}

fn default_fov_deg() -> f64 {
    38.0
}

fn default_z_scale() -> f64 {
    6.0
}

fn default_true() -> bool {
    true
}

fn default_one() -> f64 {
    1.0
}

/// Orbit camera in world-space micrometers.
///
/// `target_um[2]` is specified in unexaggerated physical stack micrometers; the renderer
/// applies `z_scale` uniformly around `z = 0` so changing Z-exaggeration keeps the pivot stable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Camera3d {
    pub target_um: [f64; 3],
    /// Azimuth angle in degrees around the +Z axis (`0` = +X, `45` = NE isometric).
    pub yaw_deg: f64,
    /// Elevation angle in degrees above the XY die plane (clamped to `[2.0, 89.0]`).
    pub pitch_deg: f64,
    /// Distance from `target_um` in micrometers (`> 0`).
    pub distance_um: f64,
    /// Vertical field of view in degrees for perspective mode (clamped to `[10.0, 90.0]`).
    #[serde(default = "default_fov_deg")]
    pub fov_deg: f64,
    #[serde(default)]
    pub projection: Projection3d,
}

/// Normalized (`0.0..=1.0`) cross-section clipping box applied over the active XY ROI and Z stack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipPlanes3d {
    #[serde(default)]
    pub x_min_frac: f64,
    #[serde(default = "default_one")]
    pub x_max_frac: f64,
    #[serde(default)]
    pub y_min_frac: f64,
    #[serde(default = "default_one")]
    pub y_max_frac: f64,
    #[serde(default)]
    pub z_min_frac: f64,
    #[serde(default = "default_one")]
    pub z_max_frac: f64,
}

impl Default for ClipPlanes3d {
    fn default() -> Self {
        Self {
            x_min_frac: 0.0,
            x_max_frac: 1.0,
            y_min_frac: 0.0,
            y_max_frac: 1.0,
            z_min_frac: 0.0,
            z_max_frac: 1.0,
        }
    }
}

/// 3D signoff marker, DRC beacon, or Via Pillar highlight box rendered inside the depth-buffered scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Render3dOverlayBox {
    pub id: String,
    /// `"drc_violation"`, `"antenna_violation"`, `"timing_path"`, `"via_pillar"`, or `"inspect_hit"`.
    pub kind: String,
    /// XY footprint `[min_x, min_y, max_x, max_y]` in micrometers.
    pub bounds_um: [f64; 4],
    /// Optional explicit bottom Z in physical micrometers. Resolved from `layer_hint` or full stack when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z_min_um: Option<f64>,
    /// Optional explicit top Z in physical micrometers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z_max_um: Option<f64>,
    /// Optional layer name hint (e.g. `"met2"`, `"via3"`, `"TopMetal1"`) used to snap Z elevation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_hint: Option<String>,
    /// Optional `#RRGGBB` override color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_hex: Option<String>,
}

/// Compact 3D render request sent from UI/CLI to Rust. Large geometry stays in Rust/GPU VRAM;
/// only compact RGBA8 frames (or PNG bytes) cross the IPC/HTTP boundary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Viewport3dRequest {
    pub document_id: String,
    pub width_px: u32,
    pub height_px: u32,
    /// Optional XY Region-of-Interest `[min_x, min_y, max_x, max_y]` in micrometers.
    /// Defaults to the full layout document bounds when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roi_bounds_um: Option<[f64; 4]>,
    pub camera: Camera3d,
    /// Empty means all drawable 3D layers in the document.
    #[serde(default)]
    pub visible_layers: Vec<(u16, u16)>,
    /// Vertical Z exaggeration multiplier (clamped to `[1.0, 30.0]`, default `6.0`).
    #[serde(default = "default_z_scale")]
    pub z_scale: f64,
    /// Inter-layer vertical separation factor (`0.0` = physical stack, up to `3.0` = exploded view).
    #[serde(default)]
    pub explode_factor: f64,
    /// Draws a subtle silicon die substrate slab beneath `z = 0` for spatial grounding.
    #[serde(default = "default_true")]
    pub show_substrate: bool,
    /// X-ray via mode: dims non-via metal/device layers so via stacks and DRC beacons stand out.
    #[serde(default)]
    pub dim_non_vias: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<ClipPlanes3d>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlay_boxes: Vec<Render3dOverlayBox>,
    /// When `true`, also projects `.markers.json` overlays attached to the layout document.
    #[serde(default)]
    pub show_document_overlays: bool,
    /// `true` while the user is actively dragging/scrubbing; allows CPU fallback to use a faster
    /// reduced-detail LOD budget while GPU backends stay full detail.
    #[serde(default)]
    pub interactive: bool,
    /// Optional signoff heatmap (IR Drop, Dynamic IR Drop, Congestion, Density) projected onto the
    /// 3D die floor above the silicon substrate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heatmap: Option<LayoutHeatmap>,
}

// --- 3. 3D Ray-Box Click Picking ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pick3dRequest {
    pub viewport: Viewport3dRequest,
    /// Clicked canvas X coordinate in pixels (`0..width_px`).
    pub x_px: f64,
    /// Clicked canvas Y coordinate in pixels (`0..height_px`).
    pub y_px: f64,
    /// Optional project ID for enriching DEF instance/net metadata when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pick3dHit {
    /// `"metal"`, `"via"`, `"device"`, `"cell"`, `"macro"`, `"overlay"`, or `"substrate"`.
    pub kind: String,
    pub layer_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gds_layer: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gds_datatype: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<LayerMaterial3d>,
    /// XY bounding box `[min_x, min_y, max_x, max_y]` of the hit shape in micrometers.
    pub bounds_um: [f64; 4],
    /// Unexaggerated physical bottom Z in micrometers.
    pub z_min_um: f64,
    /// Unexaggerated physical top Z in micrometers.
    pub z_max_um: f64,
    /// Ray-box intersection point `[x, y, z]` in unexaggerated physical micrometers.
    pub hit_point_um: [f64; 3],
    /// Overlay ID when the user clicked a 3D DRC beacon or Via Pillar highlight box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pick3dResponse {
    pub document_id: String,
    pub x_px: f64,
    pub y_px: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit: Option<Pick3dHit>,
}

// --- 4. Via Pillar Detection & Vertical Stack Analysis ---

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViaPillarRequest {
    pub document_id: String,
    /// Optional XY analysis window `[min_x, min_y, max_x, max_y]` in micrometers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roi_bounds_um: Option<[f64; 4]>,
    /// Minimum consecutive stacked via levels required to report a pillar (default `2`, clamped `>= 2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_stack_depth: Option<u32>,
    /// Maximum number of pillars returned (default `200`, clamped to `1..=1000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pillars: Option<usize>,
}

/// Detected vertical stack of overlapping via/contact cuts across two or more consecutive via layers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViaPillar {
    pub id: String,
    /// Combined XY bounding box `[min_x, min_y, max_x, max_y]` in micrometers.
    pub bounds_um: [f64; 4],
    pub center_um: [f64; 2],
    pub z_min_um: f64,
    pub z_max_um: f64,
    /// Number of consecutive via/contact levels spanned (`>= 2`).
    pub stack_depth: u32,
    /// Ordered bottom-to-top via/contact layer names in this pillar.
    pub via_layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom_metal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_metal: Option<String>,
    /// Number of individual via cuts at each corresponding entry of `via_layers`.
    pub cut_counts: Vec<u32>,
    /// `true` when any level in the pillar relies on a single via cut (EM/yield weak link).
    pub single_cut_risk: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViaPillarResponse {
    pub document_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdk: Option<String>,
    pub analyzed_bounds_um: [f64; 4],
    pub total_via_shapes_scanned: usize,
    pub total_pillars_found: usize,
    pub single_cut_pillar_count: usize,
    pub max_stack_depth: u32,
    pub truncated: bool,
    pub pillars: Vec<ViaPillar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// --- 5. Native 3D PNG Snapshot Export ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveLayout3dPngRequest {
    pub viewport: Viewport3dRequest,
    /// Destination path chosen via the native save dialog (or CLI `--out`).
    pub output_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveLayout3dPngResponse {
    pub output_path: String,
    pub width_px: u32,
    pub height_px: u32,
    pub bytes_written: u64,
    pub backend_name: String,
    pub rendered_primitives: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_3d_request_defaults_roundtrip() {
        let json = r#"{
            "document_id": "demo_soc",
            "width_px": 800,
            "height_px": 600,
            "camera": {
                "target_um": [100.0, 100.0, 2.5],
                "yaw_deg": 45.0,
                "pitch_deg": 35.264,
                "distance_um": 240.0
            }
        }"#;
        let req: Viewport3dRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.camera.fov_deg, 38.0);
        assert_eq!(req.camera.projection, Projection3d::Perspective);
        assert_eq!(req.z_scale, 6.0);
        assert_eq!(req.explode_factor, 0.0);
        assert!(req.show_substrate);
        assert!(!req.dim_non_vias);
        assert!(!req.show_document_overlays);
        assert!(!req.interactive);
        assert!(req.heatmap.is_none());
        assert!(req.visible_layers.is_empty());
        assert!(req.overlay_boxes.is_empty());
        assert!(req.clip.is_none());

        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: Viewport3dRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.document_id, req.document_id);
        assert_eq!(decoded.camera, req.camera);
        assert_eq!(decoded.z_scale, req.z_scale);
        assert!(!decoded.interactive);
    }

    #[test]
    fn clip_planes_pick3d_and_via_pillar_roundtrip() {
        let clip: ClipPlanes3d = serde_json::from_str("{}").unwrap();
        assert_eq!(clip, ClipPlanes3d::default());

        let pick = Pick3dResponse {
            document_id: "results/sky130hd/top/6_final.gds".into(),
            x_px: 412.0,
            y_px: 288.0,
            hit: Some(Pick3dHit {
                kind: "via".into(),
                layer_name: "via2".into(),
                gds_layer: Some(69),
                gds_datatype: Some(44),
                material: Some(LayerMaterial3d::Via),
                bounds_um: [40.0, 50.0, 40.3, 50.3],
                z_min_um: 2.37,
                z_max_um: 2.79,
                hit_point_um: [40.15, 50.15, 2.58],
                overlay_id: Some("vp-1".into()),
                instance_name: None,
                cell_type: None,
                nets: vec![],
            }),
        };
        let pick_json = serde_json::to_string(&pick).unwrap();
        assert!(!pick_json.contains("nets"));
        let decoded_pick: Pick3dResponse = serde_json::from_str(&pick_json).unwrap();
        assert_eq!(pick, decoded_pick);

        let resp = ViaPillarResponse {
            document_id: "results/sky130hd/top/6_final.gds".into(),
            pdk: Some("sky130".into()),
            analyzed_bounds_um: [0.0, 0.0, 200.0, 200.0],
            total_via_shapes_scanned: 1420,
            total_pillars_found: 1,
            single_cut_pillar_count: 1,
            max_stack_depth: 3,
            truncated: false,
            pillars: vec![ViaPillar {
                id: "vp-1".into(),
                bounds_um: [40.0, 50.0, 40.5, 50.5],
                center_um: [40.25, 50.25],
                z_min_um: 1.37,
                z_max_um: 4.18,
                stack_depth: 3,
                via_layers: vec!["via".into(), "via2".into(), "via3".into()],
                bottom_metal: Some("met1".into()),
                top_metal: Some("met4".into()),
                cut_counts: vec![2, 1, 2],
                single_cut_risk: true,
            }],
            warnings: vec![],
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(!json.contains("warnings"));
        let decoded: ViaPillarResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(resp, decoded);
    }
}

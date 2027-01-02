//! v0.4.0 shared contracts for:
//! 1. Interactive Macro (SRAM/IP) & IO Pin Floorplan Editor (`inspect_macro_lef`, `validate_floorplan`)
//! 2. Multi-Clock Preflight & One-Click Starter Multi-Clock SDC Generator (`generate_starter_sdc`)
//! 3. High-Speed `slang` Deep RTL Scan (`deep_scan_rtl`)
//! 4. Local External Viewer Availability Probe (`check_external_viewers`)

use serde::{Deserialize, Serialize};

use crate::{DiagnosticSeverity, ExternalViewerKind, ProjectManifest, RtlScanReport};

// --- 1. Interactive Macro & IO Pin Floorplan Editor ---

/// Placement of a single hard-macro instance inside the floorplan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroInstancePlacement {
    /// Hierarchical or top-level RTL instance name (e.g. `"u_sram0"`).
    pub instance_name: String,
    /// References `MacroReference.name` in `ProjectManifest.macros`.
    pub macro_name: String,
    /// Lower-left X coordinate in micrometers.
    pub x_um: f64,
    /// Lower-left Y coordinate in micrometers.
    pub y_um: f64,
    /// OpenROAD/DEF orientation: `"N"`, `"S"`, `"FN"`, `"FS"`, `"E"`, `"W"`, `"FE"`, or `"FW"`.
    #[serde(default = "default_orientation")]
    pub orientation: String,
    /// Optional keepout halo `[left, bottom, right, top]` in micrometers.
    #[serde(default)]
    pub halo_um: Option<[f64; 4]>,
    /// When `true`, prevents accidental dragging in the floorplan editor.
    #[serde(default)]
    pub locked: bool,
}

fn default_orientation() -> String {
    "N".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinEdge {
    North,
    South,
    East,
    West,
}

/// Ordered group of IO ports assigned to one die edge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IoPinGroup {
    pub edge: PinEdge,
    /// Port names or regex/glob patterns in placement order along the edge (e.g. `["clk", "rst_n", "data_.*"]`).
    #[serde(default)]
    pub patterns: Vec<String>,
    /// Optional pin pitch spacing multiplier (e.g. `2.0`).
    #[serde(default)]
    pub spacing_multiplier: Option<f64>,
}

/// Declarative physical floorplan stored in `ProjectManifest.floorplan` and translated to
/// ORFS (`macro_placement.tcl`, `io_constraints.tcl`) or LibreLane (`MACROS`, `pin_order.cfg`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FloorplanPlan {
    /// Optional explicit die bounds `[llx, lly, urx, ury]` in micrometers.
    #[serde(default)]
    pub die_area_um: Option<[f64; 4]>,
    /// Optional explicit core bounds `[llx, lly, urx, ury]` in micrometers.
    #[serde(default)]
    pub core_area_um: Option<[f64; 4]>,
    /// Optional editor snap grid in micrometers (e.g. `0.46` or `1.0`).
    #[serde(default)]
    pub snap_grid_um: Option<f64>,
    #[serde(default)]
    pub macro_placements: Vec<MacroInstancePlacement>,
    #[serde(default)]
    pub io_pin_groups: Vec<IoPinGroup>,
    /// Optional full-chip I/O padring & bondpad configuration persisted in `.ohw`.
    #[serde(default)]
    pub padring: Option<crate::PadringPlan>,
}

impl FloorplanPlan {
    /// Returns `true` when no explicit die/core bounds, snap grid, macro placements,
    /// I/O pin groups, or padring are configured (equivalent to an automatic floorplan).
    pub fn is_empty(&self) -> bool {
        self.die_area_um.is_none()
            && self.core_area_um.is_none()
            && self.snap_grid_um.is_none()
            && self.macro_placements.is_empty()
            && self.io_pin_groups.is_empty()
            && self.padring.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectMacroLefRequest {
    /// Workspace-relative path to a `.lef` macro abstract file.
    pub lef_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroPinGeometry {
    pub name: String,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub layer: Option<String>,
    /// Bounding box `[llx, lly, urx, ury]` in micrometers relative to macro origin.
    #[serde(default)]
    pub bounds_um: Option<[f64; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroLefInfo {
    pub lef_path: String,
    pub macro_name: String,
    pub width_um: f64,
    pub height_um: f64,
    #[serde(default)]
    pub class_name: Option<String>,
    #[serde(default)]
    pub pins: Vec<MacroPinGeometry>,
    /// Power pins detected from LEF `PIN ... USE POWER` (e.g. `["vccd1"]`, `["VDD"]`).
    #[serde(default)]
    pub power_pins: Vec<String>,
    /// Ground pins detected from LEF `PIN ... USE GROUND` (e.g. `["vssd1"]`, `["VSS"]`).
    #[serde(default)]
    pub ground_pins: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloorplanValidationRequest {
    pub project: ProjectManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloorplanIssue {
    pub severity: DiagnosticSeverity,
    /// Stable rule code (e.g. `"macro_out_of_bounds"`, `"macro_overlap"`, `"missing_macro_ref"`, `"missing_macro_file"`, `"high_macro_coverage"`, `"duplicate_pin_pattern"`).
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub instance_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FloorplanValidationResponse {
    /// `true` when zero `DiagnosticSeverity::Error` issues exist.
    pub valid: bool,
    #[serde(default)]
    pub issues: Vec<FloorplanIssue>,
    pub macro_area_um2: f64,
    #[serde(default)]
    pub core_area_um2: Option<f64>,
    #[serde(default)]
    pub macro_coverage_pct: Option<f64>,
}

// --- 2. Multi-Clock Starter SDC Generator ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerateSdcRequest {
    pub project: ProjectManifest,
    /// Clock ports to include; auto-detected from `project.top_module` when empty.
    #[serde(default)]
    pub clock_ports: Vec<String>,
    /// Default clock period in nanoseconds when omitted (falls back to project config or 10.0 ns).
    #[serde(default)]
    pub default_period_ns: Option<f64>,
    /// Workspace-relative destination path (defaults to `constraints/<top_module>.sdc`).
    #[serde(default)]
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerateSdcResponse {
    pub path: String,
    pub content: String,
    pub clock_ports: Vec<String>,
}

// --- 3. High-Speed `slang` Deep RTL Scan ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeepScanRequest {
    pub project: ProjectManifest,
    /// Bypass SHA-256 scan cache when `true`.
    #[serde(default)]
    pub force_refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeepScanResponse {
    /// `"slang_native"`, `"slang_docker"`, or `"rust_fallback"`.
    pub engine: String,
    pub cache_hit: bool,
    pub duration_ms: u64,
    pub report: RtlScanReport,
    #[serde(default)]
    pub warnings: Vec<String>,
}

// --- 4. External Viewer Availability Probe ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalViewerStatus {
    pub viewer: ExternalViewerKind,
    pub available: bool,
    #[serde(default)]
    pub path: Option<String>,
    /// Actionable tooltip or status detail when unavailable (e.g. Docker-only OpenROAD on Windows).
    pub hint: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floorplan_plan_defaults_and_roundtrips_json() {
        let json = r#"{
            "die_area_um": [0.0, 0.0, 400.0, 400.0],
            "macro_placements": [
                { "instance_name": "u_sram0", "macro_name": "sram_1k", "x_um": 20.0, "y_um": 30.0 }
            ],
            "io_pin_groups": [
                { "edge": "north", "patterns": ["clk", "rst_n"] }
            ]
        }"#;
        let plan: FloorplanPlan = serde_json::from_str(json).unwrap();
        assert_eq!(plan.macro_placements[0].orientation, "N");
        assert!(!plan.macro_placements[0].locked);
        assert_eq!(plan.io_pin_groups[0].edge, PinEdge::North);
        let encoded = serde_json::to_string(&plan).unwrap();
        assert!(encoded.contains(r#""edge":"north""#));
    }

    #[test]
    fn deep_scan_and_viewer_status_roundtrip() {
        let viewer = ExternalViewerStatus {
            viewer: ExternalViewerKind::OpenRoadGui,
            available: false,
            path: None,
            hint: "Local OpenROAD GUI not installed; use built-in Layout Viewer or Netlist Inspector.".into(),
        };
        let encoded = serde_json::to_string(&viewer).unwrap();
        assert!(encoded.contains(r#""viewer":"open_road_gui""#));
        let decoded: ExternalViewerStatus = serde_json::from_str(&encoded).unwrap();
        assert!(!decoded.available);
    }
}

//! v0.7.0 shared contracts for Visual Signoff Debugging, Structural CDC/RDC Audit,
//! SDC Timing Constraint Completeness Audit, and 1-Click Tapeout Readiness Review (TRR) Report:
//! 1. Layout Signoff Cross-Probing Overlays (DRC/Antenna/Critical Path flight-lines),
//!    Spatial Heatmaps (IR Drop / Congestion / Density), and Point Hit-Test Inspector
//! 2. Structural CDC & RDC Auditor (Clock/Reset Domain Crossing Matrix & Violations)
//! 3. SDC Timing Constraint Completeness Auditor
//! 4. Self-Contained HTML/Print-PDF Tapeout Readiness Review (TRR) Report Generator

use serde::{Deserialize, Serialize};

use crate::{DiagnosticSeverity, OverlayKind, ProjectManifest, TapeoutChecklistItem};

// --- 1. Layout Signoff Cross-Probing, Heatmaps & Click Inspector ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignoffOverlayMarker {
    pub id: String,
    pub kind: OverlayKind,
    pub severity: DiagnosticSeverity,
    pub label: String,
    #[serde(default)]
    pub rule: Option<String>,
    /// World-space bounding box in micrometers: `[min_x, min_y, max_x, max_y]`.
    pub bounds_um: [f64; 4],
    #[serde(default)]
    pub details: Option<String>,
    /// Ordered `[x_um, y_um]` waypoints for Critical Timing Path flight-line chains.
    #[serde(default)]
    pub waypoints_um: Vec<[f64; 2]>,
    #[serde(default)]
    pub source_file: Option<String>,
    #[serde(default)]
    pub source_line: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatmapKind {
    IrDrop,
    DynamicIrDrop,
    Congestion,
    Density,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutHeatmap {
    pub kind: HeatmapKind,
    pub label: String,
    pub unit: String,
    /// World-space extent `[min_x, min_y, max_x, max_y]` in micrometers.
    pub bounds_um: [f64; 4],
    pub cols: u32,
    pub rows: u32,
    pub min_value: f64,
    pub max_value: f64,
    /// Row-major `rows * cols` grid where row 0 is the bottom (`min_y`) and row `rows - 1` is the top (`max_y`).
    pub values: Vec<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutSignoffOverlays {
    pub project_id: String,
    pub markers: Vec<SignoffOverlayMarker>,
    #[serde(default)]
    pub heatmaps: Vec<LayoutHeatmap>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutInspectRequest {
    pub document_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub x_um: f64,
    pub y_um: f64,
    /// Optional search radius in micrometers around `(x_um, y_um)`.
    #[serde(default)]
    pub radius_um: Option<f64>,
    #[serde(default)]
    pub visible_layers: Vec<(u16, u16)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutInspectHit {
    /// `"instance"`, `"macro"`, `"pin"`, `"cell"`, or `"shape"`.
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub cell_type: Option<String>,
    #[serde(default)]
    pub layer: Option<String>,
    pub bounds_um: [f64; 4],
    #[serde(default)]
    pub orientation: Option<String>,
    #[serde(default)]
    pub nets: Vec<String>,
    #[serde(default)]
    pub worst_slack_ns: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutInspectResponse {
    pub document_id: String,
    pub x_um: f64,
    pub y_um: f64,
    pub hits: Vec<LayoutInspectHit>,
}

// --- 2. Structural CDC & RDC Auditor ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdcAuditRequest {
    pub project: ProjectManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdcMatrixCell {
    pub src_clock: String,
    pub dst_clock: String,
    pub crossing_count: u32,
    pub synced_count: u32,
    pub violation_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdcViolation {
    pub id: String,
    pub severity: DiagnosticSeverity,
    /// `"cdc_unsync_single_bit"`, `"cdc_unsync_multi_bit"`, `"cdc_combo_before_sync"`, or `"rdc_async_reset_crossing"`.
    pub rule_id: String,
    pub src_clock: String,
    pub dst_clock: String,
    pub signal: String,
    pub bit_width: u32,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    pub message: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdcAuditResponse {
    /// `"yosys_netlist"`, `"slang_ast"`, or `"rust_structural"`.
    pub engine: String,
    pub duration_ms: u64,
    pub clocks: Vec<String>,
    pub resets: Vec<String>,
    pub matrix: Vec<CdcMatrixCell>,
    pub violations: Vec<CdcViolation>,
    pub passed: bool,
    /// True when missing submodules, unexpanded macros, or elaboration limits prevented full
    /// register/crossing visibility. When `true`, `passed` MUST be `false` (fail-closed).
    #[serde(default)]
    pub incomplete: bool,
    /// Short plain-English statement of engine scope and advisory limitations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_note: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// SHA-256 digital input fingerprint captured when this CDC audit ran (for Outdated detection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
}

// --- 3. SDC Timing Constraint Completeness Audit ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdcAuditRequest {
    pub project: ProjectManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdcClockSummary {
    pub name: String,
    pub period_ns: Option<f64>,
    #[serde(default)]
    pub ports: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdcAuditIssue {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub port_or_pin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdcAuditResponse {
    pub sdc_path: Option<String>,
    pub defined_clocks: Vec<SdcClockSummary>,
    #[serde(default)]
    pub unconstrained_inputs: Vec<String>,
    #[serde(default)]
    pub unconstrained_outputs: Vec<String>,
    pub unconstrained_endpoints: u64,
    pub missing_clock_groups: bool,
    pub issues: Vec<SdcAuditIssue>,
    pub passed: bool,
    pub summary: String,
    /// Short plain-English statement of static SDC audit scope and advisory limitations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_note: Option<String>,
    /// SHA-256 digital input fingerprint captured when this SDC audit ran (for Outdated detection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
}

// --- 4. 1-Click Tapeout Readiness Review (TRR) Report ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrrReportRequest {
    pub project: ProjectManifest,
    /// Optional workspace-jailed `.html` path; defaults to `outputs/<top>_trr_<YYYYMMDD_HHMMSS>.html`.
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default = "default_true")]
    pub include_layout_snapshot: bool,
    #[serde(default = "default_true")]
    pub include_cdc_audit: bool,
    #[serde(default = "default_true")]
    pub include_sdc_audit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrrReportResponse {
    pub html_path: String,
    pub size_bytes: u64,
    pub ready_for_tapeout: bool,
    pub checklist: Vec<TapeoutChecklistItem>,
    pub sections_included: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v070_overlay_heatmap_and_trr_defaults_roundtrip() {
        let heatmap = LayoutHeatmap {
            kind: HeatmapKind::IrDrop,
            label: "IR Drop (VDD)".into(),
            unit: "mV".into(),
            bounds_um: [0.0, 0.0, 200.0, 200.0],
            cols: 2,
            rows: 2,
            min_value: 0.5,
            max_value: 4.2,
            values: vec![0.5, 1.2, 2.0, 4.2],
        };
        let json = serde_json::to_string(&heatmap).unwrap();
        let parsed: LayoutHeatmap = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.kind, HeatmapKind::IrDrop);
        assert_eq!(parsed.values.len(), 4);

        let marker: SignoffOverlayMarker = serde_json::from_str(
            r#"{"id":"m1","kind":"timing_path","severity":"error","label":"Setup -0.2ns","bounds_um":[1,2,3,4],"waypoints_um":[[1,2],[3,4]]}"#,
        )
        .unwrap();
        assert_eq!(marker.waypoints_um.len(), 2);
    }

    #[test]
    fn v121_cdc_and_sdc_audit_fields_are_backward_compatible() {
        let legacy_cdc: CdcAuditResponse = serde_json::from_str(
            r#"{"engine":"rust_structural","duration_ms":5,"clocks":["clk"],"resets":[],"matrix":[],"violations":[],"passed":true}"#,
        )
        .unwrap();
        assert!(!legacy_cdc.incomplete);
        assert!(legacy_cdc.coverage_note.is_none());

        let legacy_sdc: SdcAuditResponse = serde_json::from_str(
            r#"{"sdc_path":"rtl/top.sdc","defined_clocks":[],"unconstrained_endpoints":0,"missing_clock_groups":false,"issues":[],"passed":true,"summary":"ok"}"#,
        )
        .unwrap();
        assert!(legacy_sdc.coverage_note.is_none());
    }
}

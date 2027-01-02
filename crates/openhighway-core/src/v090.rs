//! v0.9.0 shared contracts for Hierarchical SoC, Native External Tool Integration, and Incremental ECO:
//! 1. Digital Block Hard Macro Packager (`.lef` + `.gds` + multi-corner `.lib` + `.bb.v`) & `MacroKind`
//! 2. SVF Synthesis Guidance & Hierarchical Formal LEC extensions (additive fields on `LecRequest`/`LecResult`)
//! 3. Incremental ECO & Stage Resume options (`from_node_id`, `eco_tcl`, `eco_sdc_path`)
//! 4. Native External Tool Launch Options (`pdk`, `cell_name`, `line` for Xschem/KLayout/Magic/VS Code)
//! 5. Interactive Xschem SVG Probing (`SchematicProbeTarget` attached to `SchematicPreviewResponse`)

use serde::{Deserialize, Serialize};

use crate::{MacroReference, ProjectManifest};

// --- 1. Macro Classification & Digital Block Hard Macro Packager ---

/// Origin / classification of an attached hard macro in `ProjectManifest.macros`.
/// Lets Mixed-Signal Tapeout enforce Analog DRC/LVS only on analog macros (`#129`)
/// and lets Hierarchical LEC distinguish packaged digital sub-blocks from custom analog macros.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroKind {
    Digital,
    Analog,
    Memory,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageDigitalMacroRequest {
    pub project: ProjectManifest,
    /// Optional packaged macro cell name; defaults to `project.top_module`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_name: Option<String>,
    /// Optional workspace-relative destination folder; defaults to `<project_dir>/macros/<macro_name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    /// Optional historical completed run ID to package; defaults to the latest completed run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// When `true` (default), extract Liberty `.lib` timing view(s) via OpenSTA / OpenROAD (`write_timing_model`).
    #[serde(default = "default_true")]
    pub generate_liberty: bool,
    /// When `true` (default), emit a clean Verilog blackbox stub (`.bb.v`) for top-level synthesis & hierarchical LEC.
    #[serde(default = "default_true")]
    pub include_blackbox_stub: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageDigitalMacroResponse {
    pub macro_name: String,
    pub lef_path: String,
    pub gds_path: String,
    /// Extracted Liberty `.lib` timing files (nominal + additional PVT corners when available).
    #[serde(default)]
    pub lib_paths: Vec<String>,
    pub blackbox_verilog_path: String,
    pub width_um: f64,
    pub height_um: f64,
    pub pin_count: u32,
    /// Ready-to-attach `ProjectManifest.macros` entry with `kind: Some(MacroKind::Digital)` and PDN power mapping.
    pub macro_reference: MacroReference,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub duration_ms: u64,
}

// --- 2. Incremental ECO & Stage Resume Options ---

/// Optional parameters passed to `POST /api/flow/run` / Tauri `run_flow` to resume from an
/// existing intermediate stage checkpoint without re-running synthesis or floorplan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowResumeOptions {
    /// Flow node ID to resume from (e.g. `"cts"`, `"route"`, `"finish"`). Requires a valid predecessor checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_node_id: Option<String>,
    /// Optional inline Tcl ECO commands executed right before `from_node_id` (e.g. buffer sizing / pin swap).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_tcl: Option<String>,
    /// Optional workspace-relative updated SDC file applied when resuming timing-sensitive stages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_sdc_path: Option<String>,
}

// --- 3. PDK-Context-Aware External Tool Launch Options ---

/// Optional context passed to `POST /api/viewer/open` / Tauri `open_external_viewer` so
/// Xschem (`xschemrc`), KLayout (`.lyp`), Magic (`.magicrc`), and VS Code (`code -g file:line`)
/// open directly with the active project's PDK and source cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalViewerLaunchOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

// --- 4. Interactive Xschem SVG Probing Metadata ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchematicProbeKind {
    Device,
    Net,
}

/// Interactive hit-target extracted from an Xschem schematic / SVG preview so clicking a device
/// displays its `.op` operating point and clicking a net plots `v(<net>)` in Waveforms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchematicProbeTarget {
    pub kind: SchematicProbeKind,
    /// Display name as labeled in the schematic (e.g. `"M1"`, `"out"`).
    pub name: String,
    /// Optional SPICE identifier for direct lookup against `.op` / waveform signals (e.g. `"xm1"`, `"v(out)"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spice_name: Option<String>,
    /// Bounding box `[x, y, width, height]` in SVG viewBox coordinates.
    pub bbox: [f64; 4],
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v090_macro_kind_probe_and_resume_roundtrip() {
        let kind: MacroKind = serde_json::from_str("\"digital\"").unwrap();
        assert_eq!(kind, MacroKind::Digital);

        let resume = FlowResumeOptions {
            from_node_id: Some("route".into()),
            eco_tcl: Some("repair_timing -setup".into()),
            eco_sdc_path: Some("constraints/eco.sdc".into()),
        };
        let parsed_resume: FlowResumeOptions =
            serde_json::from_str(&serde_json::to_string(&resume).unwrap()).unwrap();
        assert_eq!(parsed_resume, resume);

        let probe = SchematicProbeTarget {
            kind: SchematicProbeKind::Device,
            name: "M1".into(),
            spice_name: Some("xm1".into()),
            bbox: [10.0, 20.0, 30.0, 40.0],
        };
        let parsed_probe: SchematicProbeTarget =
            serde_json::from_str(&serde_json::to_string(&probe).unwrap()).unwrap();
        assert_eq!(parsed_probe, probe);

        let launch = ExternalViewerLaunchOptions {
            pdk: Some("sky130A".into()),
            cell_name: Some("opamp_top".into()),
            line: Some(42),
        };
        let parsed_launch: ExternalViewerLaunchOptions =
            serde_json::from_str(&serde_json::to_string(&launch).unwrap()).unwrap();
        assert_eq!(parsed_launch, launch);
    }
}

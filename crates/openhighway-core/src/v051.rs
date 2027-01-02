//! v0.5.1 shared contracts for Analog Physical Signoff, Post-Layout PEX, and Mixed-Signal Bridge:
//! 1. Analog Physical Verification (Magic DRC + Netgen Schematic-vs-Layout LVS)
//! 2. Post-Layout Parasitic Extraction (`C-only` / `R+C`, automatic `.subckt` port-order matching)
//!    and `Schematic <-> Post-Layout PEX` simulation view switching
//! 3. Analog-to-Digital Hard Macro Packager (`.lef` with OBS, `.gds`, Verilog blackbox `.bb.v`, `.lib`)

use serde::{Deserialize, Serialize};

use crate::{LvsResult, MacroReference, ProjectManifest};

// --- 1. Analog Simulation View & PEX Mode (Persisted on AnalogSetupConfig) ---

/// Selects whether SPICE simulation evaluates the schematic netlist (Pre-Layout)
/// or an extracted parasitic netlist (Post-Layout PEX) using the exact same testbench & corners.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalogSimView {
    #[default]
    Schematic,
    PostLayoutPex,
}

/// Magic parasitic extraction fidelity mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PexMode {
    /// Capacitive parasitics only (`cthresh`): fast post-layout bandwidth/PM verification.
    #[default]
    COnly,
    /// Full resistance + capacitance extraction (`extresist` + `cthresh` + `rthresh`): signoff fidelity.
    Rc,
}

// --- 2. Analog Physical Verification (Magic DRC + Netgen Schematic-vs-Layout LVS) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogVerifyRequest {
    pub project: ProjectManifest,
    /// Workspace-relative `.gds` or `.mag` layout file for the analog block.
    pub layout_path: String,
    /// Optional cell name inside the layout; defaults to `project.top_module`.
    #[serde(default)]
    pub cell_name: Option<String>,
    /// Optional explicit schematic `.spice` or `.sch` file; defaults to project schematic/netlist sources.
    #[serde(default)]
    pub schematic_path: Option<String>,
    #[serde(default = "default_true")]
    pub run_drc: bool,
    #[serde(default = "default_true")]
    pub run_lvs: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogDrcRuleCount {
    pub rule: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogDrcResult {
    pub passed: bool,
    pub violation_count: u64,
    pub rules: Vec<AnalogDrcRuleCount>,
    /// Workspace-relative path to the raw DRC report (`drc.rpt`).
    pub report_path: Option<String>,
    pub duration_ms: u64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogVerifyResult {
    pub supported: bool,
    pub pdk_mapped: Option<String>,
    pub cell_name: String,
    pub layout_path: String,
    pub drc: Option<AnalogDrcResult>,
    pub lvs: Option<LvsResult>,
    pub passed: bool,
    pub duration_ms: u64,
    pub detail: String,
    /// SHA-256 project/input fingerprint at verify start so UI can show an Outdated badge after edits (`#112`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
}

// --- 3. Post-Layout Parasitic Extraction (Magic `ext2spice` + Port-Order Matching) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogPexRequest {
    pub project: ProjectManifest,
    /// Workspace-relative `.gds` or `.mag` layout file.
    pub layout_path: String,
    /// Optional cell name; defaults to `project.top_module`.
    #[serde(default)]
    pub cell_name: Option<String>,
    #[serde(default)]
    pub mode: PexMode,
    /// Capacitance threshold in femtofarads (default `0.01` fF).
    #[serde(default)]
    pub cthresh_ff: Option<f64>,
    /// Resistance threshold in ohms when `mode == PexMode::Rc` (default `10.0` ohm).
    #[serde(default)]
    pub rthresh_ohm: Option<f64>,
    /// Optional workspace-relative output path; defaults to `.openhighway-work/<project_id>/pex/<cell>_pex_<mode>.spice`.
    #[serde(default)]
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogPexResult {
    pub supported: bool,
    pub pdk_mapped: Option<String>,
    pub cell_name: String,
    pub mode: PexMode,
    pub pex_netlist_path: String,
    pub parasitic_caps: u64,
    pub parasitic_resistors: u64,
    /// True when the extracted `.subckt` port order was matched/adapted to the schematic `.subckt`.
    pub port_order_matched: bool,
    #[serde(default)]
    pub schematic_ports: Vec<String>,
    #[serde(default)]
    pub extracted_ports: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub duration_ms: u64,
    /// SHA-256 analog verification/layout fingerprint at extraction start so UI can show an Outdated badge after edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
}

// --- 4. Analog-to-Digital Hard Macro Packager (`.lef` + `.gds` + `.bb.v` + `.lib`) ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroPinRole {
    DigitalIn,
    DigitalOut,
    DigitalInout,
    AnalogIo,
    Power,
    Ground,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MacroPinSpec {
    pub name: String,
    pub role: MacroPinRole,
    #[serde(default)]
    pub bus_width: Option<u32>,
    /// Optional pin capacitance in pF for Liberty `.lib` generation (default `0.02` pF).
    #[serde(default)]
    pub capacitance_pf: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageAnalogMacroRequest {
    pub project: ProjectManifest,
    /// Workspace-relative `.gds` or `.mag` layout file of the analog block.
    pub layout_path: String,
    /// Optional macro cell name; defaults to `project.top_module`.
    #[serde(default)]
    pub macro_name: Option<String>,
    /// Optional workspace-relative destination folder; defaults to `macros/<macro_name>`.
    #[serde(default)]
    pub output_dir: Option<String>,
    /// Optional explicit pin role overrides; unlabeled pins discovered in `.lef` are classified heuristically.
    #[serde(default)]
    pub pins: Vec<MacroPinSpec>,
    /// When `true` (default), include Magic LEF `OBS` obstructions to shield analog circuits from digital routing.
    #[serde(default = "default_true")]
    pub add_obstructions: bool,
    /// Optional static/leakage power in mW written into the starter Liberty `.lib` (default `0.1` mW).
    #[serde(default)]
    pub leakage_power_mw: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageAnalogMacroResponse {
    pub macro_name: String,
    pub lef_path: String,
    pub gds_path: String,
    pub lib_path: String,
    pub blackbox_verilog_path: String,
    pub width_um: f64,
    pub height_um: f64,
    pub pins: Vec<MacroPinSpec>,
    /// Ready-to-attach `ProjectManifest.macros` entry (with `power` auto-populated when power/ground pins exist).
    pub macro_reference: MacroReference,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub duration_ms: u64,
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analog_sim_view_and_pex_mode_roundtrip() {
        let view: AnalogSimView = serde_json::from_str("\"post_layout_pex\"").unwrap();
        assert_eq!(view, AnalogSimView::PostLayoutPex);
        assert_eq!(AnalogSimView::default(), AnalogSimView::Schematic);

        let mode: PexMode = serde_json::from_str("\"rc\"").unwrap();
        assert_eq!(mode, PexMode::Rc);
        assert_eq!(PexMode::default(), PexMode::COnly);
    }

    #[test]
    fn macro_pin_spec_roundtrips_all_roles() {
        let pins = vec![
            MacroPinSpec {
                name: "en".into(),
                role: MacroPinRole::DigitalIn,
                bus_width: Some(1),
                capacitance_pf: Some(0.015),
            },
            MacroPinSpec {
                name: "comp_out".into(),
                role: MacroPinRole::DigitalOut,
                bus_width: None,
                capacitance_pf: None,
            },
            MacroPinSpec {
                name: "vinp".into(),
                role: MacroPinRole::AnalogIo,
                bus_width: None,
                capacitance_pf: Some(0.05),
            },
            MacroPinSpec {
                name: "avdd".into(),
                role: MacroPinRole::Power,
                bus_width: None,
                capacitance_pf: None,
            },
            MacroPinSpec {
                name: "avss".into(),
                role: MacroPinRole::Ground,
                bus_width: None,
                capacitance_pf: None,
            },
        ];
        let json = serde_json::to_string(&pins).unwrap();
        let parsed: Vec<MacroPinSpec> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, pins);
    }
}

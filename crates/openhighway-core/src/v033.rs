//! v0.3.3 shared contracts for:
//! 1. Vivado-style Self-Contained Project Creation (`create_project`)
//! 2. Persistent Run Logs (`get_run_logs`)
//! 3. Testbench → DUT Inspection (`inspect_testbenches`)
//! 4. Built-in Synthesis / Netlist Inspector (`get_netlist_summary`) & `.odb` DEF Extraction (`extract_odb_def`)

use serde::{Deserialize, Serialize};

use crate::{DesignDomain, ExecutionTargetConfig, ModuleAreaEntry, ProjectManifest};

// --- 1. Vivado-Style Project Manager (`create_project`) ---

/// Creates a clean, self-contained Vivado-style project directory:
/// `<destination_dir>/`:
///   - `<slug>.ohw`
///   - `sources/` (copied design sources when `copy_sources = true`)
///   - `sim/` (copied testbenches & simulation helpers)
///   - `constraints/` (custom SDC / pin constraint files)
///   - `logs/` (persisted per-run logs: `<run_id>.log` & `<run_id>.jsonl`)
///   - `outputs/` (latest/per-run GDSII, DEF, and key reports for easy access)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    /// Target directory (absolute path in desktop mode, or workspace-relative in HTTP mode).
    pub destination_dir: String,
    pub domain: DesignDomain,
    pub backend_id: String,
    pub pdk: String,
    /// Optional top module name; auto-detected from imported RTL if omitted.
    #[serde(default)]
    pub top_module: Option<String>,
    /// Optional clock port name; auto-detected from imported RTL if omitted.
    #[serde(default)]
    pub clock_port: Option<String>,
    /// Optional execution target; defaults to Docker on Windows and Local elsewhere when omitted.
    #[serde(default)]
    pub target: Option<ExecutionTargetConfig>,
    /// Initial host/workspace file or folder paths to add during project creation.
    #[serde(default)]
    pub import_paths: Vec<String>,
    /// Vivado "Copy sources into project" behavior (default `true`).
    /// When `true`, files are copied into `sources/`, `sim/`, and `constraints/` inside the project folder.
    /// When `false`, existing paths are referenced in place when accessible.
    #[serde(default = "default_true")]
    pub copy_sources: bool,
}

fn default_true() -> bool {
    true
}

// --- 2. Testbench → DUT Inspection (`inspect_testbenches`) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectTestbenchesRequest {
    pub project: ProjectManifest,
    /// Optional extra workspace paths to scan in addition to `project.sim_files` and workspace tree.
    #[serde(default)]
    pub extra_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestbenchInfo {
    pub path: String,
    pub top_module: Option<String>,
    /// Primary DUT module instantiated by this testbench (matching a module in project RTL).
    pub target_dut: Option<String>,
    /// All module names instantiated inside the testbench.
    pub instantiated_modules: Vec<String>,
    /// Recommended ordered RTL source files needed to compile this testbench without duplicate module conflicts.
    pub recommended_sources: Vec<String>,
    /// Recommended simulation helper files (e.g. scoreboards, assertions) instantiated by this testbench.
    pub recommended_helpers: Vec<String>,
    /// True if path looks like legacy/stub/deprecated (sorted after active testbenches).
    pub is_legacy: bool,
    /// True if `$dumpfile` / `$dumpvars` is present.
    pub has_dumpfile: bool,
    /// Plusargs referenced by `$test$plusargs` / `$value$plusargs` inside this testbench (e.g. "DUMP_VCD", "N_CYCLES").
    pub detected_plusargs: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InspectTestbenchesResponse {
    pub testbenches: Vec<TestbenchInfo>,
}

// --- 3. Built-in Synthesis / Netlist Inspector & `.odb` DEF Extraction ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellTypeCount {
    pub cell_name: String,
    /// `"sequential"`, `"combinational"`, `"buffer"`, `"macro"`, or `"other"`.
    pub category: String,
    pub count: u64,
    pub area_um2: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetlistPortInfo {
    pub name: String,
    /// `"input"`, `"output"`, or `"inout"`.
    pub direction: String,
    pub width: u32,
}

/// Gate-level synthesis / netlist inspection summary for `1_synth` (when no physical floorplan exists yet).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetlistSummary {
    pub project_id: String,
    pub stage: Option<String>,
    pub top_module: String,
    pub total_instances: u64,
    pub sequential_count: u64,
    pub combinational_count: u64,
    pub cell_area_um2: Option<f64>,
    /// Standard cell breakdown sorted by highest count first.
    pub cell_types: Vec<CellTypeCount>,
    /// Module hierarchy breakdown (reusing `ModuleAreaEntry`).
    pub modules: Vec<ModuleAreaEntry>,
    /// Top-level ports parsed from synthesized netlist / RTL.
    pub ports: Vec<NetlistPortInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractOdbDefRequest {
    pub project: ProjectManifest,
    /// Workspace-relative path to a physical `.odb` checkpoint (e.g. `2_floorplan.odb` .. `6_final.odb`).
    pub odb_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractOdbDefResponse {
    /// Workspace-relative path to the extracted `.def` file ready for `describe_layout` / `render_layout_frame`.
    pub def_path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_project_defaults_copy_sources_to_true() {
        let json = r#"{
            "name": "MyChip",
            "destination_dir": "designs/mychip",
            "domain": "digital",
            "backend_id": "orfs",
            "pdk": "sky130hd"
        }"#;
        let req: CreateProjectRequest = serde_json::from_str(json).unwrap();
        assert!(req.copy_sources);
        assert!(req.import_paths.is_empty());
        assert!(req.top_module.is_none());
    }

    #[test]
    fn netlist_summary_roundtrips_json() {
        let summary = NetlistSummary {
            project_id: "mychip".into(),
            stage: Some("synth".into()),
            top_module: "soc_top".into(),
            total_instances: 1240,
            sequential_count: 512,
            combinational_count: 728,
            cell_area_um2: Some(15420.5),
            cell_types: vec![CellTypeCount {
                cell_name: "sky130_fd_sc_hd__dfxtp_1".into(),
                category: "sequential".into(),
                count: 512,
                area_um2: Some(10240.0),
            }],
            modules: vec![],
            ports: vec![NetlistPortInfo {
                name: "clk".into(),
                direction: "input".into(),
                width: 1,
            }],
        };
        let encoded = serde_json::to_string(&summary).unwrap();
        let decoded: NetlistSummary = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.sequential_count, 512);
        assert_eq!(decoded.cell_types[0].category, "sequential");
    }
}

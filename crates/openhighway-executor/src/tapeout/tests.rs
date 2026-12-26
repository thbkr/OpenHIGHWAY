//! Packages and reports about the same design.

use super::*;
use crate::analog::{AnalogSignoff, LayoutCheck, Saved};
use crate::lec::{SavedLec, rtl_digest};
use crate::trr::Trr;
use openhighway_core::{
    AnalogCornerMetrics, AnalogDrcResult, AnalogPexResult, DesignDomain, DigitalMetrics, LecResult,
    LvsResult, MacroReference, MonteCarloRecord, PexMode, RunMetrics, TapeoutChecklistItem,
    TrrReportRequest, TrrReportResponse,
};
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{append_run, save_monte_carlo, work_dir};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const DUT: &str = "module dut (input clk, input a, output reg q);
  always @(posedge clk) q <= a;
endmodule
";
const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]
set_input_delay 2 -clock clk [get_ports a]
set_output_delay 2 -clock clk [all_outputs]
";
const PACKED: &str = "reports/trr_signoff_report.html";

struct Fixture {
    root: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn minutes_ago(minutes: i64) -> DateTime<Utc> {
    Utc::now() - chrono::Duration::minutes(minutes)
}

impl Fixture {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-tapeout-{}-{count}", std::process::id());
        let fixture = Self {
            root: std::env::temp_dir().join(name),
        };
        fixture.write("rtl/dut.v", DUT, 60);
        fixture.write("rtl/dut.sdc", SDC, 60);
        fixture
    }

    /// Writes a file that is some minutes old.
    fn write(&self, path: &str, content: &str, minutes: i64) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(minutes_ago(minutes).into()).unwrap();
    }

    fn project(&self, id: &str, backend_id: &str, pdk: &str) -> ProjectManifest {
        ProjectManifest {
            id: id.into(),
            name: "Demo".into(),
            domain: DesignDomain::Digital,
            pdk: pdk.into(),
            backend_id: backend_id.into(),
            top_module: "dut".into(),
            source_files: vec!["rtl/dut.v".into()],
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local { tool_root: None },
            config: BTreeMap::from([("custom_sdc_file".into(), "rtl/dut.sdc".into())]),
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn rtl(project: &ProjectManifest) -> RtlOptions {
        // Backends leave out circuits.
        let mut files = project.source_files.clone();
        files.retain(|file| !file.ends_with(".spice"));
        RtlOptions {
            files,
            ..RtlOptions::default()
        }
    }

    /// A project of ORFS whose layout has passed every check.
    fn finished(&self, id: &str, pdk: &str) -> ProjectManifest {
        let project = self.project(id, "orfs", pdk);
        let work = work_dir(id);
        let results = format!("{work}/results/{pdk}/dut/base");
        let reports = format!("{work}/reports/{pdk}/dut/base");
        let layout = format!("{results}/6_final.gds");
        for (path, content) in [
            (format!("{results}/5_route.odb"), "database"),
            (layout.clone(), "layout"),
            (format!("{results}/6_final.v"), "netlist"),
            (format!("{reports}/5_route_drc.rpt"), ""),
            (
                format!("{reports}/6_finish.rpt"),
                "worst slack max 0.25\nworst slack min 0.05\n",
            ),
        ] {
            self.write(&path, content, 20);
        }
        let digital = DigitalMetrics {
            drc_violations: Some(0),
            lvs_errors: Some(0),
            antenna_violations: Some(0),
            ..DigitalMetrics::default()
        };
        let metrics = RunMetrics {
            digital: Some(digital),
            analog_corners: vec![],
            extra: BTreeMap::from([("layout_document".into(), json!(layout))]),
        };
        self.add_run(&project, metrics);
        self.prove(&project);
        project
    }

    /// A run that began half an hour ago.
    fn add_run(&self, project: &ProjectManifest, metrics: RunMetrics) {
        let run = RunRecord {
            run_id: "run-1".into(),
            label: "run-1".into(),
            project_id: project.id.clone(),
            backend_id: project.backend_id.clone(),
            pdk: project.pdk.clone(),
            started_at: minutes_ago(30),
            finished_at: None,
            duration_secs: None,
            succeeded: true,
            metrics,
            config_snapshot: None,
            sources_fingerprint: None,
            target_node_id: None,
            layout_snapshot_path: None,
            report_snapshot_path: None,
            sim_view: None,
        };
        append_run(&self.root, &run).unwrap();
    }

    /// Saves that LEC has found no difference between the RTL and the final netlist.
    fn prove(&self, project: &ProjectManifest) {
        let work = work_dir(&project.id);
        let netlist = format!("{work}/results/{}/dut/base/6_final.v", project.pdk);
        let content = std::fs::read(self.root.join(&netlist)).unwrap();
        let saved = SavedLec {
            result: LecResult {
                passed: true,
                engine: "yosys_equiv".into(),
                target_stage: LecTargetStage::PostPnr,
                netlist_path: netlist,
                checked_points: 1,
                unproven_points: 0,
                mismatches: vec![],
                report_path: None,
                duration_ms: 1,
                detail: "No differences.".into(),
            },
            netlist_sha256: Some(format!("{:x}", Sha256::digest(content))),
            rtl_sha256: rtl_digest(&Self::rtl(project), &self.root),
        };
        let text = serde_json::to_string(&saved).unwrap();
        self.write(&format!("{work}/lec/lec_post_pnr.json"), &text, 10);
    }

    fn package(&self, project: &ProjectManifest) -> TapeoutExportResponse {
        let request = TapeoutExportRequest {
            project: project.clone(),
            output_path: Some("out/dut.zip".into()),
            include_netlists: true,
            include_reports: true,
            include_sources: false,
        };
        let (rtl, root) = (Self::rtl(project), self.root.clone());
        let tapeout = Tapeout::new(request, Some(rtl), BTreeMap::new(), root).unwrap();
        let layout = tapeout.subject.find().unwrap();
        tapeout.pack(layout, &CancellationToken::new()).unwrap()
    }

    fn report_with(&self, project: &ProjectManifest, include_audits: bool) -> TrrReportResponse {
        let request = TrrReportRequest {
            project: project.clone(),
            output_path: None,
            include_layout_snapshot: false,
            include_cdc_audit: include_audits,
            include_sdc_audit: include_audits,
        };
        let layouts = Arc::new(LayoutStore::new(self.root.clone()));
        let (rtl, root) = (Self::rtl(project), self.root.clone());
        let trr = Trr::new(request, Some(rtl), BTreeMap::new(), root, layouts);
        trr.unwrap().write().unwrap()
    }

    fn report(&self, project: &ProjectManifest) -> TrrReportResponse {
        self.report_with(project, true)
    }

    /// Whether a design is ready, which the package and the report must agree on.
    fn is_ready(&self, project: &ProjectManifest) -> bool {
        let package = self.package(project);
        let list = |items: &[TapeoutChecklistItem]| serde_json::to_value(items).unwrap();
        for include_audits in [true, false] {
            let report = self.report_with(project, include_audits);
            assert_eq!(list(&report.checklist), list(&package.checklist));
            assert_eq!(report.ready_for_tapeout, package.ready_for_tapeout);
            let is_shown = report.sections_included.contains(&"CDC/RDC Audit".into());
            assert_eq!(is_shown, include_audits);
        }
        package.ready_for_tapeout
    }

    fn html(&self, report: &TrrReportResponse) -> String {
        std::fs::read_to_string(self.root.join(&report.html_path)).unwrap()
    }
}

fn row<'a>(items: &'a [TapeoutChecklistItem], name: &str) -> &'a TapeoutChecklistItem {
    items.iter().find(|item| item.name == name).unwrap()
}

#[test]
fn packages_and_reports_agree() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    let checklist = fixture.package(&project).checklist;
    let statuses: Vec<(&str, &str)> = checklist
        .iter()
        .map(|item| (item.name.as_str(), item.status.as_str()))
        .collect();
    let expected = [
        ("Final GDSII", "pass"),
        ("DRC Clean", "pass"),
        ("LVS Clean", "pass"),
        ("Antenna Clean", "pass"),
        ("Timing Signoff (STA)", "pass"),
        ("IR Drop (PSM <= 5%)", "missing"),
        ("Formal LEC", "pass"),
        ("CDC/RDC Audit", "pass"),
        ("SDC Audit", "pass"),
    ];
    assert_eq!(statuses, expected);
    assert!(fixture.is_ready(&project));

    // An audit that fails.
    let mut unconstrained = project.clone();
    fixture.write(
        "rtl/bad.sdc",
        "create_clock -period 10 [get_ports clk]\n",
        60,
    );
    let sdc = json!("rtl/bad.sdc");
    unconstrained.config.insert("custom_sdc_file".into(), sdc);
    assert!(!fixture.is_ready(&unconstrained));

    // Nobody has compared the netlist.
    let proof = format!("{}/lec/lec_post_pnr.json", work_dir("p"));
    std::fs::remove_file(fixture.root.join(proof)).unwrap();
    assert!(!fixture.is_ready(&project));
    let report = fixture.report(&project);
    assert_eq!(row(&report.checklist, "Formal LEC").status, "missing");
    let verdict = "Not ready for tapeout. Missing: Formal LEC.";
    assert!(fixture.html(&report).contains(verdict));
}

#[test]
fn changes_after_the_run_are_not_ready() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    // The netlist is still that of the RTL, but nobody knows whether the layout is.
    fixture.write("rtl/dut.v", &format!("{DUT}// new\n"), 5);
    fixture.prove(&project);
    assert!(!fixture.is_ready(&project));
    let checklist = fixture.package(&project).checklist;
    let layout = row(&checklist, "Final GDSII");
    assert_eq!(layout.status, "warn");
    assert!(layout.detail.contains("rtl/dut.v"), "{}", layout.detail);
    assert_eq!(row(&checklist, "Formal LEC").status, "pass");

    // It is older than the layout again, but it is not what was compared.
    fixture.write("rtl/dut.v", DUT, 60);
    assert!(!fixture.is_ready(&project));
    let checklist = fixture.package(&project).checklist;
    assert_eq!(row(&checklist, "Final GDSII").status, "pass");
    assert_eq!(row(&checklist, "Formal LEC").status, "warn");
    fixture.prove(&project);
    assert!(fixture.is_ready(&project));

    // Constraints and macros count, too.
    fixture.write("rtl/dut.sdc", SDC, 5);
    assert!(!fixture.is_ready(&project));
    fixture.write("rtl/dut.sdc", SDC, 60);
    let mut other = project.clone();
    fixture.write("macros/ram.lef", "MACRO ram", 5);
    other.macros.push(MacroReference {
        name: "ram".into(),
        lef_path: "macros/ram.lef".into(),
        gds_path: String::new(),
        lib_path: None,
        origin_um: None,
        orientation: None,
        power: None,
    });
    assert!(!fixture.is_ready(&other));

    // Someone has replaced the netlist.
    let netlist = format!("{}/results/sky130hd/dut/base/6_final.v", work_dir("p"));
    fixture.write(&netlist, "other", 20);
    assert!(!fixture.is_ready(&project));
}

#[test]
fn educational_pdks_are_never_ready() {
    let fixture = Fixture::new();
    for pdk in ["nangate45", "asap7"] {
        let project = fixture.finished(pdk, pdk);
        assert!(!fixture.is_ready(&project));
        let report = fixture.report(&project);
        let item = row(&report.checklist, "Foundry PDK");
        assert_eq!(item.status, "fail");
        assert!(item.detail.contains("no foundry can manufacture"));
        let open = report.checklist.iter().filter(|i| i.status == "fail");
        assert_eq!(open.count(), 1, "{:?}", report.checklist);
    }
}

#[test]
fn reports_of_other_projects_stay_out() {
    let fixture = Fixture::new();
    let (first, second) = (
        fixture.finished("first", "sky130hd"),
        fixture.finished("second", "sky130hd"),
    );
    let packed = |project: &ProjectManifest| {
        fixture.package(project);
        let bytes = File::open(fixture.root.join("out/dut.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(bytes).unwrap();
        let file = archive.by_name(PACKED).ok()?;
        Some(std::io::read_to_string(file).unwrap())
    };
    let report = fixture.report(&first);
    assert!(
        report.html_path.starts_with("outputs/first/dut_trr_"),
        "{}",
        report.html_path
    );
    assert_eq!(packed(&first), Some(fixture.html(&report)));
    assert_eq!(packed(&second), None);

    // Wherever a report is, what it says about itself counts.
    let html = fixture.html(&report);
    fixture.write("outputs/second/dut_trr_20260101_120000.html", &html, 0);
    fixture.write("outputs/dut_trr_20260101_120000.html", &html, 0);
    assert_eq!(packed(&second), None);
    // One of an earlier version does not say whose it is.
    let marker = "<meta name=\"openhighway-trr\" content=\"dut\">";
    fixture.write("outputs/dut_trr_20260101_120001.html", marker, 0);
    assert_eq!(packed(&second), None);

    // The same project with another PDK or backend has another layout.
    for (backend, pdk) in [("orfs", "sky130hs"), ("librelane", "sky130hd")] {
        let mut other = first.clone();
        (other.backend_id, other.pdk) = (backend.into(), pdk.into());
        assert_eq!(latest_report(&fixture.root, &other), None);
        let report = fixture.report(&other);
        let latest = latest_report(&fixture.root, &other);
        assert_eq!(latest, Some(report.html_path));
    }
    // Ids and names can have any characters.
    let mut strange = first.clone();
    strange.id = "a\"><b> &".into();
    let report = fixture.report(&strange);
    assert!(!fixture.html(&report).contains("<b>"));
    let latest = latest_report(&fixture.root, &strange);
    assert_eq!(latest, Some(report.html_path));
}

fn corner(name: &str, passed: bool) -> AnalogCornerMetrics {
    let corner = json!({
        "corner_name": name, "process": name, "voltage_v": 1.8, "temperature_c": 27.0,
        "dc_gain_db": 60.0, "ugbw_hz": null, "phase_margin_deg": null, "power_mw": 0.1,
        "non_sat_mosfets": 0, "passed": passed, "custom_specs": {},
    });
    serde_json::from_value(corner).unwrap()
}

impl Fixture {
    /// An amplifier that has passed every check.
    fn amplifier(&self) -> ProjectManifest {
        let mut project = self.project("amp", "spice", "sky130A");
        (project.domain, project.top_module) = (DesignDomain::Analog, "amp".into());
        project.source_files = vec!["amp/amp.spice".into()];
        project.config.clear();
        self.write("amp/amp.spice", ".subckt amp in out\n.ends\n", 60);
        self.write("amp/amp.gds", "layout", 60);
        self.sign_off(&project);
        let extra = BTreeMap::from([("sim_view".into(), json!("post_layout_pex"))]);
        let corners = ["tt", "ss", "ff"].map(|name| corner(name, true));
        self.add_run(
            &project,
            RunMetrics {
                digital: None,
                analog_corners: corners.into(),
                extra,
            },
        );
        self.analyse(&project, 100, true);
        project
    }

    /// DRC, LVS and the extraction, which were done 40 minutes ago.
    fn sign_off(&self, project: &ProjectManifest) {
        let layout = "amp/amp.gds";
        let mut about = LayoutCheck::of_files(&self.root, layout, "amp", &project.pdk);
        about.started_at = minutes_ago(40);
        let drc = AnalogDrcResult {
            passed: true,
            violation_count: 0,
            rules: vec![],
            report_path: None,
            duration_ms: 1,
            detail: "No violations.".into(),
        };
        let lvs = LvsResult {
            supported: true,
            passed: true,
            pdk_mapped: None,
            error_count: 0,
            matched_nets: None,
            matched_devices: None,
            mismatches: vec![],
            report_path: None,
            duration_ms: 1,
            detail: "Circuits match uniquely.".into(),
        };
        let pex = AnalogPexResult {
            supported: true,
            pdk_mapped: None,
            cell_name: "amp".into(),
            mode: PexMode::Rc,
            pex_netlist_path: "pex/amp_pex_rc.spice".into(),
            parasitic_caps: 12,
            parasitic_resistors: 3,
            port_order_matched: true,
            schematic_ports: vec![],
            extracted_ports: vec![],
            warnings: vec![],
            duration_ms: 1,
        };
        let signoff = AnalogSignoff {
            drc: Some(Saved {
                result: drc,
                about: about.clone(),
            }),
            lvs: Some(Saved {
                result: lvs,
                about: about.clone(),
            }),
            pex: Some(Saved { result: pex, about }),
            ..Default::default()
        };
        let text = serde_json::to_string(&signoff).unwrap();
        let path = format!("{}/analog_signoff.json", work_dir(&project.id));
        self.write(&path, &text, 40);
    }

    fn analyse(&self, project: &ProjectManifest, passed: u32, is_limited: bool) {
        let limit = is_limited.then_some(50.0);
        let analysis = json!({
            "mc_id": "m", "project_id": project.id, "started_at": minutes_ago(30),
            "finished_at": minutes_ago(29), "corner": "tt", "mode": "mismatch", "seed": 1,
            "total_trials": 100, "completed_trials": 100, "passed_trials": passed,
            "overall_yield_pct": f64::from(passed), "trials": [], "completed": true, "cancelled": false,
            "warning": null,
            "stats": [{
                "name": "gain", "unit": "dB", "sample_count": 100, "mean": 60.0, "std_dev": 1.0,
                "min": 58.0, "max": 62.0, "p05": 58.0, "median": 60.0, "p95": 62.0,
                "sigma3_low": 57.0, "sigma3_high": 63.0, "limit_min": limit, "limit_max": null,
                "passed_count": passed, "yield_pct": f64::from(passed), "worst_trial_index": null,
                "bins": [],
            }],
        });
        let analysis: MonteCarloRecord = serde_json::from_value(analysis).unwrap();
        save_monte_carlo(&self.root, &analysis).unwrap();
    }
}

fn statuses(report: &TrrReportResponse) -> Vec<&str> {
    report.checklist.iter().map(|i| &*i.status).collect()
}

#[test]
fn analog_circuits_have_checks_of_their_own() {
    let fixture = Fixture::new();
    let project = fixture.amplifier();
    let report = fixture.report(&project);
    let names: Vec<&str> = report.checklist.iter().map(|i| &*i.name).collect();
    let expected = [
        "PVT Corners",
        "Operating Point (.op) Bias",
        "Analog DRC (Magic)",
        "Analog LVS (Netgen)",
        "Post-Layout PEX",
        "Monte Carlo Yield",
    ];
    assert_eq!(names, expected);
    assert_eq!(statuses(&report), ["pass"; 6], "{:?}", report.checklist);
    assert!(report.ready_for_tapeout);
    let html = fixture.html(&report);
    assert!(html.contains("Analog Physical Verification</h2>"));
    assert!(html.contains("<dt>Layout</dt><dd>amp/amp.gds</dd>"));
    assert!(!html.contains("without a final layout") && !html.contains("Formal LEC"));

    // The backend counts as well as the domain.
    let mut mixed = project.clone();
    mixed.domain = DesignDomain::MixedSignal;
    assert_eq!(fixture.report(&mixed).checklist.len(), 6);

    // Someone changes the layout.
    fixture.write("amp/amp.gds", "other", 5);
    let report = fixture.report(&project);
    let expected = ["pass", "pass", "warn", "warn", "warn", "pass"];
    assert_eq!(statuses(&report), expected, "{:?}", report.checklist);
    assert!(!report.ready_for_tapeout);
    // And then the circuit, on which the design rules do not depend.
    fixture.write("amp/amp.gds", "layout", 5);
    assert!(fixture.report(&project).ready_for_tapeout);
    fixture.write("amp/amp.spice", ".subckt amp in out vdd\n.ends\n", 5);
    let report = fixture.report(&project);
    let expected = ["warn", "warn", "pass", "warn", "warn", "warn"];
    assert_eq!(statuses(&report), expected, "{:?}", report.checklist);
    assert!(!report.ready_for_tapeout);
}

#[test]
fn an_analog_circuit_without_results_is_not_ready() {
    let fixture = Fixture::new();
    let mut project = fixture.amplifier();
    project.id = "new".into();
    let report = fixture.report(&project);
    assert_eq!(statuses(&report), ["missing"; 6]);
    assert!(!report.ready_for_tapeout);
    // Results for another PDK are not those of this circuit.
    let mut project = fixture.amplifier();
    project.pdk = "gf180mcuD".into();
    let report = fixture.report(&project);
    let expected = ["missing", "missing", "warn", "warn", "warn", "pass"];
    assert_eq!(statuses(&report), expected, "{:?}", report.checklist);
}

#[test]
fn bad_corners_and_yields_are_told() {
    let fixture = Fixture::new();
    let project = fixture.amplifier();
    let add = |corners: Vec<AnalogCornerMetrics>, extra: &[(&str, &str)]| {
        let extra = extra.iter();
        let extra = extra.map(|(key, value)| (key.to_string(), json!(value)));
        let metrics = RunMetrics {
            digital: None,
            analog_corners: corners,
            extra: extra.collect(),
        };
        fixture.add_run(&project, metrics);
        fixture.report(&project)
    };
    let report = add(vec![corner("tt", true), corner("ss", false)], &[]);
    let item = row(&report.checklist, "PVT Corners");
    assert_eq!(item.status, "fail");
    assert_eq!(item.detail, "1 of 2 corners failed: ss.");
    assert!(!report.ready_for_tapeout);
    let report = add(vec![corner("tt", true)], &[]);
    assert_eq!(row(&report.checklist, "PVT Corners").status, "warn");
    let fixed = ("supply_warning", "The supply is fixed.");
    let report = add(vec![corner("tt", true), corner("ss", true)], &[fixed]);
    let item = row(&report.checklist, "PVT Corners");
    assert!(item.status == "warn" && item.detail.ends_with(fixed.1));
    let mut linear = corner("ss", true);
    linear.non_sat_mosfets = Some(2);
    let report = add(vec![corner("tt", true), linear], &[]);
    let item = row(&report.checklist, "Operating Point (.op) Bias");
    assert!(item.status == "warn" && item.detail.contains("2 transistors"));
    assert!(report.ready_for_tapeout, "{:?}", report.checklist);

    for (passed, is_limited, expected) in
        [(99, true, "warn"), (50, true, "fail"), (0, false, "warn")]
    {
        fixture.analyse(&project, passed, is_limited);
        let report = fixture.report(&project);
        let item = row(&report.checklist, "Monte Carlo Yield");
        assert_eq!(item.status, expected, "{}", item.detail);
        assert_eq!(report.ready_for_tapeout, expected != "fail");
    }
}

/// A layout whose top cell has an instance of each of the others. Those without shapes are empty.
fn gds(cells: &[(&str, bool)]) -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut record = |kind: u8, data: &[u8]| {
        bytes.extend((data.len() as u16 + 4).to_be_bytes());
        bytes.extend([kind, 0]);
        bytes.extend(data);
    };
    let padded = |name: &str| {
        let mut name = name.as_bytes().to_vec();
        name.resize(name.len().next_multiple_of(2), 0);
        name
    };
    record(0x00, &[2, 88]);
    for (name, has_shapes) in cells {
        record(0x05, &[]);
        record(0x06, &padded(name));
        if *has_shapes {
            record(0x08, &[]);
            record(0x11, &[]);
        }
        record(0x07, &[]);
    }
    record(0x05, &[]);
    record(0x06, &padded("dut"));
    for (name, _) in cells {
        record(0x0A, &[]);
        record(0x12, &padded(name));
        record(0x11, &[]);
    }
    record(0x07, &[]);
    record(0x04, &[]);
    bytes
}

const INTEGRATION: &str = "Mixed-Signal Analog Integration";

impl Fixture {
    /// A finished digital design with an amplifier next to it.
    fn mixed_signal(&self) -> ProjectManifest {
        let mut project = self.finished("mixed", "sky130hd");
        project.domain = DesignDomain::MixedSignal;
        self.write("amp/amp.spice", ".subckt amp in out\n.ends\n", 60);
        self.write("amp/amp.gds", "layout", 60);
        project.source_files.push("amp/amp.spice".into());
        project
    }

    fn replace_layout(&self, project: &ProjectManifest, cells: &[(&str, bool)]) {
        let layout = format!(
            "{}/results/sky130hd/dut/base/6_final.gds",
            work_dir(&project.id)
        );
        self.write(&layout, "", 20);
        let path = self.root.join(&layout);
        let time = path.metadata().unwrap().modified().unwrap();
        std::fs::write(&path, gds(cells)).unwrap();
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    fn integration(&self, project: &ProjectManifest) -> (String, String, bool) {
        let is_ready = self.is_ready(project);
        let checklist = self.package(project).checklist;
        let item = row(&checklist, INTEGRATION);
        (item.status.clone(), item.detail.clone(), is_ready)
    }
}

fn hard_macro(name: &str) -> MacroReference {
    MacroReference {
        name: name.into(),
        lef_path: format!("macros/{name}.lef"),
        gds_path: format!("macros/{name}.gds"),
        lib_path: None,
        origin_um: None,
        orientation: None,
        power: None,
    }
}

#[test]
fn analog_circuits_must_be_in_the_layout() {
    let fixture = Fixture::new();
    let mut project = fixture.mixed_signal();
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!(
        (status.as_str(), is_ready),
        ("fail", false),
        "clean digital results do not help"
    );
    assert_eq!(
        detail,
        "Mixed-signal project has analog circuits but no integrated hard macro in the top-level GDS — package the analog block and add it to Macros before tapeout."
    );
    let html = fixture.html(&fixture.report(&project));
    assert!(html.contains("Not ready for tapeout. Failed: Mixed-Signal Analog Integration."));

    // Neither do setups without a netlist.
    let mut other = project.clone();
    other.source_files.pop();
    assert!(fixture.is_ready(&other), "a digital design");
    other.cosim_setup = Some(Default::default());
    assert_eq!(fixture.integration(&other).0, "fail");
    (other.cosim_setup, other.analog_setup) = (None, Some(Default::default()));
    assert_eq!(fixture.integration(&other).0, "fail");
    other.domain = DesignDomain::Digital;
    assert!(fixture.is_ready(&other));

    // A macro that is only in the list.
    for name in ["amp", "ram"] {
        fixture.write(&format!("macros/{name}.lef"), "MACRO", 60);
        fixture.write(&format!("macros/{name}.gds"), "layout", 60);
    }
    project.macros.push(hard_macro("amp"));
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    assert!(
        detail.contains("The RTL of 'dut' has no instance"),
        "{detail}"
    );
    fixture.replace_layout(&project, &[]);
    let (status, detail, _) = fixture.integration(&project);
    assert_eq!(status, "fail");
    assert!(detail.contains("has none of the hard macros"), "{detail}");
    // One whose layout is missing.
    fixture.replace_layout(&project, &[("amp", false)]);
    let (status, detail, _) = fixture.integration(&project);
    assert_eq!(status, "fail");
    assert!(detail.contains("only an empty cell for amp"), "{detail}");
    // Another one instead.
    project.macros.push(hard_macro("ram"));
    fixture.replace_layout(&project, &[("ram", true)]);
    let (status, detail, _) = fixture.integration(&project);
    assert_eq!(status, "fail");
    assert!(
        detail.contains("The analog macro is not among them: amp."),
        "{detail}"
    );
}

#[test]
fn integrated_analog_circuits_need_checks_of_their_own() {
    let fixture = Fixture::new();
    let mut project = fixture.mixed_signal();
    for name in ["amp", "ram"] {
        fixture.write(&format!("macros/{name}.lef"), "MACRO", 60);
        fixture.write(&format!("macros/{name}.gds"), "layout", 60);
    }
    project.macros.push(hard_macro("amp"));
    fixture.replace_layout(&project, &[("amp", true)]);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    assert_eq!(
        detail,
        "Analog DRC/LVS has not been verified for integrated macro 'amp'. Verify the layout with Magic and Netgen before tapeout. Hard macros in the top-level GDS: amp."
    );
    // Nobody has to look for it in the list.
    assert_eq!(fixture.package(&project).warnings[0], detail);
    let html = fixture.html(&fixture.report(&project));
    assert!(html.contains("Not ready for tapeout. Failed: Mixed-Signal Analog Integration."));
    assert!(html.contains("has not been verified for integrated macro &#39;amp&#39;"));

    // Both were done while the backend was the analog one, which has another name for the PDK.
    let mut analog = project.clone();
    analog.pdk = "sky130A".into();
    fixture.sign_off(&analog);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("pass", true), "{detail}");
    assert!(
        detail.ends_with("Passed: DRC of 'amp', LVS of 'amp'."),
        "{detail}"
    );

    // The RTL has nothing to do with it, but the circuit has.
    fixture.write("amp/amp.spice", ".subckt amp in out vdd\n.ends\n", 35);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("warn", false));
    let expected = "Analog LVS is outdated for integrated macro 'amp'";
    assert!(detail.starts_with(expected), "{detail}");
    fixture.write("amp/amp.gds", "other", 35);
    let (_, detail, is_ready) = fixture.integration(&project);
    let expected = "Analog DRC/LVS is outdated for integrated macro 'amp'";
    assert!(detail.starts_with(expected) && !is_ready, "{detail}");
    fixture.write("amp/amp.gds", "layout", 60);
    fixture.write("amp/amp.spice", ".subckt amp in out\n.ends\n", 60);

    // Known errors are not only a warning.
    let path = format!("{}/analog_signoff.json", work_dir("mixed"));
    let text = std::fs::read_to_string(fixture.root.join(&path)).unwrap();
    fixture.write(
        &path,
        &text.replace("\"passed\":true", "\"passed\":false"),
        40,
    );
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    assert!(
        detail.contains("The analog layout has errors. DRC of 'amp'"),
        "{detail}"
    );
    // Neither is a check that was left out.
    let mut signoff: Value = serde_json::from_str(&text).unwrap();
    let lvs = signoff["lvs"].take();
    fixture.write(&path, &signoff.to_string(), 40);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "Analog LVS has not been verified for integrated macro 'amp'.";
    assert!(detail.starts_with(expected), "{detail}");

    // Its name may be another one. Nobody can tell, unless it was checked.
    project.macros = vec![hard_macro("ram")];
    fixture.replace_layout(&project, &[("ram", true)]);
    fixture.write(&path, &text, 40);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'ram'.";
    assert!(detail.starts_with(expected), "{detail}");
    assert!(detail.contains("None of them is named like an analog circuit of the project (amp)"));
    signoff["lvs"] = lvs;
    for check in ["drc", "lvs"] {
        signoff[check]["about"]["cell_name"] = json!("ram");
    }
    fixture.write(&path, &signoff.to_string(), 40);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("warn", true), "{detail}");
}

#[test]
fn every_analog_macro_needs_checks() {
    let fixture = Fixture::new();
    let mut project = fixture.mixed_signal();
    // The circuit of the other one is not a source of the project, but its macro was made here.
    for name in ["amp", "bias", "ram"] {
        fixture.write(&format!("macros/{name}.lef"), "MACRO", 60);
        fixture.write(&format!("macros/{name}.gds"), "layout", 60);
        project.macros.push(hard_macro(name));
    }
    let stub = "// Generated by OpenHIGHWAY from bias/bias.gds for project 'mixed', checksum 0\n";
    fixture.write("macros/bias.bb.v", stub, 60);
    fixture.replace_layout(&project, &[("amp", true), ("bias", true), ("ram", true)]);
    let (_, detail, _) = fixture.integration(&project);
    let expected = "Analog DRC/LVS has not been verified for integrated macros 'amp', 'bias'.";
    assert!(detail.starts_with(expected), "{detail}");

    // One was checked after the other.
    fixture.sign_off(&project);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'bias'.";
    assert!(detail.starts_with(expected), "{detail}");
    let path = format!("{}/analog_signoff.json", work_dir("mixed"));
    let text = std::fs::read_to_string(fixture.root.join(&path)).unwrap();
    let mut signoff: Value = serde_json::from_str(&text).unwrap();
    for (check, earlier) in [("drc", "earlier_drc"), ("lvs", "earlier_lvs")] {
        signoff[earlier] = json!([signoff[check]]);
        signoff[check]["about"]["cell_name"] = json!("bias");
    }
    fixture.write(&path, &signoff.to_string(), 40);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("pass", true), "{detail}");

    // A project that has nothing analog but such a macro.
    project
        .source_files
        .retain(|file| !file.ends_with(".spice"));
    assert_eq!(fixture.integration(&project).0, "pass");
    fixture.write(&path, "{}", 40);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'bias'.";
    assert!(detail.starts_with(expected), "{detail}");
    // Memories are not analog.
    project.macros.retain(|used| used.name == "ram");
    assert!(fixture.is_ready(&project));
}

#[test]
fn a_macro_of_unknown_origin_is_analog_in_a_mixed_signal_project() {
    let fixture = Fixture::new();
    let mut project = fixture.mixed_signal();
    let is_circuit = |file: &String| file.ends_with(".spice");
    project.source_files.retain(|file| !is_circuit(file));
    for name in ["ramp_gen", "sky130_sram_1kbyte_1rw1r_32x256_8"] {
        fixture.write(&format!("macros/{name}.lef"), "MACRO", 60);
        fixture.write(&format!("macros/{name}.gds"), "layout", 60);
        project.macros.push(hard_macro(name));
    }
    let cells = project.macros.iter().map(|used| (used.name.as_str(), true));
    fixture.replace_layout(&project, &cells.collect::<Vec<_>>());
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'ramp_gen'.";
    assert!(detail.starts_with(expected), "{detail}");

    // In a digital project, nobody expects an analog layout.
    project.domain = DesignDomain::Digital;
    assert!(fixture.is_ready(&project));
}

#[test]
fn without_a_layout_the_rtl_tells_what_is_integrated() {
    let fixture = Fixture::new();
    let mut project = fixture.project("new", "orfs", "sky130hd");
    project.domain = DesignDomain::MixedSignal;
    project.analog_setup = Some(Default::default());
    project.macros.push(hard_macro("amp"));
    let integration = |project: &ProjectManifest| {
        let report = fixture.report(project);
        assert!(!report.ready_for_tapeout);
        let item = row(&report.checklist, INTEGRATION);
        (item.status.clone(), item.detail.clone())
    };
    let (status, detail) = integration(&project);
    assert_eq!(status, "fail", "{detail}");
    let instance = "module dut (input clk); amp u_amp (.in(clk)); endmodule";
    fixture.write("rtl/dut.v", instance, 60);
    let (status, detail) = integration(&project);
    assert_eq!(status, "fail");
    assert!(
        detail.ends_with("Hard macros in the RTL of 'dut': amp."),
        "{detail}"
    );
    project.source_files.push("rtl/missing.v".into());
    fixture.write("rtl/dut.v", DUT, 60);
    let (status, detail) = integration(&project);
    assert_eq!(status, "warn");
    assert!(detail.starts_with("It is not known whether"), "{detail}");
}

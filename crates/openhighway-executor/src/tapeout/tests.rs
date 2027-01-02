//! Packages and reports about the same design.

use super::*;
use crate::analog::{AnalogSignoff, LayoutCheck, Saved};
use crate::lec::{SavedLec, rtl_digest, rtl_digests, saved_lec};
use crate::trr::{Trr, latest_report};
use openhighway_core::{
    AnalogCornerMetrics, AnalogDrcResult, AnalogPexResult, DesignDomain, DigitalMetrics, LecResult,
    LvsResult, MacroKind, MacroReference, MixedSignalCosimResult, MonteCarloRecord, PexMode,
    RunMetrics, TapeoutChecklistItem, TrrReportRequest, TrrReportResponse,
};
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{
    append_run, chip_wrapper, cosim_fingerprint, lec_fingerprint, save_cosim_result,
    save_monte_carlo, stage_netlist, work_dir,
};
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
        // Like that of ORFS.
        let wrapper = chip_wrapper(project);
        let top_module = wrapper.is_some().then(|| "dut_chip".into());
        files.extend(wrapper);
        RtlOptions {
            files,
            top_module,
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
            floorplan_snapshot: None,
        };
        append_run(&self.root, &run).unwrap();
    }

    /// Saves that LEC has found no difference between the RTL and the final netlist.
    fn prove(&self, project: &ProjectManifest) {
        self.prove_as(project, rtl_digest(&Self::rtl(project), &self.root));
    }

    /// With what a version has noted about the RTL.
    fn prove_as(&self, project: &ProjectManifest, rtl_sha256: Option<String>) {
        let work = work_dir(&project.id);
        let stage = LecTargetStage::PostPnr;
        let netlist = stage_netlist(&self.root, project, stage).unwrap();
        let content = std::fs::read(self.root.join(&netlist)).unwrap();
        let saved = SavedLec {
            result: LecResult {
                passed: true,
                engine: "yosys_equiv".into(),
                target_stage: stage,
                netlist_path: netlist,
                checked_points: 1,
                unproven_points: 0,
                mismatches: vec![],
                report_path: None,
                duration_ms: 1,
                detail: "No differences.".into(),
                blackboxed_macros: vec![],
                svf_guidance_used: None,
                sources_fingerprint: lec_fingerprint(&self.root, project, stage).unwrap(),
            },
            netlist_sha256: Some(format!("{:x}", Sha256::digest(content))),
            rtl_sha256,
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

    /// Whether the result of LEC still holds: for the UI, in a report, and in a package.
    fn proof_holds(&self, project: &ProjectManifest) -> [bool; 3] {
        let stage = LecTargetStage::PostPnr;
        let saved = saved_lec(&self.root, &project.id, stage).unwrap();
        let now = lec_fingerprint(&self.root, project, stage).unwrap();
        assert!(now.is_some());
        let holds = |items: &[TapeoutChecklistItem]| match row(items, "Formal LEC").status.as_str()
        {
            "pass" => true,
            "warn" => false,
            other => panic!("{other}"),
        };
        [
            saved.result.sources_fingerprint == now,
            holds(&self.report(project).checklist),
            holds(&self.package(project).checklist),
        ]
    }

    fn html(&self, report: &TrrReportResponse) -> String {
        std::fs::read_to_string(self.root.join(&report.html_path)).unwrap()
    }

    /// The report of a review that a package has, and else what the package says about the latest one.
    fn packed_review(&self, project: &ProjectManifest) -> (Option<String>, Option<String>) {
        let package = self.package(project);
        let bytes = File::open(self.root.join("out/dut.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(bytes).unwrap();
        let packed = archive.by_name(REVIEW).ok();
        let packed = packed.map(|file| std::io::read_to_string(file).unwrap());
        let is_listed = package.files.iter().any(|f| f.archive_path == REVIEW);
        assert_eq!(is_listed, packed.is_some());
        let mut warnings = package.warnings.into_iter();
        let warning = warnings.find(|warning| warning.contains("review report"));
        (packed, warning)
    }

    /// Checks that the latest report is not in the package, and returns the reason that the package gives.
    fn why_left_out(&self, project: &ProjectManifest, report: &TrrReportResponse) -> String {
        let (packed, warning) = self.packed_review(project);
        assert_eq!(packed, None);
        let start = format!(
            "The review report '{}' is outdated and must be regenerated, so it is not in the package. ",
            report.html_path
        );
        let warning = warning.unwrap();
        let reason = warning.strip_prefix(&start);
        reason.unwrap_or_else(|| panic!("{warning}")).to_string()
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
fn oasis_replaces_a_missing_gdsii_layout() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    let gds = format!("{}/results/sky130hd/dut/base/6_final.gds", work_dir("p"));
    let oasis = gds.replace(".gds", ".oas");
    let layouts = |package: &TapeoutExportResponse| -> Vec<String> {
        let files = package.files.iter().filter(|file| file.category == "gds");
        files.map(|file| file.archive_path.clone()).collect()
    };
    // Both are in the package, but the flow is known for the first one.
    fixture.write(&oasis, "oasis", 10);
    let package = fixture.package(&project);
    assert_eq!(layouts(&package), ["gds/dut.gds", "gds/dut.oas"]);
    let detail = &row(&package.checklist, "Final GDSII").detail;
    assert!(detail.contains("6_final.gds"), "{detail}");

    std::fs::remove_file(fixture.root.join(&gds)).unwrap();
    let package = fixture.package(&project);
    assert_eq!(layouts(&package), ["gds/dut.oas"]);
    let layout = row(&package.checklist, "Final GDSII");
    assert!(layout.detail.contains("6_final.oas"), "{}", layout.detail);
    assert_eq!(layout.status, "pass");
}

#[test]
fn outdated_proofs_say_why() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    let has_pad = DUT.replace("input a", "inout a");
    fixture.write("rtl/dut.v", &has_pad, 60);
    let digests = || rtl_digests(&Fixture::rtl(&project), &fixture.root).unwrap();
    let lec = || {
        let checklist = fixture.package(&project).checklist;
        let lec = row(&checklist, "Formal LEC");
        (lec.status.clone(), lec.detail.clone())
    };
    fixture.prove(&project);
    assert_eq!(lec().0, "pass");

    // The same files, compared by a version that did not know the direction of the port.
    fixture.prove_as(&project, digests().unreliable);
    let (status, detail) = lec();
    assert_eq!(status, "warn");
    assert!(detail.contains("No file has changed"), "{detail}");
    assert!(
        detail.contains("earlier version of OpenHIGHWAY"),
        "{detail}"
    );
    assert!(detail.ends_with("Run LEC again."), "{detail}");
    let report = fixture.report_with(&project, false);
    let html = std::fs::read_to_string(fixture.root.join(&report.html_path)).unwrap();
    assert!(html.contains("which could miss differences behind inout ports"));

    // Whatever the version was, the files are other ones now.
    fixture.write("rtl/dut.v", &format!("{has_pad}// new\n"), 60);
    let (status, detail) = lec();
    assert_eq!(status, "warn");
    assert!(detail.contains("have changed since then"), "{detail}");
    assert!(!detail.contains("version"), "{detail}");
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
        kind: None,
    });
    assert!(!fixture.is_ready(&other));

    // Someone has replaced the netlist.
    let netlist = format!("{}/results/sky130hd/dut/base/6_final.v", work_dir("p"));
    fixture.write(&netlist, "other", 20);
    assert!(!fixture.is_ready(&project));
}

#[test]
fn padrings_mean_the_same_to_lec_everywhere() {
    let with_padring = |project: &ProjectManifest, enabled: bool, die: f64| {
        let mut project = project.clone();
        let plan = json!({
            "padring": {
                "enabled": enabled, "die_width_um": die, "die_height_um": die,
                "pad_ring_margin_um": 200.0
            }
        });
        project.floorplan = serde_json::from_value(plan).unwrap();
        project
    };

    // LibreLane builds no padrings, so the netlist is still that of the RTL.
    let fixture = Fixture::new();
    let project = fixture.project("p", "librelane", "sky130A");
    let results = format!("{}/runs/openhighway/final", work_dir("p"));
    fixture.write(&format!("{results}/gds/dut.gds"), "layout", 20);
    fixture.write(&format!("{results}/nl/dut.nl.v"), "netlist", 20);
    fixture.prove(&project);
    for enabled in [true, false] {
        let project = with_padring(&project, enabled, 2000.0);
        assert_eq!(fixture.proof_holds(&project), [true; 3], "{enabled}");
    }

    // ORFS compares the chip then, which nobody has done.
    let fixture = Fixture::new();
    let design = fixture.finished("p", "sky130hd");
    let chip = with_padring(&design, true, 2000.0);
    assert_eq!(fixture.proof_holds(&design), [true; 3]);
    assert_eq!(fixture.proof_holds(&chip), [false; 3]);
    let planned = with_padring(&design, false, 2000.0);
    assert_eq!(fixture.proof_holds(&planned), [true; 3]);

    // A run builds it.
    let wrapper = chip_wrapper(&chip).unwrap();
    fixture.write(&wrapper, "module dut_chip; dut u_core(); endmodule", 20);
    assert_eq!(fixture.proof_holds(&chip), [false; 3]);
    fixture.prove(&chip);
    assert_eq!(fixture.proof_holds(&chip), [true; 3]);
    assert_eq!(fixture.proof_holds(&design), [false; 3]);
    assert_eq!(fixture.proof_holds(&planned), [false; 3]);
    // Another plan changes neither the RTL nor the netlist before the next run.
    let larger = with_padring(&design, true, 3000.0);
    assert_eq!(fixture.proof_holds(&larger), [true; 3]);
    fixture.write(&wrapper, "module dut_chip; PAD p(); endmodule", 20);
    assert_eq!(fixture.proof_holds(&larger), [false; 3]);
}

#[test]
fn proofs_that_the_ui_shows_as_outdated_are_so_everywhere() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    assert_eq!(fixture.proof_holds(&project), [true; 3]);
    // The ports of the black boxes may be others.
    let mut other = project.clone();
    fixture.write("macros/ram.lef", "MACRO ram", 60);
    let reference = json!({"name": "ram", "lef_path": "macros/ram.lef", "gds_path": ""});
    other.macros = vec![serde_json::from_value(reference).unwrap()];
    assert_eq!(fixture.proof_holds(&other), [false; 3]);

    // Results of old versions do not tell what they are about.
    let path = format!("{}/lec/lec_post_pnr.json", work_dir("p"));
    let mut saved = saved_lec(&fixture.root, "p", LecTargetStage::PostPnr).unwrap();
    saved.result.sources_fingerprint = None;
    fixture.write(&path, &serde_json::to_string(&saved).unwrap(), 10);
    assert_eq!(fixture.proof_holds(&project), [false; 3]);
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
        let (packed, warning) = fixture.packed_review(project);
        // Nobody has to hear about reports of other projects.
        assert_eq!(warning, None);
        packed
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

#[test]
fn current_reviews_are_packed() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    assert_eq!(fixture.packed_review(&project), (None, None));
    let report = fixture.report(&project);
    assert!(report.ready_for_tapeout);
    let html = fixture.html(&report);
    let element = html
        .lines()
        .find(|line| line.starts_with("<meta name=\"openhighway-trr-inputs\" content=\""))
        .unwrap();
    let verdict = "data-verdict=\"Ready for tapeout. Not checked: IR Drop (PSM &lt;= 5%).\">";
    assert!(element.ends_with(verdict), "{element}");
    assert!(html.contains("<meta name=\"openhighway-trr\" content=\"dut\" data-project=\"p\""));
    let expected = (Some(html), None);
    assert_eq!(fixture.packed_review(&project), expected);
    // Packing changes nothing.
    assert_eq!(fixture.packed_review(&project), expected);

    // Neither do the name of the project, the time when it was saved, and defaults that it spells out.
    let mut same = project.clone();
    same.name = "Another name".into();
    same.updated_at = Utc::now();
    same.config.insert("core_utilization".into(), json!(40));
    assert_eq!(fixture.packed_review(&same), expected);

    // Reports about designs that are not ready are as current. Which sections they have makes no difference.
    let proof = format!("{}/lec/lec_post_pnr.json", work_dir("p"));
    std::fs::remove_file(fixture.root.join(proof)).unwrap();
    let report = fixture.report_with(&project, false);
    assert!(!report.ready_for_tapeout);
    let expected = (Some(fixture.html(&report)), None);
    assert_eq!(fixture.packed_review(&project), expected);
}

#[test]
fn reviews_of_other_settings_are_left_out() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    let report = fixture.report(&project);
    assert!(fixture.html(&report).contains("Ready for tapeout"));
    let expected = "The sources or the settings of the project have changed since it was written.";
    type Edit = fn(&mut ProjectManifest);
    let edits: [Edit; 4] = [
        |p| _ = p.config.insert("core_utilization".into(), json!(61)),
        |p| _ = p.config.insert("clock_period_ns".into(), json!(3)),
        |p| _ = p.config.insert("extra_mk_vars".into(), json!({ "A": "1" })),
        |p| _ = p.config.remove("custom_sdc_file"),
    ];
    for edit in edits {
        let mut edited = project.clone();
        edit(&mut edited);
        assert_eq!(fixture.why_left_out(&edited, &report), expected);
    }
    // With the settings from before, it is what it was.
    assert!(fixture.packed_review(&project).0.is_some());

    // A new one is about the new settings only.
    let mut edited = project.clone();
    edits[0](&mut edited);
    std::fs::remove_file(fixture.root.join(&report.html_path)).unwrap();
    let report = fixture.report(&edited);
    let expected = (Some(fixture.html(&report)), None);
    assert_eq!(fixture.packed_review(&edited), expected);
    assert_eq!(fixture.packed_review(&project).0, None);
}

#[test]
fn reviews_of_other_sources_are_left_out() {
    let fixture = Fixture::new();
    let mut project = fixture.finished("p", "sky130hd");
    let adder = "module adder (input a, output y); assign y = a; endmodule\n";
    fixture.write("rtl/adder.v", adder, 60);
    project.source_files.push("rtl/adder.v".into());
    fixture.prove(&project);
    let report = fixture.report(&project);
    assert!(report.ready_for_tapeout, "{:?}", report.checklist);
    let html = fixture.html(&report);
    let is_packed = || fixture.packed_review(&project).0.as_ref() == Some(&html);
    assert!(is_packed());
    let other = "The sources or the settings of the project have changed since it was written.";

    // A submodule is not in the project any more.
    let mut removed = project.clone();
    removed.source_files.pop();
    assert_eq!(fixture.why_left_out(&removed, &report), other);
    // Or its file is gone.
    std::fs::remove_file(fixture.root.join("rtl/adder.v")).unwrap();
    assert_eq!(fixture.why_left_out(&project, &report), other);
    fixture.write("rtl/adder.v", adder, 60);
    assert!(is_packed());

    for (path, text) in [("rtl/dut.v", DUT), ("rtl/dut.sdc", SDC)] {
        let edited = format!("{text}\n");
        fixture.write(path, &edited, 0);
        let expected = format!("Files were changed after it was written: {path}.");
        assert_eq!(fixture.why_left_out(&project, &report), expected);
        // The times of files say little after a checkout or a copy.
        fixture.write(path, &edited, 60);
        assert_eq!(fixture.why_left_out(&project, &report), other);
        fixture.write(path, text, 60);
        assert!(is_packed());
    }

    // Constraints that are only named among the further settings.
    fixture.write("rtl/extra.sdc", SDC, 60);
    let extra = json!({ "SDC_FILE": "rtl/extra.sdc" });
    project.config.insert("extra_mk_vars".into(), extra);
    let report = fixture.report(&project);
    assert!(fixture.packed_review(&project).0.is_some());
    fixture.write("rtl/extra.sdc", &format!("{SDC}\n"), 60);
    assert_eq!(fixture.why_left_out(&project, &report), other);
}

#[test]
fn reviews_with_another_verdict_are_left_out() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    let report = fixture.report(&project);
    assert!(report.ready_for_tapeout);
    let proof = format!("{}/lec/lec_post_pnr.json", work_dir("p"));
    let text = std::fs::read_to_string(fixture.root.join(&proof)).unwrap();
    std::fs::remove_file(fixture.root.join(&proof)).unwrap();
    let verdict = "Not ready for tapeout. Missing: Formal LEC.";
    let expected = format!("Its verdict does not hold any more. Now it is: {verdict}");
    assert_eq!(fixture.why_left_out(&project, &report), expected);

    // The same verdict for another reason: the tables in the report would contradict the package.
    fixture.write(&proof, &text.replace("No differences.", "Again."), 10);
    let expected = "Its checks have other results or details now.";
    assert_eq!(fixture.why_left_out(&project, &report), expected);
    fixture.write(&proof, &text, 10);
    assert!(fixture.packed_review(&project).0.is_some());

    // The flow has run once more.
    let layout = format!("{}/results/sky130hd/dut/base/6_final.gds", work_dir("p"));
    fixture.write(&layout, "layout", 0);
    let expected = "It is older than the layout.";
    assert_eq!(fixture.why_left_out(&project, &report), expected);
}

/// They do not tell which settings they are about, so nobody knows whether these have changed.
#[test]
fn reviews_of_earlier_versions_are_left_out() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    let report = fixture.report(&project);
    let html = fixture.html(&report);
    let lines = html.lines();
    let lines = lines.filter(|line| !line.contains("openhighway-trr-inputs"));
    let legacy = lines.collect::<Vec<_>>().join("\n");
    fixture.write(&report.html_path, &legacy, 0);
    let expected = "It is from an earlier version of OpenHIGHWAY, and does not tell which sources and settings it is about.";
    assert_eq!(fixture.why_left_out(&project, &report), expected);
    // What is known without that comes first.
    fixture.write(&report.html_path, &legacy, 15);
    fixture.write("rtl/dut.v", DUT, 5);
    let expected = "Files were changed after it was written: rtl/dut.v.";
    assert_eq!(fixture.why_left_out(&project, &report), expected);
    fixture.write(&report.html_path, &legacy, 25);
    let expected = "It is older than the layout.";
    assert_eq!(fixture.why_left_out(&project, &report), expected);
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
            run_id: None,
            sources_fingerprint: None,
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
            sources_fingerprint: None,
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
    // Although the request includes the audits of clock domains and constraints.
    assert_eq!(report.warnings, [] as [&str; 0]);
    for digital in ["CDC", "SDC", "clock domain", "constraints"] {
        assert!(!html.contains(digital), "{digital}");
    }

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
        kind: None,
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
    // LEC has seen the macro as well.
    fixture.prove(&project);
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

    // A memory is not what is missing, unless somebody has checked it like an analog block.
    project.macros = vec![hard_macro("ram")];
    fixture.replace_layout(&project, &[("ram", true)]);
    fixture.prove(&project);
    fixture.write(&path, &text, 40);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "They are digital blocks or memories. Package the analog block, and add it to Macros before tapeout.";
    assert!(detail.ends_with(expected), "{detail}");
    // The name of another macro says nothing.
    project.macros = vec![hard_macro("sensor")];
    fixture.replace_layout(&project, &[("sensor", true)]);
    fixture.prove(&project);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'sensor'.";
    assert!(detail.starts_with(expected), "{detail}");
    assert!(detail.contains("None of them is named like an analog circuit of the project (amp)"));
    project.macros = vec![hard_macro("ram")];
    fixture.replace_layout(&project, &[("ram", true)]);
    fixture.prove(&project);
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
    fixture.prove(&project);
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
    fixture.prove(&project);
    assert!(fixture.is_ready(&project));
}

#[test]
fn the_package_has_the_reports_about_analog_macros_and_the_cosimulation() {
    let fixture = Fixture::new();
    let mut project = fixture.mixed_signal();
    for name in ["amp", "bias"] {
        fixture.write(&format!("macros/{name}.lef"), "MACRO", 60);
        fixture.write(&format!("macros/{name}.gds"), "layout", 60);
        project.macros.push(hard_macro(name));
    }
    fixture.replace_layout(&project, &[("amp", true), ("bias", true)]);
    let packed = |project: &ProjectManifest| {
        let warnings = fixture.package(project).warnings.join("\n");
        let bytes = File::open(fixture.root.join("out/dut.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(bytes).unwrap();
        let mut files = BTreeMap::new();
        for index in 0..archive.len() {
            let file = archive.by_index(index).unwrap();
            let name = file.name().unwrap().to_string();
            if name.starts_with("reports/analog/") || name.starts_with("reports/cosim/") {
                files.insert(name, std::io::read_to_string(file).unwrap());
            }
        }
        (files, warnings)
    };
    assert!(packed(&project).0.is_empty());

    // The one that was checked last is `bias`.
    fixture.sign_off(&project);
    let work = work_dir("mixed");
    let signoff = format!("{work}/analog_signoff.json");
    let text = std::fs::read_to_string(fixture.root.join(&signoff)).unwrap();
    let mut saved: Value = serde_json::from_str(&text).unwrap();
    for check in ["drc", "lvs"] {
        let report = format!("{work}/analog-verify/{check}.rpt");
        saved[check]["result"]["report_path"] = json!(report);
        saved[format!("earlier_{check}")] = json!([saved[check]]);
        saved[check]["about"]["cell_name"] = json!("bias");
        fixture.write(&report, &format!("{check} of bias"), 40);
        let kept = format!("{work}/analog-verify/amp_{check}.rpt");
        fixture.write(&kept, &format!("{check} of amp"), 40);
    }
    fixture.write(&signoff, &saved.to_string(), 40);
    project.cosim_setup = Some(Default::default());
    let mut cosim = MixedSignalCosimResult {
        succeeded: true,
        engine: "ngspice_d_cosim".into(),
        duration_ms: 1,
        waveform_path: Some(format!("{work}/cosim/cosim.raw")),
        bridge_spice_path: Some(format!("{work}/cosim/cosim_wrapper.spice")),
        digital_signals: vec![],
        analog_signals: vec![],
        measurements: BTreeMap::from([("vout".into(), 0.9)]),
        error: None,
        warnings: vec![],
        sources_fingerprint: cosim_fingerprint(&fixture.root, &project).unwrap(),
    };
    fixture.write(&format!("{work}/cosim/cosim.raw"), "raw", 40);
    fixture.write(&format!("{work}/cosim/cosim_wrapper.spice"), "deck", 40);
    save_cosim_result(&fixture.root, "mixed", &cosim).unwrap();
    let (files, warnings) = packed(&project);
    let texts = files.iter().filter(|(name, _)| !name.ends_with(".json"));
    let texts: Vec<(&str, &str)> = texts.map(|(n, t)| (n.as_str(), t.as_str())).collect();
    let expected = [
        ("reports/analog/amp_drc.rpt", "drc of amp"),
        ("reports/analog/amp_lvs.rpt", "lvs of amp"),
        ("reports/analog/bias_drc.rpt", "drc of bias"),
        ("reports/analog/bias_lvs.rpt", "lvs of bias"),
        ("reports/cosim/cosim.raw", "raw"),
        ("reports/cosim/cosim_wrapper.spice", "deck"),
    ];
    assert_eq!(texts, expected);
    let json = |name: &str| serde_json::from_str::<Value>(&files[name]).unwrap();
    let summary = json("reports/analog/analog_verification.json");
    assert_eq!(summary.as_array().unwrap().len(), 4);
    assert_eq!(summary[1]["cell_name"], "amp");
    assert_eq!(summary[1]["report"], "reports/analog/amp_drc.rpt");
    assert_eq!(summary[1]["outdated"], false);
    let result = json("reports/cosim/cosim_result.json");
    assert_eq!(result["measurements"]["vout"], 0.9);
    assert!(!warnings.contains("outdated, because"), "{warnings}");

    // What does not hold any more is told. The copy for a cell may be missing, but then no other takes its place.
    std::fs::remove_file(
        fixture
            .root
            .join(format!("{work}/analog-verify/amp_drc.rpt")),
    )
    .unwrap();
    fixture.write("amp/amp.gds", "other", 35);
    cosim.sources_fingerprint = Some("of other sources".into());
    (cosim.succeeded, cosim.error) = (false, Some("no convergence".into()));
    save_cosim_result(&fixture.root, "mixed", &cosim).unwrap();
    let (files, warnings) = packed(&project);
    assert!(!files.contains_key("reports/analog/amp_drc.rpt"));
    assert!(files.contains_key("reports/analog/bias_drc.rpt"));
    for expected in [
        "The analog DRC of 'amp' in the package is outdated",
        "The analog LVS of 'bias' in the package is outdated",
        "The co-simulation result in the package is outdated",
        "The last co-simulation has failed: no convergence",
    ] {
        assert!(warnings.contains(expected), "{expected}: {warnings}");
    }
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
    fixture.prove(&project);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'ramp_gen'.";
    assert!(detail.starts_with(expected), "{detail}");

    // In a digital project, nobody expects an analog layout.
    project.domain = DesignDomain::Digital;
    assert!(fixture.is_ready(&project));
}

#[test]
fn digital_blocks_and_memories_need_no_analog_checks() {
    let fixture = Fixture::new();
    let mut project = fixture.mixed_signal();
    let of_kind = |name: &str, kind| MacroReference {
        kind: Some(kind),
        ..hard_macro(name)
    };
    for name in ["amp", "cpu", "cache"] {
        fixture.write(&format!("macros/{name}.lef"), "MACRO", 60);
        fixture.write(&format!("macros/{name}.gds"), "layout", 60);
    }
    // One that was made here is still what the project says.
    let stub = "// Generated by OpenHIGHWAY from cpu.gds for project 'mixed', checksum 0\n";
    fixture.write("macros/cpu.bb.v", stub, 60);
    project.macros = vec![
        of_kind("cpu", MacroKind::Digital),
        of_kind("cache", MacroKind::Memory),
        of_kind("amp", MacroKind::Analog),
    ];
    let all = [("cpu", true), ("cache", true), ("amp", true)];
    fixture.replace_layout(&project, &all);
    fixture.prove(&project);
    let (status, detail, _) = fixture.integration(&project);
    assert_eq!(status, "fail");
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'amp'.";
    assert!(detail.starts_with(expected), "{detail}");
    fixture.sign_off(&project);
    let (status, detail, is_ready) = fixture.integration(&project);
    assert_eq!((status.as_str(), is_ready), ("pass", true), "{detail}");
    assert!(detail.ends_with("Passed: DRC of 'amp', LVS of 'amp'."));

    // They do not replace the analog block.
    fixture.replace_layout(&project, &all[..2]);
    let (status, detail, _) = fixture.integration(&project);
    assert_eq!(status, "fail");
    assert!(detail.contains("not among them: amp."), "{detail}");
    project.macros.pop();
    let (status, detail, _) = fixture.integration(&project);
    assert_eq!(status, "fail");
    assert_eq!(
        detail,
        "Hard macros in the top-level GDS: cache, cpu. They are digital blocks or memories. Package the analog block, and add it to Macros before tapeout."
    );
    // Without any analog circuit, nothing is missing, and the name does not matter.
    project.source_files.pop();
    fixture.prove(&project);
    assert!(fixture.is_ready(&project));
    project.macros[0].kind = None;
    assert!(!fixture.is_ready(&project));

    // A macro whose name says nothing is analog if the project says so.
    project.macros = vec![of_kind("cache_ram", MacroKind::Analog)];
    fixture.replace_layout(&project, &[("cache_ram", true)]);
    let (status, detail, _) = fixture.integration(&project);
    assert_eq!(status, "fail");
    assert!(detail.contains("integrated macro 'cache_ram'"), "{detail}");
}

#[test]
fn a_chip_of_digital_blocks_needs_no_analog_checks() {
    let fixture = Fixture::new();
    let mut project = fixture.finished("mixed", "sky130hd");
    project.domain = DesignDomain::MixedSignal;
    for name in ["qa_soc", "sky130_sram_1kbyte_1rw1r_32x256_8"] {
        fixture.write(&format!("macros/{name}.lef"), "MACRO", 60);
        fixture.write(&format!("macros/{name}.gds"), "layout", 60);
        project.macros.push(hard_macro(name));
    }
    let cells = project.macros.iter().map(|used| (used.name.as_str(), true));
    fixture.replace_layout(&project, &cells.collect::<Vec<_>>());
    fixture.prove(&project);
    // The application may keep empty settings.
    project.analog_setup = Some(Default::default());
    project.cosim_setup = Some(Default::default());
    let (_, detail, is_ready) = fixture.integration(&project);
    let expected = "Analog DRC/LVS has not been verified for integrated macro 'qa_soc'.";
    assert!(!is_ready && detail.starts_with(expected), "{detail}");

    let mut typed = project.clone();
    typed.macros[0].kind = Some(MacroKind::Digital);
    assert!(fixture.is_ready(&typed));
    // The files of the packager tell it as well, if somebody has added them to another project by hand.
    let of = |origin: &str| {
        let stub = format!("// Generated by OpenHIGHWAY {origin} for project 'soc', checksum 0\n");
        fixture.write("macros/qa_soc.bb.v", &stub, 60);
        // LEC reads that file.
        fixture.prove(&project);
        fixture.is_ready(&project)
    };
    assert!(of("of the digital layout results/6_final.gds"));
    assert!(!of("from qa_soc.gds"));

    // A circuit that the project names is still missing.
    typed.analog_setup.as_mut().unwrap().layout_path = Some("amp/amp.gds".into());
    let (status, detail, is_ready) = fixture.integration(&typed);
    assert_eq!((status.as_str(), is_ready), ("fail", false));
    assert!(detail.contains("Package the analog block"), "{detail}");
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

#[test]
fn audits_name_the_modules_that_are_missing() {
    let fixture = Fixture::new();
    let project = fixture.finished("p", "sky130hd");
    let audits = |code: &str| {
        let ports = "input clk, clk_b, a, output reg q, output reg r";
        let rtl = format!("module dut ({ports});\n{code}\nendmodule\n");
        fixture.write("rtl/dut.v", &rtl, 60);
        let sdc = "create_clock -name b -period 7 [get_ports clk_b]\nset_clock_groups -asynchronous -group clk -group b\n";
        fixture.write("rtl/dut.sdc", &format!("{SDC}{sdc}"), 60);
        let (report, package) = (fixture.report(&project), fixture.package(&project));
        ["CDC/RDC Audit", "SDC Audit"].map(|name| {
            let item = row(&report.checklist, name);
            let packed = row(&package.checklist, name);
            assert_eq!(item.detail, packed.detail);
            (item.status.clone(), item.detail.clone())
        })
    };
    let registers = "always @(posedge clk) q <= a;";
    let crossing = "always @(posedge clk_b) r <= q;";
    let missing =
        "dma u_dma (.clk(clk));\nuart u_uart (.clk(clk));\nsky130_fd_sc_hd__buf_1 u_buf (.A(a));";

    let [(cdc, detail), (sdc, _)] = audits(&format!("{registers}\n{crossing}"));
    assert_eq!([&cdc[..], &sdc], ["fail", "pass"], "{detail}");
    let found = "Clocks: 2. Signals between them: 1. Errors: 1. Warnings: 0.";
    assert_eq!(detail, found);

    // Both the errors and what is missing.
    let [(cdc, detail), (sdc, summary)] = audits(&format!("{registers}\n{crossing}\n{missing}"));
    assert_eq!([&cdc[..], &sdc], ["fail", "fail"]);
    let names = "dma, sky130_fd_sc_hd__buf_1, uart";
    let warning = format!(
        "These modules are not in the sources, so crossings in them are not found: {names}."
    );
    assert_eq!(detail, format!("{found} {warning}"));
    assert!(
        summary.ends_with(", modules not in the sources: dma, uart"),
        "{summary}"
    );

    // The package says the same about macros.
    let [(cdc, detail), _] = audits(&format!("{registers}\n`FF(hidden, a, 1'b0, clk)"));
    assert_eq!(cdc, "fail");
    let hidden =
        "These macros are not expanded, so registers and crossings in them are not found: FF.";
    assert!(detail.ends_with(hidden), "{detail}");

    // Nothing but the missing modules.
    let [(cdc, detail), (sdc, _)] = audits(&format!("{registers}\n{missing}"));
    assert_eq!([&cdc[..], &sdc], ["fail", "fail"]);
    assert!(
        detail.contains("Errors: 0.") && detail.ends_with(&warning),
        "{detail}"
    );
}

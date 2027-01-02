//! Reports for the review before a tapeout.

use super::*;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{
    dynamic_power_fingerprint_for, save_dynamic_power, save_monte_carlo, save_regression,
};

const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]
set_input_delay 2 -clock clk [get_ports {a b}]
set_output_delay 2 -clock clk [all_outputs]
";
/// A flip-flop of one clock is read with another one.
const TWO_CLOCKS: &str = "module dut (input clk, input clk_b, input a, output reg q);
  reg flag;
  always @(posedge clk) flag <= a;
  always @(posedge clk_b) q <= flag;
endmodule
";

const POWER: &str = "Dynamic Power & Activity-Weighted IR Drop";
const VCD: &str = "sim/dut.vcd";

/// A library with one cell that has one rectangle of 20 µm x 5 µm.
fn gds() -> Vec<u8> {
    let mut bytes = vec![];
    let mut record = |kind: u8, data_type: u8, data: &[u8]| {
        let length = u16::try_from(data.len() + 4).unwrap();
        bytes.extend(length.to_be_bytes());
        bytes.extend([kind, data_type]);
        bytes.extend(data);
    };
    record(0x00, 2, &600i16.to_be_bytes());
    record(0x01, 2, &[0; 24]);
    record(0x02, 6, b"lib\0");
    // 0.001 and 1e-9 in the numbers of GDSII.
    let units = [0x3e41_8937_4bc6_a7f0_u64, 0x3944_b82f_a09b_5a54];
    record(0x03, 5, &units.map(u64::to_be_bytes).concat());
    record(0x05, 2, &[0; 24]);
    record(0x06, 6, b"dut\0");
    record(0x08, 0, &[]);
    record(0x0d, 2, &68i16.to_be_bytes());
    record(0x0e, 2, &20i16.to_be_bytes());
    let corners = [0, 0, 20_000, 0, 20_000, 5_000, 0, 5_000, 0, 0];
    record(0x10, 3, &corners.map(i32::to_be_bytes).concat());
    record(0x11, 0, &[]);
    record(0x07, 0, &[]);
    record(0x04, 0, &[]);
    bytes
}

impl Workspace {
    /// What a finished run with a layout and constraints has left, and a request to report it.
    fn reviewed(&self) -> TrrReportRequest {
        self.finished();
        std::fs::write(self.0.join(format!("{RESULTS}/6_final.gds")), gds()).unwrap();
        self.write("rtl/dut.sdc", SDC);
        // As if they were older than the run.
        self.set_age("rtl/dut.sdc", 60);
        self.set_age("rtl/dut.v", 60);
        let mut project = self.project();
        let sdc = "rtl/dut.sdc".into();
        project.config.insert("custom_sdc_file".into(), sdc);
        TrrReportRequest {
            project,
            output_path: Some("out/review.html".into()),
            include_layout_snapshot: true,
            include_cdc_audit: true,
            include_sdc_audit: true,
        }
    }

    /// Keeps the result of an analysis of dynamic power, with some changes to it.
    fn analyzed(&self, request: &TrrReportRequest, changes: Value) {
        let project = &request.project;
        let fingerprint = dynamic_power_fingerprint_for(&self.0, project, Some(VCD)).unwrap();
        let mut result = json!({
            "project_id": project.id, "engine": "opensta+pdnsim", "activity_path": VCD,
            "format": "vcd", "scope": "tb/u_dut", "time_window_ns": [50.0, 150.0],
            "stage": "finish",
            "dynamic_power": {
                "internal_mw": 0.061, "switching_mw": 1.5, "leakage_mw": 0.00000085,
                "total_mw": 1.561,
            },
            "static_power": {
                "internal_mw": 0.0305, "switching_mw": 2.0, "leakage_mw": 0.00000085,
                "total_mw": 2.0305,
            },
            "toggle_coverage_pct": 5.42, "annotated_nets": 39, "total_nets": 719,
            "dynamic_ir_drop": [
                {"net_name": "VDD", "supply_v": 1.8, "worst_drop_mv": 1.234,
                 "avg_drop_mv": 0.5, "drop_pct": 0.07, "passed": true},
                {"net_name": "VSS", "supply_v": 1.8, "worst_drop_mv": 99.0,
                 "avg_drop_mv": null, "drop_pct": 5.5, "passed": false},
            ],
            "sources_fingerprint": fingerprint, "warnings": ["Estimated wires"],
            "duration_ms": 1,
        });
        let changes = changes.as_object().unwrap().clone();
        result.as_object_mut().unwrap().extend(changes);
        let result = serde_json::from_value(result).unwrap();
        save_dynamic_power(&self.0, &project.id, &result).unwrap();
    }

    async fn report(&self, request: &TrrReportRequest) -> (TrrReportResponse, String) {
        let layouts = Arc::new(LayoutStore::new(self.0.clone()));
        let manager = self.manager();
        let report = manager.generate_trr_report(request.clone(), layouts);
        let report = report.await.unwrap();
        let html = std::fs::read_to_string(self.0.join(&report.html_path)).unwrap();
        assert_eq!(report.size_bytes, html.len() as u64);
        // Complete, and nothing that is loaded or run.
        assert!(html.starts_with("<!DOCTYPE html>") && html.ends_with("</html>\n"));
        for other in ["<script", "<link", "src=\"http", "url(", "@import"] {
            assert!(!html.contains(other), "{other}");
        }
        (report, html)
    }
}

fn row<'a>(report: &'a TrrReportResponse, name: &str) -> &'a TapeoutChecklistItem {
    let mut items = report.checklist.iter();
    items.find(|item| item.name == name).unwrap()
}

/// Width, height and pixels of the picture in a report.
fn picture(html: &str) -> (u32, u32, Vec<u8>) {
    let (_, data) = html.split_once("src=\"data:image/png;base64,").unwrap();
    let png = BASE64_STANDARD.decode(data.split('"').next().unwrap());
    let decoder = png::Decoder::new(std::io::Cursor::new(png.unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    (info.width, info.height, pixels)
}

#[tokio::test]
async fn a_report_tells_everything_about_a_design() {
    let workspace = Workspace::new();
    let request = workspace.reviewed();
    let (report, html) = workspace.report(&request).await;
    assert_eq!(report.html_path, "out/review.html");
    // Nobody has compared the netlist to the RTL.
    assert!(!report.ready_for_tapeout);
    assert!(html.contains("Not ready for tapeout. Missing: Formal LEC."));
    assert_eq!(report.checklist.len(), 9);
    assert_eq!(row(&report, "Final GDSII").status, "pass");
    assert_eq!(row(&report, "Formal LEC").status, "missing");
    assert_eq!(row(&report, "CDC/RDC Audit").status, "pass");
    assert_eq!(row(&report, "SDC Audit").status, "pass");
    assert_eq!(
        report.sections_included,
        [
            "Executive Summary",
            "Signoff Checklist",
            "Layout Snapshot",
            "Power, Performance and Area",
            "Static Timing by Corner",
            "Physical Verification",
            "CDC/RDC Audit",
            "SDC Audit",
        ]
    );
    for section in &report.sections_included {
        assert!(html.contains(&format!("{section}</h2>")), "{section}");
    }
    assert!(html.contains("@media print"));
    assert!(html.contains("20.0 × 5.0 µm"));

    // The rectangle keeps its shape: four times as wide as it is high.
    let (width, height, pixels) = picture(&html);
    assert_eq!((width, height), (1024, 768));
    let background = &pixels[..3];
    let is_drawn = |x: usize, y: usize| pixels[(y * 1024 + x) * 3..][..3] != *background;
    let wide = (0..1024).filter(|x| is_drawn(*x, 384)).count() as f64;
    let high = (0..768).filter(|y| is_drawn(512, *y)).count() as f64;
    assert!((3.9..4.1).contains(&(wide / high)), "{wide} x {high}");
    assert!((900.0..1024.0).contains(&wide));
}

/// The HTML of one section.
fn section<'a>(html: &'a str, title: &str) -> &'a str {
    let title = format!("{}</h2>", title.replace('&', "&amp;"));
    let (_, section) = html.split_once(&title).expect("section");
    section.split("<h2").next().unwrap()
}

#[tokio::test]
async fn a_report_has_the_dynamic_power() {
    let workspace = Workspace::new();
    let request = workspace.reviewed();
    workspace.write(VCD, "#0\n");
    workspace.analyzed(&request, json!({}));
    let (report, html) = workspace.report(&request).await;
    let titles = &report.sections_included;
    let at = titles.iter().position(|title| title == POWER).unwrap();
    assert_eq!(titles[at + 1], "Physical Verification");
    let power = section(&html, POWER);
    for expected in [
        "<dt>Activity file</dt><dd>sim/dut.vcd</dd>",
        "<dt>Format</dt><dd>VCD</dd>",
        "<dt>Scope</dt><dd>tb/u_dut</dd>",
        "<dd>Window 50–150 ns</dd>",
        "<dt>Stage</dt><dd>finish</dd>",
        "<dt>Engine</dt><dd>opensta+pdnsim</dd>",
        "<dt>Toggle coverage</dt><dd>39 / 719 nets (5.42%)</dd>",
        "Dynamic vs Static (Vectorless) Power</h3>",
        "<td>Internal</td><td class=\"number\">61.0 µW</td><td class=\"number\">30.5 µW</td><td class=\"number\">+100.0</td>",
        "<td>Switching</td><td class=\"number\">1.50 mW</td><td class=\"number\">2.00 mW</td><td class=\"number\">-25.0</td>",
        "<td>Leakage</td><td class=\"number\">850 pW</td><td class=\"number\">850 pW</td><td class=\"number\">0.0</td>",
        "<td>Total</td><td class=\"number\">1.56 mW</td><td class=\"number\">2.03 mW</td><td class=\"number\">-23.1</td>",
        "<td class=\"code short\">VDD</td><td class=\"number\">1.80</td><td class=\"number\">1.234</td><td class=\"number\">0.500</td><td class=\"number\">0.07</td><td class=\"pass\">Pass</td>",
        "<td class=\"code short\">VSS</td><td class=\"number\">1.80</td><td class=\"number\">99.000</td><td class=\"number\">–</td><td class=\"number\">5.50</td><td class=\"fail\">Fail</td>",
        "PDNSim reports the window-average IR drop over the activity interval.",
        "<li>Estimated wires</li>",
    ] {
        assert!(power.contains(expected), "{expected}: {power}");
    }
    assert!(!power.contains("badge"), "{power}");

    // Another simulation has written the same file.
    workspace.write(VCD, "#1\n");
    let (_, html) = workspace.report(&request).await;
    let power = section(&html, POWER);
    assert!(power.contains("<span class=\"badge warn\">Outdated</span>"));
    assert!(power.contains("61.0 µW"));
    workspace.write(VCD, "#0\n");
    let (_, html) = workspace.report(&request).await;
    assert!(!section(&html, POWER).contains("Outdated"));
    // An ECO has changed the netlist.
    workspace.write(&format!("{RESULTS}/6_final.v"), "module dut; endmodule");
    let (_, html) = workspace.report(&request).await;
    assert!(section(&html, POWER).contains("Outdated"));
}

#[tokio::test]
async fn unusual_analyses_of_power_are_reported_too() {
    let workspace = Workspace::new();
    let request = workspace.reviewed();
    workspace.write(VCD, "#0\n");
    let bad = "</td><script>alert('x')</script>";
    for (changes, expected, unexpected) in [
        (
            json!({ "format": "saif", "time_window_ns": null, "scope": null, "stage": null }),
            &["<dd>SAIF</dd>", "<dd>Full trace</dd>"][..],
            &["Window ", "<dt>Scope", "<dt>Stage", "badge"][..],
        ),
        (
            json!({ "annotated_nets": 2, "total_nets": 24, "toggle_coverage_pct": 8.33 }),
            &[
                "2 / 24 nets (8.33%) <span class=\"badge warn\">Low coverage</span>",
                "<td class=\"warn\">Pass (low activity)</td>",
                "<td class=\"fail\">Fail</td>",
            ],
            &["Outdated"],
        ),
        (
            json!({ "annotated_nets": 30, "total_nets": 719, "toggle_coverage_pct": 4.17 }),
            &["Low coverage"],
            &["Outdated"],
        ),
        (
            json!({ "annotated_nets": null, "total_nets": null, "toggle_coverage_pct": 60.0 }),
            &["<dd>60% of the pins</dd>"],
            &["badge"],
        ),
        (
            json!({ "static_power": null, "dynamic_ir_drop": [], "warnings": [] }),
            &[
                "<td>Total</td><td class=\"number\">1.56 mW</td><td class=\"number\">–</td><td class=\"number\">–</td>",
            ],
            &["IR Drop (window average)", "PDNSim reports", "Warnings"],
        ),
        // From before there were fingerprints.
        (
            json!({ "sources_fingerprint": null }),
            &["Outdated</span>"],
            &["Low coverage"],
        ),
        (
            json!({ "scope": bad, "engine": bad, "stage": bad, "warnings": [bad] }),
            &["&lt;script&gt;alert(&#39;x&#39;)"],
            &["<script"],
        ),
    ] {
        workspace.analyzed(&request, changes);
        let (_, html) = workspace.report(&request).await;
        let power = section(&html, POWER);
        for expected in expected {
            assert!(power.contains(expected), "{expected}: {power}");
        }
        for unexpected in unexpected {
            assert!(!power.contains(unexpected), "{unexpected}: {power}");
        }
    }
}

#[tokio::test]
async fn a_report_without_an_analysis_of_power_does_not_mention_it() {
    let workspace = Workspace::new();
    let mut request = workspace.reviewed();
    let (report, html) = workspace.report(&request).await;
    assert!(!report.sections_included.contains(&POWER.into()));
    for name in ["Dynamic Power", "Dynamic IR", "Outdated", "Vectorless"] {
        assert!(!html.contains(name), "{name}");
    }

    // One of another project, and one that is damaged.
    workspace.write(VCD, "#0\n");
    workspace.analyzed(&request, json!({}));
    request.project.id = "other".into();
    let (report, _) = workspace.report(&request).await;
    assert!(!report.sections_included.contains(&POWER.into()));
    workspace.write(".openhighway-work/other/power/dynamic_power.json", "{");
    let (report, _) = workspace.report(&request).await;
    assert!(!report.sections_included.contains(&POWER.into()));
}

#[tokio::test]
async fn failed_audits_are_not_ready() {
    let workspace = Workspace::new();
    let mut request = workspace.reviewed();
    workspace.write("rtl/dut.v", TWO_CLOCKS);
    workspace.write("rtl/dut.sdc", "create_clock -name clk -period 10 clk\n");
    let (report, html) = workspace.report(&request).await;
    assert!(!report.ready_for_tapeout);
    let crossings = row(&report, "CDC/RDC Audit");
    assert_eq!(crossings.status, "fail");
    assert_eq!(
        crossings.detail,
        "Clocks: 2. Signals between them: 1. Errors: 1. Warnings: 0."
    );
    assert_eq!(row(&report, "SDC Audit").status, "fail");
    assert!(html.contains("cdc_unsync_single_bit") && html.contains("rtl/dut.v:4"));
    assert!(html.contains("Not ready for tapeout. Failed: "));

    // The sections are only what was asked for. The checks are those of the package.
    request.include_cdc_audit = false;
    request.include_sdc_audit = false;
    request.include_layout_snapshot = false;
    let (report, html) = workspace.report(&request).await;
    assert_eq!(report.checklist.len(), 9);
    assert!(!html.contains("data:image/png") && !html.contains("cdc_unsync_single_bit"));

    // An audit that is not possible does not stop the report.
    request.include_sdc_audit = true;
    std::fs::remove_file(workspace.0.join("rtl/dut.sdc")).unwrap();
    let (report, _) = workspace.report(&request).await;
    let constraints = row(&report, "SDC Audit");
    assert_eq!(constraints.status, "missing");
    assert!(constraints.detail.contains("rtl/dut.sdc"));
}

/// Whatever is missing may have crossings without a synchronizer.
#[tokio::test]
async fn crossings_of_incomplete_designs_are_not_clean() {
    let workspace = Workspace::new();
    let mut request = workspace.reviewed();
    let top = DUT.replace("endmodule", "  dma u_dma (.clk(clk));\nendmodule");
    workspace.write("rtl/dut.v", &top);
    let (report, html) = workspace.report(&request).await;
    let crossings = row(&report, "CDC/RDC Audit");
    assert_eq!(crossings.status, "fail");
    let warning = "These modules are not in the sources, so crossings in them are not found: dma";
    assert_eq!(
        crossings.detail,
        format!("Clocks: 1. Signals between them: 0. Errors: 0. Warnings: 0. {warning}.")
    );
    assert!(!report.ready_for_tapeout);
    let section_of = |html: &str| section(html, "CDC/RDC Audit").to_string();
    assert!(section_of(&html).contains(&format!("Incomplete</span> {warning}.</p>")));

    // Flip-flops may be in macros, too, where nobody sees them.
    let top = DUT.replace("endmodule", "  `FF(hidden, a, 1'b0, clk)\nendmodule");
    workspace.write("rtl/dut.v", &top);
    let (report, html) = workspace.report(&request).await;
    let crossings = row(&report, "CDC/RDC Audit");
    assert_eq!(crossings.status, "fail");
    let warning =
        "These macros are not expanded, so registers and crossings in them are not found: FF.";
    assert!(crossings.detail.ends_with(warning), "{crossings:?}");
    assert!(!report.ready_for_tapeout && section_of(&html).contains(warning));

    // A file that is gone is no reason to pass either.
    request.project.source_files.push("rtl/dma.v".into());
    let (report, _) = workspace.report(&request).await;
    let missing = "Source file is missing: 'rtl/dma.v' does not exist in the workspace.";
    for audit in ["CDC/RDC Audit", "SDC Audit"] {
        let audit = row(&report, audit);
        assert_eq!(audit.status, "missing");
        assert!(audit.detail.contains(missing), "{audit:?}");
    }
}

#[tokio::test]
async fn audits_are_shown_as_advisory() {
    let workspace = Workspace::new();
    let request = workspace.reviewed();
    let (report, html) = workspace.report(&request).await;
    for (audit, about) in [
        ("CDC/RDC Audit", "formal CDC signoff"),
        ("SDC Audit", "OpenSTA"),
    ] {
        // The names are still those that other programs look for.
        assert_eq!(row(&report, audit).status, "pass");
        let checklist = section(&html, "Signoff Checklist");
        assert!(checklist.contains(&format!("{audit} (advisory pre-check)</td>")));
        let section = section(&html, audit);
        assert!(section.contains("Advisory pre-check</span> Advisory"));
        assert!(section.contains(about), "{section}");
    }
    assert_eq!(html.matches("(advisory pre-check)").count(), 2);
}

#[tokio::test]
async fn a_design_without_results_has_a_report_too() {
    let workspace = Workspace::new();
    let mut request = workspace.reviewed();
    request.project.id = "new".into();
    let (report, html) = workspace.report(&request).await;
    assert!(!report.ready_for_tapeout);
    assert_eq!(row(&report, "Final GDSII").status, "missing");
    assert_eq!(row(&report, "CDC/RDC Audit").status, "pass");
    assert!(html.contains("Not ready for tapeout. Missing: Final GDSII, DRC Clean,"));
    assert!(!report.sections_included.contains(&"Layout Snapshot".into()));
}

#[tokio::test]
async fn a_broken_layout_is_replaced_by_an_earlier_stage() {
    let workspace = Workspace::new();
    let request = workspace.reviewed();
    workspace.write(&format!("{RESULTS}/6_final.gds"), "layout");
    let def = "VERSION 5.8 ;\nDESIGN dut ;\nUNITS DISTANCE MICRONS 1000 ;\n\
               DIEAREA ( 0 0 ) ( 8000 8000 ) ;\nEND DESIGN\n";
    workspace.write(&format!("{RESULTS}/3_place.def"), def);
    let (report, html) = workspace.report(&request).await;
    let mut warnings = report.warnings.iter();
    assert!(warnings.any(|w| w.contains("6_final.gds' cannot be drawn")));
    assert!(
        html.contains("3_place.def, 8.0 × 8.0 µm"),
        "{:?}",
        report.warnings
    );
}

#[tokio::test]
async fn names_and_messages_cannot_change_the_page() {
    let workspace = Workspace::new();
    let mut request = workspace.reviewed();
    let bad = "</td><script>alert('x')</script>\"";
    request.project.name = bad.into();
    request.project.pdk = bad.into();
    request.project.source_files = vec![format!("rtl/{bad}.v")];
    let regression = serde_json::json!({
        "reg_id": "r", "project_id": "p", "started_at": Utc::now(),
        "finished_at": Utc::now(), "total_tests": 1, "completed_tests": 1, "passed_tests": 0,
        "failed_tests": 1, "collect_coverage": false, "completed": true, "cancelled": false,
        "results": [{
            "index": 1, "testbench_file": bad, "simulator_used": "verilator", "plusargs": [],
            "seed": null, "status": "failed", "exit_code": 1, "duration_ms": 1500,
            "waveform_path": null, "log_path": null, "error": bad,
        }],
        "coverage": null,
    });
    let regression = serde_json::from_value(regression).unwrap();
    save_regression(&workspace.0, &regression).unwrap();
    let monte_carlo = serde_json::json!({
        "mc_id": "m", "project_id": "p", "started_at": Utc::now(), "finished_at": Utc::now(),
        "corner": bad, "mode": "mismatch", "seed": 1, "total_trials": 10, "completed_trials": 10,
        "passed_trials": 9, "overall_yield_pct": 90.0,
        "trials": [], "stats": [], "completed": true, "cancelled": false, "warning": bad,
    });
    let monte_carlo = serde_json::from_value(monte_carlo).unwrap();
    save_monte_carlo(&workspace.0, &monte_carlo).unwrap();

    let (report, html) = workspace.report(&request).await;
    let sections = &report.sections_included;
    assert!(sections.contains(&"RTL Regression and Coverage".into()));
    assert!(sections.contains(&"Monte Carlo Yield".into()));
    assert!(html.matches("&lt;script&gt;alert(&#39;x&#39;)").count() >= 6);
}

#[tokio::test]
async fn reports_stay_in_the_workspace() {
    let workspace = Workspace::new();
    let mut request = workspace.reviewed();
    let manager = workspace.manager();
    let layouts = Arc::new(LayoutStore::new(workspace.0.clone()));
    for path in [
        "../review.html",
        "/tmp/review.html",
        "out/review.pdf",
        "out/.html",
    ] {
        request.output_path = Some(path.into());
        let report = manager.generate_trr_report(request.clone(), Arc::clone(&layouts));
        let e = report.await;
        assert!(matches!(e, Err(CoreError::Config(_))), "{path}: {e:?}");
    }
    request.output_path = None;
    let (report, _) = workspace.report(&request).await;
    let name = report.html_path.strip_prefix("outputs/p/dut_trr_").unwrap();
    let time = name.strip_suffix(".html").unwrap();
    assert!(chrono::NaiveDateTime::parse_from_str(time, "%Y%m%d_%H%M%S").is_ok());
}

#[tokio::test]
async fn packages_have_the_latest_report() {
    const PACKED: &str = "reports/trr_signoff_report.html";
    let workspace = Workspace::new();
    let mut request = workspace.reviewed();
    let manager = workspace.manager();
    let mut export = TapeoutExportRequest {
        project: request.project.clone(),
        output_path: Some("out/dut.zip".into()),
        include_netlists: false,
        include_reports: true,
        include_sources: false,
    };
    // Pages about other designs, or about nothing.
    workspace.write("outputs/other_trr_20260101_120000.html", "other");
    workspace.write("outputs/p/dut_trr_20260101_120000.html", "unknown");
    workspace.write("outputs/notes.html", "notes");
    // `unpack` reads text.
    workspace.write(&format!("{RESULTS}/6_final.gds"), "layout");
    let package = manager
        .export_tapeout_package(export.clone())
        .await
        .unwrap();
    assert!(!workspace.unpack(&package).contains_key(PACKED));

    request.output_path = None;
    let (old, _) = workspace.report(&request).await;
    workspace.set_age(&old.html_path, 3600);
    let package = manager
        .export_tapeout_package(export.clone())
        .await
        .unwrap();
    assert!(!workspace.unpack(&package).contains_key(PACKED));
    let mut warnings = package.warnings.iter();
    let outdated = format!("The review report '{}' is outdated", old.html_path);
    let warning = warnings.find(|w| w.starts_with(&outdated)).unwrap();
    assert!(warning.contains("older than the layout"), "{warning}");

    // A report with a name of its own is found, too.
    request.output_path = Some("outputs/review.html".into());
    let (_, html) = workspace.report(&request).await;
    let package = manager
        .export_tapeout_package(export.clone())
        .await
        .unwrap();
    assert_eq!(workspace.unpack(&package)[PACKED], html);
    let entry = package
        .files
        .iter()
        .find(|file| file.archive_path == PACKED);
    assert_eq!(entry.unwrap().category, "report");
    let mut warnings = package.warnings.iter();
    assert!(!warnings.any(|w| w.contains("review report")));

    // Somebody changes a setting, and packs the design without another review.
    let mut edited = export.clone();
    let period = json!(4.0);
    edited
        .project
        .config
        .insert("clock_period_ns".into(), period);
    let package = manager.export_tapeout_package(edited).await.unwrap();
    assert!(!workspace.unpack(&package).contains_key(PACKED));
    let mut warnings = package.warnings.iter();
    let outdated = "The review report 'outputs/review.html' is outdated";
    assert!(warnings.any(|w| w.starts_with(outdated)), "{package:?}");

    export.include_reports = false;
    let package = manager.export_tapeout_package(export).await.unwrap();
    assert!(!workspace.unpack(&package).contains_key(PACKED));
}

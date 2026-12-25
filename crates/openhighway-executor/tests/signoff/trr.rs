//! Reports for the review before a tapeout.

use super::*;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{save_monte_carlo, save_regression};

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
        project: workspace.project(),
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
    let (old, html) = workspace.report(&request).await;
    workspace.set_age(&old.html_path, 3600);
    let package = manager
        .export_tapeout_package(export.clone())
        .await
        .unwrap();
    assert_eq!(workspace.unpack(&package)[PACKED], html);
    let mut warnings = package.warnings.iter();
    assert!(warnings.any(|w| w.contains("older than the layout")));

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
    assert!(!warnings.any(|w| w.contains("older than the layout")));

    export.include_reports = false;
    let package = manager.export_tapeout_package(export).await.unwrap();
    assert!(!workspace.unpack(&package).contains_key(PACKED));
}

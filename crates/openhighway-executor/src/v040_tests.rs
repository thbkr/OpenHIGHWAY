//! Tests of the exact RTL scan, with a script in place of the compiler.
#![cfg(unix)]

use openhighway_core::{CoreError, DeepScanRequest, DeepScanResponse, ProjectManifest, Result};
use serde_json::json;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

use crate::deep_scan::DeepScan;
use crate::tests::project;

const SOURCE: &str = include_str!("fixtures/slang.sv");

/// A workspace that is removed at the end, with a compiler that writes what a real one did.
struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let name = format!("openhighway-deep-scan-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        let fixture = Self(root);
        fixture.put("rtl/dma.sv", SOURCE);
        fixture.put("ast.json", include_str!("fixtures/slang_ast.json"));
        fixture.put_slang("cp ast.json \"$out\"");
        fixture
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// `$out` is the file for the syntax tree. The arguments are kept in `args`.
    fn put_slang(&self, code: &str) {
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> args\nwhile [ \"$1\" != --ast-json ]; do shift; done\nout=$2\n{code}\n"
        );
        self.put("bin/slang.sh", &script);
        // Other tests start programs at the same time, which would inherit a file that is open here
        // for writing. It could not be executed until then.
        let copy = "cp bin/slang.sh bin/slang && chmod +x bin/slang";
        let mut command = std::process::Command::new("sh");
        let status = command.args(["-c", copy]).current_dir(&self.0).status();
        assert!(status.unwrap().success());
    }

    fn slang(&self) -> PathBuf {
        self.0.join("bin/slang")
    }

    fn project(&self) -> ProjectManifest {
        let mut project = project(&[]);
        project.top_module = "dma".into();
        project.source_files = vec!["rtl/dma.sv".into()];
        project
    }

    async fn scan(&self, project: ProjectManifest, slang: Option<&Path>) -> DeepScanResponse {
        self.try_scan(project, slang, false).await.unwrap()
    }

    async fn try_scan(
        &self,
        project: ProjectManifest,
        slang: Option<&Path>,
        force_refresh: bool,
    ) -> Result<DeepScanResponse> {
        let request = DeepScanRequest {
            project,
            force_refresh,
        };
        let scan = DeepScan::new(request, self.0.clone())?;
        let native = slang.map(Path::to_path_buf).into_iter().collect();
        scan.run(native, &CancellationToken::new()).await
    }

    /// The arguments of every start of the compiler.
    fn starts(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.0.join("args")).unwrap_or_default();
        text.lines().map(String::from).collect()
    }
}

#[tokio::test]
async fn a_compiler_replaces_the_estimate() {
    let fixture = Fixture::new("exact");
    let mut project = fixture.project();
    fixture.put("tb/tb.sv", "module fifo_tb; initial $finish; endmodule\n");
    fixture.put("rtl/defs.svh", "`define A 1\n");
    fixture.put("inc/lib/regs.svh", "");
    fixture.put(
        "rtl/dma.sv",
        &format!("`include \"lib/regs.svh\"\n{SOURCE}"),
    );
    project
        .source_files
        .extend(["tb/tb.sv", "rtl/defs.svh", "inc/lib/regs.svh"].map(String::from));
    let settings =
        json!({ "verilog_defines": "FAST -DWIDTH=8'h10", "verilog_top_params": "DEPTH=16" });
    project.config = serde_json::from_value(settings).unwrap();
    let scan = fixture.scan(project, Some(&fixture.slang())).await;
    assert_eq!(
        (scan.engine.as_str(), scan.cache_hit),
        ("slang_native", false)
    );
    let report = &scan.report;
    assert_eq!(report.estimated_io_pins, Some(176));
    assert_eq!(report.detected_clocks, ["clk_i", "spi_clk"]);
    assert_eq!(report.suggested_clock_port.as_deref(), Some("clk_i"));
    assert_eq!(report.suggested_top_module.as_deref(), Some("dma"));
    // In the order of the source.
    assert_eq!(report.detected_modules, ["fifo", "dma"]);
    assert_eq!(
        report.rtl_files,
        ["rtl/defs.svh", "inc/lib/regs.svh", "rtl/dma.sv"]
    );
    assert_eq!(report.testbench_files, ["tb/tb.sv"]);
    let parameters = report.top_parameters.iter();
    let parameters: Vec<_> = parameters
        .map(|p| (p.name.as_str(), p.default_value.as_str()))
        .collect();
    assert_eq!(parameters, [("CHANNELS", "2"), ("DEPTH", "64")]);
    assert_eq!(scan.warnings.len(), 1, "{:?}", scan.warnings);
    assert!(scan.warnings[0].ends_with("not counted as pins: bus"));

    let args = &fixture.starts()[0];
    for expected in [
        "-DSYNTHESIS -DFAST -DWIDTH=8'h10",
        "-Irtl -Iinc/lib -Itb -Iinc --single-unit --top dma -G DEPTH=16 rtl/defs.svh inc/lib/regs.svh rtl/dma.sv tb/tb.sv",
    ] {
        assert!(args.contains(expected), "{expected}: {args}");
    }
}

#[tokio::test]
async fn results_are_kept_until_the_design_changes() {
    let fixture = Fixture::new("cache");
    fixture.put("rtl/dma.sv", &format!("`include \"a.svh\"\n{SOURCE}"));
    fixture.put("rtl/a.svh", "`include \"b.svh\"\n");
    fixture.put("rtl/b.svh", "`define B 1\n");
    let slang = fixture.slang();
    let project = fixture.project();
    let is_hit = async |project: &ProjectManifest| {
        let scan = fixture.scan(project.clone(), Some(&slang)).await;
        assert_eq!(scan.engine, "slang_native");
        assert_eq!(scan.report.estimated_io_pins, Some(176));
        scan.cache_hit
    };
    assert!(!is_hit(&project).await);
    assert!(is_hit(&project).await);
    // Files that others include belong to the design.
    fixture.put("rtl/b.svh", "`define B 2\n");
    assert!(!is_hit(&project).await);
    let mut defined = project.clone();
    let defines = defined.config.entry("VERILOG_DEFINES".into());
    defines.or_insert(json!(["FAST"]));
    assert!(!is_hit(&defined).await);
    assert!(is_hit(&defined).await);
    assert!(is_hit(&project).await);
    assert_eq!(fixture.starts().len(), 3);
    let forced = fixture.try_scan(project.clone(), Some(&slang), true).await;
    assert!(!forced.unwrap().cache_hit);
    assert_eq!(fixture.starts().len(), 4);

    // Nothing but the results is left.
    let dir = fixture.0.join(".openhighway-work/p/rtl-scan-cache");
    let files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 3, "{files:?}");
    for file in files {
        std::fs::write(file, "damaged").unwrap();
    }
    assert!(!is_hit(&project).await);
}

#[tokio::test]
async fn there_is_an_estimate_without_a_compiler() {
    let fixture = Fixture::new("estimate");
    let scan = fixture.scan(fixture.project(), None).await;
    assert_eq!(
        (scan.engine.as_str(), scan.cache_hit),
        ("rust_fallback", false)
    );
    assert_eq!(scan.report.suggested_top_module.as_deref(), Some("dma"));
    assert_eq!(scan.report.detected_clocks, ["clk_i", "spi_clk"]);
    assert_eq!(scan.warnings.len(), 1);
    assert!(scan.warnings[0].contains("install slang"));
    // It would hide a compiler that is installed later.
    let slang = fixture.slang();
    let scan = fixture.scan(fixture.project(), Some(&slang)).await;
    assert_eq!(
        (scan.engine.as_str(), scan.cache_hit),
        ("slang_native", false)
    );
}

#[tokio::test]
async fn failures_of_the_compiler_are_explained() {
    let fixture = Fixture::new("failures");
    let slang = fixture.slang();
    let scan = || fixture.scan(fixture.project(), Some(&slang));

    fixture.put_slang("echo \"error: unknown command line argument\" >&2; exit 1");
    let old = scan().await;
    assert_eq!(old.engine, "rust_fallback");
    assert_eq!(old.warnings.len(), 2, "{:?}", old.warnings);
    assert!(old.warnings[1].ends_with("error: unknown command line argument"));

    let rejected = "echo '{\"design\": {\"members\": []}}' > \"$out\"; echo \"error: 'dma' is not a valid top-level module\"; exit 1";
    fixture.put_slang(rejected);
    let missing = scan().await;
    assert_eq!(missing.engine, "rust_fallback");
    assert_eq!(missing.warnings.len(), 1, "{:?}", missing.warnings);
    assert!(missing.warnings[0].contains("is not a valid top-level module"));

    fixture.put_slang("cp ast.json \"$out\"; echo 'rtl/dma.sv:9:1: error: oops'; exit 5");
    for _ in 0..2 {
        let faulty = scan().await;
        assert_eq!(
            (faulty.engine.as_str(), faulty.cache_hit),
            ("slang_native", false)
        );
        assert!(faulty.warnings[0].contains("rtl/dma.sv:9:1: error: oops"));
    }
}

/// Such as a bundled one that needs a newer system.
#[tokio::test]
async fn another_compiler_replaces_a_broken_one() {
    let fixture = Fixture::new("broken");
    fixture.put("broken/slang", "not a program");
    let native = vec![fixture.0.join("broken/slang"), fixture.slang()];
    let request = DeepScanRequest {
        project: fixture.project(),
        force_refresh: false,
    };
    let scan = DeepScan::new(request, fixture.0.clone()).unwrap();
    let scan = scan.run(native, &CancellationToken::new()).await.unwrap();
    assert_eq!(scan.engine, "slang_native");
    assert_eq!(fixture.starts().len(), 1);
}

#[tokio::test]
async fn unsafe_and_missing_input_is_rejected() {
    let fixture = Fixture::new("rejected");
    type Edit = fn(&mut ProjectManifest);
    let edits: [(Edit, bool); 6] = [
        (|p| p.top_module = "--version".into(), false),
        (|p| p.source_files = vec![], false),
        (|p| p.source_files = vec!["a b.sv".into()], false),
        (|p| p.source_files = vec!["none.sv".into()], true),
        (
            |p| p.config = [("verilog_defines".into(), json!("A;id"))].into(),
            false,
        ),
        (
            |p| p.config = [("verilog_top_params".into(), json!("WIDTH"))].into(),
            false,
        ),
    ];
    for (i, (edit, is_missing)) in edits.into_iter().enumerate() {
        let mut project = fixture.project();
        edit(&mut project);
        let result = fixture.try_scan(project, None, false).await;
        match result {
            Err(CoreError::NotFound(_)) if is_missing => {}
            Err(CoreError::Config(_)) if !is_missing => {}
            other => panic!("{i}: {other:?}"),
        }
    }
}

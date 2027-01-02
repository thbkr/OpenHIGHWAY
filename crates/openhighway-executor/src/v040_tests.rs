//! Tests of the exact RTL scan, with a script in place of the compiler.
#![cfg(unix)]

use openhighway_core::{
    CoreError, DeepScanRequest, DeepScanResponse, ProjectManifest, Result, RtlScanReport,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

use crate::deep_scan::DeepScan;
use crate::tests::project;

const SOURCE: &str = include_str!("fixtures/slang.sv");

/// Gives the text of the design, and then answers what is asked with `-f`.
const START: &str = r#"#!/bin/sh
echo "$*" >> args
if [ "$1" = -E ]; then
  echo "rtl/dma.sv:1:1: warning: not a part of the text" >&2
  cat text.sv
  exit
fi
cp "$2" options
out=$(sed -n 's/^--ast-json //p' "$2")
all=$(grep detailed-types "$2")
"#;
/// What a real one wrote for these questions.
const ANSWER: &str = r#"if [ -n "$all" ]; then cp ast.json "$out"; else cp probe.json "$out"; fi"#;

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
        fixture.put("text.sv", include_str!("fixtures/slang_text.sv"));
        fixture.put("probe.json", include_str!("fixtures/slang_probe.json"));
        fixture.put_slang(ANSWER);
        fixture
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// `$out` is the file for the syntax tree, and `$all` is set if all of it is asked for. The
    /// arguments are kept in `args`, and the last options in `options`.
    fn put_slang(&self, code: &str) {
        let script = format!("{START}{code}\n");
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

    assert_eq!(ports(report), PORTS);
    let instances = ["g_channel[0].u_fifo", "g_channel[1].u_fifo"];
    assert_eq!(names(report), instances);

    // A port has its name from a macro, so that the first questions are not complete.
    let starts = fixture.starts();
    assert_eq!(starts.len(), 3, "{starts:?}");
    assert!(starts[0].starts_with("-E "));
    let args = &starts[2];
    for expected in [
        "-DSYNTHESIS -DFAST -DWIDTH=8'h10",
        "-Irtl -Iinc/lib -Itb -Iinc --single-unit --top dma -G DEPTH=16 rtl/defs.svh inc/lib/regs.svh rtl/dma.sv tb/tb.sv",
    ] {
        assert!(args.contains(expected), "{expected}: {args}");
    }
}

const PORTS: [(&str, &str, u32); 10] = [
    ("clk_i", "input", 1),
    ("spi_clk", "input", 1),
    ("req_i", "input", 82),
    ("data_o", "output", 32),
    ("split_o", "output", 8),
    ("level_i", "input", 6),
    ("count_i", "input", 32),
    ("word_i", "input", 8),
    ("pad", "inout", 1),
    ("state_o", "output", 5),
];

fn ports(report: &RtlScanReport) -> Vec<(&str, &str, u32)> {
    let ports = report.top_ports.iter();
    ports
        .map(|port| (port.name.as_str(), port.direction.as_str(), port.width))
        .collect()
}

fn names(report: &RtlScanReport) -> Vec<&str> {
    let instances = report.macro_instances.iter();
    instances.map(|i| i.instance_name.as_str()).collect()
}

/// The whole syntax tree of a design can have gigabytes.
#[tokio::test]
async fn everything_is_only_read_if_questions_have_no_answer() {
    let fixture = Fixture::new("all");
    let slang = fixture.slang();
    let scan = || fixture.scan(fixture.project(), Some(&slang));
    let first = scan().await;
    assert!(!first.cache_hit && first.warnings.len() == 1);
    assert_eq!(fixture.starts().len(), 3);
    let options = std::fs::read_to_string(fixture.0.join("options")).unwrap();
    assert!(
        options.contains("--ast-json-scope dma.DEPTH\n--ast-json-scope dma.openhighway_probe_i\n")
    );

    for code in [
        r#"[ -z "$all" ] || cp ast.json "$out""#,
        r#"if [ -n "$all" ]; then cp ast.json "$out"; else echo '{"name": "DEPTH"}' > "$out"; fi"#,
        r#"if [ -n "$all" ]; then cp ast.json "$out"; else sed 's/"W3"/"X"/' probe.json > "$out"; fi"#,
    ] {
        std::fs::remove_file(fixture.0.join("args")).unwrap();
        fixture.put_slang(code);
        let project = fixture.project();
        let all = fixture.try_scan(project, Some(&slang), true).await.unwrap();
        assert_eq!(fixture.starts().len(), 4, "{code}");
        assert_eq!(all.engine, "slang_native");
        assert_eq!(ports(&all.report), PORTS);
        assert_eq!(all.report.top_parameters.len(), 2);
        assert_eq!(names(&all.report), names(&first.report));
    }
}

/// The text of the sources does not tell what macros of the preprocessor stand for.
#[tokio::test]
async fn questions_follow_the_preprocessed_text() {
    let fixture = Fixture::new("boxes");
    fixture.put("text.sv", include_str!("fixtures/boxes.sv"));
    fixture.put("probe.json", include_str!("fixtures/slang_boxes.json"));
    let text = include_str!("fixtures/boxes.sv").replace("ram u_arr", "`RAM(u_arr)");
    fixture.put("rtl/top.sv", &text);
    let mut project = fixture.project();
    project.top_module = "gtop".into();
    project.source_files = vec!["rtl/top.sv".into()];
    let settings = json!({ "verilog_top_params": "N=3" });
    project.config = serde_json::from_value(settings).unwrap();
    let scan = fixture.scan(project.clone(), Some(&fixture.slang())).await;
    assert!(scan.warnings.is_empty(), "{:?}", scan.warnings);
    let boxes = [
        "g[0].genblk1.u_ram",
        "g[1].g_last.u_ram",
        "g[2].genblk1.u_ram",
        "u_arr[0]",
        "u_arr[1]",
        "u_core.u_ram",
    ];
    assert_eq!(names(&scan.report)[..6], boxes);
    assert_eq!(names(&scan.report)[6..], ["u_core", "u_m[0]", "u_m[1]"]);
    let starts = fixture.starts();
    assert_eq!(starts.len(), 3, "{starts:?}");

    // Nothing is written for what does not exist.
    let answers = include_str!("fixtures/slang_boxes.json");
    let start = answers.find("{\n  \"name\": \"u_arr\"").unwrap();
    let mark = answers[start..].find("{\n  \"name\": \"openhighway_probe_mark\"");
    let (before, after) = (&answers[..start], &answers[start + mark.unwrap()..]);
    fixture.put("probe.json", &format!("{before}{after}"));
    let scan = fixture
        .try_scan(project, Some(&fixture.slang()), true)
        .await;
    let report = scan.unwrap().report;
    assert_eq!(names(&report).len(), 8);
    assert!(!names(&report).contains(&"u_arr[0]"));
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
    assert_eq!(fixture.starts().len(), 3 * 3);
    let forced = fixture.try_scan(project.clone(), Some(&slang), true).await;
    assert!(!forced.unwrap().cache_hit);
    assert_eq!(fixture.starts().len(), 3 * 4);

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

    fixture.put_slang(&format!(
        "{ANSWER}; echo 'rtl/dma.sv:9:1: error: oops'; exit 5"
    ));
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
    assert_eq!(fixture.starts().len(), 3);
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

#[tokio::test]
async fn filelists_are_refused() {
    let fixture = Fixture::new("filelist");
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/gone.sv', which does not exist in the workspace.";
    for (content, expected) in [
        ("dma.sv\n", list.to_string()),
        ("dma.sv\ngone.sv\n", format!("{list} {missing}")),
    ] {
        fixture.put("rtl/design.f", content);
        for sources in [&["rtl/dma.sv", "rtl/design.f"][..], &["rtl/design.f"]] {
            let mut project = fixture.project();
            project.source_files = sources.iter().map(|path| path.to_string()).collect();
            let slang = fixture.slang();
            match fixture.try_scan(project, Some(&slang), false).await {
                Err(CoreError::Config(message)) => assert_eq!(message, expected, "{sources:?}"),
                other => panic!("{sources:?}: {other:?}"),
            }
        }
    }
    assert_eq!(fixture.starts(), [""; 0]);
}

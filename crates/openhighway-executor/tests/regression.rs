//! Regressions with stand-ins for the simulators.
#![cfg(unix)]

use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::{EventStream, RunManager};
use openhighway_workspace::load_regressions;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Simulations do what lines after `// sh:` of the testbench say. `$root` is the workspace.
const FAKE_VERILATOR: &str = r#"
if [ "$1" = --version ]; then echo 'Verilator 5.054 2026-01-01'; exit; fi
echo "$*" >> "$root/verilator.calls"
while [ "$1" != --Mdir ]; do shift; done
obj=$2
for file; do case $file in tb/*) testbench=$file ;; esac; done
echo "$obj/V.cpp : /opt/verilator_bin rtl/dut.v $testbench" > "$obj/V$(basename "$testbench" .v)__ver.d"
{
  echo '#!/bin/sh'
  echo "root='$root'"
  echo 'echo "$@" > arguments; for a; do case $a in +verilator+coverage+file+*) coverage=${a##*+} ;; esac; done'
  sed -n 's|^ *// sh: ||p' "$testbench"
} > "$obj/simv"
chmod +x "$obj/simv"
"#;
/// Line 2 of the RTL is covered, and line 3 only as often as asked for.
const COVER: &str = r#"if [ -n "$coverage" ]; then point() { printf "C '\001f\002rtl/dut.v\001l\002$1\001n\0025\001page\002$2\001o\002$3\001S\002$1\001h\002tb.dut' $4\n"; }; { point 2 v_line/dut block 1; point 3 v_line/dut block $covered; point 1 v_toggle/dut 'a:0->1' 1; point 1 v_toggle/dut 'a:1->0' 0; } > "$coverage"; fi"#;

struct Workspace(PathBuf);

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Workspace {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-regression-{}-{count}", std::process::id());
        let workspace = Self(std::env::temp_dir().join(name));
        workspace.write(
            "rtl/dut.v",
            "module dut(input a, output reg y);\n  always @* y = a;\n  wire z;\nendmodule\n",
        );
        workspace.write_tool("verilator", FAKE_VERILATOR);
        // Checks that it gets all files, and merges nothing.
        workspace.write_tool(
            "verilator_coverage",
            "[ \"$1\" = --write ] || exit 1; out=$2; shift 2; cat \"$@\" > \"$out\"\n",
        );
        workspace
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn write_tool(&self, name: &str, script: &str) {
        let path = format!("tools/bin/{name}");
        let root = self.0.display();
        self.write(&path, &format!("#!/bin/sh\nroot='{root}'\n{script}"));
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.0.join(path), executable).unwrap();
    }

    /// A testbench whose simulation runs a script. It imports a package, so that the stand-in for Verilator is
    /// chosen even if the computer has Icarus Verilog.
    fn testbench(&self, name: &str, script: &str) -> String {
        let path = format!("tb/{name}.v");
        let script: String = script
            .lines()
            .map(|line| format!("  // sh: {line}\n"))
            .collect();
        self.write(
            &path,
            &format!(
                "module {name};\n  import p::*;\n  dut u();\n{script}  initial $dumpvars;\nendmodule\n"
            ),
        );
        path
    }

    fn manager(&self) -> RunManager {
        RunManager::new(self.0.clone(), [])
    }

    fn request(&self, tests: &[&str]) -> RegressionRequest {
        let tests = tests.iter().map(|name| RegressionTestItem {
            testbench_file: format!("tb/{name}.v"),
            top_module: None,
            simulator: RtlSimulator::Auto,
            sim_mode: SimMode::Rtl,
            plusargs: vec![],
            source_files_override: None,
            extra_sources: vec![],
        });
        RegressionRequest {
            project: ProjectManifest {
                id: "p".into(),
                name: "Demo".into(),
                domain: DesignDomain::Digital,
                pdk: "sky130hd".into(),
                backend_id: "orfs".into(),
                top_module: "dut".into(),
                source_files: vec!["rtl/dut.v".into()],
                sim_files: vec![],
                sim_profiles: vec![],
                target: ExecutionTargetConfig::Local {
                    tool_root: Some(self.0.join("tools").to_str().unwrap().into()),
                },
                config: BTreeMap::new(),
                backend_configs: Default::default(),
                macros: vec![],
                floorplan: None,
                analog_setup: None,
                cosim_setup: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
            tests: tests.collect(),
            collect_coverage: false,
            max_parallel: None,
        }
    }
}

/// The last state of a regression.
async fn finished(events: &mut EventStream) -> RegressionRecord {
    let mut completed = 0;
    let wait = async {
        loop {
            if let AppEvent::RegressionUpdated { run } = events.next().await.unwrap() {
                assert!(run.completed_tests >= completed);
                completed = run.completed_tests;
                if run.completed {
                    return run;
                }
            }
        }
    };
    let finished = tokio::time::timeout(Duration::from_secs(30), wait).await;
    finished.expect("the regression has not ended")
}

fn statuses(run: &RegressionRecord) -> Vec<&str> {
    run.results
        .iter()
        .map(|test| test.status.as_str())
        .collect()
}

/// Waits for the other test, or fails.
fn meet(own: &str, other: &str) -> String {
    format!(
        "touch \"$root/{own}\"; n=0; while [ ! -e \"$root/{other}\" ]; do n=$((n+1)); [ $n -lt 500 ] || exit 3; sleep 0.01; done"
    )
}

#[tokio::test]
async fn tests_run_at_the_same_time_and_add_up_their_coverage() {
    let workspace = Workspace::new();
    workspace.testbench("tb_a", &format!("covered=0\n{COVER}\n{}", meet("a", "b")));
    workspace.testbench(
        "tb_b",
        &format!(
            "covered=4\n{COVER}\necho data > waves.vcd\n{}",
            meet("b", "a")
        ),
    );
    workspace.testbench("tb_exit", &format!("covered=1\n{COVER}\nexit 1"));
    workspace.testbench(
        "tb_error",
        "echo '[10] %Error: tb_error.v:4: Assertion failed: y is wrong'",
    );
    let mut request = workspace.request(&["tb_a", "tb_b", "tb_exit", "tb_error", "tb_missing"]);
    request.collect_coverage = true;
    workspace.write("rtl/spare.v", "module spare(input a);\nendmodule\n");
    workspace.write("rtl/spare_pkg.sv", "package spare_pkg;\nendpackage\n");
    let spare = ["rtl/spare.v", "rtl/spare_pkg.sv"].map(String::from);
    request.project.source_files.extend(spare);
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    let started = manager.start_rtl_regression(request).await.unwrap();
    assert_eq!((started.total_tests, started.completed_tests), (5, 0));
    assert_eq!(statuses(&started), ["pending"; 5]);
    let run = finished(&mut events).await;
    assert_eq!(run.reg_id, started.reg_id);
    let expected = ["passed", "passed", "failed", "failed", "failed"];
    assert_eq!(statuses(&run), expected, "{:?}", run.results);
    assert_eq!(
        (run.completed_tests, run.passed_tests, run.failed_tests),
        (5, 2, 3)
    );
    assert!(!run.cancelled && run.finished_at.is_some());
    let error = |index: usize| run.results[index].error.as_deref().unwrap_or_default();
    assert!(error(2).contains("exit code 1"), "{}", error(2));
    assert!(error(3).contains("y is wrong"), "{}", error(3));
    assert!(error(4).contains("tb/tb_missing.v"), "{}", error(4));
    let waveform = run.results[1].waveform_path.as_deref().unwrap();
    let dir = format!(".openhighway-work/p/regressions/{}", run.reg_id);
    assert_eq!(waveform, format!("{dir}/test_2.vcd"));
    assert!(workspace.0.join(waveform).is_file());
    // Every test has a directory of its own.
    assert!(!workspace.0.join("waves.vcd").exists());
    assert!(!workspace.0.join("arguments").exists());

    let coverage = run.coverage.as_ref().unwrap();
    let [file, spare] = &coverage.files[..] else {
        panic!("{coverage:?}");
    };
    assert_eq!(file.file_path, "rtl/dut.v");
    assert_eq!(spare.file_path, "rtl/spare.v");
    assert_eq!((spare.lines_total, spare.line_pct), (0, 0.0));
    assert_eq!((coverage.total_lines_hit, coverage.total_lines), (2, 2));
    assert_eq!((file.lines_hit, file.lines_total), (2, 2));
    assert_eq!((coverage.total_toggles_hit, coverage.total_toggles), (1, 2));
    // Those that failed do not count.
    let warning = coverage.warning.as_deref().unwrap();
    assert!(warning.contains("tb/tb_exit.v"), "{warning}");
    let totals =
        "1 of the 2 RTL files of the design. No test that counts uses the other one (rtl/spare.v)";
    assert!(warning.contains(totals), "{warning}");
    let calls = std::fs::read_to_string(workspace.0.join("verilator.calls")).unwrap();
    assert!(
        calls
            .lines()
            .all(|call| call.contains("--coverage-line --coverage-toggle"))
    );

    let saved = load_regressions(&workspace.0, "p").unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(statuses(&saved[0]), expected);
    let listed = manager.list_rtl_regressions("p".into()).await.unwrap();
    assert_eq!(listed[0].passed_tests, 2);
    assert!(
        manager
            .list_rtl_regressions("q".into())
            .await
            .unwrap()
            .is_empty()
    );
    // It has just ended by itself.
    let run = manager.cancel_rtl_regression(&run.reg_id).await.unwrap();
    assert!(run.completed && !run.cancelled);
}

#[tokio::test]
async fn no_more_tests_than_asked_for_run_at_the_same_time() {
    let workspace = Workspace::new();
    let alone = "mkdir \"$root/lock\" || exit 1; sleep 0.05; rmdir \"$root/lock\"";
    for name in ["tb_a", "tb_b", "tb_c"] {
        workspace.testbench(name, alone);
    }
    let mut request = workspace.request(&["tb_a", "tb_b", "tb_c"]);
    // At least one.
    request.max_parallel = Some(0);
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    manager.start_rtl_regression(request).await.unwrap();
    let run = finished(&mut events).await;
    assert_eq!(statuses(&run), ["passed"; 3], "{:?}", run.results);
    assert!(run.coverage.is_none());
}

#[tokio::test]
async fn profiles_come_before_detected_testbenches() {
    let workspace = Workspace::new();
    // Fails unless it gets the arguments of its profile.
    workspace.testbench("tb_a", "grep -q +FAST arguments");
    workspace.testbench("tb_b", "true");
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    let mut request = workspace.request(&[]);
    let nothing = manager.start_rtl_regression(request.clone()).await;
    assert!(matches!(nothing, Err(CoreError::Config(_))), "{nothing:?}");

    request.project.sim_files = vec!["tb/tb_a.v".into(), "tb/tb_b.v".into()];
    let started = manager.start_rtl_regression(request.clone()).await.unwrap();
    let files: Vec<&str> = started
        .results
        .iter()
        .map(|r| r.testbench_file.as_str())
        .collect();
    assert_eq!(files, ["tb/tb_a.v", "tb/tb_b.v"]);
    assert_eq!(started.results[0].top_module.as_deref(), Some("tb_a"));
    assert_eq!(statuses(&finished(&mut events).await), ["failed", "passed"]);

    request.project.sim_profiles = vec![SimProfile {
        testbench_file: "tb/tb_a.v".into(),
        top_module: None,
        simulator: RtlSimulator::Auto,
        sim_mode: SimMode::Rtl,
        build_profile: SimBuildProfile::FastRun,
        plusargs: vec!["+FAST".into()],
        source_files_override: None,
        extra_sources: vec![],
    }];
    manager.start_rtl_regression(request.clone()).await.unwrap();
    assert_eq!(statuses(&finished(&mut events).await), ["passed"]);

    request.tests = workspace.request(&["tb_b"]).tests;
    let started = manager.start_rtl_regression(request.clone()).await.unwrap();
    assert_eq!(started.results[0].testbench_file, "tb/tb_b.v");
    finished(&mut events).await;
    request.tests[0].testbench_file = "../tb.v".into();
    let outside = manager.start_rtl_regression(request).await;
    assert!(matches!(outside, Err(CoreError::Config(_))), "{outside:?}");
}

#[tokio::test]
async fn cancelling_stops_the_simulators() {
    let workspace = Workspace::new();
    workspace.testbench("tb_a", "true");
    workspace.testbench("tb_b", "echo $$ > \"$root/pid\"; exec sleep 60");
    workspace.testbench("tb_c", "true");
    let mut request = workspace.request(&["tb_a", "tb_b", "tb_c"]);
    request.max_parallel = Some(1);
    request.collect_coverage = true;
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    let started = manager.start_rtl_regression(request.clone()).await.unwrap();
    let pid = workspace.0.join("pid");
    while !std::fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n')) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let second = manager.start_rtl_regression(request).await;
    assert!(matches!(second, Err(CoreError::Conflict(_))), "{second:?}");
    let cleaned = manager.clean_project("p".into(), true).await;
    assert!(matches!(cleaned, Err(CoreError::Conflict(_))));
    let unknown = manager.cancel_rtl_regression("reg-0").await;
    assert!(matches!(unknown, Err(CoreError::NotFound(_))));
    // Whoever connects now learns about it as well.
    let mut late = manager.subscribe();
    let seen = late.next().await.unwrap();
    assert!(matches!(seen, AppEvent::RegressionUpdated { run } if run.reg_id == started.reg_id));

    let start = std::time::Instant::now();
    let run = manager
        .cancel_rtl_regression(&started.reg_id)
        .await
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(8));
    assert!(run.completed && run.cancelled);
    assert_eq!(statuses(&run), ["passed", "cancelled", "cancelled"]);
    assert!(run.coverage.is_none());
    let last = finished(&mut events).await;
    assert!(last.cancelled);
    let pid = std::fs::read_to_string(pid).unwrap();
    let state = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output();
    let state = String::from_utf8(state.unwrap().stdout).unwrap();
    // It has ended as well if nobody has asked for its exit code yet.
    assert!(state.is_empty() || state.starts_with('Z'), "{state}");

    assert!(manager.clean_project("p".into(), true).await.is_ok());
    let saved = load_regressions(&workspace.0, "p").unwrap();
    assert!(saved[0].cancelled && saved[0].completed);
}

#[tokio::test]
async fn icarus_collects_no_coverage() {
    let workspace = Workspace::new();
    workspace.write_tool(
        "iverilog",
        "if [ \"$1\" = -V ]; then echo 'Icarus Verilog version 12.0'; exit; fi\n\
         echo rtl/dut.v > \"$3\"; echo fake > \"$5\"\n",
    );
    workspace.write_tool("vvp", "echo 'ERROR: tb/tb_a.v:4: wrong'\n");
    workspace.testbench("tb_a", "true");
    let mut request = workspace.request(&["tb_a"]);
    request.tests[0].simulator = RtlSimulator::Iverilog;
    request.collect_coverage = true;
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    manager.start_rtl_regression(request).await.unwrap();
    let run = finished(&mut events).await;
    // Icarus ends with 0 in spite of `$error`.
    assert_eq!(statuses(&run), ["failed"], "{:?}", run.results);
    assert_eq!(run.results[0].simulator_used, "iverilog");
    let coverage = run.coverage.unwrap();
    assert!(coverage.files.is_empty());
    let warning = coverage.warning.unwrap();
    assert!(warning.contains("Icarus Verilog"), "{warning}");
}

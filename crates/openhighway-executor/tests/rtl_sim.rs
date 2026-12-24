//! Simulations with stand-ins for the tools, and with the real ones where they are installed.
#![cfg(unix)]

use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::RunManager;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Records its arguments. `simv` contains what `vvp` does.
const FAKE_IVERILOG: &str = r#"#!/bin/sh
printf '%s\n' "$@" > iverilog.args
if grep -q SYNTAX_ERROR rtl/dut.v; then echo "rtl/dut.v:3: syntax error" >&2; exit 2; fi
while [ "$1" != -o ]; do shift; done
echo fake > "$2"
"#;
const FAKE_VVP: &str = r#"#!/bin/sh
printf '%s\n' "$@" > vvp.args
echo "hello from vvp"
echo "a warning" >&2
if [ -f block ]; then touch blocked; sleep 60; fi
if [ -f fail ]; then exit 1; fi
if grep -q dumpvars rtl/tb.v; then echo data > out.fst; else echo data > .openhighway-work/p/sim/waves.vcd; fi
"#;

/// Compiles to a script that records its arguments.
const FAKE_VERILATOR: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then cat tools/version; exit; fi
printf '%s\n' "$@" > verilator.args
while [ "$1" != --Mdir ]; do shift; done
mkdir -p "$2"
printf '#!/bin/sh\nprintf "%%s\\n" "$@" > simv.args\nif [ -d results ]; then echo data > results/xcelium/tb.vcd; fi\n' > "$2/simv"
chmod +x "$2/simv"
"#;

const DUT: &str = "module dut(input clk, output reg [3:0] q);\n  initial q = 0;\n  always @(posedge clk) q <= q + 1;\nendmodule\n";
const TB: &str = "`timescale 1ns/1ps\nmodule tb;\n  reg clk = 0;\n  wire [3:0] q;\n  dut u(.clk(clk), .q(q));\n  always #5 clk = ~clk;\n  initial #100 $finish;\nendmodule\n";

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
        let name = format!("openhighway-rtl-sim-{}-{count}", std::process::id());
        let workspace = Self(std::env::temp_dir().join(name));
        workspace.write("rtl/dut.v", DUT);
        workspace.write("rtl/tb.v", TB);
        workspace
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn manager(&self) -> RunManager {
        RunManager::new(self.0.clone(), [])
    }

    fn write_tool(&self, name: &str, script: &str) {
        let path = format!("tools/bin/{name}");
        self.write(&path, script);
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.0.join(path), executable).unwrap();
    }

    /// A request that uses the stand-ins, with a choice between both simulators.
    fn fake_auto(&self, verilator_version: &str) -> RtlSimRequest {
        self.write("tools/version", verilator_version);
        self.write_tool("verilator", FAKE_VERILATOR);
        RtlSimRequest {
            simulator: RtlSimulator::Auto,
            ..self.fake()
        }
    }

    /// A request that uses the stand-ins.
    fn fake(&self) -> RtlSimRequest {
        self.write_tool("iverilog", FAKE_IVERILOG);
        self.write_tool("vvp", FAKE_VVP);
        let mut request = request(RtlSimulator::Iverilog);
        request.project.target = ExecutionTargetConfig::Local {
            tool_root: Some(self.0.join("tools").to_str().unwrap().into()),
        };
        request
    }
}

fn request(simulator: RtlSimulator) -> RtlSimRequest {
    RtlSimRequest {
        project: ProjectManifest {
            id: "p".into(),
            name: "Demo".into(),
            domain: DesignDomain::Digital,
            pdk: "sky130hd".into(),
            backend_id: "orfs".into(),
            top_module: "dut".into(),
            source_files: vec!["rtl/dut.v".into(), "constraint.sdc".into()],
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local { tool_root: None },
            config: BTreeMap::new(),
            macros: vec![],
            created_at: Utc::now(),
            updated_at: Utc::now(),
        },
        testbench_file: "rtl/tb.v".into(),
        top_module: None,
        simulator,
        extra_sources: vec![],
        plusargs: vec![],
        source_files_override: None,
        sim_mode: Default::default(),
        build_profile: Default::default(),
        clean_build: false,
    }
}

fn installed(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok()
}

#[tokio::test]
async fn compiles_and_records_signals() {
    let workspace = Workspace::new();
    workspace.write("inc/defs.vh", "");
    let mut request = workspace.fake();
    request.extra_sources = vec!["inc/defs.vh".into(), "rtl/tb.v".into()];
    let result = workspace.manager().run_rtl_sim(request).await.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(result.simulator_used, "iverilog");
    assert_eq!(result.stdout, "hello from vvp\n");
    assert_eq!(result.stderr, "a warning\n");
    assert_eq!(result.error, None);
    let waveform = result.waveform_path.unwrap();
    assert_eq!(waveform, ".openhighway-work/p/sim/waves.vcd");
    let dir = ".openhighway-work/p/sim";
    assert_eq!(
        workspace.read("iverilog.args").lines().collect::<Vec<_>>(),
        [
            "-g2012",
            "-o",
            &format!("{dir}/simv"),
            "-s",
            "tb",
            "-Irtl",
            "-Iinc",
            "rtl/dut.v",
            "rtl/tb.v",
            "-s",
            "openhighway_dump",
            &format!("{dir}/openhighway_dump.v"),
        ]
    );
    assert_eq!(workspace.read("vvp.args"), format!("-n\n{dir}/simv\n"));
}

#[tokio::test]
async fn respects_the_dump_of_the_testbench() {
    let workspace = Workspace::new();
    let dump = "initial begin $dumpfile(\"out.fst\"); $dumpvars(0, tb); end\nendmodule";
    workspace.write("rtl/tb.v", &TB.replace("endmodule", dump));
    workspace.write("old.vcd", "from another simulation");
    let request = workspace.fake();
    let result = workspace.manager().run_rtl_sim(request).await.unwrap();
    assert_eq!(result.waveform_path.as_deref(), Some("out.fst"));
    assert!(!workspace.read("iverilog.args").contains("openhighway_dump"));
    assert!(workspace.read("vvp.args").ends_with("simv\n-fst\n"));
}

#[tokio::test]
async fn testbenches_get_plusargs_and_directories() {
    let workspace = Workspace::new();
    let dump = "initial begin\n  $dumpfile(\n    \"results/xcelium/tb.vcd\"\n  );\n  $dumpvars;\nend\nendmodule";
    workspace.write("rtl/tb.v", &TB.replace("endmodule", dump));
    let manager = workspace.manager();
    let plusargs = ["+DUMP_VCD", "+N_CYCLES=1000"].map(String::from);
    let mut request = workspace.fake_auto("Verilator 5.020 2024-01-01");
    request.plusargs = plusargs.to_vec();
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(result.simulator_used, "iverilog");
    let args = workspace.read("vvp.args");
    assert!(
        args.ends_with("simv\n+DUMP_VCD\n+N_CYCLES=1000\n"),
        "{args}"
    );
    assert!(!workspace.read("iverilog.args").contains('+'));
    assert!(workspace.0.join("results/xcelium").is_dir());

    std::fs::remove_dir_all(workspace.0.join("results")).unwrap();
    request.simulator = RtlSimulator::Verilator;
    let result = manager.run_rtl_sim(request).await.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(workspace.read("simv.args"), "+DUMP_VCD\n+N_CYCLES=1000\n");
    let args = workspace.read("verilator.args");
    assert!(!args.contains('+') && !args.contains("results"), "{args}");
    assert_eq!(
        result.waveform_path.as_deref(),
        Some("results/xcelium/tb.vcd")
    );
}

#[tokio::test]
async fn systemverilog_prefers_verilator() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let used = async |request: RtlSimRequest| {
        let result = manager.run_rtl_sim(request).await.unwrap();
        assert!(result.succeeded, "{result:?}");
        result.simulator_used
    };
    const VERSION: &str = "Verilator 5.020 2024-01-01 rev";
    let verilog = workspace.fake_auto(VERSION);
    assert_eq!(used(verilog.clone()).await, "iverilog");

    workspace.write("rtl/pkg.sv", "package p; endpackage");
    workspace.write("rtl/defs.svh", "");
    for source in ["rtl/pkg.sv", "rtl/defs.svh"] {
        let mut request = verilog.clone();
        request.project.source_files.insert(0, source.into());
        assert_eq!(used(request.clone()).await, "verilator", "{source}");
        request.simulator = RtlSimulator::Iverilog;
        assert_eq!(used(request).await, "iverilog");
    }
    let mut systemverilog = verilog.clone();
    systemverilog.extra_sources = vec!["rtl/pkg.sv".into()];
    assert_eq!(used(systemverilog.clone()).await, "verilator");
    workspace.write(
        "rtl/tb.v",
        &TB.replace(
            "endmodule",
            "assert property (@(posedge clk) 1);\nendmodule",
        ),
    );
    assert_eq!(used(verilog).await, "verilator");

    // This version cannot run testbenches.
    workspace.write("tools/version", "Verilator 4.038 2020-07-11 rev");
    assert_eq!(used(systemverilog.clone()).await, "iverilog");
    std::fs::remove_file(workspace.0.join("tools/bin/verilator")).unwrap();
    // One that is really installed would be found as well.
    if !installed("verilator") {
        assert_eq!(used(systemverilog).await, "iverilog");
    }
}

#[tokio::test]
async fn failures_are_results() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    workspace.write("fail", "");
    let failed = manager.run_rtl_sim(workspace.fake()).await.unwrap();
    assert!(!failed.succeeded);
    assert_eq!(failed.stdout, "hello from vvp\n");
    assert_eq!(failed.waveform_path, None);
    let error = failed.error.unwrap();
    assert_eq!(error, "the simulation failed with exit code 1");

    workspace.write("rtl/dut.v", "SYNTAX_ERROR");
    let failed = manager.run_rtl_sim(workspace.fake()).await.unwrap();
    assert!(!failed.succeeded);
    let error = failed.error.unwrap();
    assert_eq!(
        error,
        "the sources cannot be compiled: rtl/dut.v:3: syntax error"
    );

    let mut elsewhere = request(RtlSimulator::Auto);
    elsewhere.project.target = ExecutionTargetConfig::SshRemote {
        host: "openhighway.invalid".into(),
        user: "nobody".into(),
        port: 1,
        remote_workdir: "/tmp/none".into(),
        apptainer_image: None,
        slurm_partition: None,
    };
    let failed = manager.run_rtl_sim(elsewhere).await.unwrap();
    assert!(!failed.succeeded && failed.error.is_some());
}

#[tokio::test]
async fn invalid_requests_are_refused() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let refused = async |change: &dyn Fn(&mut RtlSimRequest)| {
        let mut request = workspace.fake();
        change(&mut request);
        manager.run_rtl_sim(request).await.unwrap_err()
    };
    let e = refused(&|r| r.testbench_file = "rtl/none.v".into()).await;
    assert!(matches!(e, CoreError::NotFound(_)), "{e:?}");
    let e = refused(&|r| r.project.source_files = vec!["rtl/none.v".into()]).await;
    assert!(matches!(e, CoreError::NotFound(_)), "{e:?}");
    let e = refused(&|r| r.testbench_file = "notes.txt".into()).await;
    assert!(matches!(e, CoreError::Config(_)), "{e:?}");
    let e = refused(&|r| r.extra_sources = vec!["$(reboot).v".into()]).await;
    assert!(matches!(e, CoreError::Config(_)), "{e:?}");
    let e = refused(&|r| r.top_module = Some("tb; reboot".into())).await;
    assert!(matches!(e, CoreError::Config(_)), "{e:?}");
    for plusarg in ["DUMP", "+A B", "+A;reboot", "+A=$(reboot)", ""] {
        let e = refused(&|r| r.plusargs = vec!["+OK".into(), plusarg.into()]).await;
        assert!(matches!(e, CoreError::Config(_)), "{plusarg}: {e:?}");
    }
    let e = refused(&|r| r.testbench_file = "../tb.v".into()).await;
    assert!(matches!(e, CoreError::Config(_)), "{e:?}");
}

#[tokio::test]
async fn one_simulation_per_project_that_stops_with_the_caller() {
    let workspace = Workspace::new();
    workspace.write("block", "");
    let manager = Arc::new(workspace.manager());
    let first = tokio::spawn({
        let (manager, request) = (Arc::clone(&manager), workspace.fake());
        async move { manager.run_rtl_sim(request).await }
    });
    while !workspace.0.join("blocked").exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let second = manager.run_rtl_sim(request(RtlSimulator::Iverilog)).await;
    assert!(matches!(second, Err(CoreError::Conflict(_))));
    let cleaned = manager.clean_project("p".into(), true).await;
    assert!(matches!(cleaned, Err(CoreError::Conflict(_))));
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    std::fs::remove_file(workspace.0.join("block")).unwrap();
    let third = manager.run_rtl_sim(workspace.fake()).await.unwrap();
    assert!(third.succeeded, "{third:?}");
}

#[tokio::test]
async fn shutdown_stops_simulations() {
    let workspace = Workspace::new();
    workspace.write("block", "");
    let manager = workspace.manager();
    let stop = async {
        while !workspace.0.join("blocked").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        manager.shutdown().await;
    };
    let (result, ()) = tokio::join!(manager.run_rtl_sim(workspace.fake()), stop);
    assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
}

/// Runs only where the tools are installed.
#[tokio::test]
async fn real_simulators_write_waveforms() {
    for (tool, simulator) in [
        ("iverilog", RtlSimulator::Iverilog),
        ("verilator", RtlSimulator::Verilator),
    ] {
        if !installed(tool) {
            eprintln!("{tool} is not installed");
            continue;
        }
        let workspace = Workspace::new();
        let manager = workspace.manager();
        let result = manager.run_rtl_sim(request(simulator)).await.unwrap();
        assert!(result.succeeded, "{result:?}");
        assert_eq!(result.simulator_used, tool);
        let vcd = workspace.read(&result.waveform_path.unwrap());
        assert!(vcd.contains("clk") && vcd.contains("#100000"), "{vcd}");

        let dump = "initial begin $dumpfile(\"waves/out.fst\"); $dumpvars(0, tb); end\nendmodule";
        workspace.write("rtl/tb.v", &TB.replace("endmodule", dump));
        std::fs::create_dir(workspace.0.join("waves")).unwrap();
        let result = manager.run_rtl_sim(request(simulator)).await.unwrap();
        assert!(result.succeeded, "{result:?}");
        assert_eq!(result.waveform_path.as_deref(), Some("waves/out.fst"));
        assert!(is_not_empty(&workspace.0.join("waves/out.fst")));

        workspace.write("rtl/dut.v", "module dut(input clk\nendmodule");
        let result = manager.run_rtl_sim(request(simulator)).await.unwrap();
        assert!(!result.succeeded);
        let error = result.error.unwrap();
        assert!(error.contains("rtl/dut.v:2"), "{error}");
    }
}

/// Packages, enumerations, headers and assertions over several files, which Icarus Verilog does not
/// support. Runs only where Verilator is installed.
#[tokio::test]
async fn real_verilator_runs_systemverilog() {
    if !installed("verilator") {
        eprintln!("verilator is not installed");
        return;
    }
    let workspace = Workspace::new();
    workspace.write(
        "rtl/counter_pkg.sv",
        "package counter_pkg;\n  parameter int WIDTH = 4;\n  typedef enum logic [1:0] {IDLE, RUN} state_e;\nendpackage\n",
    );
    workspace.write("inc/defs.svh", "`define RESET '0\n");
    workspace.write(
        "rtl/counter.sv",
        "`include \"defs.svh\"\nmodule counter import counter_pkg::*; (input logic clk, rst_n, output logic [WIDTH-1:0] q);\n  state_e state;\n  always_ff @(posedge clk or negedge rst_n)\n    if (!rst_n) begin state <= IDLE; q <= `RESET; end\n    else begin state <= RUN; if (state == RUN) q <= q + 1; end\nendmodule\n",
    );
    let testbench = "`timescale 1ns/1ps\nmodule tb;\n  logic clk = 0, rst_n = 0;\n  logic [counter_pkg::WIDTH-1:0] q;\n  int cycles = 1;\n  counter dut (.*);\n  always #5 clk = ~clk;\n  initial begin\n    if ($test$plusargs(\"DUMP_VCD\")) begin\n      $dumpfile(\n        \"results/xcelium/tb.vcd\"\n      );\n      $dumpvars(0, tb);\n    end\n    void'($value$plusargs(\"N_CYCLES=%d\", cycles));\n    #12 rst_n = 1;\n    repeat (cycles) @(posedge clk);\n    #1 $display(\"q=%0d\", q);\n    $finish;\n  end\n  assert property (@(posedge clk) disable iff (!rst_n) q < LIMIT);\nendmodule\n";
    workspace.write("tb/tb.sv", &testbench.replace("LIMIT", "10"));
    let mut request = request(RtlSimulator::Auto);
    request.project.source_files = ["rtl/counter_pkg.sv", "inc/defs.svh", "rtl/counter.sv"]
        .map(String::from)
        .to_vec();
    request.testbench_file = "tb/tb.sv".into();
    request.plusargs = vec!["+DUMP_VCD".into(), "+N_CYCLES=6".into()];
    let manager = workspace.manager();
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(result.simulator_used, "verilator");
    assert!(result.stdout.contains("q=5"), "{result:?}");
    let waveform = result.waveform_path.unwrap();
    assert_eq!(waveform, "results/xcelium/tb.vcd");
    assert!(is_not_empty(&workspace.0.join(waveform)));

    // Assertions are not ignored.
    workspace.write("tb/tb.sv", &testbench.replace("LIMIT", "3"));
    let result = manager.run_rtl_sim(request).await.unwrap();
    assert!(!result.succeeded, "{result:?}");
    assert!(result.stdout.contains("Assertion failed"), "{result:?}");
}

fn is_not_empty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > 0)
}

//! Simulations with stand-ins for the tools, and with the real ones where they are installed.
#![cfg(unix)]

use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::RunManager;
use openhighway_workspace::{append_run, sources_fingerprint};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Records its arguments, and how often it was called.
const FAKE_IVERILOG: &str = r#"#!/bin/sh
if [ "$1" = -V ]; then echo "Icarus Verilog version 12.0"; cat tools/patch 2>/dev/null; exit; fi
echo >> iverilog.calls
printf '%s\n' "$@" > iverilog.args
if [ -f rtl/defs.vh ]; then echo rtl/defs.vh > "$3"; fi
printf 'rtl/dut.v\nrtl/tb.v\n' >> "$3"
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
if grep -q dumpvars rtl/tb.v; then echo data > out.fst; else echo data > openhighway-waves/waves.fst; fi
"#;

/// Compiles to a script that records its arguments.
const FAKE_VERILATOR: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then cat tools/version; exit; fi
printf '%s\n' "$@" > verilator.args
while [ "$1" != --Mdir ]; do shift; done
echo "$2/Vtb.cpp : /opt/verilator_bin rtl/dut.v rtl/tb.v" > "$2/Vtb__ver.d"
printf '#!/bin/sh\nprintf "%%s\\n" "$@" > simv.args\nif [ -d results ]; then echo data > results/xcelium/tb.vcd; fi\n' > "$2/simv"
chmod +x "$2/simv"
"#;

const DUT: &str = "module dut(input clk, output reg [3:0] q);\n  initial q = 0;\n  always @(posedge clk) q <= q + 1;\nendmodule\n";
const TB: &str = "`timescale 1ns/1ps\nmodule tb;\n  reg clk = 0;\n  wire [3:0] q;\n  dut u(.clk(clk), .q(q));\n  always #5 clk = ~clk;\n  initial #100 $finish;\nendmodule\n";

const RESULTS: &str = ".openhighway-work/p/sim";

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

    /// A file that a simulation has written.
    fn read_result(&self, path: &str) -> String {
        self.read(&format!("{RESULTS}/{path}"))
    }

    /// Waits until the stand-in for a simulator hangs.
    async fn wait_until_blocked(&self) {
        while !self.0.join(RESULTS).join("run/blocked").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Directories of what was compiled.
    fn cached(&self) -> Vec<String> {
        let cache = ".openhighway-work/p/sim-cache";
        let entries = std::fs::read_dir(self.0.join(cache)).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.filter(|name| !name.starts_with('.')).collect();
        names.sort();
        names.iter().map(|name| format!("{cache}/{name}")).collect()
    }

    fn root(&self) -> std::path::Display<'_> {
        self.0.display()
    }

    fn compilations(&self) -> usize {
        self.read("iverilog.calls").lines().count()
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
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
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
    assert_eq!(waveform, ".openhighway-work/p/sim/waves.fst");
    let [dir] = &workspace.cached()[..] else {
        panic!("{:?}", workspace.cached());
    };
    assert_eq!(
        workspace.read("iverilog.args").lines().collect::<Vec<_>>(),
        [
            "-g2012",
            "-M",
            &format!("{dir}/read"),
            "-o",
            &format!("{dir}/simv"),
            "-s",
            "tb",
            // On macOS, options after the first file would be files as well.
            "-s",
            "openhighway_dump",
            "-grelative-include",
            "-Irtl",
            "-Iinc",
            "rtl/dut.v",
            "rtl/tb.v",
            &format!("{dir}/openhighway_dump.v"),
        ]
    );
    assert_eq!(
        workspace.read_result("vvp.args"),
        format!("-n\n{}/{dir}/simv\n-fst\n", workspace.root())
    );
    let dump = workspace.read(&format!("{dir}/openhighway_dump.v"));
    assert!(
        dump.contains("$dumpfile(\"openhighway-waves/waves.fst\");")
            && dump.contains("$dumpvars(0, tb);"),
        "{dump}"
    );
}

#[tokio::test]
async fn respects_the_dump_of_the_testbench() {
    let workspace = Workspace::new();
    let dump = "initial begin $dumpfile(\"out.fst\"); $dumpvars(0, tb); end\nendmodule";
    workspace.write("rtl/tb.v", &TB.replace("endmodule", dump));
    workspace.write("old.vcd", "from another simulation");
    let request = workspace.fake();
    let result = workspace.manager().run_rtl_sim(request).await.unwrap();
    assert_eq!(
        result.waveform_path.as_deref(),
        Some(".openhighway-work/p/sim/out.fst")
    );
    assert!(!workspace.0.join("out.fst").exists());
    assert_eq!(workspace.read("old.vcd"), "from another simulation");
    assert!(!workspace.read("iverilog.args").contains("openhighway_dump"));
    assert!(workspace.read_result("vvp.args").ends_with("simv\n-fst\n"));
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
    let args = workspace.read_result("vvp.args");
    assert!(
        args.ends_with("simv\n+DUMP_VCD\n+N_CYCLES=1000\n"),
        "{args}"
    );
    assert!(!workspace.read("iverilog.args").contains('+'));
    // Nothing is written where other projects may do the same.
    assert!(!workspace.0.join("results").exists());

    request.simulator = RtlSimulator::Verilator;
    let result = manager.run_rtl_sim(request).await.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(
        workspace.read_result("simv.args"),
        "+DUMP_VCD\n+N_CYCLES=1000\n"
    );
    let args = workspace.read("verilator.args");
    assert!(!args.contains('+') && !args.contains("results"), "{args}");
    assert_eq!(
        result.waveform_path.as_deref(),
        Some(".openhighway-work/p/sim/results/xcelium/tb.vcd")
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

/// Icarus Verilog ends without a failure after `$error`.
#[tokio::test]
async fn errors_of_the_testbench_are_failures() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let request = workspace.fake();
    let printing = |line: &str| {
        let script = FAKE_VVP.replace("echo \"hello from vvp\"", &format!("echo '{line}'"));
        workspace.write_tool("vvp", &script);
    };
    printing("ERROR: rtl/tb.v:12: expected 5, got 4");
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(!result.succeeded);
    assert_eq!(
        result.error.as_deref(),
        Some("the testbench reported an error: ERROR: rtl/tb.v:12: expected 5, got 4")
    );
    // Its waveform is what helps now.
    assert!(result.waveform_path.is_some());

    printing("FATAL: rtl/tb.v:12: no answer");
    workspace.write("fail", "");
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert_eq!(
        result.error.as_deref(),
        Some("the simulation failed with exit code 1: FATAL: rtl/tb.v:12: no answer")
    );

    // It is the same for a netlist.
    std::fs::remove_file(workspace.0.join("fail")).unwrap();
    printing("ERROR: rtl/tb.v:12: expected 5, got x");
    let mut request = gate_level(&workspace);
    printing("ERROR: rtl/tb.v:12: expected 5, got x");
    let netlist = "module dut(clk, q);\n  lib__inv_1 _0_ (\n    .A(clk));\nendmodule\n";
    let results = ".openhighway-work/p/results/test_pdk/dut/base";
    workspace.write(&format!("{results}/1_2_yosys.v"), netlist);
    workspace.write(&format!("{results}/6_final.v"), netlist);
    workspace.write(
        "tools/flow/platforms/test_pdk/verilog/lib.v",
        "module lib__inv_1 (A);\nendmodule\n",
    );
    for mode in [SimMode::PostSynth, SimMode::PostPnr] {
        request.sim_mode = mode;
        let result = manager.run_rtl_sim(request.clone()).await.unwrap();
        assert!(!result.succeeded);
        let error = result.error.unwrap();
        assert!(
            error.contains("ERROR: rtl/tb.v:12: expected 5, got x. "),
            "{error}"
        );
    }

    printing("0 errors, no warnings");
    let result = manager.run_rtl_sim(request).await.unwrap();
    assert!(result.succeeded, "{result:?}");
}

/// Both write `out.fst`.
#[tokio::test]
async fn projects_do_not_share_waveforms() {
    let workspace = Workspace::new();
    let dump = "initial begin $dumpfile(\"out.fst\"); $dumpvars(0, tb); end\nendmodule";
    workspace.write("rtl/tb.v", &TB.replace("endmodule", dump));
    let first = workspace.fake();
    let script = FAKE_VVP.replace("echo data > out.fst", "echo \"$3\" > out.fst; sleep 0.3");
    workspace.write_tool("vvp", &script.replace("$3", "$*"));
    let mut second = first.clone();
    second.project.id = "p2".into();
    second.plusargs = vec!["+SECOND".into()];
    let manager = workspace.manager();
    let (first, second) = tokio::join!(manager.run_rtl_sim(first), manager.run_rtl_sim(second));
    let waveform = |result: Result<RtlSimResult>| {
        let result = result.unwrap();
        assert!(result.succeeded, "{result:?}");
        let path = result.waveform_path.unwrap();
        let content = workspace.read(&path);
        (path, content.contains("+SECOND"))
    };
    assert_eq!(waveform(first), (format!("{RESULTS}/out.fst"), false));
    let path = ".openhighway-work/p2/sim/out.fst";
    assert_eq!(waveform(second), (path.into(), true));
    assert!(!workspace.0.join("out.fst").exists());
}

#[tokio::test]
async fn cancelled_simulations_leave_no_waveform() {
    let workspace = Workspace::new();
    let dump = "initial begin $dumpfile(\"out.fst\"); $dumpvars(0, tb); end\nendmodule";
    workspace.write("rtl/tb.v", &TB.replace("endmodule", dump));
    let manager = workspace.manager();
    let request = workspace.fake();
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(result.succeeded, "{result:?}");

    let script = FAKE_VVP.replace("touch blocked", "echo partial > out.fst; touch blocked");
    workspace.write_tool("vvp", &script);
    workspace.write("block", "");
    let cancel = async {
        workspace.wait_until_blocked().await;
        manager.cancel_rtl_sim("p").await
    };
    let (result, cancelled) = tokio::join!(manager.run_rtl_sim(request), cancel);
    assert!(cancelled.cancelled);
    assert_eq!(result.unwrap().waveform_path, None);
    assert!(!workspace.0.join(RESULTS).join("run").exists());
    assert!(!workspace.0.join("out.fst").exists());
    // That of the simulation before is still complete.
    assert_eq!(workspace.read_result("out.fst"), "data\n");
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
async fn filelists_are_refused() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let simulate = async |change: &dyn Fn(&mut RtlSimRequest)| {
        let mut request = workspace.fake();
        change(&mut request);
        manager.run_rtl_sim(request).await
    };
    let refused = async |change: &dyn Fn(&mut RtlSimRequest)| match simulate(change).await {
        Err(CoreError::Config(message)) => message,
        other => panic!("{other:?}"),
    };
    let files = |paths: &[&str]| -> Vec<String> { paths.iter().map(|p| p.to_string()).collect() };
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/gone.v', which does not exist in the workspace.";
    for (content, expected) in [
        ("dut.v\n", list.to_string()),
        ("dut.v\ngone.v\n", format!("{list} {missing}")),
    ] {
        workspace.write("rtl/design.f", content);
        for sources in [&["rtl/dut.v", "rtl/design.f"][..], &["rtl/design.f"]] {
            let message = refused(&|r| r.project.source_files = files(sources)).await;
            assert_eq!(message, expected);
            // Not twice, although the project has it as well.
            let message = refused(&|r| {
                r.project.source_files = files(sources);
                r.source_files_override = Some(files(sources));
            })
            .await;
            assert_eq!(message, expected);
        }
        // What the desktop app sends, whose recommended files leave out the list.
        let message = refused(&|r| {
            r.project.source_files = files(&["rtl/dut.v", "rtl/design.f"]);
            r.source_files_override = Some(files(&["rtl/dut.v"]));
        })
        .await;
        assert_eq!(message, expected);

        // Everything that was chosen for the simulation itself, whatever stands in for the design.
        for mode in [SimMode::Rtl, SimMode::PostSynth, SimMode::PostPnr] {
            let choices: [&dyn Fn(&mut RtlSimRequest); 3] = [
                &|r| r.source_files_override = Some(files(&["rtl/dut.v", "rtl/design.f"])),
                &|r| r.extra_sources = files(&["rtl/design.f"]),
                &|r| r.testbench_file = "rtl/design.f".into(),
            ];
            for choose in choices {
                let message = refused(&|r| {
                    r.sim_mode = mode;
                    choose(r);
                })
                .await;
                assert_eq!(message, expected, "{mode:?}");
            }
        }
    }
    let gone = refused(&|r| r.project.source_files.push("rtl/gone.f".into())).await;
    let missing = "Source file is missing: 'rtl/gone.f' does not exist in the workspace.";
    assert!(gone.ends_with(missing), "{gone}");
    // Nothing is told about files outside of the workspace.
    let outside = refused(&|r| r.extra_sources = files(&["../design.f"])).await;
    assert!(!outside.contains("filelist"), "{outside}");
    assert!(!workspace.0.join("iverilog.calls").exists());

    // The netlist stands in for the sources of the project, so only that is missing.
    let gate_level = simulate(&|r| {
        r.project.source_files.push("rtl/design.f".into());
        r.sim_mode = SimMode::PostSynth;
    })
    .await;
    let error = gate_level.unwrap().error.unwrap();
    assert!(error.contains("no synthesized netlist"), "{error}");
    // The files of the list instead of the list.
    assert!(simulate(&|_| ()).await.unwrap().succeeded);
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
    workspace.wait_until_blocked().await;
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
        workspace.wait_until_blocked().await;
        manager.shutdown().await;
    };
    let (result, ()) = tokio::join!(manager.run_rtl_sim(workspace.fake()), stop);
    assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
}

/// Processes that work in a directory of the workspace, also if it is gone.
#[cfg(target_os = "linux")]
fn processes_in(workspace: &Workspace) -> Vec<String> {
    let entries = std::fs::read_dir("/proc").unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    let left = paths.filter(|path| {
        let cwd = std::fs::read_link(path.join("cwd"));
        cwd.is_ok_and(|cwd| cwd.starts_with(&workspace.0))
    });
    let commands = left.map(|path| std::fs::read(path.join("cmdline")).unwrap_or_default());
    commands
        .map(|command| String::from_utf8_lossy(&command).replace('\0', " "))
        .collect()
}

/// Runs the script of simulations for at most `seconds`, without anything else that would stop its processes.
#[cfg(target_os = "linux")]
fn run_script(workspace: &Workspace, seconds: u32) -> std::process::Output {
    let script = include_str!("../src/rtl_sim.sh");
    Command::new("sh")
        .args(["-c", script, "openhighway-sim", "rtl/dut.v", "rtl/tb.v"])
        .current_dir(&workspace.0)
        .envs([
            ("SIM_MARK", "mark:"),
            ("SIM_DIRS", "0"),
            ("SIM_WORK", ".openhighway-work/p"),
            ("SIM_SIMULATORS", "iverilog"),
            ("SIM_KEY_IVERILOG", "key"),
            ("SIM_MODE", "rtl"),
            ("SIM_TOP", "tb"),
            ("SIM_FORMAT", "fst"),
            ("SIM_FILE_LIMIT", "1000000"),
        ])
        .env("SIM_TOOLS", workspace.0.join("tools"))
        .env("SIM_TIMEOUT", seconds.to_string())
        .output()
        .unwrap()
}

/// Such as the `sleep` that waits for the timeout.
#[cfg(target_os = "linux")]
#[test]
fn short_simulations_leave_no_process() {
    // The busier the computer is, the less has the timeout been set up when a simulation ends.
    let threads = 2 * std::thread::available_parallelism().map_or(4, |count| count.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let workspace = Workspace::new();
                workspace.fake();
                workspace.write_tool("vvp", "#!/bin/sh\n");
                for _ in 0..15 {
                    let output = run_script(&workspace, 600);
                    assert!(output.status.success(), "{output:?}");
                    assert_eq!(processes_in(&workspace), [""; 0]);
                }
            });
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn long_simulations_are_stopped_and_leave_no_process() {
    let workspace = Workspace::new();
    workspace.fake();
    for (script, code) in [
        ("#!/bin/sh\nexec sleep 60\n", 128 + 15),
        // Only SIGKILL ends it.
        (
            "#!/bin/sh\ntrap '' TERM\nwhile :; do sleep 0.1; done\n",
            128 + 9,
        ),
    ] {
        workspace.write_tool("vvp", script);
        let output = run_script(&workspace, 1);
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains("mark:timeout:"), "{text}");
        // What the simulation itself has started ends a moment later.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(processes_in(&workspace), [""; 0]);
    }
}

#[tokio::test]
async fn unchanged_sources_are_compiled_once() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let base = workspace.fake();
    let run = async |change: &dyn Fn(&mut RtlSimRequest)| {
        let mut request = base.clone();
        change(&mut request);
        let result = manager.run_rtl_sim(request).await.unwrap();
        assert!(result.succeeded, "{result:?}");
        assert!(result.waveform_path.is_some(), "{result:?}");
        assert_eq!(result.stdout, "hello from vvp\n");
        result.cache_hit
    };
    assert!(!run(&|_| ()).await);
    assert!(run(&|_| ()).await);
    assert!(run(&|r| r.plusargs = vec!["+SEED=1".into()]).await);
    assert!(
        workspace
            .read_result("vvp.args")
            .ends_with("-fst\n+SEED=1\n")
    );
    assert_eq!(workspace.compilations(), 1);

    assert!(!run(&|r| r.clean_build = true).await);
    assert!(!run(&|r| r.build_profile = SimBuildProfile::FastRun).await);
    assert!(!run(&|r| r.top_module = Some("other".into())).await);
    // All of them are kept.
    assert!(run(&|_| ()).await);
    assert_eq!(workspace.cached().len(), 3);

    workspace.write("rtl/dut.v", &format!("{DUT}// changed\n"));
    assert!(!run(&|_| ()).await);
    workspace.write("rtl/dut.v", DUT);
    assert!(run(&|_| ()).await);

    // A header that is not among the files of the project, and another version of the tool.
    workspace.write("rtl/defs.vh", "`define A 1");
    assert!(!run(&|r| r.clean_build = true).await);
    assert!(run(&|_| ()).await);
    workspace.write("rtl/defs.vh", "`define A 2");
    assert!(!run(&|_| ()).await);
    workspace.write("tools/patch", "p1");
    std::fs::write(
        workspace.0.join("tools/bin/iverilog"),
        FAKE_IVERILOG.replace("12.0", "13.0"),
    )
    .unwrap();
    assert!(!run(&|_| ()).await);
    assert!(run(&|_| ()).await);
}

#[tokio::test]
async fn failed_builds_and_old_ones_are_not_kept() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let request = workspace.fake();
    workspace.write("rtl/dut.v", "SYNTAX_ERROR");
    for _ in 0..2 {
        let failed = manager.run_rtl_sim(request.clone()).await.unwrap();
        assert!(!failed.succeeded && !failed.cache_hit);
        assert!(workspace.cached().is_empty());
    }
    for i in 0..10 {
        workspace.write("rtl/dut.v", &format!("{DUT}// {i}\n"));
        let result = manager.run_rtl_sim(request.clone()).await.unwrap();
        assert!(result.succeeded && !result.cache_hit);
    }
    assert_eq!(workspace.cached().len(), 8);
    for (i, is_kept) in [(9, true), (2, true), (1, false)] {
        workspace.write("rtl/dut.v", &format!("{DUT}// {i}\n"));
        let result = manager.run_rtl_sim(request.clone()).await.unwrap();
        assert_eq!(result.cache_hit, is_kept, "{i}");
    }
}

/// Without the headers and libraries that it needs for that, the code of Verilator could not be compiled.
#[tokio::test]
async fn verilator_only_writes_fst_if_it_can_be_compiled() {
    let has_both = "exit 0";
    let compilers = [
        (has_both, "--trace-fst"),
        // Such as on a Mac without the lz4 of Homebrew.
        ("case \"$*\" in *fst.cpp*) exit 1 ;; esac", "--trace"),
        // The headers alone do not help.
        ("case \"$*\" in *-llz4*) exit 1 ;; esac", "--trace"),
        ("exit 1", "--trace"),
    ];
    let own_dump = "initial begin $dumpfile(\"out.fst\"); $dumpvars(0, tb); end\nendmodule";
    for (testbench, waves) in [
        (TB.to_string(), true),
        (TB.replace("endmodule", own_dump), false),
    ] {
        for (compiler, expected) in compilers {
            let workspace = Workspace::new();
            workspace.write("rtl/tb.v", &testbench);
            workspace.write_tool("c++", &format!("#!/bin/sh\n{compiler}\n"));
            let mut request = workspace.fake_auto("Verilator 5.049 2026-06-01");
            request.simulator = RtlSimulator::Verilator;
            let result = workspace.manager().run_rtl_sim(request).await.unwrap();
            assert!(result.succeeded, "{compiler}: {result:?}");
            let args = workspace.read("verilator.args");
            let trace: Vec<&str> = args.lines().filter(|a| a.starts_with("--trace")).collect();
            assert_eq!(trace, [expected], "{compiler}");
            if waves {
                let dir = &workspace.cached()[0];
                let dump = workspace.read(&format!("{dir}/openhighway_dump.v"));
                let extension = if expected == "--trace" { "vcd" } else { "fst" };
                assert!(dump.contains(&format!("waves.{extension}")), "{dump}");
            }
        }
    }
}

#[tokio::test]
async fn profiles_change_what_verilator_does() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut request = workspace.fake_auto("Verilator 5.020 2024-01-01");
    request.simulator = RtlSimulator::Verilator;
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(result.succeeded, "{result:?}");
    let args = workspace.read("verilator.args");
    assert!(args.contains("\n-CFLAGS\n-O0\n"), "{args}");
    assert!(!args.contains("-O3"), "{args}");
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(result.succeeded && result.cache_hit, "{result:?}");
    request.build_profile = SimBuildProfile::FastRun;
    let result = manager.run_rtl_sim(request).await.unwrap();
    assert!(result.succeeded && !result.cache_hit, "{result:?}");
    let args = workspace.read("verilator.args");
    assert!(args.contains("\n-O3\n-CFLAGS\n-O3\n"), "{args}");
}

#[tokio::test]
async fn output_is_published_while_it_runs() {
    let workspace = Workspace::new();
    workspace.write("block", "");
    let manager = Arc::new(workspace.manager());
    let mut events = manager.subscribe();
    let simulation = tokio::spawn({
        let (manager, request) = (Arc::clone(&manager), workspace.fake());
        async move { manager.run_rtl_sim(request).await }
    });
    let mut lines = Vec::new();
    while !lines.iter().any(|l: &LogLine| l.text == "a warning") {
        let next = tokio::time::timeout(Duration::from_secs(10), events.next()).await;
        let Some(AppEvent::LogBatch { run_id, lines: new }) = next.unwrap() else {
            continue;
        };
        assert_eq!(run_id, "sim-p");
        lines.extend(new);
    }
    assert!(!simulation.is_finished());
    assert!(lines.iter().all(|l| l.node_id.as_deref() == Some("sim")));
    let numbers: Vec<u64> = lines.iter().map(|l| l.seq).collect();
    assert_eq!(numbers, (1..=lines.len() as u64).collect::<Vec<_>>());
    let severity = |text: &str| lines.iter().find(|l| l.text == text).unwrap().severity;
    assert_eq!(severity("hello from vvp"), LogSeverity::Stdout);
    assert_eq!(severity("a warning"), LogSeverity::Stderr);

    assert!(!manager.cancel_rtl_sim("other").await.cancelled);
    assert!(manager.cancel_rtl_sim("p").await.cancelled);
    // The next one may start at once.
    std::fs::remove_file(workspace.0.join("block")).unwrap();
    let next = manager.run_rtl_sim(workspace.fake()).await.unwrap();
    assert!(next.succeeded && next.cache_hit, "{next:?}");
    let result = simulation.await.unwrap().unwrap();
    assert!(!result.succeeded);
    assert_eq!(
        result.error.as_deref(),
        Some("the simulation was cancelled")
    );
    assert_eq!(result.stdout, "hello from vvp\n");
    assert!(!manager.cancel_rtl_sim("p").await.cancelled);

    let logs = std::fs::read_dir(workspace.0.join("logs")).unwrap();
    assert_eq!(logs.count(), 4);
}

/// Netlist and models as ORFS and a PDK have them.
fn gate_level(workspace: &Workspace) -> RtlSimRequest {
    let mut request = workspace.fake();
    // Another one that is installed must not be found.
    request.project.pdk = "test_pdk".into();
    request.sim_mode = SimMode::PostSynth;
    request
}

#[tokio::test]
async fn gate_level_simulations_use_the_netlist() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut request = gate_level(&workspace);
    let error = async |request: &RtlSimRequest| {
        let result = manager.run_rtl_sim(request.clone()).await.unwrap();
        assert!(!result.succeeded);
        assert_eq!(result.sim_mode_used, request.sim_mode);
        result.error.unwrap()
    };
    let e = error(&request).await;
    assert!(e.contains("no synthesized netlist of 'dut'"), "{e}");
    let results = ".openhighway-work/p/results/test_pdk/dut/base";
    let netlist = "module dut(clk, q);\n  lib__inv_1 _0_ (\n    .A(clk));\nendmodule\n";
    workspace.write(&format!("{results}/1_2_yosys.v"), netlist);
    let e = error(&request).await;
    assert!(e.contains("standard cells such as lib__inv_1"), "{e}");
    request.sim_mode = SimMode::PostPnr;
    let e = error(&request).await;
    assert!(e.contains("after place and route"), "{e}");

    let platform = "tools/flow/platforms/test_pdk/verilog";
    workspace.write(
        &format!("{platform}/lib.v"),
        "module lib__inv_1 (A);\nendmodule\n",
    );
    workspace.write(
        &format!("{platform}/lib__blackbox.v"),
        "module lib__inv_1(A);\nendmodule\n",
    );
    workspace.write(
        &format!("{platform}/other/other.v"),
        "module other(A);\nendmodule\n",
    );
    workspace.write("rtl/my_pkg.sv", "package my_pkg; endpackage");
    request
        .project
        .source_files
        .insert(0, "rtl/my_pkg.sv".into());
    request.sim_mode = SimMode::PostSynth;
    let result = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(result.sim_mode_used, SimMode::PostSynth);
    let args = workspace.read("iverilog.args");
    let args: Vec<&str> = args.lines().skip_while(|a| *a != "tb").skip(1).collect();
    let dump = format!("{}/openhighway_dump.v", workspace.cached()[0]);
    let library = workspace.0.join(platform).join("lib.v");
    assert_eq!(
        args,
        [
            "-s",
            "openhighway_dump",
            "-grelative-include",
            "-DFUNCTIONAL",
            "-DUNIT_DELAY=#0",
            "-Irtl",
            "rtl/my_pkg.sv",
            "rtl/tb.v",
            &dump,
            &format!("{results}/1_2_yosys.v"),
            library.to_str().unwrap(),
        ]
    );
    let again = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(again.succeeded && again.cache_hit, "{again:?}");
    // Another netlist
    workspace.write(&format!("{results}/1_synth.v"), netlist);
    let next = manager.run_rtl_sim(request.clone()).await.unwrap();
    assert!(next.succeeded && !next.cache_hit, "{next:?}");

    request.project.top_module = "elsewhere".into();
    let e = error(&request).await;
    assert!(e.contains("does not use the module 'elsewhere'"), "{e}");
}

/// Sets when a file was written, in seconds before now.
fn set_age(workspace: &Workspace, path: &str, seconds: u64) {
    let file = workspace.0.join(path);
    let file = std::fs::File::options().write(true).open(file).unwrap();
    let time = std::time::SystemTime::now() - Duration::from_secs(seconds);
    file.set_modified(time).unwrap();
}

/// A run that ended a while ago, both in seconds before now.
fn run_record(started: i64, finished: i64, fingerprint: Option<String>) -> RunRecord {
    let ago = |seconds| Utc::now() - chrono::Duration::seconds(seconds);
    serde_json::from_value(serde_json::json!({
        "run_id": "run-1", "label": "p", "project_id": "p", "backend_id": "orfs", "pdk": "test_pdk",
        "started_at": ago(started), "finished_at": ago(finished), "duration_secs": 1.0,
        "succeeded": true, "metrics": RunMetrics::default(), "sources_fingerprint": fingerprint,
    }))
    .unwrap()
}

#[tokio::test]
async fn netlists_that_are_older_than_the_rtl_are_reported() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut request = gate_level(&workspace);
    let results = ".openhighway-work/p/results/test_pdk/dut/base";
    let netlist = "module dut(clk, q);\n  lib__inv_1 _0_ (\n    .A(clk));\nendmodule\n";
    workspace.write(
        "tools/flow/platforms/test_pdk/verilog/lib.v",
        "module lib__inv_1 (A);\nendmodule\n",
    );
    workspace.write("rtl/dut.v", &format!("`include \"width.vh\"\n{DUT}"));
    workspace.write("rtl/width.vh", "`define WIDTH 4\n");
    workspace.write("rtl/other_tb.v", &TB.replace("tb", "other_tb"));
    request.project.source_files.push("rtl/other_tb.v".into());
    for (path, age) in [
        ("rtl/dut.v", 500),
        ("rtl/width.vh", 500),
        ("rtl/tb.v", 0),
        ("rtl/other_tb.v", 0),
    ] {
        set_age(&workspace, path, age);
    }
    for file in ["1_2_yosys.v", "6_final.v"] {
        workspace.write(&format!("{results}/{file}"), netlist);
        set_age(&workspace, &format!("{results}/{file}"), 100);
    }
    let simulate = async |request: &RtlSimRequest| {
        let result = manager.run_rtl_sim(request.clone()).await.unwrap();
        assert!(result.succeeded, "{result:?}");
        assert_eq!(result.stale_netlist, !result.warnings.is_empty());
        result.warnings.first().cloned()
    };
    // Changes of testbenches do not matter.
    assert_eq!(simulate(&request).await, None);

    set_age(&workspace, "rtl/dut.v", 50);
    let expected = |file: &str, changed: &str| {
        Some(format!(
            "Stale netlist: RTL sources were modified after '{results}/{file}' was generated ({changed}) — re-run Synthesis/PnR before trusting gate-level results."
        ))
    };
    let warning = simulate(&request).await;
    assert_eq!(warning, expected("1_2_yosys.v", "rtl/dut.v"));
    let log = std::fs::read_dir(workspace.0.join("logs"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(log.contains("Stale netlist"), "{log}");
    request.sim_mode = SimMode::Rtl;
    assert_eq!(simulate(&request).await, None);

    // Headers count, also if the project does not list them.
    request.sim_mode = SimMode::PostPnr;
    set_age(&workspace, "rtl/dut.v", 500);
    set_age(&workspace, "rtl/width.vh", 50);
    let warning = simulate(&request).await;
    assert_eq!(warning, expected("6_final.v", "rtl/width.vh"));

    // Written again, but with the same content as when the run started.
    let fingerprint = || sources_fingerprint(&workspace.0, &request.project).ok();
    append_run(&workspace.0, &run_record(200, 90, fingerprint())).unwrap();
    assert_eq!(simulate(&request).await, None);
    workspace.write("rtl/width.vh", "`define WIDTH 5\n");
    assert_eq!(
        simulate(&request).await,
        expected("6_final.v", "rtl/width.vh")
    );
    // Changed while the run was at work, after it had read the file.
    set_age(&workspace, "rtl/width.vh", 150);
    assert_eq!(
        simulate(&request).await,
        expected("6_final.v", "rtl/width.vh")
    );
    // Something else has changed since then, but not the RTL.
    set_age(&workspace, "rtl/width.vh", 300);
    assert_eq!(simulate(&request).await, None);
}

const SPECIFY: &str = "`timescale 1ns/10ps
module lib__inv_1 (A);
endmodule
module lib__dff_1 (Q, CLK `ifdef USE_POWER_PINS , VDD `endif );
`ifndef FUNCTIONAL
  specify $setuphold (posedge CLK, posedge D, 0, 0, n,,, CLK_delayed, D_delayed); endspecify
`else
  buf (Q, CLK);
`endif
endmodule
module lib__dfr_1 (Q, CLK);
  specify
    $setuphold (posedge CLK, posedge D, 0, 0, notifier,,, delayed_CLK, delayed_D);
  endspecify
endmodule
";

#[tokio::test]
async fn cells_that_verilator_cannot_simulate_are_refused() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut request = gate_level(&workspace);
    let netlist = |cell: &str| {
        let path = ".openhighway-work/p/results/test_pdk/dut/base/1_synth.v";
        let cells = format!("  lib__inv_1 _0_ (\n    .A(clk));\n  {cell} _1_ (\n    .Q(q));\n");
        workspace.write(path, &format!("module dut(clk, q);\n{cells}endmodule\n"));
    };
    let library = "tools/flow/platforms/test_pdk/verilog/lib.v";
    workspace.write(library, SPECIFY);
    workspace.write("tools/version", "Verilator 5.054 2026-11-01");
    workspace.write_tool("verilator", FAKE_VERILATOR);
    let run = async |request: &RtlSimRequest| manager.run_rtl_sim(request.clone()).await.unwrap();

    // Without the macro, this one would need the block as well.
    netlist("lib__dff_1");
    request.simulator = RtlSimulator::Verilator;
    request.clean_build = true;
    let result = run(&request).await;
    assert!(result.succeeded, "{result:?}");
    netlist("lib__dfr_1");
    let result = run(&request).await;
    let e = result.error.unwrap();
    assert!(!result.succeeded && result.simulator_used == "verilator");
    assert!(e.contains("lib__dfr_1") && e.contains("`specify`"), "{e}");
    assert!(e.contains("Choose Icarus Verilog"), "{e}");

    request.simulator = RtlSimulator::Auto;
    let result = run(&request).await;
    assert!(result.succeeded && result.simulator_used == "iverilog");
    // Verilator does not stand in for it.
    let failing = "#!/bin/sh\nif [ \"$1\" != -V ]; then echo 'tb.v:1: error: no' >&2; exit 2; fi\n";
    workspace.write_tool("iverilog", failing);
    let result = run(&request).await;
    assert_eq!(result.simulator_used, "iverilog");
    let e = result.error.unwrap();
    assert!(e.contains("cannot be compiled: tb.v:1: error: no"), "{e}");
}

#[tokio::test]
async fn unknown_values_in_netlists_are_explained() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut request = gate_level(&workspace);
    workspace.write(
        ".openhighway-work/p/results/test_pdk/dut/base/1_synth.v",
        "module dut(clk, q);\n  lib__inv_1 _0_ (\n    .A(clk));\nendmodule\n",
    );
    let library = "tools/flow/platforms/test_pdk/verilog/lib.v";
    workspace.write(library, SPECIFY);
    let simulation = |line: &str| {
        let script = format!("#!/bin/sh\necho data > openhighway-waves/waves.fst\necho '{line}'\n");
        workspace.write_tool("vvp", &script);
    };
    let run = async |request: &RtlSimRequest| manager.run_rtl_sim(request.clone()).await.unwrap();

    simulation("ERROR: rtl/tb.v:9: sum X045e3da, expected 5045e3da");
    let e = run(&request).await.error.unwrap();
    assert!(
        e.contains("sum X045e3da, expected 5045e3da. The output"),
        "{e}"
    );
    assert!(e.contains("unknown bits ('X045e3da')"), "{e}");
    assert!(e.contains("registers without a reset"), "{e}");
    simulation("sum X045e3da");
    assert_eq!(run(&request).await.error, None);
    simulation("ERROR: rtl/tb.v:9: sum 0, expected 5045e3da");
    let e = run(&request).await.error.unwrap();
    assert!(!e.contains("unknown"), "{e}");
    simulation("ERROR: rtl/tb.v:9: sum X045e3da, expected 5045e3da");
    request.sim_mode = SimMode::Rtl;
    let e = run(&request).await.error.unwrap();
    assert!(!e.contains("unknown"), "{e}");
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
        let waveform = result.waveform_path.unwrap();
        assert!(is_not_empty(&workspace.0.join(waveform)));
        assert!(!result.cache_hit);
        let again = manager.run_rtl_sim(request(simulator)).await.unwrap();
        assert!(again.succeeded && again.cache_hit, "{again:?}");

        let dump = "initial begin $dumpfile(\"waves/out.fst\"); $dumpvars(0, tb); end\nendmodule";
        workspace.write("rtl/tb.v", &TB.replace("endmodule", dump));
        std::fs::create_dir(workspace.0.join("waves")).unwrap();
        let result = manager.run_rtl_sim(request(simulator)).await.unwrap();
        assert!(result.succeeded, "{result:?}");
        let expected = ".openhighway-work/p/sim/waves/out.fst";
        assert_eq!(result.waveform_path.as_deref(), Some(expected));
        assert!(is_not_empty(&workspace.0.join(expected)));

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
    assert_eq!(waveform, ".openhighway-work/p/sim/results/xcelium/tb.vcd");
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

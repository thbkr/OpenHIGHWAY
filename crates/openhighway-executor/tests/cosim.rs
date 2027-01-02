//! Mixed-signal co-simulations with stand-ins for ngspice and Verilator.
#![cfg(unix)]

use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::RunManager;
use openhighway_workspace::cosim_fingerprint;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const COSIM: &str = ".openhighway-work/p/cosim";
const RTL: &str = "module sar(input clk, input comp, input spare, output reg [1:0] dac);\n\
                   always @(posedge clk) dac <= {dac[0], comp};\nendmodule\n";
const CIRCUIT: &str = "* testbench\nVclk clk 0 PULSE(0 1.8 5n 0.1n 0.1n 5n 10n)\nVin comp 0 1\n\
                       R0 dac_0 out 1k\nR1 dac_1 out 1k\n.end\n";

/// Complains like the real one about `// verilator: <problem>` in the RTL.
const VERILATOR: &str = r#"
if [ "$1" = --version ]; then echo 'Verilator 5.054 2026-11-01'; exit; fi
echo "$*" >> "$root/verilator.calls"
case "$*" in *--timing*) timing=1 ;; esac
problem=$(sed -n 's|^// verilator: ||p' workspace/rtl/sar.v)
if [ "$problem" = delays ] && [ -z "$timing" ]; then
  echo '%Error-NEEDTIMINGOPT: workspace/rtl/sar.v:2:3: Use --timing or --no-timing'; exit 1
elif [ "$problem" = syntax ]; then
  echo '%Error: workspace/rtl/sar.v:2:3: syntax error'; exit 1
fi
"#;
/// Does what lines after `* sh:` of the circuit say, and writes waveforms with these signals.
const NGSPICE: &str = r#"
case $1 in
  --version) echo '** ngspice-47 : Circuit level simulation program' ;;
  vlnggen) shift 2; echo "$*" > "$root/vlnggen.call"; echo library > sar_cosim.so ;;
  -b)
    [ -f "$root/.openhighway-work/p/cosim/sar_cosim.so" ] || exit 1
    echo 'vout_max            =  1.25000e+00 at=  4.00000e-08'
    printf 'Title: t\nPlotname: Transient Analysis\nFlags: real\nNo. Variables: 4\nNo. Points: 2       \nVariables:\n' > raw
    printf '\t0\ttime\ttime\n\t1\tv(out)\tvoltage\n\t2\tv(dig_clk)\tvoltage\n\t3\tdig_dac\tnotype\nBinary:\n' >> raw
    head -c 64 /dev/zero >> raw
    eval "$(sed -n 's|^\* sh: ||p' ana/tb.spice)"
    mv raw .openhighway-work/p/cosim/cosim.raw
    ;;
esac
"#;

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
        let name = format!("openhighway-cosim-{}-{count}", std::process::id());
        let workspace = Self(std::env::temp_dir().join(name));
        workspace.write("rtl/sar.v", RTL);
        workspace.write("ana/tb.spice", CIRCUIT);
        workspace.write_tool("verilator", VERILATOR);
        workspace.write_tool("ngspice", NGSPICE);
        workspace.write_tool("g++", "");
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

    fn write_tool(&self, name: &str, script: &str) {
        let path = format!("tools/bin/{name}");
        let root = self.0.display();
        self.write(&path, &format!("#!/bin/sh\nroot='{root}'\n{script}"));
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.0.join(path), executable).unwrap();
    }

    /// The simulator runs a script.
    fn simulator_does(&self, script: &str) {
        self.write("ana/tb.spice", &format!("{CIRCUIT}* sh: {script}\n"));
    }

    fn manager(&self) -> RunManager {
        RunManager::new(self.0.clone(), [])
    }

    fn request(&self) -> MixedSignalCosimRequest {
        let project = ProjectManifest {
            id: "p".into(),
            name: "Demo".into(),
            domain: DesignDomain::MixedSignal,
            pdk: "sky130A".into(),
            backend_id: "spice".into(),
            top_module: "sar".into(),
            source_files: vec!["rtl/sar.v".into(), "ana/tb.spice".into()],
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
        };
        MixedSignalCosimRequest {
            project,
            digital_top: "sar".into(),
            digital_sources: vec![],
            analog_netlist: "ana/tb.spice".into(),
            bridges: vec![
                pin("clk", "clk", BridgePinDirection::AnalogToDigital, 1),
                pin("comp", "comp", BridgePinDirection::AnalogToDigital, 1),
                pin("dac", "dac", BridgePinDirection::DigitalToAnalog, 2),
            ],
            vdd_v: 1.8,
            v_il_v: None,
            v_ih_v: None,
            t_rise_ns: None,
            t_fall_ns: Some(0.2),
            tran_step_ns: 1.0,
            tran_stop_ns: 50.0,
            corner: None,
        }
    }
}

fn pin(
    name: &str,
    node: &str,
    direction: BridgePinDirection,
    bit_width: u32,
) -> MixedSignalBridgePin {
    MixedSignalBridgePin {
        name: name.into(),
        analog_node: node.into(),
        direction,
        bit_width,
        vdd_v: None,
    }
}

async fn wait_for(path: PathBuf) {
    let exists = async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(20), exists).await;
    waited.unwrap_or_else(|_| panic!("no {}", path.display()));
}

#[tokio::test]
async fn both_simulators_run_together() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    let result = manager
        .run_mixed_signal_cosim(workspace.request())
        .await
        .unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(result.engine, "ngspice_d_cosim");
    assert_eq!(result.error, None);
    assert_eq!(
        result.waveform_path,
        Some(format!("{COSIM}/cosim.raw")),
        "{result:?}"
    );
    assert_eq!(
        result.bridge_spice_path,
        Some(format!("{COSIM}/cosim_wrapper.spice"))
    );
    assert_eq!(result.digital_signals, ["v(dig_clk)", "dig_dac"]);
    assert_eq!(result.analog_signals, ["v(out)"]);
    assert_eq!(
        result.measurements,
        BTreeMap::from([("vout_max".into(), 1.25)])
    );
    assert_eq!(
        result.warnings,
        ["Inputs of 'sar' without a bridge are always 0: spare."]
    );

    let deck = workspace.read(&format!("{COSIM}/cosim_wrapper.spice"));
    for expected in [
        "\n.include \"../../../ana/tb.spice\"\n",
        "\n.param VDD=1.8\n",
        "adc_bridge(in_low=0.54 in_high=1.26 ",
        "dac_bridge(out_low=0 out_high=1.8 out_undef=0.9 t_rise=0.1n t_fall=0.2n)",
        &format!("d_cosim(simulation=\"./{COSIM}/sar_cosim.so\" delay=1p)"),
        "\ntran 1n 50n\n",
        &format!("\nwrite {COSIM}/cosim.raw\n"),
    ] {
        assert!(deck.contains(expected), "no {expected:?} in {deck}");
    }
    // No model of the PDK is needed for resistors.
    assert!(!deck.contains(".lib"), "{deck}");
    let list = workspace.read(&format!("{COSIM}/sar_cosim.f"));
    assert_eq!(
        list,
        "--top-module openhighway_cosim_sar\n-Iworkspace/rtl\nworkspace/rtl/sar.v\n"
    );
    let compiled = workspace.read("vlnggen.call");
    assert!(
        compiled.ends_with("-f sar_cosim.f sar_cosim.v\n") && !compiled.contains("--timing"),
        "{compiled}"
    );

    let mut lines = Vec::new();
    while !lines
        .iter()
        .any(|line: &String| line.starts_with("Co-simulation finished"))
    {
        if let AppEvent::LogBatch { run_id, lines: new } = events.next().await.unwrap() {
            assert_eq!(run_id, "cosim-p");
            assert!(new.iter().all(|l| l.node_id.as_deref() == Some("cosim")));
            lines.extend(new.into_iter().map(|line| line.text));
        }
    }
    assert!(lines.contains(&"Compiling the RTL with Verilator 5.054 2026-11-01...".into()));
    assert!(lines.contains(&"Simulating with ngspice-47...".into()));
}

#[tokio::test]
async fn results_tell_which_inputs_they_have() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let request = workspace.request();
    let result = manager
        .run_mixed_signal_cosim(request.clone())
        .await
        .unwrap();
    let made = result.sources_fingerprint.unwrap();
    let saved = workspace.read(".openhighway-work/p/cosim_result.json");
    let saved: MixedSignalCosimResult = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved.sources_fingerprint.as_ref(), Some(&made));

    // What the project has once it is set up like the request.
    let mut project = request.project;
    project.cosim_setup = Some(MixedSignalCosimSetup {
        digital_top: Some("sar".into()),
        digital_sources: vec![],
        analog_netlist: Some("ana/tb.spice".into()),
        bridges: request.bridges,
        vdd_v: Some(1.8),
        v_il_v: None,
        v_ih_v: None,
        t_rise_ns: None,
        t_fall_ns: Some(0.2),
        tran_step_ns: Some(1.0),
        tran_stop_ns: Some(50.0),
        corner: Some(" ".into()),
    });
    let now = |project: &ProjectManifest| {
        let now = cosim_fingerprint(&workspace.0, project).unwrap();
        now.unwrap() == made
    };
    assert!(now(&project));
    // The setup may leave out what the project has.
    let setup = project.cosim_setup.as_mut().unwrap();
    setup.digital_top = None;
    setup.digital_sources = vec!["rtl/sar.v".into()];
    assert!(now(&project));
    project.cosim_setup.as_mut().unwrap().vdd_v = Some(1.6);
    assert!(!now(&project));
    project.cosim_setup.as_mut().unwrap().vdd_v = Some(1.8);
    let circuit = workspace.read("ana/tb.spice");
    workspace.write("ana/tb.spice", &format!("{circuit}* changed\n"));
    assert!(!now(&project));
}

#[tokio::test]
async fn outputs_without_a_bridge_are_in_the_waveforms() {
    let workspace = Workspace::new();
    let rtl = "`include \"sizes.vh\"\nmodule sar(input clk, input comp, input spare, output reg [1:0] dac,\n\
               output reg [`BITS-1:0] result, output reg done, output real level, inout pad);\n\
               endmodule\n";
    workspace.write("rtl/sar.v", rtl);
    workspace.write("rtl/sizes.vh", "`define BITS 3\n");
    // What the RTL gives these bits, and what Verilator says about a port that we do not know.
    let signals = r"\t1\tv(out)\tvoltage\n\t2\tv(dig_done)\tvoltage\n\t3\tdig_result\tnotype\n";
    let script =
        format!(r"printf 'No. Points: 2\nVariables:\n\t0\ttime\ttime\n{signals}Binary:\n' > raw");
    workspace.simulator_does(&script);
    let hidden =
        "echo \"%Warning-PINMISSING: sar_cosim.v:9:7: Instance has missing pin: 'hidden'\"\n";
    workspace.write_tool("verilator", &format!("{VERILATOR}{hidden}"));

    let mut request = workspace.request();
    request.project.source_files.push("rtl/sizes.vh".into());
    let manager = workspace.manager();
    let result = manager.run_mixed_signal_cosim(request.clone()).await;
    let result = result.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(result.digital_signals, ["v(dig_done)", "dig_result"]);
    assert_eq!(result.analog_signals, ["v(out)"]);
    assert_eq!(
        result.warnings,
        [
            "Inputs of 'sar' without a bridge are always 0: spare.",
            "Outputs of 'sar' without a bridge that are missing in the waveforms: \
             level (it is not known to be a vector of a certain size), pad (it is an inout port).",
            "Verilator says that some ports of 'sar' are not connected, or not with all bits, \
             so that the waveforms lack them: hidden.",
        ]
    );
    let wrapper = workspace.read(&format!("{COSIM}/sar_cosim.v"));
    for expected in [
        "    .result({ohcs_d_result_2, ohcs_d_result_1, ohcs_d_result_0}),\n",
        "    .done(ohcs_d_done),\n",
        "    .level(),\n    .pad()\n",
    ] {
        assert!(wrapper.contains(expected), "no {expected:?} in {wrapper}");
    }
    let deck = workspace.read(&format!("{COSIM}/cosim_wrapper.spice"));
    for expected in [
        "[ohcs_d_dac_0 ohcs_d_dac_1 ohcs_d_result_0 ohcs_d_result_1 ohcs_d_result_2 ohcs_d_done] null ohcs_m_rtl\n",
        "\nlet dig_result = dig_result + 1*v(dig_result_0) + 2*v(dig_result_1) + 4*v(dig_result_2)\n",
    ] {
        assert!(deck.contains(expected), "no {expected:?} in {deck}");
    }

    // A circuit that saves some results only gets these as well.
    workspace.write(
        "ana/tb.spice",
        &CIRCUIT.replace(".end\n", ".save v(out)\n.end\n"),
    );
    let result = manager.run_mixed_signal_cosim(request).await;
    assert!(result.unwrap().succeeded);
    let deck = workspace.read(&format!("{COSIM}/cosim_wrapper.spice"));
    let save = " v(dig_result_0) v(dig_result_1) v(dig_result_2)";
    assert!(deck.contains(save), "{deck}");
}

/// An exported cell, like those of Xschem.
const XSCHEM: &str = r#"
for argument; do
  if [ -n "$takes" ]; then eval "$takes=\$argument"; takes=; fi
  case $argument in --netlist_path) takes=dir ;; --netlist_filename) takes=name ;; esac
done
cell=$(basename "$argument" .sch)
printf '**.subckt %s a y\nRschematic a y 1k\n**.ends\n.end\n' "$cell" > "$dir/$name"
"#;

#[tokio::test]
async fn circuits_of_other_files_are_found() {
    let workspace = Workspace::new();
    workspace.write_tool("xschem", XSCHEM);
    let circuit = CIRCUIT.replace(".end\n", "Xa out a1 rc\nXb a1 a2 load\n.end\n");
    workspace.write("ana/tb.spice", &circuit);
    // Uses another cell, and has a testbench of its own.
    let cells = "* cells\n.include parts/r.inc\n.subckt rc a y\nR1 a y 1k\nX1 y 0 load\n.ends\n\
                 .param VDD=9\nV1 a 0 1\n.control\nop\n.endc\n";
    workspace.write("lib/cells.spice", cells);
    workspace.write("lib/parts/r.inc", ".param r=1\n");
    workspace.write("lib/load.sch", "v {xschem version=3.4.4}\n");
    let mut request = workspace.request();
    let sources = ["lib/load.sch", "lib/cells.spice"].map(String::from);
    request.project.source_files.extend(sources);
    let run = |request| async {
        let result = workspace.manager().run_mixed_signal_cosim(request).await;
        result.unwrap()
    };
    let result = run(request.clone()).await;
    assert!(result.succeeded, "{result:?}");
    let deck = || workspace.read(&format!("{COSIM}/cosim_wrapper.spice"));
    let includes = "\n.include \"library_1.spice\"\n.include \"library_2.spice\"\n\
                    .include \"../../../ana/tb.spice\"\n.param VDD=1.8\n";
    assert!(deck().contains(includes), "{}", deck());
    let library = workspace.read(&format!("{COSIM}/library_1.spice"));
    for line in [
        ".include \"../../../lib/parts/r.inc\"",
        ".subckt rc a y",
        "* V1 a 0 1",
        "* .control",
    ] {
        assert!(library.lines().any(|l| l == line), "{line}: {library}");
    }
    let library = workspace.read(&format!("{COSIM}/library_2.spice"));
    assert!(library.contains("\n.subckt load a y\nRschematic a y 1k\n.ends\n"));

    // The layout of one of them takes its place.
    workspace.write(
        "pex/load.spice",
        ".subckt load y a\nRlayout a y 1k\nC1 a y 1f\n.ends\n",
    );
    let setup = AnalogSetupConfig {
        sim_view: AnalogSimView::PostLayoutPex,
        pex_netlist_path: Some("pex/load.spice".into()),
        ..Default::default()
    };
    request.project.analog_setup = Some(setup);
    let result = run(request.clone()).await;
    assert!(result.succeeded, "{result:?}");
    // The first one of several definitions counts.
    let first = "* The circuit\n.include \"post_layout.spice\"\n.include \"library_1.spice\"\n";
    assert!(deck().contains(first), "{}", deck());
    let layout = workspace.read(&format!("{COSIM}/post_layout.spice"));
    // With the ports in the order of the schematic.
    assert!(
        layout.contains(".subckt load a y\nRlayout a y 1k\n"),
        "{layout}"
    );
    assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);

    // The circuit does not use it.
    workspace.write("ana/tb.spice", CIRCUIT);
    let result = run(request.clone()).await;
    assert!(result.succeeded && !deck().contains("post_layout.spice"));
    let warning = "does not use its subcircuit 'load'";
    assert!(result.warnings.iter().any(|w| w.contains(warning)));

    // It has not been extracted.
    std::fs::remove_file(workspace.0.join("pex/load.spice")).unwrap();
    let error = workspace.manager().run_mixed_signal_cosim(request).await;
    let error = error.unwrap_err();
    assert!(matches!(error, CoreError::Config(_)), "{error}");
    assert!(
        error
            .to_string()
            .contains("'pex/load.spice' is not in the workspace")
    );
}

#[tokio::test]
async fn delays_of_the_rtl_need_an_option() {
    let workspace = Workspace::new();
    workspace.write("rtl/sar.v", &format!("{RTL}// verilator: delays\n"));
    let result = workspace
        .manager()
        .run_mixed_signal_cosim(workspace.request())
        .await
        .unwrap();
    assert!(result.succeeded, "{result:?}");
    assert!(workspace.read("vlnggen.call").contains("--timing"));
}

#[tokio::test]
async fn failures_of_the_tools_are_results() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let run = async || {
        let result = manager.run_mixed_signal_cosim(workspace.request()).await;
        let result = result.unwrap();
        assert!(!result.succeeded, "{result:?}");
        assert!(result.bridge_spice_path.is_some());
        (result.error.unwrap(), result.waveform_path)
    };

    // The simulator stops early, and there are waveforms until then.
    workspace.simulator_does(
        "echo 'doAnalyses: TRAN:  Timestep too small; time = 1e-09, timestep = 1e-21'; mv raw .openhighway-work/p/cosim/cosim.raw; exit 1",
    );
    let (error, waveform) = run().await;
    assert!(error.contains("Timestep too small"), "{error}");
    assert!(waveform.is_some());

    // Old waveforms are not those of a simulation without any.
    workspace.simulator_does("echo 'Error: unknown subckt: x1 a b missing'; exit 1");
    let (error, waveform) = run().await;
    assert_eq!(
        error,
        "the simulation failed: unknown subckt: x1 a b missing"
    );
    assert_eq!(waveform, None);

    workspace.write("rtl/sar.v", &format!("{RTL}// verilator: syntax\n"));
    let (error, waveform) = run().await;
    assert_eq!(
        error,
        "the RTL cannot be compiled: %Error: workspace/rtl/sar.v:2:3: syntax error"
    );
    assert_eq!(waveform, None);
}

#[tokio::test]
async fn missing_tools_and_models_are_named() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut request = workspace.request();
    std::fs::remove_file(workspace.0.join("tools/bin/ngspice")).unwrap();
    // The machine may have a real one.
    request.project.config.insert(
        "ngspice_home".into(),
        workspace.0.join("nowhere").to_str().unwrap().into(),
    );
    if std::process::Command::new("ngspice")
        .arg("--version")
        .output()
        .is_err()
    {
        let result = manager.run_mixed_signal_cosim(request).await.unwrap();
        let error = result.error.unwrap();
        assert!(
            error.starts_with("ngspice was not found on the execution target"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn mistakes_in_requests_are_errors() {
    let workspace = Workspace::new();
    workspace.write("rtl/other.v", "module other(input a);\nendmodule\n");
    let manager = workspace.manager();
    let fails = async |change: &dyn Fn(&mut MixedSignalCosimRequest), expected: &str| {
        let mut request = workspace.request();
        change(&mut request);
        let error = manager.run_mixed_signal_cosim(request).await.unwrap_err();
        assert!(
            matches!(error, CoreError::Config(_)) && error.to_string().contains(expected),
            "{expected:?} is not in {error}"
        );
    };
    fails(&|r| r.digital_top = "sar; rm".into(), "invalid digital top").await;
    fails(
        &|r| r.digital_top = "adc".into(),
        "there is no module 'adc'",
    )
    .await;
    fails(
        &|r| r.digital_sources = vec!["rtl/other.v".into()],
        "there is no module 'sar' in rtl/other.v",
    )
    .await;
    fails(&|r| r.project.source_files.clear(), "there is no RTL").await;
    fails(
        &|r| r.analog_netlist = "rtl/sar.v".into(),
        "neither a SPICE netlist",
    )
    .await;
    fails(&|r| r.bridges.clear(), "at least one bridge").await;
    fails(&|r| r.bridges[0].name = "clock".into(), "no port 'clock'").await;
    fails(&|r| r.bridges[2].bit_width = 3, "has 2 bits").await;
    fails(
        &|r| r.bridges[0].direction = BridgePinDirection::DigitalToAnalog,
        "the port is an input, not an output",
    )
    .await;
    fails(
        &|r| r.bridges[1] = r.bridges[0].clone(),
        "'clk' has two bridges",
    )
    .await;
    fails(
        &|r| r.bridges[0].analog_node = "clk\n.control".into(),
        "clk",
    )
    .await;
    fails(
        &|r| r.bridges[0].analog_node = "nothing".into(),
        "the circuit has no node nothing",
    )
    .await;
    fails(
        &|r| r.vdd_v = 0.0,
        "the supply (vdd_v) must be positive (> 0 V) and at most 1000 V, not 0 V",
    )
    .await;
    fails(&|r| r.vdd_v = -1.8, "positive (> 0 V)").await;
    fails(&|r| r.vdd_v = f64::NAN, "the supply").await;
    fails(&|r| r.v_il_v = Some(1.5), "must be below").await;
    fails(&|r| r.t_rise_ns = Some(0.0), "the rise time").await;
    fails(&|r| r.tran_step_ns = 100.0, "cannot have steps").await;
    fails(&|r| r.tran_step_ns = 1e-6, "cannot have steps").await;
    // Nothing has been started.
    assert!(!workspace.0.join("verilator.calls").exists());
    // Outside of the workspace.
    let mut request = workspace.request();
    request.analog_netlist = "../../etc/passwd".into();
    assert!(manager.run_mixed_signal_cosim(request).await.is_err());
}

#[tokio::test]
async fn filelists_are_refused() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let refused = async |own: &[&str], chosen: &[&str]| {
        let files = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect();
        let mut request = workspace.request();
        request.project.source_files = files(own);
        request.digital_sources = files(chosen);
        match manager.run_mixed_signal_cosim(request).await {
            Err(CoreError::Config(message)) => message,
            other => panic!("{other:?}"),
        }
    };
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/gone.v', which does not exist in the workspace.";
    for (content, expected) in [
        ("sar.v\n", list.to_string()),
        ("sar.v\ngone.v\n", format!("{list} {missing}")),
    ] {
        workspace.write("rtl/design.f", content);
        for (own, chosen) in [
            (&["rtl/sar.v", "rtl/design.f"][..], &[][..]),
            (&["rtl/design.f"], &[]),
            // What the desktop app fills in.
            (&["rtl/sar.v", "rtl/design.f"], &["rtl/sar.v"]),
            (&["rtl/sar.v"], &["rtl/sar.v", "rtl/design.f"]),
            (&["rtl/sar.v"], &[" ./rtl/design.f"]),
            // Not twice.
            (&["rtl/sar.v", "rtl/design.f"], &["rtl/design.f"]),
        ] {
            let message = refused(own, chosen).await;
            assert_eq!(message, expected, "{own:?} {chosen:?}");
        }
    }
    let gone = refused(&["rtl/sar.v"], &["rtl/gone.f"]).await;
    let missing = "Source file is missing: 'rtl/gone.f' does not exist in the workspace.";
    assert!(gone.ends_with(missing), "{gone}");
    // Nothing is told about files outside of the workspace.
    let outside = refused(&["rtl/sar.v"], &["../design.f"]).await;
    assert!(!outside.contains("filelist"), "{outside}");
    assert!(!workspace.0.join("verilator.calls").exists());
}

#[tokio::test]
async fn there_is_one_at_a_time_and_it_can_be_cancelled() {
    let workspace = Workspace::new();
    let manager = Arc::new(workspace.manager());
    assert!(!manager.cancel_mixed_signal_cosim("p").await.cancelled);
    workspace.simulator_does("echo $$ > pid; sleep 60; touch survived");
    let (running, request) = (Arc::clone(&manager), workspace.request());
    let running = tokio::spawn(async move { running.run_mixed_signal_cosim(request).await });
    wait_for(workspace.0.join("pid")).await;

    let second = manager.run_mixed_signal_cosim(workspace.request()).await;
    assert!(matches!(second, Err(CoreError::Conflict(_))), "{second:?}");
    let clean = manager.clean_project("p".into(), true).await;
    assert!(matches!(clean, Err(CoreError::Conflict(_))), "{clean:?}");
    // Other projects have their own.
    assert!(!manager.cancel_mixed_signal_cosim("other").await.cancelled);

    assert!(manager.cancel_mixed_signal_cosim("p").await.cancelled);
    let cancelled = tokio::time::timeout(Duration::from_secs(10), running).await;
    let cancelled = cancelled.unwrap().unwrap();
    assert!(
        matches!(cancelled, Err(CoreError::Cancelled)),
        "{cancelled:?}"
    );
    // It may have to wait for somebody to ask how it ended.
    let state = std::fs::read_to_string(format!("/proc/{}/stat", workspace.read("pid").trim()));
    assert!(
        state.as_ref().map_or(true, |state| state.contains(") Z ")),
        "the simulator still runs: {state:?}"
    );
    // The next one may start.
    workspace.write("ana/tb.spice", CIRCUIT);
    let next = manager.run_mixed_signal_cosim(workspace.request()).await;
    assert!(next.unwrap().succeeded);
}

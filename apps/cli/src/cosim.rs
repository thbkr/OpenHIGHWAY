//! `openhighway cosim`: simulates RTL together with a circuit.

use clap::Args;
use openhighway_core::{
    BridgePinDirection, MixedSignalBridgePin, MixedSignalCosimRequest, MixedSignalCosimResult,
    ProjectManifest,
};
use openhighway_workspace::{analog_supply_v, read_project};
use std::path::PathBuf;
use std::process::ExitCode;

use crate::run::{INTERRUPTED, stop_requested};
use crate::verify::exit_code;
use crate::{Error, WorkspaceArgs, tools_of};

#[derive(Args)]
pub(crate) struct CosimArgs {
    /// Project file (.ohw, or .json of earlier versions)
    project: PathBuf,
    /// The circuit with its sources: a SPICE netlist, or a schematic of Xschem (.sch)
    analog: String,
    /// The module to simulate [default: the top module of the project]
    #[arg(long, value_name = "MODULE")]
    top: Option<String>,
    /// Verilog files [default: those of the project]. May be repeated
    #[arg(long = "source", value_name = "FILE")]
    sources: Vec<String>,
    /// Input of the module and the node that drives it, e.g. `comp=cmp_out` or `trim[4]=trim`. May be
    /// repeated
    #[arg(long = "input", value_name = "PORT[BITS]=NODE", value_parser = parse_input)]
    inputs: Vec<MixedSignalBridgePin>,
    /// Output of the module and the node that it drives, e.g. `dac_code[8]=dac`. May be repeated
    #[arg(long = "output", value_name = "PORT[BITS]=NODE", value_parser = parse_output)]
    outputs: Vec<MixedSignalBridgePin>,
    /// Supply in volts [default: that of the project, or else the nominal one of its PDK]
    #[arg(long, value_name = "V")]
    vdd: Option<f64>,
    /// Longest time step in nanoseconds
    #[arg(long, value_name = "NS", default_value_t = 1.0)]
    step: f64,
    /// End of the simulation in nanoseconds
    #[arg(long, value_name = "NS")]
    stop: f64,
    /// Corner of the devices, e.g. `ss_125c` [default: tt_25c]
    #[arg(long)]
    corner: Option<String>,
    #[command(flatten)]
    workspace: WorkspaceArgs,
    #[arg(long)]
    json: bool,
}

/// Parses `port=node` or `port[bits]=node`.
fn parse(text: &str, direction: BridgePinDirection) -> Result<MixedSignalBridgePin, String> {
    let (port, node) = text.split_once('=').ok_or("expected PORT=NODE")?;
    let (name, bit_width) = match port.split_once('[') {
        None => (port, 1),
        Some((name, bits)) => {
            let bits = bits.trim_end_matches(']').trim().parse();
            (name, bits.map_err(|_| "expected PORT[BITS]=NODE")?)
        }
    };
    Ok(MixedSignalBridgePin {
        name: name.trim().into(),
        analog_node: node.trim().into(),
        direction,
        bit_width,
        vdd_v: None,
    })
}

fn parse_input(text: &str) -> Result<MixedSignalBridgePin, String> {
    parse(text, BridgePinDirection::AnalogToDigital)
}

fn parse_output(text: &str) -> Result<MixedSignalBridgePin, String> {
    parse(text, BridgePinDirection::DigitalToAnalog)
}

/// The supply of the co-simulation that a project is set up for, as the desktop app runs it.
fn supply_v(project: &ProjectManifest) -> f64 {
    let setup = project.cosim_setup.as_ref();
    setup
        .and_then(|setup| setup.vdd_v)
        .unwrap_or_else(|| analog_supply_v(project))
}

pub(crate) async fn run(args: CosimArgs) -> Result<ExitCode, Error> {
    let project = read_project(&args.project)?;
    let request = MixedSignalCosimRequest {
        digital_top: args.top.unwrap_or_else(|| project.top_module.clone()),
        vdd_v: args.vdd.unwrap_or_else(|| supply_v(&project)),
        project,
        digital_sources: args.sources,
        analog_netlist: args.analog,
        bridges: args.inputs.into_iter().chain(args.outputs).collect(),
        v_il_v: None,
        v_ih_v: None,
        t_rise_ns: None,
        t_fall_ns: None,
        tran_step_ns: args.step,
        tran_stop_ns: args.stop,
        corner: args.corner,
    };
    let runs = tools_of(&request.project, args.workspace.root()?).await;
    // Dropping the work stops its processes.
    let result = tokio::select! {
        result = runs.run_mixed_signal_cosim(request) => result?,
        _ = stop_requested() => {
            runs.shutdown().await;
            return Ok(ExitCode::from(INTERRUPTED));
        }
    };
    match args.json {
        true => println!("{}", serde_json::to_string_pretty(&result)?),
        false => print!("{}", describe(&result)),
    }
    Ok(exit_code(result.succeeded))
}

fn describe(result: &MixedSignalCosimResult) -> String {
    let mut text = String::new();
    for warning in &result.warnings {
        text += &format!("Note: {warning}\n");
    }
    for (name, value) in &result.measurements {
        text += &format!("{name} = {value:e}\n");
    }
    if let Some(error) = &result.error {
        text += &format!("Failed: {error}\n");
    }
    if let Some(path) = &result.waveform_path {
        text += &format!(
            "Waveforms: {path} ({} digital, {} analog)\n",
            result.digital_signals.len(),
            result.analog_signals.len()
        );
    }
    if let Some(path) = &result.bridge_spice_path {
        text += &format!("Netlist: {path}\n");
    }
    text + &format!("Ended after {:.1} s\n", result.duration_ms as f64 / 1e3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridges_may_have_several_bits() {
        let pin = parse_output("dac_code[8]=dac").unwrap();
        assert_eq!((pin.name.as_str(), pin.bit_width), ("dac_code", 8));
        assert_eq!(pin.analog_node, "dac");
        assert_eq!(pin.direction, BridgePinDirection::DigitalToAnalog);
        assert_eq!(parse_input("comp=cmp_out").unwrap().bit_width, 1);
        assert!(parse_input("comp").is_err());
        assert!(parse_input("comp[x]=a").is_err());
    }

    #[test]
    fn the_supply_comes_from_the_project() {
        let mut project: ProjectManifest = serde_json::from_value(serde_json::json!({
            "id": "p", "name": "p", "domain": "mixed_signal", "pdk": "ihp-sg13g2",
            "backend_id": "orfs", "top_module": "adc", "source_files": [],
            "target": {"kind": "local", "tool_root": null}, "config": {}, "macros": [],
            "cosim_setup": {},
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        assert_eq!(supply_v(&project), 1.2);
        let analog = [("vdd_v".to_string(), serde_json::json!(1.5))];
        project
            .backend_configs
            .insert("spice".into(), analog.into());
        assert_eq!(supply_v(&project), 1.5);
        project.cosim_setup.as_mut().unwrap().vdd_v = Some(3.3);
        assert_eq!(supply_v(&project), 3.3);
    }
}

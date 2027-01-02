//! `openhighway analog`: signoff of analog layouts, and what comes after it.

use clap::{Subcommand, ValueEnum};
use openhighway_core::{
    AnalogPexRequest, AnalogPexResult, AnalogVerifyRequest, AnalogVerifyResult,
    PackageAnalogMacroRequest, PackageAnalogMacroResponse, PexMode,
};
use openhighway_workspace::read_project;
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::run::{INTERRUPTED, stop_requested};
use crate::verify::{describe_lvs, exit_code};
use crate::{Error, WorkspaceArgs, tools_of};

#[derive(Subcommand)]
pub(crate) enum AnalogCommands {
    /// Check the design rules of a layout with Magic, and compare it to its schematic with Netgen
    Verify {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Layout (.gds or .mag), relative to the project directory
        layout: String,
        /// Name of the circuit [default: the top module of the project]
        #[arg(long, value_name = "NAME")]
        cell: Option<String>,
        /// Schematic (.sch) or netlist (.spice) [default: found in the sources of the project]
        #[arg(long, value_name = "FILE")]
        schematic: Option<String>,
        /// Do not check the design rules
        #[arg(long, conflicts_with = "no_lvs")]
        no_drc: bool,
        /// Do not compare the layout to the schematic
        #[arg(long)]
        no_lvs: bool,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Extract a netlist with parasitics from a layout with Magic
    Pex {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Layout (.gds or .mag), relative to the project directory
        layout: String,
        /// Name of the circuit [default: the top module of the project]
        #[arg(long, value_name = "NAME")]
        cell: Option<String>,
        #[arg(long, value_enum, default_value = "c-only")]
        mode: Parasitics,
        /// Smallest capacitance in fF [default: 0.01]
        #[arg(long, value_name = "FF")]
        cthresh: Option<f64>,
        /// Smallest resistance in ohms [default: 10]
        #[arg(long, value_name = "OHM")]
        rthresh: Option<f64>,
        /// Where the netlist goes [default: the work directory of the project]
        #[arg(long, value_name = "FILE")]
        output: Option<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Make a hard macro (LEF, GDSII, Verilog stub, Liberty) of a layout for digital flows
    Package {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Layout (.gds or .mag), relative to the project directory
        layout: String,
        /// Name of the macro, and of its cell in a .gds [default: the top module of the project]
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Directory for the files [default: macros/<name> next to the project file]
        #[arg(long, value_name = "DIR")]
        output: Option<String>,
        /// Only keep wires away from those of the macro, instead of from all of its area
        #[arg(long)]
        no_obstructions: bool,
        /// Leakage power in mW [default: 0.1]
        #[arg(long, value_name = "MW")]
        leakage: Option<f64>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Parasitics {
    /// Capacitors
    COnly,
    /// Resistors and capacitors
    Rc,
}

pub(crate) async fn run(command: AnalogCommands) -> Result<ExitCode, Error> {
    match command {
        AnalogCommands::Verify {
            project,
            layout,
            cell,
            schematic,
            no_drc,
            no_lvs,
            workspace,
            json,
        } => {
            let request = AnalogVerifyRequest {
                project: read_project(&project)?,
                layout_path: layout,
                cell_name: cell,
                schematic_path: schematic,
                run_drc: !no_drc,
                run_lvs: !no_lvs,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            let result = tokio::select! {
                result = runs.run_analog_verify(request) => result?,
                _ = stop_requested() => {
                    runs.shutdown().await;
                    return Ok(ExitCode::from(INTERRUPTED));
                }
            };
            print(&result, json, describe_verification)?;
            Ok(exit_code(result.passed))
        }
        AnalogCommands::Pex {
            project,
            layout,
            cell,
            mode,
            cthresh,
            rthresh,
            output,
            workspace,
            json,
        } => {
            let request = AnalogPexRequest {
                project: read_project(&project)?,
                layout_path: layout,
                cell_name: cell,
                mode: match mode {
                    Parasitics::COnly => PexMode::COnly,
                    Parasitics::Rc => PexMode::Rc,
                },
                cthresh_ff: cthresh,
                rthresh_ohm: rthresh,
                output_path: output,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            let result = tokio::select! {
                result = runs.extract_analog_pex(request) => result?,
                _ = stop_requested() => {
                    runs.shutdown().await;
                    return Ok(ExitCode::from(INTERRUPTED));
                }
            };
            print(&result, json, describe_extraction)?;
            Ok(exit_code(result.supported))
        }
        AnalogCommands::Package {
            project,
            layout,
            name,
            output,
            no_obstructions,
            leakage,
            workspace,
            json,
        } => {
            let request = PackageAnalogMacroRequest {
                project: read_project(&project)?,
                layout_path: layout,
                macro_name: name,
                output_dir: output,
                pins: vec![],
                add_obstructions: !no_obstructions,
                leakage_power_mw: leakage,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            let result = tokio::select! {
                result = runs.package_analog_macro(request) => result?,
                _ = stop_requested() => {
                    runs.shutdown().await;
                    return Ok(ExitCode::from(INTERRUPTED));
                }
            };
            print(&result, json, describe_macro)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

pub(crate) fn print<T: Serialize>(
    result: &T,
    json: bool,
    describe: impl Fn(&T) -> String,
) -> Result<(), Error> {
    match json {
        true => println!("{}", serde_json::to_string_pretty(result)?),
        false => print!("{}", describe(result)),
    }
    Ok(())
}

fn describe_verification(result: &AnalogVerifyResult) -> String {
    let mut text = String::new();
    if let Some(drc) = &result.drc {
        for rule in &drc.rules {
            text += &format!("{:>6} x {}\n", rule.count, rule.rule);
        }
        text += &format!("DRC: {}\n", drc.detail);
        if let Some(path) = &drc.report_path {
            text += &format!("Report: {path}\n");
        }
    }
    if let Some(lvs) = &result.lvs {
        text += &describe_lvs(lvs);
    }
    if text.is_empty() {
        text = format!("{}\n", result.detail);
    }
    text
}

pub(crate) fn warnings(warnings: &[String]) -> String {
    let lines = warnings.iter().map(|text| format!("warning: {text}\n"));
    lines.collect()
}

fn describe_extraction(result: &AnalogPexResult) -> String {
    let mut text = warnings(&result.warnings);
    if result.supported {
        text += &format!(
            "{} capacitors, {} resistors: {}\n",
            result.parasitic_caps, result.parasitic_resistors, result.pex_netlist_path
        );
        if result.port_order_matched {
            text += "The ports are those of the schematic\n";
        }
    }
    text
}

fn describe_macro(result: &PackageAnalogMacroResponse) -> String {
    let mut text = warnings(&result.warnings);
    text += &format!(
        "{}: {} x {} um\n",
        result.macro_name, result.width_um, result.height_um
    );
    for path in [
        &result.lef_path,
        &result.gds_path,
        &result.blackbox_verilog_path,
        &result.lib_path,
    ] {
        text += &format!("  {path}\n");
    }
    text
}

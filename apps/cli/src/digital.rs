//! `openhighway digital`: what comes after the flow of a digital design.

use clap::Subcommand;
use openhighway_core::{
    DynamicPowerRequest, DynamicPowerResult, PackageDigitalMacroRequest,
    PackageDigitalMacroResponse, PowerBreakdown,
};
use openhighway_workspace::read_project;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::analog::{print, warnings};
use crate::run::{INTERRUPTED, stop_requested};
use crate::{Error, WorkspaceArgs, tools_of};

#[derive(Subcommand)]
pub(crate) enum DigitalCommands {
    /// Make a hard macro (LEF, GDSII, Verilog stub, Liberty) of a finished layout for larger chips
    Package {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Name of the macro [default: the top module of the project]
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Directory for the files [default: macros/<name> next to the project file]
        #[arg(long, value_name = "DIR")]
        output: Option<String>,
        /// Id of the run whose layout to take [default: the latest finished one]
        #[arg(long, value_name = "ID")]
        run: Option<String>,
        /// Do not write timing models (.lib)
        #[arg(long)]
        no_liberty: bool,
        /// Do not write a Verilog stub
        #[arg(long)]
        no_stub: bool,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Tell the power of the latest design while it does what a simulation did
    Power {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Switching activity of the simulation (.vcd or .saif)
        #[arg(long, value_name = "FILE")]
        activity: String,
        /// Path of the design in the simulation, such as tb/u_dut [default: found by its name or ports]
        #[arg(long, value_name = "PATH")]
        scope: Option<String>,
        /// Only look at a part of the simulation, in nanoseconds. Needs a .vcd file
        #[arg(long, value_name = "START,END", value_delimiter = ',', num_args = 1)]
        window: Vec<f64>,
        /// Also tell how much the supply voltage drops
        #[arg(long)]
        ir_drop: bool,
        /// Supply net for that [default: all of them]
        #[arg(long, value_name = "NET", requires = "ir_drop")]
        net: Option<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
}

pub(crate) async fn run(command: DigitalCommands) -> Result<ExitCode, Error> {
    match command {
        DigitalCommands::Package {
            project,
            name,
            output,
            run,
            no_liberty,
            no_stub,
            workspace,
            json,
        } => {
            let request = PackageDigitalMacroRequest {
                project: read_project(&project)?,
                macro_name: name,
                output_dir: output,
                run_id: run,
                generate_liberty: !no_liberty,
                include_blackbox_stub: !no_stub,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            let result = tokio::select! {
                result = runs.package_digital_macro(request) => result?,
                _ = stop_requested() => {
                    runs.shutdown().await;
                    return Ok(ExitCode::from(INTERRUPTED));
                }
            };
            print(&result, json, describe)?;
        }
        DigitalCommands::Power {
            project,
            activity,
            scope,
            window,
            ir_drop,
            net,
            workspace,
            json,
        } => {
            let time_window_ns = match window[..] {
                [] => None,
                [start, end] => Some([start, end]),
                _ => return Err("--window needs a start and an end, such as 100,500".into()),
            };
            let request = DynamicPowerRequest {
                project: read_project(&project)?,
                activity_path: activity,
                format: None,
                scope,
                time_window_ns,
                run_dynamic_ir_drop: ir_drop,
                supply_net: net,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            let result = tokio::select! {
                result = runs.run_dynamic_power(request) => result?,
                _ = stop_requested() => {
                    runs.shutdown().await;
                    return Ok(ExitCode::from(INTERRUPTED));
                }
            };
            print(&result, json, describe_power)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn describe_power(result: &DynamicPowerResult) -> String {
    let mut text = warnings(&result.warnings);
    let stage = result.stage.as_deref().unwrap_or("?");
    let scope = result.scope.as_deref().unwrap_or("?");
    text += &format!("Result of '{stage}', scope {scope}");
    if let (Some(annotated), Some(total)) = (result.annotated_nets, result.total_nets) {
        let percent = result.toggle_coverage_pct.unwrap_or_default();
        text += &format!(", activity for {annotated} of {total} nets ({percent}%)");
    }
    if let Some([start, end]) = result.time_window_ns {
        text += &format!(" from {start} to {end} ns");
    }
    text += "\n                      internal   switching     leakage       total\n";
    let mut line = |name: &str, power: &PowerBreakdown| {
        let values = [
            power.internal_mw,
            power.switching_mw,
            power.leakage_mw,
            power.total_mw,
        ];
        text += &format!("{name:<18}");
        for value in values {
            let value = value.map_or("?".into(), |mw| format!("{mw:.6}"));
            text += &format!("{value:>12}");
        }
        text += " mW\n";
    };
    line("With the activity", &result.dynamic_power);
    if let Some(power) = &result.static_power {
        line("Without it", power);
    }
    for net in &result.dynamic_ir_drop {
        text += &format!("IR drop of {}: {} mV", net.net_name, net.worst_drop_mv);
        // Unknown for a ground net alone.
        if let Some(percent) = net.drop_pct {
            text += &format!(" ({percent}% of the supply)");
        }
        text += "\n";
    }
    if let Some(path) = &result.report_path {
        text += &format!("  {path}\n");
    }
    text
}

fn describe(result: &PackageDigitalMacroResponse) -> String {
    let mut text = warnings(&result.warnings);
    text += &format!(
        "{}: {} x {} um, {} pins\n",
        result.macro_name, result.width_um, result.height_um, result.pin_count
    );
    let stub = Some(&result.blackbox_verilog_path).filter(|path| !path.is_empty());
    let files = [&result.lef_path, &result.gds_path].into_iter();
    for path in files.chain(stub).chain(&result.lib_paths) {
        text += &format!("  {path}\n");
    }
    text
}

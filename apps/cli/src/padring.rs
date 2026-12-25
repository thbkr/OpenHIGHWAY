//! `openhighway padring`: checks and generates the I/O padring of a chip.

use clap::Args;
use openhighway_core::{
    DiagnosticSeverity, PadringGenerateRequest, PadringGenerateResponse, PadringPlan,
};
use openhighway_viz_core::generate_padring;
use openhighway_workspace::{Workspace, read_project};
use std::path::PathBuf;
use std::process::ExitCode;

use crate::verify::exit_code;
use crate::{Error, WorkspaceArgs};

#[derive(Args)]
pub(crate) struct PadringArgs {
    /// Project file (.ohw, or .json of earlier versions)
    project: PathBuf,
    /// JSON file with the padring [default: that of the project]
    #[arg(long, value_name = "FILE")]
    plan: Option<PathBuf>,
    /// Directory for the files, relative to the project directory [default: padring]
    #[arg(long, value_name = "DIR")]
    output: Option<String>,
    /// Only check the padring, and write nothing
    #[arg(long)]
    check: bool,
    #[command(flatten)]
    workspace: WorkspaceArgs,
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: PadringArgs) -> Result<ExitCode, Error> {
    let padring: Option<PadringPlan> = match &args.plan {
        Some(path) => Some(serde_json::from_slice(&std::fs::read(path)?)?),
        None => None,
    };
    let request = PadringGenerateRequest {
        project: read_project(&args.project)?,
        padring,
        output_dir: args.output,
        write_files: !args.check,
    };
    let workspace = Workspace::open(&args.workspace.root()?)?;
    let response = generate_padring(&workspace, &request)?;
    match args.json {
        true => println!("{}", serde_json::to_string_pretty(&response)?),
        false => print!("{}", describe(&response, request.write_files)),
    }
    Ok(exit_code(response.valid))
}

fn describe(response: &PadringGenerateResponse, write: bool) -> String {
    let mut text = String::new();
    for issue in &response.issues {
        let severity = match issue.severity {
            DiagnosticSeverity::Error => "error",
            DiagnosticSeverity::Warning => "warning",
            DiagnosticSeverity::Info => "note",
        };
        text += &format!("{severity}: {} [{}]\n", issue.message, issue.code);
    }
    let [left, bottom, right, top] = response.core_bounds_um;
    text += &format!(
        "{} pads around a core from ({left}, {bottom}) to ({right}, {top}) µm\n",
        response.pad_count
    );
    if response.valid && write {
        for path in response.files.keys() {
            text += &format!("Written: {path}\n");
        }
    }
    text
}

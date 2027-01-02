//! `openhighway path-schematic`: the critical paths cell by cell.

use clap::Args;
use openhighway_core::{PathSchematicsRequest, PathSchematicsResponse, TimingPathSchematic};
use openhighway_reports::path_schematics;
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::read_project;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::review::{notes, print};
use crate::{Error, WorkspaceArgs};

#[derive(Args)]
pub(crate) struct PathSchematicArgs {
    /// Project file (.ohw, or .json of earlier versions)
    project: PathBuf,
    /// Id of an earlier run [default: the latest results]
    #[arg(long, value_name = "ID")]
    run_id: Option<String>,
    /// Paths to show, at most 30. A third of them are for hold
    #[arg(long, value_name = "N", default_value_t = 12)]
    max_paths: usize,
    #[command(flatten)]
    workspace: WorkspaceArgs,
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: PathSchematicArgs) -> Result<ExitCode, Error> {
    let project = read_project(&args.project)?;
    let root = args.workspace.root()?;
    let request = PathSchematicsRequest {
        project_id: project.id,
        run_id: args.run_id,
        max_paths: Some(args.max_paths),
    };
    let response = path_schematics(&root, &LayoutStore::new(root.clone()), &request)?;
    print(&response, args.json, describe)?;
    Ok(ExitCode::SUCCESS)
}

fn describe(response: &PathSchematicsResponse) -> String {
    let paths: Vec<String> = response.paths.iter().map(describe_path).collect();
    let mut text = paths.join("\n");
    if response.paths.is_empty() {
        text += "No critical paths\n";
    }
    text + &notes(&response.warnings)
}

fn describe_path(path: &TimingPathSchematic) -> String {
    let mut text = format!(
        "{}: slack {:.3} ns, {} -> {}\n",
        path.path_id, path.slack_ns, path.startpoint, path.endpoint
    );
    if path.nodes.is_empty() {
        return text;
    }
    text += &format!(
        "  {:.3} ns in {} cells and ports, {} logic levels. Bottlenecks have a *\n",
        path.data_path_delay_ns,
        path.nodes.len(),
        path.logic_levels
    );
    text += "      Wire     Cell  Arrival  Share  Name\n";
    for node in &path.nodes {
        let source = node.rtl_file.as_ref().zip(node.rtl_line);
        let source = source.map(|(file, line)| format!(", {file}:{line}"));
        text += &format!(
            "{} {:>8.3} {:>8.3} {:>8.3} {:>5.1}%  {} ({}){}\n",
            if node.is_bottleneck { '*' } else { ' ' },
            node.net_delay_ns,
            node.cell_delay_ns,
            node.arrival_ns,
            node.delay_share_pct,
            node.instance_name,
            node.cell_type,
            source.unwrap_or_default()
        );
    }
    text
}

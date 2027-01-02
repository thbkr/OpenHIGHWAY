//! `openhighway slurm`: shows the queue of a Slurm cluster, or cancels a job.

use clap::Args;
use openhighway_core::{
    ExecutionTargetConfig, SlurmCancelRequest, SlurmClusterStatus, SlurmStatusRequest,
};
use openhighway_workspace::read_project;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::run::{INTERRUPTED, stop_requested};
use crate::verify::exit_code;
use crate::{Error, WorkspaceArgs, run_manager};

#[derive(Args)]
pub(crate) struct SlurmArgs {
    /// Project file whose lab server is asked [default: this computer]
    project: Option<PathBuf>,
    /// Show the jobs of all users
    #[arg(long)]
    all: bool,
    /// Cancel this job instead
    #[arg(long, value_name = "JOB_ID", conflicts_with = "all")]
    cancel: Option<String>,
    #[arg(long)]
    json: bool,
}

pub(crate) async fn run(args: SlurmArgs) -> Result<ExitCode, Error> {
    let target = match &args.project {
        Some(path) => read_project(path)?.target,
        None => ExecutionTargetConfig::Local { tool_root: None },
    };
    let runs = run_manager(WorkspaceArgs { dir: None }.root()?);
    // Dropping the work stops its processes.
    tokio::select! {
        result = answer(&runs, target, &args) => result,
        _ = stop_requested() => {
            runs.shutdown().await;
            Ok(ExitCode::from(INTERRUPTED))
        }
    }
}

async fn answer(
    runs: &openhighway_executor::RunManager,
    target: ExecutionTargetConfig,
    args: &SlurmArgs,
) -> Result<ExitCode, Error> {
    if let Some(job_id) = args.cancel.clone() {
        let request = SlurmCancelRequest { target, job_id };
        let response = runs.cancel_slurm_job(request).await?;
        match args.json {
            true => println!("{}", serde_json::to_string_pretty(&response)?),
            false => println!("{}", response.detail),
        }
        return Ok(exit_code(response.cancelled));
    }
    let user_only = !args.all;
    let request = SlurmStatusRequest { target, user_only };
    let status = runs.slurm_status(request).await;
    match args.json {
        true => println!("{}", serde_json::to_string_pretty(&status)?),
        false => print!("{}", describe(&status)),
    }
    Ok(exit_code(status.available))
}

fn describe(status: &SlurmClusterStatus) -> String {
    let mut text = match &status.cluster_name {
        Some(cluster) => format!("{cluster} ({}): {}\n", status.host, status.detail),
        None => format!("{}: {}\n", status.host, status.detail),
    };
    let mut rows = Vec::new();
    for partition in &status.partitions {
        rows.push([
            partition.name.clone(),
            partition.state.clone(),
            format!("{}/{}", partition.nodes_idle, partition.nodes_total),
            format!("{}/{}", partition.cpus_idle, partition.cpus_total),
            partition.max_time.clone().unwrap_or_default(),
        ]);
    }
    let titles = ["PARTITION", "STATE", "IDLE NODES", "IDLE CPUS", "MAX TIME"];
    text += &table(titles, rows);
    let mut rows = Vec::new();
    for job in &status.jobs {
        rows.push([
            job.job_id.clone(),
            job.name.clone(),
            job.user.clone(),
            job.partition.clone(),
            job.state.clone(),
            job.elapsed.clone(),
            format!("{}/{}", job.nodes, job.cpus),
            job.reason_or_nodelist.clone(),
        ]);
    }
    let titles = [
        "JOB",
        "NAME",
        "USER",
        "PARTITION",
        "STATE",
        "ELAPSED",
        "NODES/CPUS",
        "NODES OR REASON",
    ];
    text + &table(titles, rows)
}

/// Columns as wide as their longest text. Nothing without rows.
fn table<const N: usize>(titles: [&str; N], rows: Vec<[String; N]>) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut widths = titles.map(str::len);
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = cell.chars().count().max(*width);
        }
    }
    let mut text = String::from("\n");
    for row in std::iter::once(titles.map(String::from)).chain(rows) {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(widths) {
            line += &format!("{cell:width$}  ");
        }
        text += line.trim_end();
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_have_aligned_columns() {
        let rows = vec![["1".into(), "long name".into()], ["22".into(), "".into()]];
        assert_eq!(
            table(["ID", "NAME"], rows),
            "\nID  NAME\n1   long name\n22\n"
        );
        assert_eq!(table(["ID"], vec![]), "");
    }
}

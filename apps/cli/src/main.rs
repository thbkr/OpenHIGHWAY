use clap::{Parser, Subcommand};
use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::ProjectManifest;
use openhighway_executor::{RunManager, default_workspace_root};
use openhighway_hw_probe::{DevicePreference, probe_hardware};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

mod run;

#[derive(Parser)]
#[command(
    name = "openhighway",
    about = "OpenHIGHWAY headless CLI — inspect hardware and backends, plan and run flows"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Detect host dGPU / iGPU / CPU profile
    Hw {
        #[arg(long)]
        force_cpu: bool,
    },
    /// List registered EDA backend adapters
    Backends,
    /// Print the declarative JSON config schema for a backend
    Schema {
        #[arg(default_value = "orfs")]
        backend: String,
    },
    /// Print the tool configuration generated for a project
    Config {
        /// Project manifest (JSON)
        project: PathBuf,
    },
    /// Print the flow graph of a project
    Plan {
        /// Project manifest (JSON)
        project: PathBuf,
    },
    /// Run the flow of a project. Ctrl-C cancels it
    Run {
        /// Project manifest (JSON)
        project: PathBuf,
        /// Only run this node and the ones it depends on
        #[arg(long, value_name = "NODE")]
        to: Option<String>,
        /// Project directory that source paths refer to [default: $OPENHIGHWAY_WORKSPACE, or the
        /// current directory]
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
        /// Print every event as a line of JSON, as sent by the server
        #[arg(long)]
        json: bool,
    },
}

type Error = Box<dyn std::error::Error>;

fn read_project(path: &Path) -> Result<ProjectManifest, Error> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?)
}

fn run_manager(workspace: PathBuf) -> RunManager {
    RunManager::new(
        workspace,
        [
            Arc::new(OrfsBackend::new()) as _,
            Arc::new(LibreLaneBackend::new()) as _,
            Arc::new(SpiceBackend::new()) as _,
        ],
    )
}

#[tokio::main]
async fn main() -> ExitCode {
    match execute(Cli::parse().command).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn execute(command: Commands) -> Result<ExitCode, Error> {
    let backends = run_manager(PathBuf::new());
    match command {
        Commands::Hw { force_cpu } => {
            let pref = if force_cpu {
                DevicePreference::ForceCpu
            } else {
                DevicePreference::Auto
            };
            let profile = probe_hardware(pref);
            println!("{}", serde_json::to_string_pretty(&profile)?);
        }
        Commands::Backends => {
            let infos: Vec<_> = backends.backends().map(|b| b.info()).collect();
            println!("{}", serde_json::to_string_pretty(&infos)?);
        }
        Commands::Schema { backend } => {
            let schema = backends.backend(&backend)?.config_schema();
            println!("{}", serde_json::to_string_pretty(&schema)?);
        }
        Commands::Config { project } => {
            let project = read_project(&project)?;
            let backend = backends.backend(&project.backend_id)?;
            for (name, content) in backend.generate_config(&project)?.files {
                println!("==> {name} <==\n{content}");
            }
        }
        Commands::Plan { project } => {
            let project = read_project(&project)?;
            let backend = backends.backend(&project.backend_id)?;
            let graph = backend.build_flow_graph(&project)?;
            println!("{}", serde_json::to_string_pretty(&graph)?);
        }
        Commands::Run {
            project,
            to,
            workspace,
            json,
        } => {
            let project = read_project(&project)?;
            let workspace = match workspace {
                Some(dir) => dir,
                None => default_workspace_root()?,
            };
            // Absolute, because tools are started in other directories.
            let runs = run_manager(std::path::absolute(workspace)?);
            return run::run(&runs, project, to, json).await;
        }
    }
    Ok(ExitCode::SUCCESS)
}

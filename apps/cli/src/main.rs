use clap::{Parser, Subcommand};
use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::FlowBackend;
use openhighway_hw_probe::{probe_hardware, DevicePreference};

#[derive(Parser)]
#[command(
    name = "openhighway",
    about = "OpenHIGHWAY headless CLI — inspect hardware, backends, and DAG flow plans"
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
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let backends: Vec<Box<dyn FlowBackend>> = vec![
        Box::new(OrfsBackend::new()),
        Box::new(LibreLaneBackend::new()),
        Box::new(SpiceBackend::new()),
    ];

    match cli.command {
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
            let infos: Vec<_> = backends.iter().map(|b| b.info()).collect();
            println!("{}", serde_json::to_string_pretty(&infos)?);
        }
        Commands::Schema { backend } => {
            let found = backends
                .iter()
                .find(|b| b.info().id == backend)
                .ok_or_else(|| format!("unknown backend '{}'", backend))?;
            println!("{}", serde_json::to_string_pretty(&found.config_schema())?);
        }
    }

    Ok(())
}

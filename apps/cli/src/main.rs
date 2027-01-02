use clap::{ArgMatches, Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::{
    CdcAuditRequest, DiagnosticSeverity, ExecutionTargetConfig, FlowResumeOptions,
    LayoutInspectRequest, LecRequest, LecTargetStage, PreflightRequest, ProjectManifest,
    QuickFixAction, RegressionRequest, RegressionTestItem, RtlLintRequest, RtlScanRequest,
    RtlSimRequest, RtlSimulator, RunLvsRequest, SdcAuditRequest, SimBuildProfile, SimMode,
    SweepAxis, SweepRequest, TapeoutExportRequest, TrrReportRequest,
};
use openhighway_executor::{
    RunManager, default_workspace_root, remove_orphaned_containers, remove_own_containers,
};
use openhighway_hw_probe::{DevicePreference, probe_hardware};
use openhighway_reports::run_report;
use openhighway_rtl::scan;
use openhighway_waveform::WaveformStore;
use openhighway_workspace::{Workspace, read_project};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

mod analog;
mod autotune;
mod cosim;
mod diff;
mod digital;
mod layout3d;
mod padring;
mod review;
mod run;
mod schematic;
mod signoff;
mod sim;
mod slurm;
mod sweep;
mod verify;

#[derive(Parser)]
#[command(
    name = "openhighway",
    version,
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
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
    },
    /// Print the flow graph of a project
    Plan {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
    },
    /// Run the flow of a project. Ctrl-C cancels it
    Run {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Only run this node and the ones it depends on
        #[arg(long, value_name = "NODE")]
        to: Option<String>,
        /// Start from this stage, with the results that an earlier run left for it
        #[arg(long, value_name = "NODE")]
        from: Option<String>,
        /// File with Tcl commands for OpenROAD that change these results first
        #[arg(long, value_name = "FILE", requires = "from")]
        eco_tcl: Option<PathBuf>,
        /// Constraints that replace those of these results, relative to the workspace
        #[arg(long, value_name = "FILE", requires = "from")]
        eco_sdc: Option<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        /// Print every event as a line of JSON, as sent by the server
        #[arg(long)]
        json: bool,
    },
    /// Run the flow of a project for every combination of config values. Ctrl-C cancels it
    Sweep {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Setting and its values, e.g. `clock_period_ns=5,6,7`. May be repeated
        #[arg(long = "axis", value_name = "KEY=VALUES", required = true, value_parser = sweep::parse_axis)]
        axes: Vec<SweepAxis>,
        /// Runs at the same time [default: 2]
        #[arg(long, value_name = "N")]
        parallel: Option<usize>,
        /// Only run this node and the ones it depends on
        #[arg(long, value_name = "NODE")]
        to: Option<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        /// Print every event as a line of JSON, as sent by the server
        #[arg(long)]
        json: bool,
    },
    /// Simulate a Verilog testbench with the sources of a project
    Sim {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Testbench, relative to the project directory
        testbench: String,
        /// Module to simulate. Found automatically if it is not given
        #[arg(long, value_name = "MODULE")]
        top: Option<String>,
        #[arg(long, value_enum, default_value_t = Simulator::Auto)]
        simulator: Simulator,
        /// More source files
        #[arg(long = "source", value_name = "FILE")]
        extra_sources: Vec<String>,
        /// Argument for the testbench, e.g. `+DUMP_VCD` or `+N_CYCLES=1000`. May be repeated
        #[arg(long = "plusarg", value_name = "+NAME[=VALUE]")]
        plusargs: Vec<String>,
        /// What stands in for the design: its RTL, or a netlist that the flow made of it
        #[arg(long, value_enum, default_value = "rtl")]
        mode: Mode,
        /// What Verilator optimizes for
        #[arg(long, value_enum, default_value = "fast-debug")]
        profile: Profile,
        /// Compile everything again, even if nothing has changed
        #[arg(long)]
        clean: bool,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Check the RTL of a project with Verilator, or with Icarus Verilog if there is none
    Lint {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Files to check instead of those of the project, relative to the project directory
        files: Vec<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Compare the final layout of a project to its netlist with Magic and Netgen
    ///
    /// With --gds or --netlist, the report is <top module>_custom_lvs.rpt, and the result says nothing about
    /// the latest run: its own LVS result and the tapeout package stay as they are.
    Lvs {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Layout (.gds) [default: the one of the latest run]
        #[arg(long, value_name = "FILE")]
        gds: Option<String>,
        /// Netlist (.v) [default: the one of the latest run, with its supply]
        #[arg(long, value_name = "FILE")]
        netlist: Option<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Prove with EQY or Yosys that a netlist of a project does the same as its RTL
    Lec {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Which netlist to compare
        #[arg(long, value_enum, default_value = "post-synth")]
        stage: Stage,
        /// Netlist (.v) [default: the one of the latest run]
        #[arg(long, value_name = "FILE")]
        netlist: Option<String>,
        /// Also compare what is inside of the project's macros, if both the RTL and the netlist have that
        #[arg(long)]
        open_macros: bool,
        /// Do not read from the log of the synthesis how it has coded state machines
        #[arg(long)]
        no_guidance: bool,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Run many testbenches, several at the same time, and measure what they cover of the RTL
    Regress {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Testbenches [default: the saved simulation profiles, or all testbenches among the
        /// simulation files]
        testbenches: Vec<String>,
        #[arg(long, value_enum, default_value_t = Simulator::Auto)]
        simulator: Simulator,
        /// Measure the coverage of lines and toggles, which needs Verilator
        #[arg(long)]
        coverage: bool,
        /// How many tests run at the same time, from 1 to 16 [default: 2]
        #[arg(long, value_name = "N")]
        parallel: Option<u32>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Pack the final layout of a project into a .zip file with netlists, reports, checksums and a
    /// checklist. Fails if a check has failed, but the file is written all the same
    Tapeout {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// The package (.zip) [default: outputs/<top module>_tapeout_<time>.zip]
        #[arg(long, value_name = "FILE")]
        output: Option<String>,
        /// Leave out the netlists, delays and parasitics
        #[arg(long)]
        no_netlists: bool,
        /// Leave out the reports
        #[arg(long)]
        no_reports: bool,
        /// Add the RTL, the constraints and the settings
        #[arg(long)]
        sources: bool,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Write a report for the review before a tapeout: one .html file with the checklist, a picture of
    /// the layout, all results and audits. Fails if a check has failed, but the file is written all
    /// the same
    Trr {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// The report (.html) [default: outputs/<project>/<top module>_trr_<time>.html]
        #[arg(long, value_name = "FILE")]
        output: Option<String>,
        /// Leave out the picture of the layout
        #[arg(long)]
        no_snapshot: bool,
        /// Leave out the audit of clock and reset domains
        #[arg(long)]
        no_cdc: bool,
        /// Leave out the audit of the constraints
        #[arg(long)]
        no_sdc: bool,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Find signals that go from one clock or reset domain to another without a synchronizer
    Cdc {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Find ports and clocks that the timing constraints (.sdc) of a project have forgotten
    Sdc {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// List the violations, critical paths and heatmaps of the latest layout of a project
    Overlays {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Show the critical paths of a project cell by cell: how long each one takes, and which line of the RTL it
    /// comes from
    PathSchematic(schematic::PathSchematicArgs),
    /// Compare two runs of a project: metrics, corners, critical paths and settings. Tells which differences are
    /// within the noise of the seeds (95% interval), if at least three runs have only other seeds. Five or more make
    /// it narrower
    Diff(diff::DiffArgs),
    /// Tell what is at a point of a layout
    Inspect {
        /// Layout (.gds, .gds.gz, .oas, .oas.gz or .def), relative to the project directory
        layout: String,
        /// In micrometers
        #[arg(allow_negative_numbers = true)]
        x: f64,
        /// In micrometers
        #[arg(allow_negative_numbers = true)]
        y: f64,
        /// Also look this far around the point, in micrometers
        #[arg(long, value_name = "UM")]
        radius: Option<f64>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Draw a layout in three dimensions as a picture
    Layout3d(layout3d::Layout3dArgs),
    /// List vias that are stacked on top of each other, and those that depend on a single cut
    ViaPillars(layout3d::ViaPillarArgs),
    /// Simulate RTL together with a circuit, with Verilator and ngspice. Ctrl-C cancels it
    Cosim(cosim::CosimArgs),
    /// Check the I/O padring of a chip, and generate its Verilog wrapper, the script that places it, and
    /// a map of the pads
    Padring(padring::PadringArgs),
    /// Look for better settings of a flow, one run after the other
    Autotune(autotune::AutoTuneArgs),
    /// Show the queue of a Slurm cluster, or cancel a job
    Slurm(slurm::SlurmArgs),
    /// Check, extract and package the layouts of analog circuits
    #[command(subcommand)]
    Analog(analog::AnalogCommands),
    /// Package the layouts of finished digital blocks, and analyze their power
    #[command(subcommand)]
    Digital(digital::DigitalCommands),
    /// Sort the RTL files of a directory into design and testbench, and find the top module. Prints JSON
    Scan {
        /// Files or directories, relative to the project directory. All of it if there are none
        paths: Vec<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
    },
    /// Check a project for mistakes, and whether its execution target has the tools, without starting a run
    Check {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
    /// Print the critical paths, power and module areas of the latest results of a project as JSON
    Report {
        /// Project file (.ohw, or .json of earlier versions)
        project: PathBuf,
        /// Id of an earlier run whose report to print, if it was kept
        #[arg(long)]
        run: Option<String>,
        #[command(flatten)]
        workspace: WorkspaceArgs,
    },
    /// List the signals of a .vcd, .fst, .raw or .csv file
    Waves {
        /// Path relative to the project directory, or `demo_waveform`
        waveform: String,
        #[command(flatten)]
        workspace: WorkspaceArgs,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
struct WorkspaceArgs {
    /// Project directory that source paths refer to [default: $OPENHIGHWAY_WORKSPACE, or the
    /// current directory]
    #[arg(long = "workspace", value_name = "DIR")]
    dir: Option<PathBuf>,
}

impl WorkspaceArgs {
    fn root(self) -> std::io::Result<PathBuf> {
        let dir = match self.dir {
            Some(dir) => dir,
            None => default_workspace_root()?,
        };
        // Absolute, because tools are started in other directories.
        std::path::absolute(dir)
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Simulator {
    Auto,
    Iverilog,
    Verilator,
}

impl From<Simulator> for RtlSimulator {
    fn from(simulator: Simulator) -> Self {
        match simulator {
            Simulator::Auto => Self::Auto,
            Simulator::Iverilog => Self::Iverilog,
            Simulator::Verilator => Self::Verilator,
        }
    }
}

/// After which part of the flow a netlist was written.
#[derive(Clone, Copy, ValueEnum)]
enum Stage {
    PostSynth,
    PostPnr,
}

/// What stands in for the design.
#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Rtl,
    /// Netlist after synthesis
    PostSynth,
    /// Netlist after place and route
    PostPnr,
}

#[derive(Clone, Copy, ValueEnum)]
enum Profile {
    /// Compiles quickly
    FastDebug,
    /// Runs quickly
    FastRun,
}

type Error = Box<dyn std::error::Error>;

/// How long Docker may take to remove what is left of earlier commands. The next command goes on with it.
const CLEAN_UP_TIMEOUT: Duration = Duration::from_secs(20);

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

/// For commands that run the tools of a project. If those are in containers, the ones that commands or
/// applications have left behind when they were killed are removed first, because they still use the processor
/// and the memory. Those of others that run are left alone.
async fn tools_of(project: &ProjectManifest, workspace: PathBuf) -> RunManager {
    if let ExecutionTargetConfig::Docker { .. } = project.target {
        // Whatever is wrong with Docker, the command itself explains it.
        let removed = tokio::time::timeout(CLEAN_UP_TIMEOUT, remove_orphaned_containers()).await;
        if let Ok(Ok(count @ 1..)) = removed {
            eprintln!("Removed containers of earlier commands that were killed: {count}");
        }
    }
    run_manager(workspace)
}

/// Whether a command was given `--json`, whichever of them it is.
fn wants_json(arguments: &ArgMatches) -> bool {
    let is_set = |command: &ArgMatches| {
        let json = command.try_get_one::<bool>("json");
        json.is_ok_and(|json| json == Some(&true))
    };
    let command = arguments.subcommand();
    command.is_some_and(|(_, command)| is_set(command) || wants_json(command))
}

/// Tells why a command was not possible. With `--json`, scripts read the standard output, so they find it there. It is
/// a single line, because some commands print one for every event.
fn explain(error: &Error, json: bool) {
    let text = error.to_string();
    match json {
        true => println!("{{\"error\": {}}}", serde_json::Value::from(text)),
        false => eprintln!("error: {text}"),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&arguments).unwrap_or_else(|e| e.exit());
    let code = match execute(cli.command).await {
        Ok(code) => code,
        Err(e) => {
            explain(&e, wants_json(&arguments));
            ExitCode::FAILURE
        }
    };
    // Otherwise the next command would take them for those of a command that was killed. Docker goes on with it if
    // nobody wants to wait.
    tokio::select! {
        () = remove_own_containers() => {}
        () = run::stop_requested() => {}
    }
    code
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
        Commands::Scan { paths, workspace } => {
            let workspace = Workspace::open(&workspace.root()?)?;
            let report = scan(&workspace, &RtlScanRequest { paths })?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::Check {
            project,
            workspace,
            json,
        } => {
            let project = read_project(&project)?;
            let root = workspace.root()?;
            let workspace = Workspace::open(&root)?;
            let runs = tools_of(&project, root).await;
            let response = runs
                .preflight(workspace, PreflightRequest { project })
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&response)?);
                return Ok(verify::exit_code(response.ready));
            }
            for issue in &response.issues {
                let severity = match issue.severity {
                    DiagnosticSeverity::Error => "error",
                    DiagnosticSeverity::Warning => "warning",
                    DiagnosticSeverity::Info => "info",
                };
                println!("{severity}: {}: {}", issue.title, issue.detail);
                let fix = issue.quick_fix.as_ref().map(|fix| &fix.action);
                if let Some(QuickFixAction::RunCommandHint { command }) = fix {
                    println!("Command: {command}");
                }
            }
            if !response.ready {
                return Ok(ExitCode::FAILURE);
            }
            println!("Ready to run");
        }
        Commands::Report {
            project,
            run,
            workspace,
        } => {
            let project = read_project(&project)?;
            let report = run_report(&workspace.root()?, &project.id, run.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&report)?);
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
            from,
            eco_tcl,
            eco_sdc,
            workspace,
            json,
        } => {
            let project = read_project(&project)?;
            let root = workspace.root()?;
            let read = |file: PathBuf| {
                let text = std::fs::read_to_string(&file);
                text.map_err(|e| format!("cannot read {}: {e}", file.display()))
            };
            let resume = FlowResumeOptions {
                from_node_id: from,
                eco_tcl: eco_tcl.map(read).transpose()?,
                eco_sdc_path: eco_sdc,
            };
            run::require_inputs(&project, &resume, &root)?;
            let runs = tools_of(&project, root.clone()).await;
            return run::run(&runs, project, to, resume, &root, json).await;
        }
        Commands::Sweep {
            project,
            axes,
            parallel,
            to,
            workspace,
            json,
        } => {
            let request = SweepRequest {
                project: read_project(&project)?,
                name: String::new(),
                axes,
                max_parallel: parallel,
                target_node_id: to,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            return sweep::run(&runs, request, json).await;
        }
        Commands::Sim {
            project,
            testbench,
            top,
            simulator,
            extra_sources,
            plusargs,
            mode,
            profile,
            clean,
            workspace,
            json,
        } => {
            let request = RtlSimRequest {
                project: read_project(&project)?,
                testbench_file: testbench,
                top_module: top,
                simulator: simulator.into(),
                extra_sources,
                plusargs,
                source_files_override: None,
                sim_mode: match mode {
                    Mode::Rtl => SimMode::Rtl,
                    Mode::PostSynth => SimMode::PostSynth,
                    Mode::PostPnr => SimMode::PostPnr,
                },
                build_profile: match profile {
                    Profile::FastDebug => SimBuildProfile::FastDebug,
                    Profile::FastRun => SimBuildProfile::FastRun,
                },
                clean_build: clean,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            return sim::simulate(&runs, request, json).await;
        }
        Commands::Lint {
            project,
            files,
            workspace,
            json,
        } => {
            let project = read_project(&project)?;
            let request = RtlLintRequest { project, files };
            let runs = tools_of(&request.project, workspace.root()?).await;
            return verify::lint(&runs, request, json).await;
        }
        Commands::Lvs {
            project,
            gds,
            netlist,
            workspace,
            json,
        } => {
            let request = RunLvsRequest {
                project: read_project(&project)?,
                gds_path: gds,
                netlist_path: netlist,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            return verify::lvs(&runs, request, json).await;
        }
        Commands::Lec {
            project,
            stage,
            netlist,
            open_macros,
            no_guidance,
            workspace,
            json,
        } => {
            let request = LecRequest {
                project: read_project(&project)?,
                target_stage: match stage {
                    Stage::PostSynth => LecTargetStage::PostSynth,
                    Stage::PostPnr => LecTargetStage::PostPnr,
                },
                netlist_path: netlist,
                hierarchical_blackbox: open_macros.then_some(false),
                use_svf_guidance: no_guidance.then_some(false),
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            return signoff::lec(&runs, request, json).await;
        }
        Commands::Regress {
            project,
            testbenches,
            simulator,
            coverage,
            parallel,
            workspace,
            json,
        } => {
            let tests = testbenches
                .into_iter()
                .map(|testbench_file| RegressionTestItem {
                    testbench_file,
                    top_module: None,
                    simulator: simulator.into(),
                    sim_mode: SimMode::Rtl,
                    plusargs: vec![],
                    source_files_override: None,
                    extra_sources: vec![],
                });
            let request = RegressionRequest {
                project: read_project(&project)?,
                tests: tests.collect(),
                collect_coverage: coverage,
                max_parallel: parallel,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            return signoff::regress(&runs, request, json).await;
        }
        Commands::Tapeout {
            project,
            output,
            no_netlists,
            no_reports,
            sources,
            workspace,
            json,
        } => {
            let request = TapeoutExportRequest {
                project: read_project(&project)?,
                output_path: output,
                include_netlists: !no_netlists,
                include_reports: !no_reports,
                include_sources: sources,
            };
            let runs = tools_of(&request.project, workspace.root()?).await;
            return signoff::tapeout(&runs, request, json).await;
        }
        Commands::Trr {
            project,
            output,
            no_snapshot,
            no_cdc,
            no_sdc,
            workspace,
            json,
        } => {
            let request = TrrReportRequest {
                project: read_project(&project)?,
                output_path: output,
                include_layout_snapshot: !no_snapshot,
                include_cdc_audit: !no_cdc,
                include_sdc_audit: !no_sdc,
            };
            let root = workspace.root()?;
            let runs = tools_of(&request.project, root.clone()).await;
            return review::trr(root, &runs, request, json).await;
        }
        Commands::Cdc {
            project,
            workspace,
            json,
        } => {
            let project = read_project(&project)?;
            return review::cdc(workspace.root()?, &CdcAuditRequest { project }, json);
        }
        Commands::Sdc {
            project,
            workspace,
            json,
        } => {
            let project = read_project(&project)?;
            return review::sdc(workspace.root()?, &SdcAuditRequest { project }, json);
        }
        Commands::Overlays {
            project,
            workspace,
            json,
        } => {
            let project = read_project(&project)?;
            return review::overlays(workspace.root()?, &project.id, json);
        }
        Commands::Inspect {
            layout,
            x,
            y,
            radius,
            workspace,
            json,
        } => {
            let request = LayoutInspectRequest {
                document_id: layout,
                project_id: None,
                x_um: x,
                y_um: y,
                radius_um: radius,
                visible_layers: vec![],
            };
            return review::inspect(workspace.root()?, &request, json);
        }
        Commands::PathSchematic(args) => return schematic::run(args),
        Commands::Diff(args) => return diff::run(args),
        Commands::Layout3d(args) => return layout3d::draw(args),
        Commands::ViaPillars(args) => return layout3d::via_pillars(args),
        Commands::Cosim(args) => return cosim::run(args).await,
        Commands::Padring(args) => return padring::run(args),
        Commands::Autotune(args) => return autotune::run(args).await,
        Commands::Slurm(args) => return slurm::run(args).await,
        Commands::Analog(command) => return analog::run(command).await,
        Commands::Digital(command) => return digital::run(command).await,
        Commands::Waves {
            waveform,
            workspace,
            json,
        } => {
            let waveforms = WaveformStore::new(workspace.root()?);
            return sim::describe(&waveforms, &waveform, json);
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_commands_may_be_asked_for_json() {
        for line in [
            "lec p.ohw",
            "check p.ohw",
            "waves w.vcd",
            "slurm",
            "cosim p.ohw amp.spice --stop 50",
            "analog verify p.ohw amp.gds",
            "digital power p.ohw --activity w.vcd",
            "layout3d chip.gds --out chip.png",
            "via-pillars chip.gds",
            "path-schematic p.ohw",
            "diff p.ohw run-1 run-2",
        ] {
            let arguments = |options: &[&str]| {
                let words = ["openhighway"].into_iter().chain(line.split(' '));
                let words = words.chain(options.iter().copied());
                Cli::command().try_get_matches_from(words).unwrap()
            };
            assert!(wants_json(&arguments(&["--json"])), "{line}");
            assert!(!wants_json(&arguments(&[])), "{line}");
        }
        // Those without the option.
        let hardware = Cli::command().try_get_matches_from(["openhighway", "hw"]);
        assert!(!wants_json(&hardware.unwrap()));
    }

    #[test]
    fn plusargs_may_be_repeated() {
        let line = "openhighway sim p.ohw tb.sv --plusarg +DUMP_VCD --plusarg=+N_CYCLES=1000";
        let Ok(Cli {
            command: Commands::Sim { plusargs, .. },
        }) = Cli::try_parse_from(line.split(' '))
        else {
            panic!("not accepted");
        };
        assert_eq!(plusargs, ["+DUMP_VCD", "+N_CYCLES=1000"]);
    }
}

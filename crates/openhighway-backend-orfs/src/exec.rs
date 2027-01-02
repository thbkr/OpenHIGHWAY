//! Runs ORFS make targets through the `ExecutionRuntime` and collects their reports.

use async_trait::async_trait;
use openhighway_backend_common::{
    CLOCK_PROBLEMS, CLOCK_WARNING_KEY, find_clock_problems, log_clock_warning, log_instance_counts,
    publish_layout, read_if_exists, work_dir,
};
use openhighway_core::{
    CoreError, ExecutionTargetConfig, FlowBackend, FlowNode, LogSeverity, ProjectManifest, Result,
    RunMetrics,
};
use openhighway_executor::{
    ArtifactPattern, ExecContext, ExecutableBackend, Install, MacroSources, MacroViews,
    NodeOutcome, PowerDesign, Resume, RtlOptions, ToolCheck, WRITE_DEF_TCL,
};
use openhighway_reports::{
    MAX_HOLD_PATHS, MAX_SETUP_PATHS, ORFS_SETUP_CHECKS, ORFS_TIMING_REPORT, ORFS_VOLTAGES,
    orfs_layout_reports, orfs_stage_reports, sta,
};
use openhighway_rtl::ORFS_RTL_NETLIST;
use openhighway_runtime::ExecOutput;
use openhighway_workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use crate::OrfsBackend;
use crate::artifacts;
use crate::config::{self, CONFIG_MK, CONSTRAINT_SDC, flow_home, input_files};
use crate::dynamic_power;
use crate::floorplan::{IO_CONSTRAINTS_TCL, MACRO_NETS_TCL, MACRO_PLACEMENT_TCL};
use crate::macro_views;
use crate::power::{PDN_MACRO_BLOCK_TCL, PDN_MACROS_TCL};
use crate::reports::{
    self, FINAL_DEF, FINAL_GDS, FINAL_OASIS, FINISH_RPT, METADATA, ROUTE_DRC_RPT, SYNTH_STAT,
    TAPCELL_LOGS,
};
use crate::resume;

/// Locates ORFS wherever the runtime executes. `$1` is the configured ORFS location (may be empty).
///
/// Tools that were not built inside the ORFS tree are taken from `PATH`. That is the situation
/// in `hpretl/iic-osic-tools`, which ships the tools but expects ORFS itself to be mounted.
const FIND_ORFS: &str = r#"
configured=$1
find_flow() {
  for dir in "$@"; do
    if [ -n "$dir" ] && [ -f "$dir/Makefile" ] && [ -d "$dir/platforms" ]; then
      (cd "$dir" && pwd); return
    fi
  done
}
if [ -n "$configured" ]; then
  flow=$(find_flow "$configured" "$configured/flow")
else
  flow=$(find_flow "$FLOW_HOME" /OpenROAD-flow-scripts/flow)
fi
if [ -z "$flow" ]; then
  echo "[ERROR] OpenROAD-flow-scripts not found${configured:+ in '$configured'}. Set 'ORFS Location' in the project settings (inside a container: its mounted path)." >&2
  exit 3
fi
export FLOW_HOME="$flow"
root=$(dirname "$flow")
if [ -d "$root/.venv/bin" ]; then PATH="$root/.venv/bin:$PATH"; export PATH; fi
use_path_tool() {
  eval "current=\${$1}"
  if [ -z "$current" ] && [ ! -x "$root/tools/install/$2" ] && found=$(command -v "$3"); then
    export "$1=$found"
  fi
}
use_path_tool OPENROAD_EXE OpenROAD/bin/openroad openroad
use_path_tool OPENSTA_EXE OpenROAD/bin/sta sta
use_path_tool YOSYS_EXE yosys/bin/yosys yosys
"#;

/// Becomes `make`. The arguments after the ORFS location go to make.
const RUN_MAKE: &str = r#"
shift
exec make --file="$flow/Makefile" "$@"
"#;

/// Becomes `make` for a stage after the results `$2/<number up to $3>_*`, which are not made again, whatever has
/// changed since. Even the last stage depends on some of the synthesis.
const RUN_MAKE_AFTER: &str = r#"
shift; results=$1; last=$2; shift 2
for file in "$results"/[1-9]_*; do
  number=${file##*/}; number=${number%%_*}
  if [ -f "$file" ] && [ "$number" -le "$last" ]; then set -- "--old-file=./$file" "$@"; fi
done
exec make --file="$flow/Makefile" "$@"
"#;

/// Prints the first of the headers that was changed after the synthesis had read it. The first argument is
/// where the results are.
const CHANGED_HEADER: &str = r#"
results=$1; shift
for made in "$results/1_1_yosys_canonicalize.rtlil" "$results/1_synth.odb"; do
  if [ -f "$made" ]; then break; fi
done
if [ ! -f "$made" ]; then exit 0; fi
for header in "$@"; do
  if [ "$header" -nt "$made" ]; then echo "$header"; exit 0; fi
done
"#;

/// All that Yosys says during the synthesis. ORFS only keeps the names of the steps in its own log, but the
/// equivalence check needs to know how the states of state machines were coded. ORFS makes a table of all files
/// that end with `.log`, and removes this one with its own logs of the synthesis.
const YOSYS_LOG: &str = "1_2_yosys.txt";

/// Writes the layout of a stage as DEF, which the built-in viewer can show. ORFS itself does so
/// for the final layout only. Arguments after the ORFS location: Tcl script, and path of the
/// result without its extension. Exits with 4 if the stage left no database.
const EXPORT_DEF: &str = r#"
if [ ! -f "$3.odb" ]; then exit 4; fi
OPENHIGHWAY_ODB=$3.odb OPENHIGHWAY_DEF=$3.def OPENHIGHWAY_WRITE_DEF=1
if [ -s "$3.def" ]; then
  case $3 in
    # Later targets of ORFS depend on this file, so it must not be touched.
    */6_final) OPENHIGHWAY_WRITE_DEF=0 ;;
    *) if [ "$3.def" -nt "$3.odb" ]; then OPENHIGHWAY_WRITE_DEF=0; fi ;;
  esac
fi
if [ "$OPENHIGHWAY_WRITE_DEF" = 0 ] && [ "$3.def.cells" -nt "$3.odb" ]; then exit 0; fi
export OPENHIGHWAY_ODB OPENHIGHWAY_DEF OPENHIGHWAY_WRITE_DEF
"${OPENROAD_EXE:-$root/tools/install/OpenROAD/bin/openroad}" -no_init -no_splash -exit "$2" 2>&1
"#;

const EXPORT_DEF_FILE: &str = "export_def.tcl";

/// Writes the design as it was before Yosys mapped it to cells, for the check of the clock domains.
/// Its registers still have the names and lines of the sources. Arguments after the ORFS location:
/// directory of the results, name of the JSON file, and top module. Exits with 4 if the version of
/// ORFS does not keep the design.
const EXPORT_RTL: &str = r#"
design=$2/1_1_yosys_canonicalize.rtlil
json=$2/$3
if [ ! -f "$design" ]; then exit 4; fi
if [ "$json" -nt "$design" ]; then exit 0; fi
"${YOSYS_EXE:-$root/tools/install/yosys/bin/yosys}" -q -p "read_rtlil $design; hierarchy -top $4 -purge_lib; proc; flatten; opt_clean; write_json $json.tmp" 2>&1 &&
mv -f "$json.tmp" "$json"
"#;

/// Lists the most critical paths of the final layout, what its constraints miss, and the voltages at
/// all cells. ORFS itself reports only the worst path. Its own script for opening a result in the GUI
/// knows how to load the libraries, constraints and parasitics.
const TIMING_TCL: &str = r#"# Generated by OpenHIGHWAY
source $::env(SCRIPTS_DIR)/open.tcl
set report $::env(REPORTS_DIR)/$::env(OPENHIGHWAY_REPORT)
file delete $report $report.tmp
foreach {delay count} {max $SETUP min $HOLD} {
  set options [list -path_delay $delay -digits 4 -format full_clock_expanded -fields {slew cap input net fanout}]
  # The option was renamed.
  if {[catch {report_checks {*}$options -group_path_count $count >> $report.tmp}]} {
    report_checks {*}$options -group_count $count >> $report.tmp
  }
}
file rename -force $report.tmp $report

# The flow does not need the rest, and older versions of OpenROAD may not support it.
set checks $::env(REPORTS_DIR)/$::env(OPENHIGHWAY_CHECKS)
if {[catch {
  check_setup -verbose > $checks
  # Without anything to complain about, the file would look like that of an interrupted run.
  set file [open $checks a]
  puts $file {# End of the checks}
  close $file
} message]} {
  puts "The constraints were not checked: $message"
  file delete $checks
}
set voltages $::env(REPORTS_DIR)/$::env(OPENHIGHWAY_VOLTAGES)
file delete {*}[glob -nocomplain $voltages*.csv]
foreach supplies {PWR_NETS_VOLTAGES GND_NETS_VOLTAGES} {
  if {![info exists ::env($supplies)]} { continue }
  foreach {net voltage} $::env($supplies) {
    if {[catch {
      set_pdnsim_net_voltage -net $net -voltage $voltage
      analyze_power_grid -net $net -voltage_file $voltages$net.csv
    } message]} {
      puts "There is no voltage map of $net: $message"
    }
  }
}
"#;
const TIMING_FILE: &str = "report_timing.tcl";

/// Result of each stage, without its extension.
const STAGE_RESULTS: [(&str, &str); 5] = [
    ("floorplan", "2_floorplan"),
    ("place", "3_place"),
    ("cts", "4_cts"),
    ("route", "5_route"),
    ("finish", "6_final"),
];

/// Removes the results of all stages after synthesis.
const CLEAN_LAYOUT: [&str; 5] = [
    "clean_floorplan",
    "clean_place",
    "clean_cts",
    "clean_route",
    "clean_finish",
];

pub(crate) fn backend_error(message: impl Into<String>) -> CoreError {
    CoreError::Backend {
        backend: "orfs".into(),
        message: message.into(),
    }
}

/// Arguments for `sh` to run a script after [`FIND_ORFS`].
fn script_args(ctx: &ExecContext, script: &str, args: Vec<String>) -> Vec<String> {
    let project = &ctx.project;
    let configured = match &project.target {
        _ if flow_home(project).is_some() => flow_home(project),
        ExecutionTargetConfig::Local { tool_root } => tool_root.as_deref(),
        _ => None,
    };
    let mut all = vec![
        "-c".to_string(),
        format!("{FIND_ORFS}{script}"),
        "orfs".to_string(),
        configured.unwrap_or_default().trim().to_string(),
    ];
    all.extend(args);
    all
}

fn make_args(ctx: &ExecContext, goals: &[&str]) -> Vec<String> {
    let config = format!("{}/{CONFIG_MK}", work_dir(&ctx.project));
    make_args_for(ctx, &config, goals)
}

/// Like [`make_args`], with the given `config.mk`.
pub(crate) fn make_args_for(ctx: &ExecContext, config: &str, goals: &[&str]) -> Vec<String> {
    script_args(ctx, RUN_MAKE, make_words(ctx, config, goals))
}

fn make_words(ctx: &ExecContext, config: &str, goals: &[&str]) -> Vec<String> {
    let mut words = vec![
        format!("DESIGN_CONFIG=./{config}"),
        format!("WORK_HOME=./{}", work_dir(&ctx.project)),
    ];
    words.extend(goals.iter().map(|g| g.to_string()));
    words
}

/// A header that was changed since the last synthesis.
async fn changed_header(ctx: &ExecContext) -> Result<Option<String>> {
    let headers = ctx.headers().await?;
    if headers.is_empty() {
        return Ok(None);
    }
    let mut args = ["-c", CHANGED_HEADER, "headers", &results_dir(ctx)]
        .map(String::from)
        .to_vec();
    args.extend(headers.iter().cloned());
    let (_, lines) = ctx.exec_capture("sh", args).await?;
    // Containers may print something as well.
    Ok(lines.into_iter().find(|line| headers.contains(line)))
}

pub(crate) async fn make(ctx: &ExecContext, goals: &[&str]) -> Result<()> {
    run_make(ctx, goals, "", make_args(ctx, goals)).await
}

/// Makes a stage. If the run started in the middle of the flow, the results before that are left alone.
async fn make_stage(ctx: &ExecContext, goal: &str) -> Result<()> {
    let Some(resume) = &ctx.resume else {
        return make(ctx, &[goal]).await;
    };
    let last = resume::number_of(&resume.after)?;
    let results = results_dir(ctx);
    let mut args = vec![results.clone(), last.to_string()];
    let config = format!("{}/{CONFIG_MK}", work_dir(&ctx.project));
    args.extend(make_words(ctx, &config, &[goal]));
    let args = script_args(ctx, RUN_MAKE_AFTER, args);
    let kept = format!("--old-file=./{results}/[1-{last}]_* ");
    run_make(ctx, &[goal], &kept, args).await
}

/// `options` are only for the log.
async fn run_make(
    ctx: &ExecContext,
    goals: &[&str],
    options: &str,
    args: Vec<String>,
) -> Result<()> {
    let (dir, goal) = (work_dir(&ctx.project), goals.join(" "));
    let command =
        format!("make DESIGN_CONFIG=./{dir}/{CONFIG_MK} WORK_HOME=./{dir} {options}{goal}");
    ctx.log(LogSeverity::Info, format!("$ {command}")).await;
    match ctx.exec("sh", args, yosys_flags(ctx)).await? {
        ExecOutput { exit_code: 0 } => Ok(()),
        ExecOutput { exit_code } => Err(backend_error(format!(
            "`make {goal}` failed with exit code {exit_code}"
        ))),
    }
}

/// Makes Yosys write [`YOSYS_LOG`], unless the project sets this variable itself. Both syntheses of ORFS write
/// it, and the second one makes the netlist.
fn yosys_flags(ctx: &ExecContext) -> BTreeMap<String, String> {
    let log = format!("./{}/{YOSYS_LOG}", stage_dir(ctx, "logs"));
    // ORFS passes it through a shell.
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "_-./".contains(c);
    let flags = log.chars().all(is_plain).then(|| format!("-v 3 -l {log}"));
    let flags = flags.map(|flags| ("YOSYS_FLAGS".to_string(), flags));
    flags.into_iter().collect()
}

/// For the Environment Doctor. [`FIND_ORFS`] sets the variables, or exits with a message.
fn tool_checks() -> Vec<ToolCheck> {
    const ORFS: &str = "orfs";
    let check = |id, label, command: &str, hint| ToolCheck {
        id,
        label,
        script: format!("{FIND_ORFS}{command}"),
        required: true,
        hint,
        command_hint: None,
        part_of: Some(ORFS),
    };
    let plain = |id, label, command: &str, hint| ToolCheck {
        script: command.into(),
        part_of: None,
        ..check(id, label, "", hint)
    };
    vec![
        ToolCheck {
            command_hint: Some(Install::Command(
                "git clone --recursive https://github.com/The-OpenROAD-Project/OpenROAD-flow-scripts && cd OpenROAD-flow-scripts && sudo ./setup.sh && ./build_openroad.sh --local",
            )),
            part_of: None,
            ..check(
                ORFS,
                "OpenROAD-flow-scripts",
                r#"echo "$flow""#,
                "The easiest way is the Docker image openroad/orfs, which has everything. Or build ORFS from source (see https://openroad-flow-scripts.readthedocs.io/en/latest/user/BuildLocally.html) and set 'ORFS Location' to its directory.",
            )
        },
        plain(
            "make",
            "GNU Make",
            "command -v make && make --version | head -n 1",
            "Install GNU Make with the package manager of the system.",
        ),
        check(
            "yosys",
            "Yosys",
            r#""${YOSYS_EXE:-$root/tools/install/yosys/bin/yosys}" -V"#,
            "Build it with ORFS (build_openroad.sh), or add it to PATH.",
        ),
        check(
            "openroad",
            "OpenROAD",
            r#"version=$("${OPENROAD_EXE:-$root/tools/install/OpenROAD/bin/openroad}" -version) && echo "OpenROAD $version""#,
            "Build it with ORFS (build_openroad.sh), or add it to PATH.",
        ),
        check(
            "klayout",
            "KLayout",
            // Newer versions of ORFS only need the Python module.
            r#""${KLAYOUT_CMD:-klayout}" -v || { PATH="$root/.venv/bin:$PATH"; "${PYTHON_EXE:-python3}" -c 'import klayout; print("KLayout Python module", klayout.__version__)'; }"#,
            "Needed by the last stage to write the GDSII file. Install KLayout, or use a Docker image that includes it.",
        ),
    ]
}

#[async_trait]
impl ExecutableBackend for OrfsBackend {
    fn rtl_options(&self, project: &ProjectManifest) -> Result<RtlOptions> {
        config::synthesis_options(project, &self.config_schema())
    }

    fn tool_checks(&self) -> Vec<ToolCheck> {
        tool_checks()
    }

    fn tool_location(&self, project: &ProjectManifest) -> Option<String> {
        flow_home(project).map(String::from)
    }

    fn macro_sources(&self, project: &ProjectManifest) -> Vec<String> {
        macro_views::sources(project)
    }

    fn artifacts(&self, project: &ProjectManifest) -> Vec<ArtifactPattern> {
        artifacts::patterns(project)
    }

    async fn make_macro_views(
        &self,
        ctx: &ExecContext,
        sources: &MacroSources,
    ) -> Result<MacroViews> {
        macro_views::make(ctx, sources).await
    }

    async fn power_design(&self, ctx: &ExecContext, script: &str) -> Result<PowerDesign> {
        dynamic_power::design(ctx, script).await
    }

    fn check_resume(
        &self,
        project: &ProjectManifest,
        workspace: &Workspace,
        resume: &Resume,
    ) -> Result<SystemTime> {
        resume::check(project, workspace, resume)
    }

    /// Writes `config.mk` and the files it refers to into the run directory of the project.
    async fn prepare(&self, ctx: &ExecContext) -> Result<()> {
        let mut inputs = input_files(&ctx.project, &self.config_schema())?;
        let resume = ctx.resume.as_deref();
        inputs.extend(resume.and_then(|resume| resume.eco_sdc.clone()));
        let uploaded = ctx.runtime.sync_inputs(&inputs).await?;
        if uploaded > 0 {
            let text = format!("Uploaded {uploaded} of {} source files", inputs.len());
            ctx.log(LogSeverity::Info, text).await;
        }

        match resume {
            Some(resume) => resume::find_start(ctx, resume).await?,
            None => resume::undo(ctx).await?,
        }
        let dir = work_dir(&ctx.project);
        let mut outdated = Vec::new();
        let mut had_config = false;
        let sources = ctx.sources().await?;
        for warning in config::padring_warnings(&ctx.project, &sources)? {
            ctx.log(LogSeverity::Warning, format!("Padring: {warning}"))
                .await;
        }
        for (name, content) in
            config::generate(&ctx.project, &self.config_schema(), Some(&sources))?.files
        {
            let path = format!("{dir}/{name}");
            let existing = read_if_exists(ctx, &path).await?;
            had_config |= name == CONFIG_MK && existing.is_some();
            // Unchanged files are left alone: make compares the timestamp of the SDC file.
            if existing.as_deref() != Some(content.as_str()) {
                outdated.push((name, path, content));
            }
        }
        if let Some(resume) = resume {
            return resume::start(ctx, resume, outdated).await;
        }
        let changed_header = match had_config {
            true => changed_header(ctx).await?,
            false => None,
        };
        if outdated.is_empty() && changed_header.is_none() {
            return Ok(());
        }
        if let Some(header) = changed_header {
            // ORFS only compares the files that it compiles.
            let text = format!("{header} changed, discarding previous results");
            ctx.log(LogSeverity::Info, text).await;
            make(ctx, &["clean_all"]).await?;
        } else if had_config {
            // ORFS does not track changed variables and would keep serving the old results.
            // Cleaning precedes writing, so an interrupted clean is repeated on the next run.
            let is_late = |name: &str| {
                [
                    MACRO_PLACEMENT_TCL,
                    IO_CONSTRAINTS_TCL,
                    PDN_MACROS_TCL,
                    PDN_MACRO_BLOCK_TCL,
                    MACRO_NETS_TCL,
                ]
                .contains(&name)
            };
            let (text, goals) = if outdated.iter().all(|(name, ..)| is_late(name)) {
                (
                    "Placement of macros or pins, or the power of macros changed, discarding previous results except for synthesis",
                    &CLEAN_LAYOUT[..],
                )
            } else {
                (
                    "Configuration changed, discarding previous results",
                    &["clean_all"][..],
                )
            };
            ctx.log(LogSeverity::Info, text).await;
            make(ctx, goals).await?;
        }
        write_files(ctx, outdated).await
    }

    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        let goal = node
            .backend_params
            .get("make_target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CoreError::InvalidGraph(format!("node '{}' has no make_target", node.id))
            })?;
        make_stage(ctx, goal).await?;
        let mut warnings = false;
        // Without these, only the preview of the stage or details of a check are missing. The flow does
        // not need them.
        let (exported, missing) = match node.id.as_str() {
            "synth" => (
                export_rtl(ctx).await,
                "Clock domains will be checked in the sources only",
            ),
            id => (export_def(ctx, id).await, "This stage cannot be displayed"),
        };
        match exported {
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(e) => {
                ctx.log(LogSeverity::Info, format!("{missing}: {e}")).await;
            }
            Ok(()) => {}
        }

        match publish_reports(ctx, &node.id).await {
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            // The design report shows less. The flow does not need it.
            Err(e) => {
                let text = format!("Only the worst timing path is reported: {e}");
                ctx.log(LogSeverity::Info, text).await;
            }
            Ok(()) => {}
        }

        // The stage itself succeeded. Unreadable reports cost metrics, not the run.
        let mut metrics = match collect_metrics(ctx, &node.id).await {
            Ok(metrics) => metrics,
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(e) => {
                ctx.log(
                    LogSeverity::Warning,
                    format!("No metrics for this stage: {e}"),
                )
                .await;
                return Ok(NodeOutcome {
                    failed: false,
                    warnings: true,
                    metrics: None,
                });
            }
        };
        log_instance_counts(ctx, &metrics).await;
        if node.id == "finish" {
            log_clock_warning(ctx, &metrics).await;
            let published = match final_layout(ctx).await {
                Ok(layout) => publish_layout(ctx, &layout, &mut metrics).await,
                Err(e) => Err(e),
            };
            match published {
                Ok(()) => {}
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => {
                    warnings = true;
                    let text = format!("The layout cannot be displayed: {e}");
                    ctx.log(LogSeverity::Warning, text).await;
                }
            }
        }
        Ok(NodeOutcome {
            failed: false,
            warnings: warnings || has_violations(&node.id, &metrics),
            metrics: Some(metrics),
        })
    }
}

/// Writes generated files, given with their names and paths.
pub(crate) async fn write_files(
    ctx: &ExecContext,
    files: Vec<(String, String, String)>,
) -> Result<()> {
    for (_, path, content) in files {
        ctx.runtime.write_text_file(&path, &content).await?;
        ctx.log(LogSeverity::Info, format!("Wrote {path}")).await;
    }
    Ok(())
}

/// The final layout. ORFS writes OASIS instead of GDSII if `STREAM_SYSTEM` says so.
async fn final_layout(ctx: &ExecContext) -> Result<String> {
    const FIND: &str = r#"if [ ! -s "$1" ] && [ -s "$2" ]; then echo "openhighway-layout:$2"; fi"#;
    let [gds, oasis] = [FINAL_GDS, FINAL_OASIS].map(|name| format!("{}/{name}", results_dir(ctx)));
    let args = ["-c", FIND, "layout", &gds, &oasis].map(String::from);
    let (_, lines) = ctx.exec_capture("sh", args.to_vec()).await?;
    // Containers may print something as well.
    let is_oasis = lines.iter().any(|line| line.ends_with(&oasis));
    Ok(if is_oasis { oasis } else { gds })
}

/// Makes the design available to the check of the clock domains.
async fn export_rtl(ctx: &ExecContext) -> Result<()> {
    let project = &ctx.project;
    let results = results_dir(ctx);
    let top = config::synthesis_options(project, &OrfsBackend::new().config_schema())?.top_module;
    let args = vec![
        results.clone(),
        ORFS_RTL_NETLIST.into(),
        top.unwrap_or_else(|| project.top_module.clone()),
    ];
    let args = script_args(ctx, EXPORT_RTL, args);
    let (output, lines) = ctx.exec_capture("sh", args).await?;
    match output.exit_code {
        0 => ctx
            .fetch_artifact(&format!("{results}/{ORFS_RTL_NETLIST}"))
            .await
            .map(drop),
        4 => Ok(()),
        code => {
            let last = lines.last().map_or("no output", String::as_str);
            Err(backend_error(format!(
                "Yosys failed with exit code {code}: {last}"
            )))
        }
    }
}

/// Makes the layout of a stage available to the built-in viewer.
async fn export_def(ctx: &ExecContext, node_id: &str) -> Result<()> {
    let Some((_, name)) = STAGE_RESULTS.iter().find(|(id, _)| *id == node_id) else {
        return Ok(());
    };
    let script = format!("{}/{EXPORT_DEF_FILE}", work_dir(&ctx.project));
    let tcl =
        format!("# Generated by OpenHIGHWAY\nread_db $::env(OPENHIGHWAY_ODB)\n{WRITE_DEF_TCL}");
    ctx.runtime.write_text_file(&script, &tcl).await?;
    let result = format!("{}/{name}", results_dir(ctx));
    let args = script_args(ctx, EXPORT_DEF, vec![script, result.clone()]);
    let (output, lines) = ctx.exec_capture("sh", args).await?;
    match output.exit_code {
        0 => {}
        4 => return Ok(()),
        code => {
            let last = lines.last().map_or("no output", String::as_str);
            return Err(backend_error(format!(
                "OpenROAD failed with exit code {code}: {last}"
            )));
        }
    }
    ctx.fetch_artifact(&format!("{result}.def.cells")).await?;
    ctx.fetch_artifact(&format!("{result}.def")).await?;
    let text = format!("Stage layout ready: {result}.def");
    ctx.log(LogSeverity::Info, text).await;
    Ok(())
}

/// Makes the reports of a stage available to the design report.
async fn publish_reports(ctx: &ExecContext, node_id: &str) -> Result<()> {
    let listed = match node_id {
        "finish" => report_timing(ctx).await,
        _ => Ok(()),
    };
    if let Err(CoreError::Cancelled) = listed {
        return listed;
    }
    let mut names: Vec<String> = orfs_stage_reports(node_id)
        .iter()
        .chain(orfs_layout_reports(node_id))
        .map(|name| name.to_string())
        .collect();
    if node_id == "finish" {
        names.extend(voltage_maps(ctx).await?);
    }
    for name in names {
        let path = format!("{}/{name}", reports_dir(ctx));
        // Which ones exist depends on the version of ORFS.
        if let Err(CoreError::Cancelled) = ctx.fetch_artifact(&path).await {
            return Err(CoreError::Cancelled);
        }
    }
    listed
}

/// Names of the files with the voltages on the supply nets.
async fn voltage_maps(ctx: &ExecContext) -> Result<Vec<String>> {
    let dir = reports_dir(ctx);
    let pattern = format!("{ORFS_VOLTAGES}*.csv");
    let args = [&dir, "-type", "f", "-name", &pattern].map(String::from);
    let (_, lines) = ctx.exec_capture("find", args.to_vec()).await?;
    let start = format!("{dir}/{ORFS_VOLTAGES}");
    let names = lines.iter().filter(|line| line.starts_with(&start));
    let names = names.filter_map(|line| Some(line.rsplit_once('/')?.1.to_string()));
    Ok(names.collect())
}

/// Writes [`ORFS_TIMING_REPORT`], [`ORFS_SETUP_CHECKS`] and [`ORFS_VOLTAGES`].
async fn report_timing(ctx: &ExecContext) -> Result<()> {
    let script = format!("{}/{TIMING_FILE}", work_dir(&ctx.project));
    let tcl = TIMING_TCL
        .replace("$SETUP", &MAX_SETUP_PATHS.to_string())
        .replace("$HOLD", &MAX_HOLD_PATHS.to_string());
    ctx.runtime.write_text_file(&script, &tcl).await?;
    // Only make knows the variables that the scripts of ORFS need.
    let rule = format!(
        "openhighway-timing: ; ODB_FILE=$(RESULTS_DIR)/6_final.odb GUI_TIMING=1 \
         OPENHIGHWAY_REPORT={ORFS_TIMING_REPORT} OPENHIGHWAY_CHECKS={ORFS_SETUP_CHECKS} \
         OPENHIGHWAY_VOLTAGES={ORFS_VOLTAGES} $(OPENROAD_CMD) {script}"
    );
    let args = make_args(ctx, &["--eval", &rule, "openhighway-timing"]);
    let (output, lines) = ctx.exec_capture("sh", args).await?;
    if output.exit_code == 0 {
        return Ok(());
    }
    let error = lines.iter().rev().find(|line| line.contains("rror"));
    let last = error.or(lines.last()).map_or("no output", String::as_str);
    Err(backend_error(format!("OpenSTA failed: {last}")))
}

fn reports_dir(ctx: &ExecContext) -> String {
    stage_dir(ctx, "reports")
}

fn results_dir(ctx: &ExecContext) -> String {
    stage_dir(ctx, "results")
}

/// Where ORFS keeps the results of a project.
pub(crate) fn results_path(project: &ProjectManifest) -> String {
    kind_path(project, "results")
}

/// The same for its reports.
pub(crate) fn reports_path(project: &ProjectManifest) -> String {
    kind_path(project, "reports")
}

/// Where ORFS keeps one kind of files.
fn stage_dir(ctx: &ExecContext, kind: &str) -> String {
    kind_path(&ctx.project, kind)
}

fn kind_path(project: &ProjectManifest, kind: &str) -> String {
    format!(
        "{}/{kind}/{}/{}/base",
        work_dir(project),
        project.pdk,
        project.top_module
    )
}

/// Violations left by the stages that are responsible for removing them, or a clock that they did not have.
fn has_violations(node_id: &str, metrics: &RunMetrics) -> bool {
    let Some(m) = &metrics.digital else {
        return false;
    };
    let physical = m.drc_violations > Some(0) || m.antenna_violations > Some(0);
    let negative = |slack: Option<f64>| slack.is_some_and(|s| s < 0.0);
    match node_id {
        "route" => physical,
        "finish" => {
            let has_no_clock = metrics.extra.contains_key(CLOCK_WARNING_KEY);
            physical || has_no_clock || negative(m.wns_ns) || negative(m.hold_wns_ns)
        }
        _ => false,
    }
}

async fn collect_metrics(ctx: &ExecContext, node_id: &str) -> Result<RunMetrics> {
    let project = &ctx.project;
    let design = format!("{}/{}/base", project.pdk, project.top_module);
    let reports_dir = reports_dir(ctx);

    // `clean_metadata` first: the generator's exit code is lost in a pipe inside ORFS, so a
    // failure must show up as a missing file instead of as the metrics of an earlier run.
    let args = make_args(ctx, &["clean_metadata", "metadata-generate"]);
    ctx.exec_capture("sh", args).await?;

    let read = async |name: &str| {
        ctx.runtime
            .read_text_file(&format!("{reports_dir}/{name}"))
            .await
    };
    let mut raw = BTreeMap::from([(METADATA.to_string(), read(METADATA).await?)]);
    // The design report takes the time unit from there.
    ctx.fetch_artifact(&format!("{reports_dir}/{METADATA}"))
        .await?;
    if let Ok(report) = read(SYNTH_STAT).await {
        raw.insert(SYNTH_STAT.into(), report);
    }
    if matches!(node_id, "place" | "cts" | "route") {
        for name in TAPCELL_LOGS {
            let path = format!("{}/logs/{design}/{name}", work_dir(project));
            if let Ok(log) = ctx.runtime.read_text_file(&path).await {
                raw.insert(name.to_string(), log);
                break;
            }
        }
    }
    if matches!(node_id, "route" | "finish")
        && let Ok(report) = read(ROUTE_DRC_RPT).await
    {
        // Only to have a copy.
        let _ = ctx
            .fetch_artifact(&format!("{reports_dir}/{ROUTE_DRC_RPT}"))
            .await;
        raw.insert(ROUTE_DRC_RPT.into(), report);
    }
    if node_id == "finish"
        && let Ok(report) = read(FINISH_RPT).await
    {
        let def = format!("{}/results/{design}/{FINAL_DEF}", work_dir(project));
        let placements = critical_placements(ctx, &report, &def).await?;
        raw.insert(FINAL_DEF.into(), placements);
        raw.insert(FINISH_RPT.into(), report);
    }
    let files = OrfsBackend::new().generate_config(project)?.files;
    raw.extend(files.into_iter().filter(|(name, _)| name == CONSTRAINT_SDC));
    // Only these stages read the constraints of the project. Logs of later ones may be older.
    let logs = stage_dir(ctx, "logs");
    let problems = find_clock_problems(ctx, &logs, &["1_*.log", "2_*.log"]).await?;
    raw.insert(CLOCK_PROBLEMS.into(), problems);
    reports::run_metrics(&raw, node_id)
}

/// Extracts the DEF lines of the cells on critical paths. The search runs next to the file,
/// because a DEF of a large design is far too big to transfer for a handful of coordinates.
async fn critical_placements(ctx: &ExecContext, report: &str, def: &str) -> Result<String> {
    let instances: BTreeSet<String> = sta::timing_paths(report)
        .into_iter()
        .flat_map(|p| p.instances)
        .collect();
    let mut args = vec!["-F".to_string(), "-e".into(), "UNITS DISTANCE".into()];
    for name in &instances {
        // DEF escapes the bus brackets that are part of an instance name.
        let escaped = name.replace('[', "\\[").replace(']', "\\]");
        args.extend(["-e".into(), format!("- {escaped} ")]);
        if escaped != *name {
            args.extend(["-e".into(), format!("- {name} ")]);
        }
    }
    args.extend(["--".into(), def.into()]);
    let (_, lines) = ctx.exec_capture("grep", args).await?;
    Ok(lines.join("\n"))
}

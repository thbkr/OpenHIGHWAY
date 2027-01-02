//! Exports netlists and runs ngspice through the `ExecutionRuntime`.

use async_trait::async_trait;
use openhighway_backend_common::{read_if_exists, work_dir};
use openhighway_core::{
    AnalogCornerMetrics, AnalogSimView, CoreError, ExecutionTargetConfig, FlowBackend, FlowNode,
    LogSeverity, MonteCarloMode, MonteCarloRequest, PreflightIssue, ProjectManifest, Result,
    RunMetrics,
};
use openhighway_executor::post_layout::{check_file, extracted_netlist};
use openhighway_executor::spice::subcircuits;
use openhighway_executor::{
    ArtifactPattern, DeviceModels, ExecContext, ExecutableBackend, Install, MonteCarloPlan,
    NodeOutcome, SpecLimits, ToolCheck, Trial, TrialOutcome,
};
use openhighway_reports::ngspice::{NO_MODEL_FITS, root_cause};
use openhighway_reports::{DEVICE_PARAMETERS, DEVICE_TABLE, parse_device_table};
use openhighway_runtime::DockerImageFamily;
use openhighway_workspace::{Workspace, is_circuit};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::ErrorKind;

use crate::artifacts;
use crate::config::{
    self, Corner, DECK, PDK_LINK, Sweep, TESTBENCH, Variation, deck, is_model_file, node_id,
};
use crate::mistakes::{missing_analysis, missing_includes};
use crate::netlist::{
    CELL_COMMENT, Contents, EXPORTED, NO_ANALYSIS, SOURCE_COMMENT, adapt_export, is_netlist,
    path_from, testbench, uses_supply,
};
use crate::post_layout::{self, Readable, Source};
use crate::results::{
    self, NON_SATURATED, Outputs, corner_metrics, field_of, missing_output, parse_log, quantities,
};
use crate::specs::unknown_specs;
use crate::supply::FixedSupply;
use crate::top;
use crate::{
    NETLIST_NODE, SIM_VIEW_KEY, SUMMARIZE_NODE, SUMMARY_KEY, SUPPLY_WARNING_KEY, SpiceBackend,
};

pub(crate) const LOG: &str = "ngspice.log";
pub(crate) const AC_RAW: &str = "ac.raw";
pub(crate) const SUMMARY_JSON: &str = "summary.json";

/// Starts the line of a testbench that tells why its corners have the same supply.
const SUPPLY_COMMENT: &str = "* supply: ";

/// Links the PDK into the run directory. Arguments: link, PDK, configured PDK root (may be
/// empty), whether the PDK is required, and whether the process is going to vary.
///
/// Other simulations may do the same at this moment, for example those of another window. Links that are right
/// are left alone, because the others may be reading through them, and it does not matter who creates them.
///
/// sky130 has its models twice. All in one library, they take a third of the time, but the process hardly
/// varies there, so that a Monte Carlo analysis needs the others.
pub(crate) const LINK_PDK: &str = r#"
link=$1; pdk=$2; configured=$3; required=$4; process_varies=$5
mkdir -p "$(dirname "$link")" || exit 1
# Makes the link $2 lead to $1.
link_to() {
  problem=
  for attempt in 1 2 3 4 5; do
    if [ "$(readlink "$2")" = "$1" ]; then return 0; fi
    # A link in there would be of no use.
    if [ -d "$2" ] && [ ! -L "$2" ]; then problem="'$2' is a directory"; break; fi
    problem=$(ln -sfn "$1" "$2" 2>&1)
  done
  if [ "$(readlink "$2")" = "$1" ]; then return 0; fi
  echo "[ERROR] Cannot create the link '$2': $problem" >&2
  return 1
}
if [ -n "$configured" ]; then
  set -- "$configured"
else
  set -- "$PDK_ROOT" "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk /usr/share/pdk
fi
for root in "$@"; do
  if [ -n "$root" ] && [ -d "$root/$pdk/libs.tech" ]; then
    installed=$(cd "$root/$pdk" && pwd) && link_to "$installed" "$link" || exit 1
    models=libs.tech/ngspice; code=0
    if [ -f "$installed/libs.tech/combined/sky130.lib.spice" ]; then
      if [ "$process_varies" != true ]; then models=libs.tech/combined
      elif [ ! -f "$installed/$models/sky130.lib.spice" ]; then models=libs.tech/combined; code=4; fi
    fi
    if [ -f "$installed/$models/sky130.lib.spice" ]; then
      note=" with the models of $models"
      if [ "$process_varies" = true ] && [ "$code" = 0 ]; then note="$note, which have the full variation of the process"; fi
    fi
    link_to "$installed/$models" "$link-models" && echo "Using PDK $root/$pdk$note" || exit 1
    exit $code
  fi
done
# Those of an earlier run.
rm -f -- "${link:?}" "${link:?}-models"
if [ "$required" = true ]; then
  echo "[ERROR] PDK $pdk not found${configured:+ in '$configured'}. Set 'PDK Location' in the project settings, or turn off 'Load PDK Models' if the netlist does not need them." >&2
  exit 3
fi
"#;

/// [`LINK_PDK`] did not find the PDK. All other failures have nothing to do with where it is.
pub(crate) const NO_PDK: i32 = 3;
/// [`LINK_PDK`] did not find the models with the full variation of the process.
const REDUCED_VARIATION: i32 = 4;

/// Exports a schematic. Arguments: run directory, PDK, name of the netlist, schematic.
const RUN_XSCHEM: &str = r#"
dir=$(cd "$1" && pwd) || exit 1
pdk=$2; netlist=$3; schematic=$4
if ! command -v xschem >/dev/null 2>&1; then
  echo "[ERROR] xschem not found. It is needed to read .sch files; alternatively add the exported netlist to the sources." >&2
  exit 3
fi
rm -f -- "${dir:?}/${netlist:?}"
# Symbols are searched in the current directory.
cd "$(dirname "$schematic")" || exit 1
set -- --no_x --netlist --spice --quit --no_readline --netlist_path "$dir" --netlist_filename "$netlist" "$(basename "$schematic")"
if installed=$(readlink "$dir/pdk") && [ -f "$installed/libs.tech/xschem/xschemrc" ]; then
  PDK=$pdk; PDK_ROOT=$(dirname "$installed"); export PDK PDK_ROOT
  set -- --rcfile "$installed/libs.tech/xschem/xschemrc" "$@"
fi
xschem "$@" && [ -s "$dir/$netlist" ]
"#;

/// Simulates one corner. Arguments: configured ngspice location (may be empty), directory of the
/// corner, the PDK if its models are used, more settings for them (may be empty), and the names of
/// parameters that the device table has, separated by `|`. The last one is the number of threads, or empty if
/// nothing else runs at the same time.
const RUN_NGSPICE: &str = r#"
configured=$1; dir=$2; pdk=$3; settings=$4; parameters=$5; threads=$6
if [ -n "$configured" ]; then
  for file in "$configured" "$configured/ngspice" "$configured/bin/ngspice"; do
    if [ -f "$file" ] && [ -x "$file" ]; then
      ngspice=$(cd "$(dirname "$file")" && pwd)/$(basename "$file"); break
    fi
  done
else
  ngspice=$(command -v ngspice)
fi
if [ -z "$ngspice" ]; then
  echo "[ERROR] ngspice not found${configured:+ in '$configured'}. Install it, or set 'ngspice Location' in the project settings (inside a container: its mounted path). A Docker image with it: hpretl/iic-osic-tools." >&2
  exit 3
fi
cd "$dir" || exit 1
rm -f -- ngspice.log .exit_code .spiceinit .devices.txt .nodes.txt devices_op.txt ./*.raw
if [ -n "$pdk" ]; then
  # Settings the models rely on. Images may preset those of another PDK.
  case $pdk in
    ihp-*) for model in ../pdk/libs.tech/ngspice/osdi/*.osdi; do echo "osdi '$model'"; done ;;
    *) echo "set ngbehavior=hsa" ;;
  esac > .spiceinit
  echo "set ng_nomodcheck" >> .spiceinit
  if [ -n "$settings" ]; then echo "$settings" >> .spiceinit; fi
else
  # The one that ngspice would find by itself, which it does not look for anymore.
  for init in ${SPICE_USERINIT_DIR:+"$SPICE_USERINIT_DIR/.spiceinit" "$SPICE_USERINIT_DIR/spice.rc"} \
    "$HOME/.spiceinit" "$HOME/spice.rc"; do
    if [ -f "$init" ]; then { cat -- "$init"; echo; } > .spiceinit; break; fi
  done
fi
# Corners already run side by side. The models take the number of threads from this setting instead of the
# environment, and images come with the one for a single simulation, such as 8.
if [ -z "$threads" ]; then threads=${OMP_NUM_THREADS:-1}; threads=${threads%%,*}; fi
echo "set num_threads=$threads" >> .spiceinit
OMP_NUM_THREADS=$threads; SPICE_USERINIT_DIR=$PWD; export OMP_NUM_THREADS SPICE_USERINIT_DIR
{ "$ngspice" -b deck.spice 2>&1; echo $? > .exit_code; } | tee ngspice.log
if [ -s .devices.txt ]; then
  {
    sed -n 's/^\.param VDD=/supply_v = /p; s/^\.temp /temperature_c = /p' deck.spice
    sed -n 's/^\* device model /model /p; s/^\* simulated file /source_path = /p; s/^\* simulated cell /top_cell = /p' ../testbench.spice
    # Voltages that no circuit has. A testbench of the user may write only the devices.
    if [ -f .nodes.txt ]; then
      awk '$2 == "=" && ($3 + 0 > 1e6 || $3 + 0 < -1e6) { print "node " $1 " = " $3 }' .nodes.txt | head -n 1000
    fi
    grep -E "^[^ ]+:\$|^ +($parameters) +=" .devices.txt
  } > devices_op.txt
fi
rm -f -- .devices.txt .nodes.txt
exit "$(cat .exit_code)"
"#;

/// Whether there is a file with the waveforms of a simulation in the directory `$1`.
const FIND_WAVEFORMS: &str = r#"
for raw in "$1"/*.raw; do
  if [ -f "$raw" ] && head -c 65536 "$raw" | grep -a -q '^No\. Points: *[1-9]'; then exit 0; fi
done
exit 1
"#;

/// Removes what an earlier run left in the directory `$1` of a server. That may have been one of another circuit, or
/// with other corners. It is no problem for the run if this fails.
const CLEAR_CORNERS: &str = r#"
rm -f -- "${1:?}/summary.json"
for old in "$1"/sim_*; do
  if [ -d "$old" ] && [ ! -L "$old" ]; then rm -rf -- "$old"; fi
done
exit 0
"#;

/// For the Environment Doctor. `$1` is the tool location of the target (may be empty).
const CHECK_NGSPICE: &str = r#"
ngspice=ngspice
if [ -n "$1" ]; then
  for file in "$1" "$1/ngspice" "$1/bin/ngspice"; do
    if [ -f "$file" ] && [ -x "$file" ]; then ngspice=$file; break; fi
  done
fi
command -v "$ngspice" >/dev/null || { echo "ngspice not found"; exit 1; }
"$ngspice" --version | grep -o 'ngspice-[^ ]*'
"#;

/// Looks for models in the same places as [`LINK_PDK`].
const CHECK_MODELS: &str = r#"
for root in "$PDK_ROOT" "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk /usr/share/pdk; do
  if [ -n "$root" ]; then for dir in "$root"/*/libs.tech/ngspice; do
    if [ -d "$dir" ]; then pdk=${dir%/libs.tech/ngspice}; names="$names ${pdk##*/}"; fi
  done; fi
  if [ -n "$names" ]; then echo "$root:$names"; exit 0; fi
done
echo "No PDK with ngspice models found"; exit 1
"#;

fn failed(message: impl Into<String>) -> CoreError {
    CoreError::Backend {
        backend: "spice".into(),
        message: message.into(),
    }
}

fn script_args(script: &str, args: &[&str]) -> Vec<String> {
    let mut all = vec!["-c".to_string(), script.into(), "openhighway".into()];
    all.extend(args.iter().map(|a| a.to_string()));
    all
}

async fn run_script(ctx: &ExecContext, script: &str, args: &[&str]) -> Result<i32> {
    let args = script_args(script, args);
    Ok(ctx.exec("sh", args, BTreeMap::new()).await?.exit_code)
}

/// Deletes the corners of an earlier run, which nobody must take for those of this one.
async fn clear_corners(ctx: &ExecContext) -> Result<()> {
    let dir = work_dir(&ctx.project);
    if ctx.is_remote() {
        run_script(ctx, CLEAR_CORNERS, &[&dir]).await?;
    }
    if let Err(e) = ctx.remove_results(&dir, "sim_", &[SUMMARY_JSON]).await {
        let text =
            format!("Results of an earlier run could not be deleted and may still show up: {e}");
        ctx.log(LogSeverity::Warning, text).await;
    }
    Ok(())
}

/// Runs [`LINK_PDK`]. Returns whether the models have less variation than the process.
async fn link_pdk(ctx: &ExecContext, args: &[&str]) -> Result<bool> {
    let pdk = &ctx.project.pdk;
    let args = script_args(LINK_PDK, args);
    let (output, reason) = ctx.exec_with_reason("sh", args, BTreeMap::new()).await?;
    match output.exit_code {
        0 => Ok(false),
        REDUCED_VARIATION => Ok(true),
        code => Err(link_failure(pdk, code, reason.as_deref())),
    }
}

/// Why [`LINK_PDK`] has failed. The PDK is only to blame if the script says so, and not if a container
/// cannot open the script, for example.
pub(crate) fn link_failure(pdk: &str, exit_code: i32, reason: Option<&str>) -> CoreError {
    if exit_code == NO_PDK {
        return failed(format!("PDK '{pdk}' is not available"));
    }
    let reason = reason.unwrap_or("no error message");
    failed(format!(
        "the link to the models of '{pdk}' could not be created (exit code {exit_code}): {reason}"
    ))
}

#[async_trait]
impl ExecutableBackend for SpiceBackend {
    fn artifacts(&self, project: &ProjectManifest) -> Vec<ArtifactPattern> {
        let sweep = self.sweep(project);
        sweep.map_or(vec![], |sweep| artifacts::patterns(project, &sweep))
    }

    /// `openroad/orfs` has no ngspice.
    fn docker_images(&self) -> &'static [DockerImageFamily] {
        &[DockerImageFamily::IicOsicTools]
    }

    fn tool_checks(&self) -> Vec<ToolCheck> {
        vec![
            ToolCheck {
                id: "ngspice",
                label: "ngspice",
                script: CHECK_NGSPICE.into(),
                required: true,
                hint: "Install ngspice and set its location, or use the Docker image hpretl/iic-osic-tools.",
                command_hint: Some(Install::Package {
                    apt: "ngspice",
                    brew: "ngspice",
                }),
                part_of: None,
            },
            ToolCheck {
                id: "xschem",
                label: "Xschem",
                script: "command -v xschem && xschem --version | head -n 1".into(),
                required: false,
                hint: "Only needed for schematics (.sch). Netlists work without it.",
                command_hint: None,
                part_of: None,
            },
            ToolCheck {
                id: "spice_models",
                label: "PDK Device Models",
                script: CHECK_MODELS.into(),
                required: false,
                hint: "Set PDK_ROOT to the directory with the PDK, or turn off 'Load PDK Models' if the netlist includes its own.",
                command_hint: None,
                part_of: None,
            },
        ]
    }

    fn tool_location(&self, project: &ProjectManifest) -> Option<String> {
        self.sweep(project).ok()?.ngspice_home
    }

    fn check_files(&self, project: &ProjectManifest, workspace: &Workspace) -> Result<()> {
        if let Some(path) = extracted_netlist(project)? {
            check_file(workspace, &path)?;
        }
        let sweep = self.sweep(project)?;
        let schematics = project.source_files.iter().filter(|p| p.ends_with(".sch"));
        let paths: Vec<&String> = netlists(project, &sweep).chain(schematics).collect();
        let readable = Readable::of(workspace, &paths);
        let Readable { files, sources, .. } = &readable;
        // The run tells what is wrong with files that cannot be read here.
        if *sources < paths.len() || top::schematic(project, &files[..*sources])?.is_some() {
            return Ok(());
        }
        // What a schematic contains is only known after its export, and files on another computer may have
        // more circuits.
        if readable.is_complete && !readable.contents().lacks_analysis(&sweep.setup) {
            top::find(project, files, *sources, None, &sweep.setup)?;
        }
        Ok(())
    }

    fn find_mistakes(
        &self,
        project: &ProjectManifest,
        workspace: &Workspace,
    ) -> Vec<PreflightIssue> {
        let Ok(sweep) = self.sweep(project) else {
            return vec![];
        };
        let sources: Vec<&String> = project.source_files.iter().collect();
        let sources = sources.into_iter().filter(|path| is_circuit(path));
        let readable = Readable::of(workspace, &sources.collect::<Vec<_>>());
        // Symbols may bring measurements with them.
        let has_symbols = readable
            .files
            .iter()
            .any(|file| file.path.ends_with(".sch"));
        let mut issues = missing_includes(project, &readable);
        issues.extend(missing_analysis(&readable, &sweep.setup));
        issues.extend(unknown_specs(
            project,
            &sweep.limits,
            sweep.setup.names(),
            readable.files.iter().map(|file| file.text.as_str()),
            readable.is_complete && !has_symbols,
        ));
        issues
    }

    fn max_parallel_nodes(&self, project: &ProjectManifest) -> Option<usize> {
        Some(self.sweep(project).ok()?.max_parallel)
    }

    /// Writes one deck per corner into the run directory of the project.
    async fn prepare(&self, ctx: &ExecContext) -> Result<()> {
        let inputs = inputs(&ctx.project, &self.sweep(&ctx.project)?);
        let uploaded = ctx.runtime.sync_inputs(&inputs).await?;
        if uploaded > 0 {
            let text = format!("Uploaded {uploaded} of {} source files", inputs.len());
            ctx.log(LogSeverity::Info, text).await;
        }
        let files = self.generate_config(&ctx.project)?.files;
        clear_corners(ctx).await?;
        for (name, content) in files {
            let path = format!("{}/{name}", work_dir(&ctx.project));
            ctx.runtime.write_text_file(&path, &content).await?;
            ctx.log(LogSeverity::Info, format!("Wrote {path}")).await;
        }
        Ok(())
    }

    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        let sweep = self.sweep(&ctx.project)?;
        match node.id.as_str() {
            NETLIST_NODE => {
                let warning =
                    write_testbench(ctx, &sweep, &sweep.corners, &work_dir(&ctx.project), false)
                        .await?;
                Ok(NodeOutcome {
                    failed: false,
                    warnings: warning.is_some(),
                    metrics: None,
                })
            }
            SUMMARIZE_NODE => summarize(ctx, &sweep).await,
            id => {
                let corner = sweep.corners.iter().find(|c| node_id(c) == id);
                let corner = corner
                    .ok_or_else(|| CoreError::InvalidGraph(format!("node '{id}' has no corner")))?;
                simulate(ctx, &sweep, corner).await
            }
        }
    }

    fn plan_monte_carlo(&self, request: &MonteCarloRequest) -> Result<MonteCarloPlan> {
        let sweep = self.sweep(&request.project)?;
        let corner = sweep.corner(&request.corner)?;
        let mut specs: BTreeMap<String, SpecLimits> = BTreeMap::new();
        for limit in &sweep.limits {
            // Measurements have the name and the unit of their field.
            let (name, factor) = match field_of(&limit.name) {
                Some((field, factor, _)) => (field, factor),
                None => (limit.name.as_str(), 1.0),
            };
            let value = limit.value * factor;
            let spec = specs.entry(name.into()).or_default();
            if limit.is_minimum {
                spec.min = Some(spec.min.map_or(value, |min| min.max(value)));
            } else {
                spec.max = Some(spec.max.map_or(value, |max| max.min(value)));
            }
        }
        let is_typical_only = sweep.load_models && request.mode != MonteCarloMode::Mismatch;
        let warning = (is_typical_only && corner.process != "tt").then(|| {
            format!(
                "The PDK describes the variation of the process around its typical point only, so that '{}' only sets the temperature and the supply.",
                corner.name
            )
        });
        let no_variation = if !sweep.load_models {
            "Turn on 'Load PDK Models', or give parameters of the netlist a distribution with gauss() or agauss()."
        } else if request.project.pdk.starts_with("ihp-") && request.mode != MonteCarloMode::Process
        {
            "Devices of this PDK only differ from each other if they have the parameter mm_ok=1. Xschem adds it to its netlists, but others need it on every device."
        } else {
            "The circuit may have no devices with statistical models. Parameters of the netlist can have a distribution with gauss() or agauss()."
        };
        Ok(MonteCarloPlan {
            max_parallel: sweep.max_parallel,
            specs,
            warning,
            no_variation: no_variation.into(),
        })
    }

    fn quantity_unit(&self, project: &ProjectManifest, name: &str) -> Option<String> {
        if let Some((_, _, unit)) = field_of(name) {
            return unit.map(String::from);
        }
        let sweep = self.sweep(project).ok()?;
        sweep.setup.unit(name).map(String::from)
    }

    async fn prepare_monte_carlo(
        &self,
        ctx: &ExecContext,
        request: &MonteCarloRequest,
        dir: &str,
    ) -> Result<Option<String>> {
        let sweep = self.sweep(&ctx.project)?;
        let inputs = inputs(&ctx.project, &sweep);
        ctx.runtime.sync_inputs(&inputs).await?;
        // All trials have the same supply, which should be that of the corner.
        let corners = [sweep.nominal()?, sweep.corner(&request.corner)?];
        let process_varies = request.mode != MonteCarloMode::Mismatch;
        write_testbench(ctx, &sweep, &corners, dir, process_varies).await
    }

    async fn run_trial(
        &self,
        ctx: &ExecContext,
        request: &MonteCarloRequest,
        trial: &Trial,
    ) -> Result<TrialOutcome> {
        let sweep = self.sweep(&ctx.project)?;
        let corner = sweep.corner(&request.corner)?;
        let variation = Variation {
            mode: request.mode,
            seed: trial.seed,
        };
        let deck = deck(&ctx.project, &sweep, &corner, Some(variation));
        let path = format!("{}/{DECK}", trial.dir);
        ctx.runtime.write_text_file(&path, &deck).await?;
        // Usually, other trials run at the same time.
        let simulated = run_deck(ctx, &sweep, &corner, &trial.dir, true).await;
        let simulated = simulated.map_err(|e| match e {
            // sky130 has them for some sizes only.
            CoreError::Backend { message, .. }
                if message.contains(NO_MODEL_FITS) && request.mode != MonteCarloMode::Mismatch =>
            {
                failed(format!(
                    "{message}. The models for a varying process may not cover all sizes that others do. Use a size that they have, or vary the mismatch only"
                ))
            }
            e => e,
        })?;
        if let Some(problem) = simulated.problem {
            return Err(failed(problem));
        }
        let metrics = simulated.metrics;
        if has_no_results(&metrics) && sweep.setup.is_empty() {
            return Err(failed(
                "the simulation measured nothing, so that there is nothing to compare between trials; add `.meas` cards to the testbench",
            ));
        }
        show_results(ctx, &trial.dir).await?;
        Ok(TrialOutcome {
            passed: metrics.passed,
            measurements: quantities(&metrics),
            failed_specs: metrics.failed_specs,
        })
    }

    fn device_models(&self, pdk: &str, corner: &str, dir: &str) -> Result<Option<DeviceModels>> {
        config::device_models(pdk, corner, dir).map(Some)
    }
}

/// The netlists among the sources. The extracted one may be one of them as well.
fn netlists<'a>(project: &'a ProjectManifest, sweep: &Sweep) -> impl Iterator<Item = &'a String> {
    let is_extracted = |path: &String| sweep.extracted.as_ref() == Some(path);
    let sources = project.source_files.iter();
    sources.filter(move |path| is_netlist(path) && !is_extracted(path))
}

/// Files of the workspace that are needed on the execution target.
fn inputs(project: &ProjectManifest, sweep: &Sweep) -> Vec<String> {
    let mut inputs = project.source_files.clone();
    inputs.extend(sweep.extracted.clone().filter(|p| !inputs.contains(p)));
    inputs
}

/// Tells which netlist the results are of, so that they can be compared to those of the other one.
fn sim_view(sweep: &Sweep) -> (String, serde_json::Value) {
    let view = match sweep.extracted {
        Some(_) => AnalogSimView::PostLayoutPex,
        None => AnalogSimView::Schematic,
    };
    (SIM_VIEW_KEY.into(), json!(view))
}

/// What the `netlist` node does: exports the schematic if there is one, and adds what is missing to
/// run it. The testbench goes to `dir`, for all simulations in directories below it, in which the process
/// may vary. Returns a warning that was also logged.
async fn write_testbench(
    ctx: &ExecContext,
    sweep: &Sweep,
    corners: &[Corner],
    dir: &str,
    process_varies: bool,
) -> Result<Option<String>> {
    let project = &ctx.project;
    let link = format!("{dir}/{PDK_LINK}");
    let root = sweep.pdk_root.as_deref().unwrap_or_default();
    let required = sweep.load_models.to_string();
    let process_varies = (process_varies && sweep.load_models).to_string();
    let args = [&link, &project.pdk, root, &required, &process_varies];
    let has_reduced_variation = link_pdk(ctx, &args).await?;
    let is_replaced = |file: &str| sweep.load_models && is_model_file(&project.pdk, file);

    let mut contents = Contents::default();
    let mut files: Vec<Source> = Vec::new();
    for source in netlists(project, sweep) {
        let text = match read_if_exists(ctx, source).await? {
            Some(text) => text,
            None => return Err(CoreError::NotFound(format!("source file '{source}'"))),
        };
        contents.scan(&text);
        // Otherwise, all corners would be simulated with the models of the same one.
        if let Some(library) = contents.libraries.iter().find(|file| is_replaced(file)) {
            return Err(CoreError::Config(format!(
                "'{source}' loads the models of a fixed corner from '{library}'. Remove that line, or turn off 'Load PDK Models'"
            )));
        }
        files.push(Source {
            path: source.clone(),
            text,
        });
    }
    let mut drawn = files.clone();
    for path in project.source_files.iter().filter(|p| p.ends_with(".sch")) {
        let text = read_if_exists(ctx, path).await?;
        let path = path.clone();
        drawn.extend(text.map(|text| Source { path, text }));
    }
    let schematic = top::schematic(project, &drawn)?;
    if let Some(schematic) = schematic {
        ctx.log(LogSeverity::Info, format!("Exporting {schematic}"))
            .await;
        let args = [dir, &project.pdk, EXPORTED, schematic];
        if run_script(ctx, RUN_XSCHEM, &args).await? != 0 {
            return Err(failed(format!("Xschem could not export '{schematic}'")));
        }
        let path = format!("{dir}/{EXPORTED}");
        let exported = ctx.runtime.read_text_file(&path).await?;
        let adapted = adapt_export(&exported, is_replaced, !sweep.setup.is_empty());
        ctx.runtime.write_text_file(&path, &adapted).await?;
        contents.scan(&adapted);
        files.push(Source {
            path,
            text: adapted,
        });
    }

    let all = post_layout::with_included(ctx, &files).await?;
    let included = all[files.len()..].iter();
    included.for_each(|file| contents.scan_analyses(&file.text));
    if contents.lacks_analysis(&sweep.setup) {
        return Err(CoreError::Config(NO_ANALYSIS.into()));
    }
    let texts: Vec<&str> = all.iter().map(|file| file.text.as_str()).collect();
    let supply = FixedSupply::find(&texts, sweep.vdd_v);
    let schematic = schematic.map(String::as_str);
    let top::Top { name: top, note } =
        top::find(project, &all, files.len(), schematic, &sweep.setup)?;
    if let Some(note) = note {
        ctx.log(LogSeverity::Info, note).await;
    }
    let (source, cell) = simulated_circuit(&all, &top, schematic, dir);
    let source = sweep.extracted.clone().or(source);
    let files = match &sweep.extracted {
        Some(extracted) => {
            let circuit = (extracted.as_str(), top.as_str());
            post_layout::replace_circuit(ctx, dir, circuit, files, &mut contents).await?
        }
        None => files
            .iter()
            .map(|file| path_from(dir, &file.path))
            .collect(),
    };
    let (mut text, warning) = testbench(&files, &contents, &top, sweep.load_cap_pf, &sweep.setup)?;
    let mut warnings: Vec<String> = warning.into_iter().collect();
    if has_reduced_variation {
        warnings.push("The PDK has no models in libs.tech/ngspice, so that those of libs.tech/combined are used. The process varies much less there than in reality.".into());
    }
    if let Some(supply) = supply.filter(|_| !uses_supply(&text))
        && let Some(warning) = supply.summary(corners, sweep.vdd_v)
    {
        // For the simulations.
        text = format!("{SUPPLY_COMMENT}{warning}\n{}{text}", supply.comment());
        warnings.push(warning);
    }
    // For the operating points, which belong to this circuit only.
    for (comment, value) in [(CELL_COMMENT, cell), (SOURCE_COMMENT, source)] {
        if let Some(value) = value.filter(|value| !value.contains('\n')) {
            text = format!("{comment}{value}\n{text}");
        }
    }
    let path = format!("{dir}/{TESTBENCH}");
    ctx.runtime.write_text_file(&path, &text).await?;
    ctx.log(LogSeverity::Info, format!("Wrote {path}")).await;
    for warning in &warnings {
        ctx.log(LogSeverity::Warning, warning).await;
    }
    Ok((!warnings.is_empty()).then(|| warnings.join(" ")))
}

/// The file and the name of the circuit that is simulated. `files` are the netlists and what they include, one of
/// which has been exported from the schematic to the directory. A testbench may have no name.
fn simulated_circuit(
    files: &[Source],
    top: &str,
    schematic: Option<&str>,
    dir: &str,
) -> (Option<String>, Option<String>) {
    let is_top = |name: &str| name.eq_ignore_ascii_case(top);
    let defines = |file: &&Source| subcircuits(&file.text).iter().any(|s| is_top(&s.name));
    let exported = format!("{dir}/{EXPORTED}");
    let drawn = |file: &Source| match schematic {
        Some(schematic) if file.path == exported => schematic.to_string(),
        _ => file.path.clone(),
    };
    if let Some(file) = files.iter().find(defines) {
        return (Some(drawn(file)), Some(top.into()));
    }
    match schematic {
        Some(schematic) => (Some(schematic.into()), Some(top::stem(schematic).into())),
        None => (files.first().map(drawn), None),
    }
}

/// What a simulation has come to.
struct Simulated {
    metrics: AnalogCornerMetrics,
    /// Names of measurements that failed.
    failed: Vec<String>,
    /// One of the configured analyses has failed, for instance because it does not converge. The metrics are
    /// those of the analyses before it.
    problem: Option<String>,
    /// Why some of the metrics are not known.
    warning: Option<String>,
}

/// Runs the deck in a directory next to the testbench, and evaluates the results.
async fn run_deck(
    ctx: &ExecContext,
    sweep: &Sweep,
    corner: &Corner,
    dir: &str,
    has_company: bool,
) -> Result<Simulated> {
    let project = &ctx.project;
    let home = sweep.ngspice_home.as_deref().or(match &project.target {
        ExecutionTargetConfig::Local { tool_root } => tool_root.as_deref(),
        _ => None,
    });
    let pdk = if sweep.load_models { &project.pdk } else { "" };
    ctx.log(LogSeverity::Info, format!("$ ngspice -b {dir}/{DECK}"))
        .await;
    let settings = if sweep.setup.has_noise() {
        // Resistors of a PDK are expressions, which do not make any noise by default.
        "set enable_noisy_r"
    } else {
        ""
    };
    let parameters = DEVICE_PARAMETERS.join("|");
    let home = home.unwrap_or_default().trim();
    let threads = if has_company { "1" } else { "" };
    let args = [home, dir, pdk, settings, &parameters, threads];
    let exit_code = run_script(ctx, RUN_NGSPICE, &args).await?;
    let simulated = evaluate(ctx, sweep, corner, dir, exit_code).await?;
    if simulated.problem.is_some() {
        return Ok(simulated);
    }
    if !simulated.failed.is_empty() {
        let text = format!("Failed measurements: {}", simulated.failed.join(", "));
        ctx.log(LogSeverity::Warning, text).await;
    } else if has_no_results(&simulated.metrics) {
        let text = "The testbench has no measurements, so that the waveforms are the only result. Add `.meas` cards to compare numbers with specifications.";
        ctx.log(LogSeverity::Info, text).await;
    }
    Ok(simulated)
}

/// Whether a simulation left waveforms at most.
fn has_no_results(metrics: &AnalogCornerMetrics) -> bool {
    let quantities = quantities(metrics);
    quantities.keys().all(|name| name == NON_SATURATED)
}

/// What all corners have in common.
async fn read_testbench(ctx: &ExecContext) -> Result<String> {
    let path = format!("{}/{TESTBENCH}", work_dir(&ctx.project));
    Ok(read_if_exists(ctx, &path).await?.unwrap_or_default())
}

/// Tells that a corner was simulated with another supply than its own.
fn supply_warnings(testbench: &str, sweep: &Sweep, corner: &Corner) -> Vec<String> {
    let supply = FixedSupply::of_testbench(testbench);
    let warning = supply.and_then(|supply| supply.warning(corner, sweep.vdd_v));
    warning.into_iter().collect()
}

/// A `sim_<corner>` node.
async fn simulate(ctx: &ExecContext, sweep: &Sweep, corner: &Corner) -> Result<NodeOutcome> {
    let dir = format!("{}/{}", work_dir(&ctx.project), node_id(corner));
    let has_company = sweep.max_parallel > 1 && sweep.corners.len() > 1;
    let Simulated {
        mut metrics,
        problem,
        warning,
        ..
    } = run_deck(ctx, sweep, corner, &dir, has_company).await?;
    if let Some(problem) = &problem {
        let text = format!("{problem}. The results of the analyses before that are kept.");
        ctx.log(LogSeverity::Error, text).await;
    } else if !metrics.passed {
        let reasons = metrics.failed_specs.join("; ");
        let text = format!(
            "Corner {} misses its specifications: {reasons}",
            corner.name
        );
        ctx.log(LogSeverity::Warning, text).await;
    }
    if let Some(warning) = &warning {
        ctx.log(LogSeverity::Warning, warning).await;
    }
    show_results(ctx, &dir).await?;
    let mut extra = BTreeMap::from([sim_view(sweep)]);
    let testbench = read_testbench(ctx).await?;
    metrics
        .warnings
        .extend(supply_warnings(&testbench, sweep, corner));
    for warning in &metrics.warnings {
        ctx.log(LogSeverity::Warning, warning).await;
    }
    let mut lines = testbench.lines();
    if let Some(warning) = lines.find_map(|line| line.strip_prefix(SUPPLY_COMMENT)) {
        extra.insert(SUPPLY_WARNING_KEY.into(), json!(warning));
    }
    Ok(NodeOutcome {
        failed: problem.is_some(),
        warnings: !metrics.passed || !metrics.warnings.is_empty() || warning.is_some(),
        metrics: Some(RunMetrics {
            digital: None,
            analog_corners: vec![metrics],
            extra,
        }),
    })
}

/// Makes the `.raw` files and the device table of a simulation available to the viewers.
async fn fetch_results(ctx: &ExecContext, dir: &str) -> Result<()> {
    if !matches!(ctx.project.target, ExecutionTargetConfig::SshRemote { .. }) {
        return Ok(()); // They are in the workspace already.
    }
    let args = [
        dir,
        "-maxdepth",
        "1",
        "(",
        "-name",
        "*.raw",
        "-o",
        "-name",
        DEVICE_TABLE,
        ")",
        "-size",
        "+0",
    ];
    let args = args.map(String::from).to_vec();
    let (_, lines) = ctx.exec_capture("find", args).await?;
    // Login scripts may print messages of their own.
    for path in lines.iter().filter(|line| line.starts_with(dir)) {
        ctx.fetch_artifact(path).await?;
    }
    Ok(())
}

/// Like [`fetch_results`]. Metrics are complete without them, so only a cancellation is a failure.
async fn show_results(ctx: &ExecContext, dir: &str) -> Result<()> {
    match fetch_results(ctx, dir).await {
        Err(e) if !matches!(e, CoreError::Cancelled) => {
            let text = format!("The waveforms and operating points cannot be displayed: {e}");
            ctx.log(LogSeverity::Warning, text).await;
            Ok(())
        }
        result => result,
    }
}

/// Reads the results that a simulation left behind.
async fn evaluate(
    ctx: &ExecContext,
    sweep: &Sweep,
    corner: &Corner,
    dir: &str,
    exit_code: i32,
) -> Result<Simulated> {
    let aborted = format!("ngspice failed with exit code {exit_code}");
    let log = read_if_exists(ctx, &format!("{dir}/{LOG}")).await?;
    let Some(log) = log else {
        return Err(failed(aborted));
    };
    let mut measurements = parse_log(&log);
    let problem = match &measurements.fatal {
        Some(message) => Some(format!("the simulation failed: {message}")),
        None => (exit_code != 0).then(|| match root_cause(&log) {
            Some(cause) => format!("{aborted}: {cause}"),
            None => aborted,
        }),
    };
    let ac_raw = match read_if_exists(ctx, &format!("{dir}/{AC_RAW}")).await {
        // Testbenches of the user write it in the binary format unless they choose another one. It is for the
        // viewer then, and the metrics are those that the testbench measures.
        Err(CoreError::Io(e)) if e.kind() == ErrorKind::InvalidData => None,
        result => result?,
    };
    let devices = read_if_exists(ctx, &format!("{dir}/{DEVICE_TABLE}")).await?;
    let devices = devices.as_deref().map(parse_device_table);
    if let Some(problem) = &problem {
        // The configured ones stop at the first that fails, and what the others have written is complete.
        let has_results = ac_raw.is_some() || devices.is_some() || !measurements.values.is_empty();
        if !measurements.is_configured || !has_results {
            return Err(failed(problem));
        }
    }
    if measurements.is_configured {
        measurements.require(sweep.setup.names());
    }
    let outputs = Outputs {
        ac_raw: ac_raw.as_deref(),
        devices: devices.as_ref(),
    };
    let node = &sweep.output_node;
    let mut metrics = corner_metrics(corner, &measurements, &outputs, node, &sweep.limits);
    if let Some(problem) = &problem {
        metrics.passed = false;
        metrics.failed_specs.insert(0, problem.clone());
    }
    // Testbenches that measure the gain on their own do not need the output, unless someone has chosen it.
    let needs_output = sweep.setup.output_node().is_some() || metrics.dc_gain_db.is_none();
    let warning = ac_raw.filter(|_| needs_output);
    let warning = warning.and_then(|raw| missing_output(&raw, node));
    // Without measurements, the waveforms are the result. Without any of both, an empty row that counts
    // as passed would be misleading.
    let is_empty = has_no_results(&metrics) && measurements.failed.is_empty();
    if is_empty
        && !measurements.is_configured
        && run_script(ctx, FIND_WAVEFORMS, &[dir]).await? != 0
    {
        return Err(failed(
            "the simulation measured nothing, and wrote no waveforms; add an analysis such as `.tran` or `.meas` cards to the testbench",
        ));
    }
    Ok(Simulated {
        metrics,
        failed: measurements.failed,
        problem,
        warning,
    })
}

async fn summarize(ctx: &ExecContext, sweep: &Sweep) -> Result<NodeOutcome> {
    let testbench = read_testbench(ctx).await?;
    let mut corners = Vec::new();
    // Corners that have another supply than their own.
    let mut warned = 0;
    for corner in &sweep.corners {
        let dir = format!("{}/{}", work_dir(&ctx.project), node_id(corner));
        let mut metrics = evaluate(ctx, sweep, corner, &dir, 0).await?.metrics;
        let supply = supply_warnings(&testbench, sweep, corner);
        warned += usize::from(!supply.is_empty());
        metrics.warnings.extend(supply);
        corners.push(metrics);
    }
    let summary = results::summary(&corners);
    let path = format!("{}/{SUMMARY_JSON}", work_dir(&ctx.project));
    let text = serde_json::to_string_pretty(&json!({ "summary": summary, "corners": corners }))?;
    ctx.runtime.write_text_file(&path, &text).await?;

    let passed = corners.iter().filter(|c| c.passed).count();
    let warnings = passed < corners.len() || corners.iter().any(|c| !c.warnings.is_empty());
    let severity = if warnings {
        LogSeverity::Warning
    } else {
        LogSeverity::Info
    };
    let note = match warned {
        0 => String::new(),
        count => format!(", {count} with another supply than their own"),
    };
    let text = format!(
        "{passed} of {} corners passed{note}, see {path}",
        corners.len()
    );
    ctx.log(severity, text).await;
    Ok(NodeOutcome {
        failed: false,
        warnings,
        metrics: Some(RunMetrics {
            digital: None,
            analog_corners: corners,
            extra: BTreeMap::from([(SUMMARY_KEY.into(), summary), sim_view(sweep)]),
        }),
    })
}

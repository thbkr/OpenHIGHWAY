//! Exports netlists and runs ngspice through the `ExecutionRuntime`.

use async_trait::async_trait;
use openhighway_backend_common::{read_if_exists, work_dir};
use openhighway_core::{
    AnalogCornerMetrics, CoreError, ExecutionTargetConfig, FlowBackend, FlowNode, LogSeverity,
    ProjectManifest, Result, RunMetrics,
};
use openhighway_executor::{ExecContext, ExecutableBackend, NodeOutcome, ToolCheck};
use openhighway_runtime::DockerImageFamily;
use serde_json::json;
use std::collections::BTreeMap;

use crate::config::{Corner, DECK, PDK_LINK, Sweep, TESTBENCH, is_model_file, node_id};
use crate::netlist::{Contents, adapt_export, testbench};
use crate::results::{self, corner_metrics, parse_log};
use crate::{NETLIST_NODE, SUMMARIZE_NODE, SUMMARY_KEY, SpiceBackend};

pub(crate) const LOG: &str = "ngspice.log";
pub(crate) const AC_RAW: &str = "ac.raw";
const SUMMARY_JSON: &str = "summary.json";
/// Netlist exported from a schematic.
const EXPORTED: &str = "schematic.spice";

/// Links the PDK into the run directory. Arguments: link, PDK, configured PDK root (may be
/// empty), and whether the PDK is required.
const LINK_PDK: &str = r#"
link=$1; pdk=$2; configured=$3; required=$4
rm -f -- "${link:?}"
if [ -n "$configured" ]; then
  set -- "$configured"
else
  set -- "$PDK_ROOT" "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk /usr/share/pdk
fi
for root in "$@"; do
  if [ -n "$root" ] && [ -d "$root/$pdk/libs.tech" ]; then
    ln -s "$(cd "$root/$pdk" && pwd)" "$link" && echo "Using PDK $root/$pdk"
    exit
  fi
done
if [ "$required" = true ]; then
  echo "[ERROR] PDK $pdk not found${configured:+ in '$configured'}. Set 'PDK Location' in the project settings, or turn off 'Load PDK Models' if the netlist does not need them." >&2
  exit 3
fi
"#;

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
/// corner, and the PDK if its models are used.
const RUN_NGSPICE: &str = r#"
configured=$1; dir=$2; pdk=$3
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
rm -f -- ngspice.log .exit_code .spiceinit ./*.raw
if [ -n "$pdk" ]; then
  # Settings the models rely on. Images may preset those of another PDK.
  case $pdk in
    ihp-*) for model in ../pdk/libs.tech/ngspice/osdi/*.osdi; do echo "osdi '$model'"; done ;;
    *) echo "set ngbehavior=hsa" ;;
  esac > .spiceinit
  echo "set ng_nomodcheck" >> .spiceinit
  SPICE_USERINIT_DIR=$PWD; export SPICE_USERINIT_DIR
fi
# Corners already run side by side.
OMP_NUM_THREADS=${OMP_NUM_THREADS:-1}; export OMP_NUM_THREADS
{ "$ngspice" -b deck.spice 2>&1; echo $? > .exit_code; } | tee ngspice.log
exit "$(cat .exit_code)"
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

async fn run_script(ctx: &ExecContext, script: &str, args: &[&str]) -> Result<i32> {
    let mut all = vec!["-c".to_string(), script.into(), "openhighway".into()];
    all.extend(args.iter().map(|a| a.to_string()));
    Ok(ctx.exec("sh", all, BTreeMap::new()).await?.exit_code)
}

#[async_trait]
impl ExecutableBackend for SpiceBackend {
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
                command_hint: Some("sudo apt-get install ngspice"),
            },
            ToolCheck {
                id: "xschem",
                label: "Xschem",
                script: "command -v xschem && xschem --version | head -n 1".into(),
                required: false,
                hint: "Only needed for schematics (.sch). Netlists work without it.",
                command_hint: None,
            },
            ToolCheck {
                id: "spice_models",
                label: "PDK Device Models",
                script: CHECK_MODELS.into(),
                required: false,
                hint: "Set PDK_ROOT to the directory with the PDK, or turn off 'Load PDK Models' if the netlist includes its own.",
                command_hint: None,
            },
        ]
    }

    fn max_parallel_nodes(&self, project: &ProjectManifest) -> Option<usize> {
        Some(self.sweep(project).ok()?.max_parallel)
    }

    /// Writes one deck per corner into the run directory of the project.
    async fn prepare(&self, ctx: &ExecContext) -> Result<()> {
        let sources = &ctx.project.source_files;
        let uploaded = ctx.runtime.sync_inputs(sources).await?;
        if uploaded > 0 {
            let text = format!("Uploaded {uploaded} of {} source files", sources.len());
            ctx.log(LogSeverity::Info, text).await;
        }
        for (name, content) in self.generate_config(&ctx.project)?.files {
            let path = format!("{}/{name}", work_dir(&ctx.project));
            ctx.runtime.write_text_file(&path, &content).await?;
            ctx.log(LogSeverity::Info, format!("Wrote {path}")).await;
        }
        Ok(())
    }

    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        let sweep = self.sweep(&ctx.project)?;
        match node.id.as_str() {
            NETLIST_NODE => write_testbench(ctx, &sweep).await,
            SUMMARIZE_NODE => summarize(ctx, &sweep).await,
            id => {
                let corner = sweep.corners.iter().find(|c| node_id(c) == id);
                let corner = corner
                    .ok_or_else(|| CoreError::InvalidGraph(format!("node '{id}' has no corner")))?;
                simulate(ctx, &sweep, corner).await
            }
        }
    }
}

/// The `netlist` node: exports the schematic if there is one, and adds what is missing to run it.
async fn write_testbench(ctx: &ExecContext, sweep: &Sweep) -> Result<NodeOutcome> {
    let project = &ctx.project;
    let dir = work_dir(project);
    let link = format!("{dir}/{PDK_LINK}");
    let root = sweep.pdk_root.as_deref().unwrap_or_default();
    let required = sweep.load_models.to_string();
    if run_script(ctx, LINK_PDK, &[&link, &project.pdk, root, &required]).await? != 0 {
        return Err(failed(format!("PDK '{}' is not available", project.pdk)));
    }
    let is_replaced = |file: &str| sweep.load_models && is_model_file(&project.pdk, file);

    let mut contents = Contents::default();
    let mut files = Vec::new();
    // Symbols are only listed so that they are uploaded to a server.
    let is_netlist = |path: &&String| !path.ends_with(".sch") && !path.ends_with(".sym");
    for source in project.source_files.iter().filter(is_netlist) {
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
        files.push(if source.starts_with('/') {
            source.clone()
        } else {
            // From the run directory to the root of the project.
            format!("../../{source}")
        });
    }
    if let Some(schematic) = top_schematic(project)? {
        ctx.log(LogSeverity::Info, format!("Exporting {schematic}"))
            .await;
        let args = [&dir, &project.pdk, EXPORTED, schematic];
        if run_script(ctx, RUN_XSCHEM, &args).await? != 0 {
            return Err(failed(format!("Xschem could not export '{schematic}'")));
        }
        let path = format!("{dir}/{EXPORTED}");
        let exported = ctx.runtime.read_text_file(&path).await?;
        let adapted = adapt_export(&exported, is_replaced);
        ctx.runtime.write_text_file(&path, &adapted).await?;
        contents.scan(&adapted);
        files.push(EXPORTED.into());
    }

    let top = &project.top_module;
    let (text, warning) = testbench(&files, &contents, top, sweep.load_cap_pf)?;
    let path = format!("{dir}/{TESTBENCH}");
    ctx.runtime.write_text_file(&path, &text).await?;
    ctx.log(LogSeverity::Info, format!("Wrote {path}")).await;
    let warnings = warning.is_some();
    if let Some(warning) = warning {
        ctx.log(LogSeverity::Warning, warning).await;
    }
    Ok(NodeOutcome {
        warnings,
        metrics: None,
    })
}

/// The schematic to export. Others are cells used by it, which Xschem finds itself.
fn top_schematic(project: &ProjectManifest) -> Result<Option<&String>> {
    let sources = project.source_files.iter();
    let schematics: Vec<&String> = sources.filter(|path| path.ends_with(".sch")).collect();
    let file_name = format!("{}.sch", project.top_module);
    let top = schematics
        .iter()
        .find(|path| path.rsplit('/').next() == Some(&file_name));
    match (top, &schematics[..]) {
        (Some(top), _) => Ok(Some(top)),
        (None, []) => Ok(None),
        (None, [only]) => Ok(Some(only)),
        (None, _) => Err(CoreError::Config(format!(
            "there are several schematics, but none is named '{file_name}' after the top cell"
        ))),
    }
}

/// A `sim_<corner>` node.
async fn simulate(ctx: &ExecContext, sweep: &Sweep, corner: &Corner) -> Result<NodeOutcome> {
    let project = &ctx.project;
    let dir = format!("{}/{}", work_dir(project), node_id(corner));
    let home = sweep.ngspice_home.as_deref().or(match &project.target {
        ExecutionTargetConfig::Local { tool_root } => tool_root.as_deref(),
        _ => None,
    });
    let pdk = if sweep.load_models { &project.pdk } else { "" };
    ctx.log(LogSeverity::Info, format!("$ ngspice -b {dir}/{DECK}"))
        .await;
    let args = [home.unwrap_or_default().trim(), &dir, pdk];
    let exit_code = run_script(ctx, RUN_NGSPICE, &args).await?;
    if exit_code != 0 {
        return Err(failed(format!("ngspice failed with exit code {exit_code}")));
    }

    let metrics = evaluate(ctx, sweep, corner).await?;
    if !metrics.passed {
        let text = format!("Corner {} misses its specifications", corner.name);
        ctx.log(LogSeverity::Warning, text).await;
    }
    if let Err(e) = fetch_waveforms(ctx, &dir).await {
        if matches!(e, CoreError::Cancelled) {
            return Err(e);
        }
        // The metrics are complete without them.
        let text = format!("The waveforms cannot be displayed: {e}");
        ctx.log(LogSeverity::Warning, text).await;
    }
    Ok(NodeOutcome {
        warnings: !metrics.passed,
        metrics: Some(RunMetrics {
            analog_corners: vec![metrics],
            ..RunMetrics::default()
        }),
    })
}

/// Makes the `.raw` files of a corner available to the waveform viewer.
async fn fetch_waveforms(ctx: &ExecContext, dir: &str) -> Result<()> {
    if !matches!(ctx.project.target, ExecutionTargetConfig::SshRemote { .. }) {
        return Ok(()); // They are in the workspace already.
    }
    let args = [dir, "-maxdepth", "1", "-name", "*.raw", "-size", "+0"];
    let args = args.map(String::from).to_vec();
    let (_, lines) = ctx.exec_capture("find", args).await?;
    // Login scripts may print messages of their own.
    for path in lines.iter().filter(|line| line.starts_with(dir)) {
        ctx.fetch_artifact(path).await?;
    }
    Ok(())
}

/// Reads the results that a corner left behind.
async fn evaluate(
    ctx: &ExecContext,
    sweep: &Sweep,
    corner: &Corner,
) -> Result<AnalogCornerMetrics> {
    let dir = format!("{}/{}", work_dir(&ctx.project), node_id(corner));
    let log = ctx.runtime.read_text_file(&format!("{dir}/{LOG}")).await?;
    let measurements = parse_log(&log);
    if let Some(message) = &measurements.fatal {
        return Err(failed(format!("the simulation failed: {message}")));
    }
    let ac_raw = read_if_exists(ctx, &format!("{dir}/{AC_RAW}")).await?;
    let metrics = corner_metrics(
        corner,
        &measurements,
        ac_raw.as_deref(),
        &sweep.output_node,
        &sweep.limits,
    );
    let fields = [
        metrics.dc_gain_db,
        metrics.ugbw_hz,
        metrics.phase_margin_deg,
        metrics.power_mw,
    ];
    if fields.iter().all(Option::is_none)
        && metrics.custom_specs.is_empty()
        && measurements.failed.is_empty()
    {
        // An empty row that counts as passed would be misleading.
        return Err(failed(
            "the simulation measured nothing; add `.meas` cards to the testbench",
        ));
    }
    Ok(metrics)
}

async fn summarize(ctx: &ExecContext, sweep: &Sweep) -> Result<NodeOutcome> {
    let mut corners = Vec::new();
    for corner in &sweep.corners {
        corners.push(evaluate(ctx, sweep, corner).await?);
    }
    let summary = results::summary(&corners);
    let path = format!("{}/{SUMMARY_JSON}", work_dir(&ctx.project));
    let text = serde_json::to_string_pretty(&json!({ "summary": summary, "corners": corners }))?;
    ctx.runtime.write_text_file(&path, &text).await?;

    let passed = corners.iter().filter(|c| c.passed).count();
    let warnings = passed < corners.len();
    let severity = if warnings {
        LogSeverity::Warning
    } else {
        LogSeverity::Info
    };
    let text = format!("{passed} of {} corners passed, see {path}", corners.len());
    ctx.log(severity, text).await;
    Ok(NodeOutcome {
        warnings,
        metrics: Some(RunMetrics {
            digital: None,
            analog_corners: corners,
            extra: BTreeMap::from([(SUMMARY_KEY.into(), summary)]),
        }),
    })
}

//! Runs ORFS make targets through the `ExecutionRuntime` and collects their reports.

use async_trait::async_trait;
use openhighway_core::{
    CoreError, ExecutionTargetConfig, FlowBackend, FlowNode, LogSeverity, Result, RunMetrics,
};
use openhighway_executor::{ExecContext, ExecutableBackend, NodeOutcome};
use openhighway_runtime::ExecOutput;
use std::collections::{BTreeMap, BTreeSet};

use crate::OrfsBackend;
use crate::config::{CONFIG_MK, flow_home, work_dir};
use crate::reports::{
    self, FINAL_DEF, FINAL_GDS, FINISH_RPT, LAYOUT_DOCUMENT_KEY, METADATA, OVERLAY_MARKERS_KEY,
    ROUTE_DRC_RPT,
};

/// Locates ORFS wherever the runtime executes, then becomes `make`. `$1` is the configured ORFS
/// location (may be empty), the remaining arguments go to make.
///
/// Tools that were not built inside the ORFS tree are taken from `PATH`. That is the situation
/// in `hpretl/iic-osic-tools`, which ships the tools but expects ORFS itself to be mounted.
const RUN_MAKE: &str = r#"
configured=$1; shift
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
exec make --file="$flow/Makefile" "$@"
"#;

fn make_args(ctx: &ExecContext, goals: &[&str]) -> Vec<String> {
    let project = &ctx.project;
    let configured = match &project.target {
        _ if flow_home(project).is_some() => flow_home(project),
        ExecutionTargetConfig::Local { tool_root } => tool_root.as_deref(),
        _ => None,
    };
    let dir = work_dir(project);
    let mut args = vec![
        "-c".to_string(),
        RUN_MAKE.to_string(),
        "orfs-make".to_string(),
        configured.unwrap_or_default().trim().to_string(),
        format!("DESIGN_CONFIG=./{dir}/{CONFIG_MK}"),
        format!("WORK_HOME=./{dir}"),
    ];
    args.extend(goals.iter().map(|g| g.to_string()));
    args
}

async fn make(ctx: &ExecContext, goal: &str) -> Result<()> {
    let dir = work_dir(&ctx.project);
    let command = format!("make DESIGN_CONFIG=./{dir}/{CONFIG_MK} WORK_HOME=./{dir} {goal}");
    ctx.log(LogSeverity::Info, format!("$ {command}")).await;
    let args = make_args(ctx, &[goal]);
    match ctx.exec("sh", args, BTreeMap::new()).await? {
        ExecOutput { exit_code: 0 } => Ok(()),
        ExecOutput { exit_code } => Err(CoreError::Backend {
            backend: "orfs".into(),
            message: format!("`make {goal}` failed with exit code {exit_code}"),
        }),
    }
}

#[async_trait]
impl ExecutableBackend for OrfsBackend {
    /// Writes `config.mk` and `constraint.sdc` into the run directory of the project.
    async fn prepare(&self, ctx: &ExecContext) -> Result<()> {
        let sources = &ctx.project.source_files;
        let uploaded = ctx.runtime.sync_inputs(sources).await?;
        if uploaded > 0 {
            let text = format!("Uploaded {uploaded} of {} source files", sources.len());
            ctx.log(LogSeverity::Info, text).await;
        }

        let dir = work_dir(&ctx.project);
        let mut outdated = Vec::new();
        let mut had_config = false;
        for (name, content) in self.generate_config(&ctx.project)?.files {
            let path = format!("{dir}/{name}");
            let existing = read_if_exists(ctx, &path).await?;
            had_config |= name == CONFIG_MK && existing.is_some();
            // Unchanged files are left alone: make compares the timestamp of the SDC file.
            if existing.as_deref() != Some(content.as_str()) {
                outdated.push((path, content));
            }
        }
        if outdated.is_empty() {
            return Ok(());
        }
        if had_config {
            // ORFS does not track changed variables and would keep serving the old results.
            // Cleaning precedes writing, so an interrupted clean is repeated on the next run.
            ctx.log(
                LogSeverity::Info,
                "Configuration changed, discarding previous results",
            )
            .await;
            make(ctx, "clean_all").await?;
        }
        for (path, content) in outdated {
            ctx.runtime.write_text_file(&path, &content).await?;
            ctx.log(LogSeverity::Info, format!("Wrote {path}")).await;
        }
        Ok(())
    }

    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        let goal = node
            .backend_params
            .get("make_target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CoreError::InvalidGraph(format!("node '{}' has no make_target", node.id))
            })?;
        make(ctx, goal).await?;
        let mut warnings = false;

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
                    warnings: true,
                    metrics: None,
                });
            }
        };
        if node.id == "finish" {
            match publish_layout(ctx, &mut metrics).await {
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
            warnings: warnings || has_violations(&node.id, &metrics),
            metrics: Some(metrics),
        })
    }
}

/// Violations left by the stages that are responsible for removing them.
fn has_violations(node_id: &str, metrics: &RunMetrics) -> bool {
    let Some(m) = &metrics.digital else {
        return false;
    };
    let physical = m.drc_violations > Some(0) || m.antenna_violations > Some(0);
    let negative = |slack: Option<f64>| slack.is_some_and(|s| s < 0.0);
    match node_id {
        "route" => physical,
        "finish" => physical || negative(m.wns_ns) || negative(m.hold_wns_ns),
        _ => false,
    }
}

/// Only a missing file counts as absent. Taking a failed connection for one would make `prepare`
/// keep the results of an outdated configuration.
async fn read_if_exists(ctx: &ExecContext, path: &str) -> Result<Option<String>> {
    match ctx.runtime.read_text_file(path).await {
        Ok(text) => Ok(Some(text)),
        Err(CoreError::NotFound(_)) => Ok(None),
        Err(CoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Brings the final layout and its markers to the local workspace, where the viewer opens them.
async fn publish_layout(ctx: &ExecContext, metrics: &mut RunMetrics) -> Result<()> {
    let project = &ctx.project;
    let gds = format!(
        "{}/results/{}/{}/base/{FINAL_GDS}",
        work_dir(project),
        project.pdk,
        project.top_module
    );
    let markers = metrics.extra.get(OVERLAY_MARKERS_KEY);
    let markers = markers.map_or("[]".into(), |m| m.to_string());
    // Next to the layout: cleaning the results removes both.
    let markers_path = format!("{gds}.markers.json");
    ctx.runtime.write_text_file(&markers_path, &markers).await?;
    ctx.fetch_artifact(&markers_path).await?;
    ctx.fetch_artifact(&gds).await?;
    ctx.log(LogSeverity::Info, format!("Layout ready: {gds}"))
        .await;
    metrics.extra.insert(LAYOUT_DOCUMENT_KEY.into(), gds.into());
    Ok(())
}

async fn collect_metrics(ctx: &ExecContext, node_id: &str) -> Result<RunMetrics> {
    let project = &ctx.project;
    let design = format!("{}/{}/base", project.pdk, project.top_module);
    let reports_dir = format!("{}/reports/{design}", work_dir(project));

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
    if matches!(node_id, "route" | "finish")
        && let Ok(report) = read(ROUTE_DRC_RPT).await
    {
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
    reports::run_metrics(&raw, node_id)
}

/// Extracts the DEF lines of the cells on critical paths. The search runs next to the file,
/// because a DEF of a large design is far too big to transfer for a handful of coordinates.
async fn critical_placements(ctx: &ExecContext, report: &str, def: &str) -> Result<String> {
    let instances: BTreeSet<String> = reports::timing_paths(report)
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

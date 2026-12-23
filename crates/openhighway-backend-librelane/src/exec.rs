//! Runs LibreLane through the `ExecutionRuntime` and collects its results.

use async_trait::async_trait;
use openhighway_backend_common::{publish_layout, work_dir};
use openhighway_core::{
    CoreError, ExecutionTargetConfig, FlowBackend, FlowNode, LogSeverity, Result, RunMetrics,
};
use openhighway_executor::{ExecContext, ExecutableBackend, NodeOutcome, ToolCheck};
use openhighway_runtime::DockerImageFamily;
use std::collections::BTreeMap;

use crate::LibreLaneBackend;
use crate::config::{CONFIG_JSON, tool_settings};
use crate::reports::{self, METRICS};

/// LibreLane keeps every run in `runs/<tag>`. Always the same one is used and replaced.
const RUN_TAG: &str = "openhighway";

/// Exit code after violations or a failed step, as opposed to crashes and invalid settings.
const FLOW_ERROR: i32 = 2;

/// Arguments of the flow: configured LibreLane location, configured PDK root (both may be empty),
/// PDK, results of the previous run; the rest goes to LibreLane.
const READ_ARGUMENTS: &str = r#"
configured=$1; pdk_root=${2:-$PDK_ROOT}; pdk=$3; run_dir=$4; shift 4
"#;

/// Locates LibreLane wherever the runtime executes, in `$configured` if that is set. Puts the
/// command in front of the arguments.
const FIND_LIBRELANE: &str = r#"
if [ -n "$configured" ]; then
  for file in "$configured" "$configured/librelane" "$configured/bin/librelane" "$configured/.venv/bin/librelane" "$configured/venv/bin/librelane"; do
    if [ -f "$file" ] && [ -x "$file" ]; then set -- "$file" "$@"; found=1; break; fi
  done
elif command -v librelane >/dev/null 2>&1; then
  set -- librelane "$@"; found=1
elif python3 -c 'import librelane' >/dev/null 2>&1; then
  set -- python3 -m librelane "$@"; found=1
fi
if [ -z "$found" ]; then
  echo "[ERROR] LibreLane not found${configured:+ in '$configured'}. Install it, or set 'LibreLane Location' in the project settings (inside a container: its mounted path). Docker images with it: hpretl/iic-osic-tools, ghcr.io/librelane/librelane." >&2
  exit 3
fi
"#;

/// Becomes `librelane`.
const RUN_LIBRELANE: &str = r#"
# Images preset these for their default PDK. They are meaningless for any other one.
if [ "$PDK" != "$pdk" ]; then unset STD_CELL_LIBRARY PAD_CELL_LIBRARY; fi
if [ -n "$pdk_root" ]; then
  set -- "$@" --pdk-root "$pdk_root"
  # Use an installed PDK as it is. Otherwise LibreLane downloads the version it was tested with.
  if [ -d "$pdk_root/$pdk" ]; then set -- "$@" --manual-pdk; fi
fi
# Results of an earlier run must not be taken for those of this one.
rm -rf -- "${run_dir:?}" || exit 1
exec "$@"
"#;

/// Lists the DEF files of the main stages. A DEF does not contain the sizes of cells and the
/// widths of wires, so a minimal LEF with them is put next to each, where the viewer looks for it.
/// It is not called `.lef`, because KLayout loads all of those next to a DEF.
/// `$1` is the run directory.
const LIST_STAGE_LAYOUTS: &str = r#"
sizes=$1/stages.cells
grep -h -o '"[^"]*\.t\{0,1\}lef"' "$1/resolved.json" | tr -d '"' | sort -u | while read -r lef; do
  if [ -f "$lef" ]; then cat "$lef"; echo; fi
done | awk '
  $1 == "LAYER" && NF == 2 && macro == "" { layer = $2 }
  $1 == "WIDTH" && layer != "" { print "LAYER " layer "\n  WIDTH " $2 " ;\nEND " layer; layer = "" }
  $1 == "MACRO" { macro = $2; layer = ""; print "MACRO " macro }
  macro != "" && ($1 == "CLASS" || $1 == "SIZE") { print }
  $1 == "END" && macro != "" && $2 == macro { print; macro = "" }
' > "$sizes"
for def in "$1"/*-openroad-generatepdn/*.def "$1"/*-openroad-detailedplacement/*.def "$1"/*-openroad-cts/*.def "$1"/*-openroad-detailedrouting/*.def "$1"/final/def/*.def; do
  if [ -s "$def" ]; then
    ln -f "$sizes" "$def.cells" 2>/dev/null || cp "$sizes" "$def.cells"
    echo "$def"
  fi
done
"#;

/// Finds an installed PDK. It is not required, because LibreLane downloads a missing one.
const FIND_PDK: &str = r#"
for root in "$PDK_ROOT" "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk /usr/share/pdk; do
  if [ -n "$root" ]; then for pdk in "$root"/*/libs.tech; do
    if [ -d "$pdk" ]; then pdk=${pdk%/libs.tech}; names="$names ${pdk##*/}"; fi
  done; fi
  if [ -n "$names" ]; then echo "$root:$names"; exit 0; fi
done
echo "No PDK found in PDK_ROOT"; exit 1
"#;

#[async_trait]
impl ExecutableBackend for LibreLaneBackend {
    /// `openroad/orfs` has neither LibreLane nor Netgen.
    fn docker_images(&self) -> &'static [DockerImageFamily] {
        &[DockerImageFamily::IicOsicTools]
    }

    fn tool_checks(&self) -> Vec<ToolCheck> {
        vec![
            ToolCheck {
                id: "librelane",
                label: "LibreLane",
                script: format!(
                    "configured=$1; set -- --version\n{FIND_LIBRELANE}\"$@\" | head -n 1"
                ),
                required: true,
                hint: "Install it with pip or Nix and set its location, or use the Docker image hpretl/iic-osic-tools.",
                command_hint: Some("python3 -m pip install --upgrade librelane"),
            },
            ToolCheck {
                id: "pdk",
                label: "PDKs",
                script: FIND_PDK.into(),
                required: false,
                hint: "LibreLane downloads a missing PDK during the first run.",
                command_hint: None,
            },
        ]
    }

    /// Writes `config.json` into the run directory of the project.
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

    async fn run_node(&self, ctx: &ExecContext, _node: &FlowNode) -> Result<NodeOutcome> {
        let run_dir = format!("{}/runs/{RUN_TAG}", work_dir(&ctx.project));
        let exit_code = self.run_librelane(ctx, &run_dir).await?;
        let failed = |message: String| CoreError::Backend {
            backend: "librelane".into(),
            message,
        };
        if exit_code != 0 && exit_code != FLOW_ERROR {
            return Err(failed(format!(
                "LibreLane failed with exit code {exit_code}"
            )));
        }

        // LibreLane also ends with an error if it built a complete layout that has violations.
        // Like for other backends, that is a result with warnings. Without results, a step failed.
        let path = format!("{run_dir}/final/{METRICS}");
        let metrics = match ctx.runtime.read_text_file(&path).await {
            Ok(text) => text,
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(e) if exit_code == 0 => {
                return Err(failed(format!("LibreLane left no metrics: {e}")));
            }
            Err(_) => return Err(failed("a step of the LibreLane flow failed".into())),
        };
        let mut warnings = exit_code != 0;

        let mut raw = BTreeMap::from([(METRICS.to_string(), metrics)]);
        for path in find_reports(ctx, &run_dir).await? {
            match ctx.runtime.read_text_file(&path).await {
                Ok(text) => {
                    let name = path.rsplit('/').next().unwrap_or(&path);
                    raw.insert(name.into(), text);
                }
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => {
                    let text = format!("Cannot read {path}: {e}");
                    ctx.log(LogSeverity::Warning, text).await;
                }
            }
        }
        // Gives `parse_metrics` the clock period.
        raw.extend(self.generate_config(&ctx.project)?.files);
        let mut metrics = self.parse_metrics(&raw)?;
        for line in reports::lvs_mismatches(&raw) {
            ctx.log(LogSeverity::Warning, format!("LVS: {line}")).await;
        }

        let gds = format!("{run_dir}/final/gds/{}.gds", ctx.project.top_module);
        match publish_layout(ctx, &gds, &mut metrics).await {
            Ok(()) => {}
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(e) => {
                warnings = true;
                let text = format!("The layout cannot be displayed: {e}");
                ctx.log(LogSeverity::Warning, text).await;
            }
        }
        match publish_stages(ctx, &run_dir).await {
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            // Only previews are missing. The result is complete.
            Err(e) => {
                let text = format!("The layouts of the stages cannot be displayed: {e}");
                ctx.log(LogSeverity::Info, text).await;
            }
            Ok(()) => {}
        }
        Ok(NodeOutcome {
            warnings: warnings || has_violations(&metrics),
            metrics: Some(metrics),
        })
    }
}

impl LibreLaneBackend {
    async fn run_librelane(&self, ctx: &ExecContext, run_dir: &str) -> Result<i32> {
        let project = &ctx.project;
        let tools = tool_settings(project, &self.config_schema())?;
        let home = tools.librelane_home.or_else(|| match &project.target {
            ExecutionTargetConfig::Local { tool_root } => tool_root.clone(),
            _ => None,
        });

        let mut options: Vec<String> = ["--flow", "Classic", "--hide-progress-bar"]
            .map(String::from)
            .to_vec();
        options.extend(["--pdk".into(), project.pdk.clone()]);
        if let Some(library) = tools.std_cell_library {
            options.extend(["--scl".into(), library]);
        }
        options.extend(["--run-tag".into(), RUN_TAG.into()]);
        options.push(format!("{}/{CONFIG_JSON}", work_dir(project)));
        let command = format!("$ librelane {}", options.join(" "));
        ctx.log(LogSeverity::Info, command).await;

        let mut args = vec![
            "-c".to_string(),
            format!("{READ_ARGUMENTS}{FIND_LIBRELANE}{RUN_LIBRELANE}"),
            "librelane".to_string(),
            home.unwrap_or_default().trim().to_string(),
            tools.pdk_root.unwrap_or_default(),
            project.pdk.clone(),
            run_dir.to_string(),
        ];
        args.extend(options);
        // Without a terminal, messages would be wrapped at 80 columns.
        let env = BTreeMap::from([("COLUMNS".to_string(), "200".to_string())]);
        Ok(ctx.exec("sh", args, env).await?.exit_code)
    }
}

/// Makes the layouts of the main stages available to the built-in viewer.
async fn publish_stages(ctx: &ExecContext, run_dir: &str) -> Result<()> {
    let args = ["-c", LIST_STAGE_LAYOUTS, "librelane", run_dir];
    let args = args.map(String::from).to_vec();
    let (_, lines) = ctx.exec_capture("sh", args).await?;
    // Container images may print messages of their own.
    for def in lines.iter().filter(|line| line.starts_with(run_dir)) {
        ctx.fetch_artifact(&format!("{def}.cells")).await?;
        ctx.fetch_artifact(def).await?;
    }
    Ok(())
}

/// Paths of the DRC and LVS reports. Their directories are numbered in the order of the steps,
/// so later reports of the same name come last.
async fn find_reports(ctx: &ExecContext, run_dir: &str) -> Result<Vec<String>> {
    // Reports of badly broken designs are too large to be useful. The metrics have the counts.
    let mut args = vec![run_dir.to_string()];
    args.extend(["-type", "f", "-size", "-65536k", "("].map(String::from));
    for (i, pattern) in reports::report_files(&ctx.project.top_module)
        .into_iter()
        .enumerate()
    {
        if i > 0 {
            args.push("-o".into());
        }
        args.extend(["-name".into(), pattern]);
    }
    args.push(")".into());
    let (_, lines) = ctx.exec_capture("find", args).await?;
    // Container images may print messages of their own.
    let mut paths: Vec<String> = lines
        .into_iter()
        .filter(|line| line.starts_with(run_dir))
        .collect();
    paths.sort();
    Ok(paths)
}

fn has_violations(metrics: &RunMetrics) -> bool {
    let Some(m) = &metrics.digital else {
        return false;
    };
    let negative = |slack: Option<f64>| slack.is_some_and(|s| s < 0.0);
    [m.drc_violations, m.lvs_errors, m.antenna_violations]
        .into_iter()
        .any(|count| count > Some(0))
        || negative(m.wns_ns)
        || negative(m.hold_wns_ns)
}

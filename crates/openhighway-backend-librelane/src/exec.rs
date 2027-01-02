//! Runs LibreLane through the `ExecutionRuntime` and collects its results.

use async_trait::async_trait;
use openhighway_backend_common::{
    CLOCK_PROBLEMS, CLOCK_WARNING_KEY, find_clock_problems, log_clock_warning, log_instance_counts,
    padring_problem, publish_layout, read_if_exists, work_dir,
};
use openhighway_core::{
    CoreError, ExecutionTargetConfig, FlowBackend, FlowNode, LogSeverity, ProjectManifest, Result,
    RunMetrics, StageCheckpoint,
};
use openhighway_executor::{
    ArtifactPattern, ExecContext, ExecutableBackend, Install, MacroModule, MacroSources,
    MacroViews, NodeOutcome, PowerDesign, Resume, RtlOptions, ToolCheck,
};
use openhighway_runtime::DockerImageFamily;
use openhighway_workspace::Workspace;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::SystemTime;

use crate::LibreLaneBackend;
use crate::artifacts;
use crate::config::{self, CONFIG_JSON, input_files, tool_settings};
use crate::dynamic_power;
use crate::floorplan::{library_copy, macro_lefs, stub_file, without_short_transitions};
use crate::macro_views;
use crate::reports::{self, FINAL_SDC, METRICS};
use crate::resume::{self, ECO_DIR, ECO_SDC, ECO_STEP};
use crate::stages::{self, Completed, Progress, STAGES, Stage};

/// LibreLane keeps every run in `runs/<tag>`. Always the same one is used and replaced.
pub(crate) const RUN_TAG: &str = "openhighway";

/// Which stages are complete, in the run directory of the project.
pub(crate) const PROGRESS_JSON: &str = "stages.json";

/// Exit code after violations or a failed step, as opposed to crashes and invalid settings.
const FLOW_ERROR: i32 = 2;

/// Arguments of the flow: configured LibreLane location, configured PDK root (both may be empty),
/// PDK, run directory, last step to keep in it (empty for none), macros for [`MAKE_OUTLINES`] (empty for
/// none), directory of the step for an ECO (empty for none); the rest goes to LibreLane.
const READ_ARGUMENTS: &str = r#"
configured=$1; pdk_root=${2:-$PDK_ROOT}; pdk=$3; run_dir=$4; keep=$5; macros=$6; eco=$7; shift 7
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

/// Memories are drawn by rules of their own, so that Magic finds millions of violations inside of them.
/// LibreLane lets it take outlines instead, which are made of the LEF files here: `name|file.lef …`.
/// Everything else is still checked as it is in the GDSII.
///
/// The files are not drawn by the rules either, so the outlines only have what wires of the chip can meet:
/// no blockages, no squares of vias, and only those shapes of supply pins that reach the edge. The metal of
/// a small pin goes on inside of the macro, so it is extended there instead of being called too small.
const MAKE_OUTLINES: &str = r#"
plain_lef() {
  awk '
    function end_pin(  i) {
      for (i = 1; i <= count; i++) if (!(is_supply && is_inside[i])) print lines[i]
      count = 0; is_supply = 0; pin = ""
    }
    $1 == "SIZE" { width = $2; height = $4 }
    $1 == "ORIGIN" { x = $2; y = $3 }
    $1 == "OBS" { is_blockage = 1 }
    is_blockage { if ($1 == "END") is_blockage = 0; next }
    $1 == "PIN" { pin = $2 }
    $1 == "USE" && ($2 == "POWER" || $2 == "GROUND") { is_supply = 1 }
    $1 == "LAYER" { is_via = tolower($2) ~ /^(top)?via|^mcon|^licon|^con/ }
    is_via && ($1 == "RECT" || $1 == "POLYGON" || $1 == "PATH") { is_skipped = 1 }
    is_skipped { if (/;/) is_skipped = 0; next }
    pin == "" { print; next }
    { is_inside[++count] = 0 }
    $1 == "RECT" && $6 == ";" {
      x0 = $2; y0 = $3; x1 = $4; y1 = $5
      left = x0 + x < 0.5; right = x1 + x > width - 0.5
      bottom = y0 + y < 0.5; top = y1 + y > height - 0.5
      if ((x1 - x0) * (y1 - y0) < 1) {
        if (bottom && y1 - y0 < 2) y1 = y0 + 2
        else if (top && y1 - y0 < 2) y0 = y1 - 2
        else if (left && x1 - x0 < 2) x1 = x0 + 2
        else if (right && x1 - x0 < 2) x0 = x1 - 2
      }
      is_inside[count] = !(left || right || bottom || top)
      $0 = "RECT " x0 " " y0 " " x1 " " y1 " ;"
    }
    { lines[count] = $0 }
    $1 == "END" && $2 == pin { end_pin() }' "$1"
}
if [ -n "$macros" ]; then
  magicrc=$(sed -n 's/^ *"MAGICRC": "\(.*\)",\{0,1\}$/\1/p' "$run_dir/resolved.json" 2>/dev/null | head -n 1)
  pdk_path=${magicrc%/libs.tech/*}
  outlines=$run_dir/outlines
  mkdir -p "$outlines"
  # Beside LibreLane if it is not in the PATH
  magic=$(command -v magic || echo "$configured/bin/magic")
  made=
  for macro in $macros; do
    name=${macro%%|*}
    rm -f "$outlines/$name.mag"
    {
      echo "$macro" | tr '|' '\n' | sed 1d | while read -r lef; do
        plain=$outlines/$name-${lef##*/}
        plain_lef "$lef" >"$plain" && echo "lef read $plain"
      done
      printf 'load %s\nsave %s\nquit -noprompt\n' "$name" "$outlines/$name.mag"
    } | PDK_ROOT=${pdk_path%/*} PDKPATH=$pdk_path PDK=$pdk "$magic" -dnull -noconsole -rcfile "$magicrc" >"$outlines/$name.log" 2>&1
    if grep -q LEFview "$outlines/$name.mag" 2>/dev/null; then
      made="$made $outlines/$name.mag"
    else
      echo "[WARNING] Magic made no outline of the macro $name, so its DRC takes the LEF of all cells. See $outlines/$name.log" >&2
      made=; break
    fi
  done
  if [ -n "$made" ]; then
    echo "[INFO] The DRC of Magic checks the macros from outside only:$(for macro in $macros; do printf ' %s' "${macro%%|*}"; done)"
    set -- "$@" -c "MAGIC_DRC_MAGLEFS=${made# }"
  else
    set -- "$@" -c MAGIC_DRC_USE_GDS=false
  fi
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
# LibreLane continues after the last step it finds. Later results of an earlier run must not be
# taken for those of this one.
if [ -z "$keep" ]; then
  rm -rf -- "${run_dir:?}" || exit 1
else
  for step in "$run_dir"/[0-9]*-*; do
    number=${step##*/}; number=${number%%-*}
    if [ "$number" -gt "$keep" ] 2>/dev/null; then rm -rf -- "$step" || exit 1; fi
  done
  rm -rf -- "${run_dir:?}/final" || exit 1
fi
if [ -n "$eco" ]; then
  export OPENHIGHWAY_ECO="$(pwd)/$eco"
  export PYTHONPATH="$OPENHIGHWAY_ECO${PYTHONPATH:+:$PYTHONPATH}"
fi
exec "$@"
"#;

/// Prints the checksums of the given files and of all files that they include or load, and the steps
/// in the run directory, which is the first argument.
const INSPECT: &str = r#"
set -f
for hash in sha256sum "shasum -a 256" cksum; do
  if command -v ${hash%% *} >/dev/null 2>&1; then break; fi
done
run_dir=$1; shift
seen="|"
while [ $# -gt 0 ]; do
  file=$1; shift
  case $seen in *"|$file|"*) continue ;; esac
  seen="$seen$file|"
  echo "openhighway-source:$($hash "$file" 2>&1)"
  for name in $(sed -n -e 's/.*`include[[:space:]]*"\([^" ]*\)".*/\1/p' -e 's/.*[$]readmem[hb][[:space:]]*([[:space:]]*"\([^" ]*\)".*/\1/p' "$file" 2>/dev/null); do
    for found in "$name" "$(dirname "$file")/$name"; do
      if [ -f "$found" ]; then set -- "$@" "$found"; fi
    done
  done
done
set +f
for step in "$run_dir"/[0-9]*-* "$run_dir"/final; do
  if [ -d "$step" ]; then echo "openhighway-step:${step##*/}"; fi
done
"#;

/// Prints the state that the step `$2` left in the run directory `$1`.
const FIND_STATE: &str = r#"
for step in "$1"/[0-9]*-*; do
  number=${step##*/}; number=${number%%-*}
  if [ "$number" -eq "$2" ] 2>/dev/null && [ -s "$step/state_out.json" ]; then
    echo "openhighway-state:$step/state_out.json"
  fi
done
"#;

/// Lists the steps after `$2` in the run directory `$1`, and the layouts and reports they left. The
/// timing steps repeat each other, so only the reports of the last one count. Those of huge designs
/// would take too long to transfer.
///
/// A DEF does not contain the sizes of cells and the widths of wires, so a minimal LEF with them is
/// put next to each, where the viewer looks for it. It is not called `.lef`, because KLayout loads
/// all of those next to a DEF.
const LIST_RESULTS: &str = r#"
run_dir=$1; after=$2; timing=
sizes=$run_dir/stages.cells
if [ ! -s "$sizes" ]; then
  grep -h -o '"[^"]*\.t\{0,1\}lef"' "$run_dir/resolved.json" | tr -d '"' | sort -u | while read -r lef; do
    if [ -f "$lef" ]; then cat "$lef"; echo; fi
  done | awk '
    $1 == "LAYER" && NF == 2 && macro == "" { layer = $2 }
    $1 == "WIDTH" && layer != "" { print "LAYER " layer "\n  WIDTH " $2 " ;\nEND " layer; layer = "" }
    $1 == "MACRO" { macro = $2; layer = ""; print "MACRO " macro }
    macro != "" && ($1 == "CLASS" || $1 == "SIZE") { print }
    $1 == "END" && macro != "" && $2 == macro { print; macro = "" }
  ' > "$sizes"
fi
for step in "$run_dir"/[0-9]*-*; do
  number=${step##*/}; number=${number%%-*}
  if [ "$number" -gt "$after" ] 2>/dev/null; then
    echo "openhighway-step:${step##*/}"
    for file in "$step"/*.def "$step"/*.odb; do
      if [ -s "$file" ]; then echo "openhighway-layout:$file"; fi
    done
    for file in "$step"/reports/stat.rpt "$step"/irdrop.rpt "$step"/reports/antenna.rpt "$step"/net-*.csv "$step"/*.h.json; do
      if [ -s "$file" ]; then echo "openhighway-report:$file"; fi
    done
    case ${step##*/} in
      *-openroad-sta*) timing=$step ;;
      *-openroad-irdrop*)
        if [ -s "$step/or_metrics_out.json" ]; then echo "openhighway-report:$step/or_metrics_out.json"; fi ;;
    esac
  fi
done
if [ -n "$timing" ]; then
  find "$timing" -type f \( -name max.rpt -o -name min.rpt -o -name power.rpt -o -name 'ws.m??.rpt' \
    -o -name 'tns.m??.rpt' -o -name checks.rpt \
    -o -name state_out.json \) -size -32768k |
    sed 's/^/openhighway-report:/'
fi
for file in "$run_dir"/final/def/*.def "$run_dir"/final/odb/*.odb "$run_dir"/final/gds/*.gds \
  "$run_dir"/final/oas/*.oas; do
  if [ -s "$file" ]; then echo "openhighway-layout:$file"; fi
done
"#;

/// Puts the sizes from [`LIST_RESULTS`] next to a DEF.
const ADD_SIZES: &str = r#"
ln -f "$1/stages.cells" "$2.cells" 2>/dev/null || cp "$1/stages.cells" "$2.cells"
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
    fn rtl_options(&self, project: &ProjectManifest) -> Result<RtlOptions> {
        let files = self.generate_config(project)?.files;
        let config: Value = serde_json::from_str(&files[CONFIG_JSON])?;
        let tools = tool_settings(project, &self.config_schema())?;
        let library = tools.std_cell_library.as_deref();
        Ok(config::rtl_options(&config, &project.pdk, library))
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
                command_hint: Some(Install::Command(
                    "python3 -m pip install --upgrade librelane",
                )),
                part_of: None,
            },
            ToolCheck {
                id: "pdk",
                label: "PDKs",
                script: FIND_PDK.into(),
                required: false,
                hint: "LibreLane downloads a missing PDK during the first run.",
                command_hint: None,
                part_of: None,
            },
        ]
    }

    fn tool_location(&self, project: &ProjectManifest) -> Option<String> {
        let tools = tool_settings(project, &self.config_schema()).ok()?;
        tools.librelane_home
    }

    fn check_resume(
        &self,
        project: &ProjectManifest,
        workspace: &Workspace,
        resume: &Resume,
    ) -> Result<SystemTime> {
        let tools = tool_settings(project, &self.config_schema())?;
        let library = tools.std_cell_library.as_deref();
        resume::check(project, workspace, library, resume)
    }

    /// Writes `config.json` and the files it refers to into the run directory of the project, and finds out which stages of
    /// an earlier run are still valid. If the run starts in the middle, the ones before are.
    async fn prepare(&self, ctx: &ExecContext) -> Result<()> {
        let project = &ctx.project;
        let tools = tool_settings(project, &self.config_schema())?;
        let mut progress = load_progress(ctx).await?;
        let mut constraints = None;
        if let Some(resume) = &ctx.resume {
            let library = tools.std_cell_library.as_deref();
            let start = resume::find_start(&progress, project, library, resume)?;
            if find_state(ctx, &run_dir(ctx), start.last_step)
                .await?
                .is_none()
            {
                return Err(resume::missing(project, resume));
            }
            constraints = resume::constraints(ctx, resume, start).await?;
        }
        if let Some(problem) = padring_problem(project) {
            ctx.log(LogSeverity::Warning, problem).await;
        }
        let mut files = self.generate_config(project)?.files;
        let mut config: Value = serde_json::from_str(&files[CONFIG_JSON])?;
        for (name, module) in ctx.macro_modules().await? {
            if let MacroModule::Stub(text) = module {
                files.insert(stub_file(&name), text);
                continue;
            }
            if let MacroModule::Unknown(problem) = module {
                let text = format!(
                    "The sources have no module for the macro '{name}', and its LEF could not be read to make one: {problem}"
                );
                ctx.log(LogSeverity::Warning, text).await;
            }
            // It may also come from the additional settings.
            let own = json!([format!("dir::{}", stub_file(&name))]);
            let views = config["MACROS"].get_mut(&name);
            if let Some(views) = views.and_then(Value::as_object_mut)
                && views.get("vh") == Some(&own)
            {
                views.remove("vh");
            }
        }
        // Also those that the flow only gets a copy of, since the copy depends on them.
        let sources = input_files(&config);
        self.relax_libraries(ctx, &mut config, &mut files).await?;
        if let Some(text) = &constraints {
            resume::set_constraints(&mut config);
            files.insert(ECO_SDC.into(), text.clone());
        }
        files.insert(CONFIG_JSON.into(), config::to_text(&config)?);
        let uploaded = ctx.runtime.sync_inputs(&sources).await?;
        if uploaded > 0 {
            let text = format!("Uploaded {uploaded} of {} source files", sources.len());
            ctx.log(LogSeverity::Info, text).await;
        }
        for (name, content) in &files {
            let path = format!("{}/{name}", work_dir(project));
            ctx.runtime.write_text_file(&path, content).await?;
            ctx.log(LogSeverity::Info, format!("Wrote {path}")).await;
        }

        let run_dir = run_dir(ctx);
        let mut args = vec![run_dir.as_str()];
        args.extend(sources.iter().map(String::as_str));
        let lines = capture(ctx, INSPECT, &args).await?;
        let steps: Vec<u32> = marked(&lines, STEP).filter_map(step_number).collect();
        let is_finished = marked(&lines, STEP).any(|step| step == "final");
        let sources = marked(&lines, SOURCE).map(String::from).collect();
        let mut inputs = stages::inputs(project, &config, &files, &tools, sources);
        let Some(resume) = &ctx.resume else {
            progress.update(inputs, |stage| {
                steps.contains(&stage.last_step)
                    && (stage.checkpoint.gds_path.is_none() || is_finished)
            });
            return save_progress(ctx, &progress).await;
        };
        // Before the later results are given up, because the commands of the user may fail.
        if let Some(commands) = &resume.eco_tcl {
            self.run_eco(ctx, resume, commands, &progress).await?;
        }
        let text = format!(
            "Starting from the result of '{}'. The stages up to it are not repeated",
            resume.after
        );
        ctx.log(LogSeverity::Info, text).await;
        resume::add_eco(&mut inputs, resume, constraints.as_deref())?;
        progress.start_at(&resume.from, inputs);
        save_progress(ctx, &progress).await
    }

    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        let index = STAGES.iter().position(|stage| stage.id == node.id);
        let index = index.ok_or_else(|| CoreError::NotFound(format!("stage '{}'", node.id)))?;
        let mut progress = load_progress(ctx).await?;
        if let Some(completed) = progress.stages.get(index) {
            let text = format!(
                "{} is up to date: nothing it depends on has changed since the last run",
                node.label
            );
            ctx.log(LogSeverity::Info, text).await;
            // Earlier versions did not look at the clocks.
            let mut metrics = completed.metrics.clone();
            let files = self.generate_config(&ctx.project)?.files;
            let config = serde_json::from_str(&files[CONFIG_JSON])?;
            let problems = clock_problems(ctx).await?;
            reports::check_clocks(&config, &problems, false, &mut metrics);
            let is_last = STAGES[index].to.is_none();
            if is_last {
                log_clock_warning(ctx, &metrics).await;
            }
            return Ok(NodeOutcome {
                failed: false,
                warnings: completed.warnings || has_violations(&metrics, is_last),
                metrics: Some(metrics),
            });
        }
        if progress.stages.len() < index {
            return Err(failed("the results of the previous stage are missing"));
        }
        let completed = self.run_stage(ctx, index, &progress).await?;
        let outcome = NodeOutcome {
            failed: false,
            warnings: completed.warnings,
            metrics: Some(completed.metrics.clone()),
        };
        progress.stages.push(completed);
        save_progress(ctx, &progress).await?;
        Ok(outcome)
    }
}

impl LibreLaneBackend {
    /// Replaces Liberty files that LibreLane would stop because of. See [`without_short_transitions`].
    async fn relax_libraries(
        &self,
        ctx: &ExecContext,
        config: &mut Value,
        files: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        if !ctx.project.pdk.starts_with("sky130") {
            return Ok(());
        }
        for reference in &ctx.project.macros {
            let Some(path) = &reference.lib_path else {
                continue;
            };
            // Another one may come from the additional settings.
            let views = config["MACROS"].get_mut(&reference.name);
            let library = views.and_then(|views| views.get_mut("lib"));
            let Some(library) = library.filter(|library| **library == json!({ "*": [path] }))
            else {
                continue;
            };
            let texts = ctx.texts(vec![path.clone()]).await?;
            let Some(relaxed) = texts
                .first()
                .and_then(|(_, t)| without_short_transitions(t))
            else {
                continue;
            };
            let copy = library_copy(&reference.name);
            *library = json!({ "*": [format!("dir::{copy}")] });
            files.insert(copy, relaxed);
            let text = format!(
                "'{path}' limits transitions to less than any cell can drive, which would stop the flow (RSZ-0090). It gets a copy without these limits, so those of LibreLane count for the pins of '{}'",
                reference.name
            );
            ctx.log(LogSeverity::Warning, text).await;
        }
        Ok(())
    }

    /// Runs the steps of a stage and collects what they left.
    async fn run_stage(
        &self,
        ctx: &ExecContext,
        index: usize,
        progress: &Progress,
    ) -> Result<Completed> {
        let stage = &STAGES[index];
        let run_dir = run_dir(ctx);
        let keep = progress.stages.last().map(|stage| stage.last_step);
        let mut call = Call {
            tag: RUN_TAG,
            keep,
            from: stage.from,
            to: stage.to,
            ..Call::default()
        };
        if stage.to.is_none() {
            call.macros = self.macros_to_outline(&ctx.project)?.join(" ");
        }
        // Without it, LibreLane takes the one with the latest time of the file, which says little after an ECO or if
        // the project was copied.
        if let Some(last) = keep {
            let resume = ctx.resume.as_deref();
            let is_changed = |resume: &&Resume| resume.from == stage.id && resume.eco_tcl.is_some();
            let (dir, step) = match resume.filter(is_changed) {
                Some(resume) => (runs_dir(ctx, &eco_tag(resume)), 1),
                None => (run_dir.clone(), last),
            };
            let state = find_state(ctx, &dir, step).await?;
            let missing = || failed(format!("step {step} in {dir} has left no state_out.json"));
            call.initial_state = Some(state.ok_or_else(missing)?);
        }
        let exit_code = self.run_librelane(ctx, call).await?;
        if exit_code != 0 && exit_code != FLOW_ERROR {
            return Err(failed(format!(
                "LibreLane failed with exit code {exit_code}"
            )));
        }

        // LibreLane also ends with an error if it did everything, but found violations. Like for
        // other backends, that is a result with warnings. Without results, a step failed.
        let path = format!("{run_dir}/final/{METRICS}");
        let metrics = match read_if_exists(ctx, &path).await? {
            Some(text) => text,
            None if exit_code == 0 => return Err(failed("LibreLane left no metrics")),
            None => {
                let message = format!("a step of the LibreLane flow failed ({})", stage.label);
                return Err(failed(message));
            }
        };
        let mut warnings = exit_code != 0;

        // Only to have a copy.
        let _ = ctx.fetch_artifact(&path).await;
        let mut raw = BTreeMap::from([(METRICS.to_string(), metrics)]);
        for path in find_reports(ctx, &run_dir).await? {
            match ctx.runtime.read_text_file(&path).await {
                Ok(text) => {
                    let name = path.rsplit('/').next().unwrap_or(&path);
                    raw.insert(name.into(), text);
                    let _ = ctx.fetch_artifact(&path).await;
                }
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => {
                    let text = format!("Cannot read {path}: {e}");
                    ctx.log(LogSeverity::Warning, text).await;
                }
            }
        }
        raw.insert(CLOCK_PROBLEMS.into(), clock_problems(ctx).await?);
        // Gives `parse_metrics` the clock and its period.
        raw.extend(self.generate_config(&ctx.project)?.files);
        if resume::has_constraints(&progress.inputs[index]) {
            let mut config = serde_json::from_str(&raw[CONFIG_JSON])?;
            resume::set_constraints(&mut config);
            raw.insert(CONFIG_JSON.into(), config::to_text(&config)?);
        }
        // Whatever the constraints look like, these are simple commands with plain numbers.
        let path = format!("{run_dir}/final/sdc/{}.sdc", ctx.project.top_module);
        if let Some(text) = read_if_exists(ctx, &path).await? {
            raw.insert(FINAL_SDC.into(), text);
        }
        let mut metrics = self.parse_metrics(&raw)?;
        log_instance_counts(ctx, &metrics).await;
        for line in reports::lvs_mismatches(&raw) {
            ctx.log(LogSeverity::Warning, format!("LVS: {line}")).await;
        }

        let after = keep.unwrap_or(0).to_string();
        let lines = capture(ctx, LIST_RESULTS, &[&run_dir, &after]).await?;
        let last_step = marked(&lines, STEP).filter_map(step_number).max();
        let is_last = stage.to.is_none();
        let layouts: Vec<&str> = marked(&lines, LAYOUT).collect();
        let checkpoint = checkpoint(stage, &run_dir, &layouts);
        if is_last {
            log_clock_warning(ctx, &metrics).await;
            let gds = checkpoint.gds_path.clone();
            let gds = gds
                .unwrap_or_else(|| format!("{run_dir}/final/gds/{}.gds", ctx.project.top_module));
            match publish_layout(ctx, &gds, &mut metrics).await {
                Ok(()) => {}
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => {
                    warnings = true;
                    let text = format!("The layout cannot be displayed: {e}");
                    ctx.log(LogSeverity::Warning, text).await;
                }
            }
        }
        // Names the default corner.
        let config = format!("{run_dir}/resolved.json");
        for report in marked(&lines, REPORT).chain([config.as_str()]) {
            match ctx.fetch_artifact(report).await {
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                // The design report shows less. The flow does not need it.
                Err(e) => {
                    let text = format!("Cannot fetch {report}: {e}");
                    ctx.log(LogSeverity::Info, text).await;
                }
                Ok(()) => {}
            }
        }
        match publish_def(ctx, &run_dir, &checkpoint).await {
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            // Only a preview is missing. The result is complete.
            Err(e) => {
                let text = format!("The layout of this stage cannot be displayed: {e}");
                ctx.log(LogSeverity::Info, text).await;
            }
            Ok(()) => {}
        }
        Ok(Completed {
            checkpoint,
            inputs: progress.inputs[index].clone(),
            last_step: last_step.ok_or_else(|| failed("LibreLane did not run any step"))?,
            warnings: warnings || has_violations(&metrics, is_last),
            metrics,
        })
    }

    /// For [`MAKE_OUTLINES`]. None if the user has decided how Magic treats macros.
    fn macros_to_outline(&self, project: &ProjectManifest) -> Result<Vec<String>> {
        const OWN: [&str; 2] = ["MAGIC_DRC_MAGLEFS", "MAGIC_DRC_USE_GDS"];
        let files = self.generate_config(project)?.files;
        let config: Value = serde_json::from_str(&files[CONFIG_JSON])?;
        let is_off = config["RUN_MAGIC_DRC"] == json!(false);
        if is_off || OWN.iter().any(|name| config.get(name).is_some()) {
            return Ok(vec![]);
        }
        Ok(macro_lefs(&config))
    }

    /// Runs the commands of an ECO as a step of their own, in a run beside that of the flow.
    async fn run_eco(
        &self,
        ctx: &ExecContext,
        resume: &Resume,
        commands: &str,
        progress: &Progress,
    ) -> Result<()> {
        let text = format!("ECO: changing the result of '{}'", resume.after);
        ctx.log(LogSeverity::Info, text).await;
        resume::write_step(ctx, commands).await?;
        let library = tool_settings(&ctx.project, &self.config_schema())?.std_cell_library;
        let start = resume::find_start(progress, &ctx.project, library.as_deref(), resume)?;
        let call = Call {
            tag: &eco_tag(resume),
            from: Some(ECO_STEP),
            to: Some(ECO_STEP),
            initial_state: find_state(ctx, &run_dir(ctx), start.last_step).await?,
            eco_stage: Some(&resume.after),
            ..Call::default()
        };
        match self.run_librelane(ctx, call).await? {
            0 => Ok(()),
            code => Err(failed(format!(
                "the ECO failed with exit code {code}, so '{}' did not start",
                resume.from
            ))),
        }
    }

    async fn run_librelane(&self, ctx: &ExecContext, call: Call<'_>) -> Result<i32> {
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
        options.extend(["--run-tag".into(), call.tag.into()]);
        for (option, value) in [
            ("--from", call.from),
            ("--to", call.to),
            ("--with-initial-state", call.initial_state.as_deref()),
        ] {
            if let Some(value) = value {
                options.extend([option.into(), value.into()]);
            }
        }
        options.push(format!("{}/{CONFIG_JSON}", work_dir(project)));
        let command = format!("$ librelane {}", options.join(" "));
        ctx.log(LogSeverity::Info, command).await;

        // Without a terminal, messages would be wrapped at 80 columns.
        let mut env = BTreeMap::from([("COLUMNS".to_string(), "200".to_string())]);
        let mut eco_dir = String::new();
        if let Some(stage) = call.eco_stage {
            env.insert("OPENHIGHWAY_STAGE".into(), stage.into());
            eco_dir = format!("{}/{ECO_DIR}", work_dir(project));
        }
        let mut args = vec![
            "-c".to_string(),
            format!("{READ_ARGUMENTS}{FIND_LIBRELANE}{MAKE_OUTLINES}{RUN_LIBRELANE}"),
            "librelane".to_string(),
            home.unwrap_or_default().trim().to_string(),
            tools.pdk_root.unwrap_or_default(),
            project.pdk.clone(),
            runs_dir(ctx, call.tag),
            call.keep.map(|step| step.to_string()).unwrap_or_default(),
            call.macros,
            eco_dir,
        ];
        args.extend(options);
        Ok(ctx.exec("sh", args, env).await?.exit_code)
    }
}

/// What to start LibreLane for.
#[derive(Default)]
struct Call<'a> {
    /// Name of the run directory.
    tag: &'a str,
    /// Last step to keep in it.
    keep: Option<u32>,
    /// First and last step.
    from: Option<&'a str>,
    to: Option<&'a str>,
    /// File with the state to start from, instead of the latest one in the run directory.
    initial_state: Option<String>,
    /// For [`MAKE_OUTLINES`].
    macros: String,
    /// The stage whose result the ECO changes, if this is one.
    eco_stage: Option<&'a str>,
}

// What our scripts print is marked, because container images may print messages of their own.
const STEP: &str = "openhighway-step:";
const SOURCE: &str = "openhighway-source:";
const LAYOUT: &str = "openhighway-layout:";
const REPORT: &str = "openhighway-report:";
const STATE: &str = "openhighway-state:";

fn marked<'a>(lines: &'a [String], marker: &'a str) -> impl Iterator<Item = &'a str> {
    lines
        .iter()
        .filter_map(move |line| line.strip_prefix(marker))
}

/// Steps are called `07-openroad-floorplan`.
pub(crate) fn step_number(step: &str) -> Option<u32> {
    step.split('-').next()?.parse().ok()
}

pub(crate) fn failed(message: impl Into<String>) -> CoreError {
    CoreError::Backend {
        backend: "librelane".into(),
        message: message.into(),
    }
}

/// Where the results of a project are.
pub(crate) fn run_path(project: &ProjectManifest) -> String {
    format!("{}/runs/{RUN_TAG}", work_dir(project))
}

fn runs_dir(ctx: &ExecContext, tag: &str) -> String {
    format!("{}/runs/{tag}", work_dir(&ctx.project))
}

pub(crate) fn run_dir(ctx: &ExecContext) -> String {
    run_path(&ctx.project)
}

/// The run of the ECO. Later states may still refer to files in it, so one of another stage must not replace it.
fn eco_tag(resume: &Resume) -> String {
    format!("eco-{}", resume.from)
}

/// Path of the state that a step left. None if it is not complete.
pub(crate) async fn find_state(
    ctx: &ExecContext,
    run_dir: &str,
    step: u32,
) -> Result<Option<String>> {
    let lines = capture(ctx, FIND_STATE, &[run_dir, &step.to_string()]).await?;
    Ok(marked(&lines, STATE).next().map(String::from))
}

/// What the steps of the current run say about ports and clocks that do not exist.
async fn clock_problems(ctx: &ExecContext) -> Result<String> {
    let with_constraints = ["openroad-*.log", "sta.log", "checks.rpt"];
    find_clock_problems(ctx, &run_dir(ctx), &with_constraints).await
}

/// Output lines of a script.
async fn capture(ctx: &ExecContext, script: &str, args: &[&str]) -> Result<Vec<String>> {
    let fixed = ["-c", script, "librelane"];
    let args = fixed.iter().chain(args).map(|a| a.to_string());
    Ok(ctx.exec_capture("sh", args.collect()).await?.1)
}

fn progress_path(ctx: &ExecContext) -> String {
    format!("{}/{PROGRESS_JSON}", work_dir(&ctx.project))
}

pub(crate) async fn load_progress(ctx: &ExecContext) -> Result<Progress> {
    let text = read_if_exists(ctx, &progress_path(ctx)).await?;
    // Without a usable file, the flow starts at the beginning.
    Ok(text
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default())
}

async fn save_progress(ctx: &ExecContext, progress: &Progress) -> Result<()> {
    let path = progress_path(ctx);
    let text = serde_json::to_string(progress)?;
    ctx.runtime.write_text_file(&path, &text).await?;
    // The file manager looks for checkpoints there.
    ctx.fetch_artifact(&path).await
}

/// The latest layouts of a stage. For the last one, those in `final`.
fn checkpoint(stage: &Stage, run_dir: &str, layouts: &[&str]) -> StageCheckpoint {
    let results = format!("{run_dir}/final/");
    let own = layouts
        .iter()
        .filter(|path| path.starts_with(&results) == stage.to.is_none());
    let latest = |extension: &str| {
        let files = own.clone().filter(|path| path.ends_with(extension));
        let step = |path: &&&str| step_number(path.strip_prefix(run_dir)?.trim_matches('/'));
        files.max_by_key(step).map(|path| path.to_string())
    };
    StageCheckpoint {
        node_id: stage.id.into(),
        label: stage.label.into(),
        def_path: latest(".def"),
        odb_path: latest(".odb"),
        gds_path: latest(".gds").or_else(|| latest(".oas")),
    }
}

/// Makes the DEF of a stage available to the built-in viewer.
async fn publish_def(ctx: &ExecContext, run_dir: &str, checkpoint: &StageCheckpoint) -> Result<()> {
    if let Some(def) = &checkpoint.def_path {
        capture(ctx, ADD_SIZES, &[run_dir, def]).await?;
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

/// Timing counts at the end only: earlier stages work with estimates that later ones improve.
fn has_violations(metrics: &RunMetrics, is_last: bool) -> bool {
    let Some(m) = &metrics.digital else {
        return false;
    };
    let negative = |slack: Option<f64>| is_last && slack.is_some_and(|s| s < 0.0);
    let has_no_clock = is_last && metrics.extra.contains_key(CLOCK_WARNING_KEY);
    [m.drc_violations, m.lvs_errors, m.antenna_violations]
        .into_iter()
        .any(|count| count > Some(0))
        || has_no_clock
        || negative(m.wns_ns)
        || negative(m.hold_wns_ns)
}

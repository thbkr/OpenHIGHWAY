//! Makes a hard macro of the finished layout of a digital flow, so that the block can be a part of a larger
//! chip.

use openhighway_core::{
    CoreError, ExecutionTargetConfig, LogLine, LogSeverity, MacroKind, MacroReference,
    PackageDigitalMacroRequest, PackageDigitalMacroResponse, ProjectManifest, Result, RunRecord,
};
use openhighway_rtl::lexer::is_identifier;
use openhighway_rtl::macro_pins::{classify, listed, read_directions, verilog};
use openhighway_rtl::module_parameters;
use openhighway_runtime::{ExecutionRuntime, build_runtime};
use openhighway_viz_core::{
    MacroGdsEdit, edit_macro_gds, inspect_macro_lef, remove_empty_cells, rename_cell,
};
use openhighway_workspace::{
    Workspace, load_runs, macro_sources, matching_files, pin_shapes, sources_fingerprint,
    stage_checkpoints, work_dir,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::analog::annotate_lef;
use crate::live_log::{LiveLog, last_error, with_details};
use crate::macro_files::{
    DIGITAL_LAYOUT, MAX_LAYOUT_BYTES, keep_others, outline_layer, output_path, replace, rtl,
    signed, supply,
};
use crate::macro_obs::{clear_pins, pin_clearance_um};
use crate::run::{LOG_BUFFER, blocking, guarded};
use crate::script::Script;
use crate::{ExecContext, ExecutableBackend, MacroSources, MacroViews, RunManager, TopStraps};

/// Name of the log.
pub(crate) const NODE: &str = "digital_package";
/// Where the backends write, in the run directory of the project.
const DIR: &str = "digital-macro";
/// Timing models of large corners take long.
const TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
/// The ports are at the beginning of a netlist.
const MAX_NETLIST_BYTES: u64 = 16 << 20;

/// A checked request.
pub(crate) struct DigitalMacro {
    request: PackageDigitalMacroRequest,
    /// As the design was when it was run.
    project: ProjectManifest,
    workspace_root: PathBuf,
    name: String,
    /// The final layout, relative to the workspace.
    gds: String,
    sources: Sources,
    /// Paths of the results without their extensions, relative to the workspace.
    output: String,
    warnings: Vec<String>,
}

enum Sources {
    /// Kept with the history.
    Kept(Vec<String>),
    /// The latest results, which match these patterns. They may be on a server only.
    Latest(Vec<String>),
}

fn oasis_layout(path: &str) -> CoreError {
    CoreError::Config(format!(
        "the finished layout '{path}' is an OASIS file, but a macro is made of GDSII. Remove STREAM_SYSTEM from the settings, and run the last stage of the flow again"
    ))
}

fn no_layout() -> CoreError {
    CoreError::Config(
        "there is no finished layout to make a macro of. Run the flow up to its last stage first"
            .into(),
    )
}

/// The runs of a project that have finished their layout, the latest one last.
fn finished(run: &RunRecord) -> Option<&str> {
    let layout = run.layout_snapshot_path.as_deref();
    layout.filter(|path| path.ends_with(".gds"))
}

/// What is wrong with a layout that others will take for finished.
fn problems(run: &RunRecord) -> Vec<String> {
    let Some(digital) = &run.metrics.digital else {
        return vec![];
    };
    let count = |count: Option<u64>, what: &str| {
        let count = count.filter(|count| *count > 0)?;
        Some(format!("{count} {what}"))
    };
    let slack = |slack: Option<f64>, what: &str| {
        let slack = slack.filter(|slack| *slack < 0.0)?;
        Some(format!("a {what} slack of {slack:.3} ns"))
    };
    let found = [
        count(digital.drc_violations, "DRC violations"),
        count(digital.lvs_errors, "LVS errors"),
        count(digital.antenna_violations, "antenna violations"),
        slack(digital.wns_ns, "setup"),
        slack(digital.hold_wns_ns, "hold"),
    ];
    let found: Vec<String> = found.into_iter().flatten().collect();
    if found.is_empty() {
        return vec![];
    }
    vec![format!(
        "The layout is not clean: it has {}. The chip cannot fix that, so fix the block first.",
        found.join(", ")
    )]
}

impl DigitalMacro {
    /// Looks into the workspace, so it blocks.
    pub(crate) fn new(
        request: PackageDigitalMacroRequest,
        backend: impl Fn(&str) -> Result<Arc<dyn ExecutableBackend>>,
        workspace_root: PathBuf,
    ) -> Result<(Self, Arc<dyn ExecutableBackend>)> {
        let mut project = request.project.clone();
        let top = project.top_module.trim().to_string();
        let given = request.macro_name.as_deref().map(str::trim);
        let name = given.filter(|name| !name.is_empty()).unwrap_or(&top);
        if !is_identifier(name) {
            return Err(CoreError::Config(format!(
                "'{name}' cannot be the name of a macro: it must be a Verilog identifier"
            )));
        }
        let name = name.to_string();
        let runs = load_runs(&workspace_root, &project.id)?;
        let is_same =
            |run: &RunRecord| run.backend_id == project.backend_id && run.pdk == project.pdk;
        let wanted = request.run_id.as_deref().map(str::trim);
        let run = match wanted.filter(|id| !id.is_empty()) {
            Some(id) => {
                let run = runs.iter().find(|run| run.run_id == id);
                let run = run.ok_or_else(|| {
                    CoreError::NotFound(format!("run '{id}' of project '{}'", project.id))
                })?;
                if finished(run).is_none() {
                    return Err(CoreError::Config(format!(
                        "run '{id}' has no finished layout to make a macro of. Choose one that got to the last stage"
                    )));
                }
                Some(run)
            }
            None => {
                let mut finished = runs.iter().rev().filter(|run| finished(run).is_some());
                finished.find(|run| is_same(run))
            }
        };
        let mut warnings = Vec::new();
        let mut kept = vec![];
        let gds = match run {
            Some(run) => {
                // Settings and the PDK may have been changed since.
                project.backend_id = run.backend_id.clone();
                project.pdk = run.pdk.clone();
                if let Some(config) = &run.config_snapshot {
                    project.config = config.clone();
                }
                kept = macro_sources(&workspace_root, &project.id, &run.run_id)?;
                let is_changed = run.sources_fingerprint.as_ref().is_some_and(|before| {
                    let now = sources_fingerprint(&workspace_root, &project);
                    now.is_ok_and(|now| now != *before)
                });
                if is_changed {
                    warnings.push("The sources of the block have changed since this run, so the macro is that of the earlier ones. Run the flow again for the current ones.".into());
                }
                warnings.extend(problems(run));
                finished(run).unwrap_or_default().to_string()
            }
            // Of a version that kept no layouts, or whose history is gone.
            None => {
                let checkpoints = stage_checkpoints(&workspace_root, &project.id)?;
                let gds = checkpoints.into_iter().find_map(|stage| stage.gds_path);
                let gds = gds.ok_or_else(no_layout)?;
                if !gds.ends_with(".gds") {
                    return Err(oasis_layout(&gds));
                }
                gds
            }
        };
        let backend = backend(&project.backend_id)?;
        let sources = match (kept.is_empty(), run) {
            (false, _) => Sources::Kept(kept),
            (true, Some(run)) => {
                let mut later = runs.iter().rev().filter(|run| finished(run).is_some());
                if later.next().is_some_and(|last| last.run_id != run.run_id) {
                    return Err(CoreError::Config(format!(
                        "only the layout of run '{}' was kept, which is not enough for a macro. Choose the latest run, or run the flow again",
                        run.run_id
                    )));
                }
                Sources::Latest(backend.macro_sources(&project))
            }
            (true, None) => Sources::Latest(backend.macro_sources(&project)),
        };
        let workspace = Workspace::open(&workspace_root)?;
        workspace.read_start(&gds, 1)?;
        let dir = request.output_dir.as_deref();
        let output = output_path(&workspace, &project, dir, &gds, &name)?;
        let own = Self {
            request,
            project,
            workspace_root,
            name,
            gds,
            sources,
            output,
            warnings,
        };
        Ok((own, backend))
    }

    pub(crate) async fn run(
        self,
        backend: Arc<dyn ExecutableBackend>,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<PackageDigitalMacroResponse> {
        let start = Instant::now();
        let runtime = build_runtime(
            &self.project.target,
            self.workspace_root.clone(),
            backend.docker_images(),
        );
        let views = self.make_views(backend, runtime.into(), cancel, log);
        // Dropping the work stops its processes.
        let views = tokio::time::timeout(TIMEOUT, views).await;
        let views = views.unwrap_or_else(|_| {
            Err(CoreError::Runtime(format!(
                "the views of the macro were not ready after {} minutes",
                TIMEOUT.as_secs() / 60
            )))
        })?;
        let mut response = blocking(move || self.write(views)).await?;
        response.duration_ms = start.elapsed().as_millis() as u64;
        Ok(response)
    }

    /// Lets the tools of the flow write what they know, and brings it into the workspace.
    async fn make_views(
        &self,
        backend: Arc<dyn ExecutableBackend>,
        runtime: Arc<dyn ExecutionRuntime>,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<MacroViews> {
        let (log_tx, log_rx) = mpsc::channel::<LogLine>(LOG_BUFFER);
        let ctx = ExecContext {
            run_id: NODE.into(),
            project: Arc::new(self.project.clone()),
            runtime: Arc::clone(&runtime),
            cancel: cancel.clone(),
            workspace_root: self.workspace_root.clone(),
            node_id: None,
            resume: None,
            log_tx,
        };
        let files = match &self.sources {
            Sources::Kept(files) => {
                runtime.sync_inputs(files).await?;
                files.clone()
            }
            Sources::Latest(patterns) => match &self.project.target {
                ExecutionTargetConfig::SshRemote { .. } => {
                    files_on_target(&*runtime, patterns, cancel).await?
                }
                _ => {
                    let files = patterns.iter();
                    let files = files.flat_map(|p| matching_files(&self.workspace_root, p));
                    files.collect()
                }
            },
        };
        if files.is_empty() {
            return Err(CoreError::Config(
                "the results of the last stage are gone. Run the flow again".into(),
            ));
        }
        let sources = MacroSources {
            files,
            dir: format!("{}/{DIR}", work_dir(&self.project.id)),
            liberty: self.request.generate_liberty,
        };
        let make = guarded(cancel, async move {
            let status = ctx.runtime.health_check().await?;
            ctx.log(LogSeverity::Info, status).await;
            let views = backend.make_macro_views(&ctx, &sources).await?;
            let libraries = views.libraries.iter().map(|(_, path)| path);
            let files = libraries.chain([&views.lef]).chain(&views.netlist);
            for file in files {
                ctx.fetch_artifact(file).await?;
            }
            Ok(views)
        });
        let (views, error) = tokio::join!(make, last_error(log_rx, Some(log)));
        views.map_err(|e| with_details(e, error))
    }

    /// Writes all files of the macro.
    fn write(self, views: MacroViews) -> Result<PackageDigitalMacroResponse> {
        let workspace = Workspace::open(&self.workspace_root)?;
        let (name, top) = (&self.name, self.project.top_module.trim());
        let project_id = &self.project.id;
        let text = |path: &str, limit: u64| -> Result<String> {
            let bytes = workspace.read_start(path, limit)?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        };
        let mut warnings = self.warnings;
        warnings.extend(views.warnings);

        let path = |extension: &str| format!("{}.{extension}", self.output);
        let (lef_path, gds_path) = (path("lef"), path("gds"));
        if gds_path == self.gds {
            return Err(CoreError::Config(format!(
                "the macro would replace the layout '{gds_path}' that it is made of. Choose another output directory"
            )));
        }
        // Everything that can fail comes before the first change.
        let raw = inspect_macro_lef(&workspace, &views.lef)?;
        if raw.macro_name != top {
            return Err(CoreError::Runtime(format!(
                "the LEF describes '{}' instead of '{top}'",
                raw.macro_name
            )));
        }
        let lef = rename_macro(&text(&views.lef, MAX_LAYOUT_BYTES)?, top, name);
        let gds = workspace.read_start(&self.gds, MAX_LAYOUT_BYTES + 1)?;
        if gds.len() as u64 > MAX_LAYOUT_BYTES {
            return Err(CoreError::Config(format!(
                "'{}' has more than 1 GiB",
                self.gds
            )));
        }
        let gds = remove_empty_cells(rename_cell(gds, top, name)?, name)?;
        if !gds.missing.is_empty() {
            warnings.push(format!(
                "The layout refers to the cells {}, but does not contain them, so the macro is not complete.",
                listed(&gds.missing)
            ));
        }
        let edit = MacroGdsEdit {
            cell: name,
            move_um: [0.0; 2],
            outline_layer: outline_layer(&self.project.pdk),
            size_um: [raw.width_um, raw.height_um],
            keep_dates: true,
        };
        let gds = edit_macro_gds(gds.gds, &edit)?;

        let (mut pins, _) = classify(&raw, &[]);
        if pins.is_empty() {
            return Err(CoreError::Config("the layout has no pins".into()));
        }
        if let Some(netlist) = &views.netlist {
            read_directions(&mut pins, &text(netlist, MAX_NETLIST_BYTES)?, top);
        }
        let supplies = pins.iter().filter(|pin| pin.is_supply());
        let supplies: Vec<String> = supplies.flat_map(|pin| pin.bits()).collect();
        let origin = format!("{DIGITAL_LAYOUT}{}", self.gds);
        let sign = |comment, text: &str| signed(comment, &origin, project_id, text);
        let mut generated = Vec::new();
        let mut lib_paths = Vec::new();
        for (i, (corner, library)) in nominal_first(views.libraries).iter().enumerate() {
            let path = match i {
                0 => path("lib"),
                _ => path(&format!("{corner}.lib")),
            };
            let area = raw.width_um * raw.height_um;
            let library = text(library, MAX_LAYOUT_BYTES)?;
            let library = clean_liberty(&library, [top, name], area, &supplies);
            generated.push((path.clone(), sign(["/*", " */"], &library)));
            lib_paths.push(path);
        }
        if self.request.generate_liberty && lib_paths.is_empty() {
            warnings.push("The run has no timing of the block, so the macro has no .lib. The flow of the chip needs one to check the paths to it, and that of ORFS to build the clock tree.".into());
        }
        let mut blackbox_verilog_path = String::new();
        if self.request.include_blackbox_stub {
            blackbox_verilog_path = path("bb.v");
            let sources = rtl(&workspace, &self.project);
            let parameters = module_parameters(&sources, top).into_iter();
            let parameters = parameters.map(|p| (p.name, constant(&p.default_value)));
            let stub = verilog(name, &pins, &parameters.collect::<Vec<_>>());
            generated.push((blackbox_verilog_path.clone(), sign(["//", ""], &stub)));
        }

        warnings.extend(keep_others(
            &workspace,
            &self.output,
            project_id,
            &self.gds,
        )?);
        workspace.write_bytes(&gds_path, &gds, true)?;
        // Not all PDKs define wells for the router.
        let abstract_lef = annotate_lef(&lef, &[]);
        let abstract_lef = clear_pins(&abstract_lef, |layer| {
            pin_clearance_um(&self.project.pdk, layer)
        });
        workspace.write(&lef_path, &abstract_lef, true)?;
        for (path, text) in generated {
            warnings.extend(replace(&workspace, &path, &text)?);
        }

        let info = inspect_macro_lef(&workspace, &lef_path)?;
        let shapes = pin_shapes(&workspace, &lef_path, name)?;
        let (power, problem) = supply(&info, &pins, &shapes);
        warnings.extend(problem);
        warnings.extend(blocked_straps(&lef, views.top_straps.as_ref()));
        Ok(PackageDigitalMacroResponse {
            macro_name: name.clone(),
            macro_reference: MacroReference {
                name: name.clone(),
                lef_path: lef_path.clone(),
                gds_path: gds_path.clone(),
                lib_path: lib_paths.first().cloned(),
                origin_um: None,
                orientation: None,
                power,
                kind: Some(MacroKind::Digital),
            },
            lef_path,
            gds_path,
            lib_paths,
            blackbox_verilog_path,
            width_um: info.width_um,
            height_um: info.height_um,
            pin_count: info.pins.len() as u32,
            warnings,
            duration_ms: 0,
        })
    }
}

/// Files that match the patterns, for results that are on a server only.
async fn files_on_target(
    runtime: &dyn ExecutionRuntime,
    patterns: &[String],
    cancel: &CancellationToken,
) -> Result<Vec<String>> {
    let script = Script {
        code: r#"for file in $FILES; do if [ -s "$file" ]; then say "file:$file"; fi; done"#,
        args: vec![],
        env: BTreeMap::from([("FILES".into(), patterns.join(" "))]),
        timeout: Duration::from_secs(60),
    };
    let finished = script.run(runtime, "", cancel).await?;
    match finished.exit_code {
        0 => Ok(finished.values("file").map(String::from).collect()),
        code => Err(CoreError::Runtime(format!(
            "the results could not be listed (exit code {code}): {}",
            finished.last_line()
        ))),
    }
}

/// Flows notice only after the floorplan that a macro has no power.
fn blocked_straps(lef: &str, top: Option<&TopStraps>) -> Option<String> {
    let TopStraps { layer, settings } = top?;
    let mut lines = lef.lines().map(str::split_whitespace);
    let is_used =
        lines.any(|mut words| words.next() == Some("LAYER") && words.next() == Some(layer));
    is_used.then(|| {
        format!(
            "The block has wires on {layer}, the layer whose straps bring the power of a chip to its macros. The flow of the chip stops with PDN-0233 or PSM-0069 unless its straps happen to meet those of the block. Run the block again {settings}, which leaves the layer to the chip."
        )
    })
}

/// Gives the macro in a LEF another name.
fn rename_macro(lef: &str, old: &str, new: &str) -> String {
    let mut text = String::with_capacity(lef.len());
    for line in lef.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let is_name = matches!(words[..], ["MACRO" | "FOREIGN" | "END", name, ..] if name == old);
        match is_name && old != new {
            // The name of the statement comes before, and none of them contains it.
            true => {
                let at = line.find(words[0]).unwrap_or_default() + words[0].len();
                text += &line[..at];
                text += &line[at..].replacen(old, new, 1);
            }
            false => text += line,
        }
        text += "\n";
    }
    text
}

/// The usual conditions first, since most flows only read one file of a macro.
fn nominal_first(mut libraries: Vec<(String, String)>) -> Vec<(String, String)> {
    libraries.sort_by_cached_key(|(corner, _)| {
        let corner = corner.to_ascii_lowercase();
        let has = |part: &str| corner.split(['_', '-', '.']).any(|word| word == part);
        let is_typical = ["tt", "typ", "typical", "nom", "tc"]
            .map(has)
            .contains(&true);
        // LibreLane also has names for the parasitics: `nom_tt_025C_1v80`, `max_tt_025C_1v80`
        let is_extreme = ["ff", "ss", "min", "max", "fast", "slow"]
            .map(has)
            .contains(&true);
        (is_extreme, !is_typical)
    });
    libraries
}

/// A number or a text can be the value of a parameter anywhere. Nothing depends on that of others.
fn constant(value: &str) -> String {
    let value = value.trim();
    let is_number = value.starts_with(|c: char| c.is_ascii_digit() || c == '\'')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "'_.? ".contains(c));
    let is_text = value.len() > 1
        && value.starts_with('"')
        && value.ends_with('"')
        && !value[1..value.len() - 1].contains('"');
    match is_number || is_text {
        true => value.into(),
        false => "0".into(),
    }
}

/// Corrects what OpenSTA writes as the timing model of a design. Supply pins are inputs in it, which no RTL
/// connects, and the area is that of the cells alone.
fn clean_liberty(text: &str, [old, new]: [&str; 2], area_um2: f64, supplies: &[String]) -> String {
    let mut cleaned = String::with_capacity(text.len());
    // How deep the pin that is left out is nested.
    let mut skipped = 0;
    for line in text.lines() {
        let words = line.trim_start();
        let depth =
            |line: &str| line.matches('{').count() as i64 - line.matches('}').count() as i64;
        if skipped > 0 {
            skipped += depth(line);
            continue;
        }
        let name_in = |kind: &str| {
            let rest = words.strip_prefix(kind)?.trim_start().strip_prefix('(')?;
            let (name, rest) = rest.split_once(')')?;
            Some((name.trim().trim_matches('"'), rest))
        };
        if name_in("pin").is_some_and(|(name, _)| supplies.iter().any(|pin| pin == name)) {
            skipped = depth(line);
            continue;
        }
        let indent = &line[..line.len() - words.len()];
        let renamed = ["library", "cell"].into_iter().find_map(|kind| {
            let (name, rest) = name_in(kind)?;
            (name == old).then(|| format!("{indent}{kind} (\"{new}\"){rest}"))
        });
        if let Some(renamed) = renamed {
            cleaned += &renamed;
        } else if words.starts_with("area ") && words.contains(':') {
            cleaned += &format!("{indent}area : {area_um2:.3};");
        } else {
            cleaned += line;
        }
        cleaned += "\n";
    }
    cleaned
}

impl RunManager {
    /// Makes a hard macro of the finished layout of a digital flow: LEF, GDSII, Liberty files and a Verilog
    /// stub. Its progress is published while it runs, as the log of a run with the id
    /// `digital-package-<project id>`. Dropping the future stops it.
    pub async fn package_digital_macro(
        &self,
        request: PackageDigitalMacroRequest,
    ) -> Result<PackageDigitalMacroResponse> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let cancel = self.stopping.child_token();
        // A run would replace the results meanwhile.
        let _claim = self.claim_results(&project_id, &cancel)?;
        let backends = self.all_backends();
        let own_root = root.clone();
        let package = blocking(move || {
            let backend = |id: &str| {
                let backend = backends.get(id).cloned();
                backend.ok_or_else(|| CoreError::NotFound(format!("backend '{id}'")))
            };
            DigitalMacro::new(request, backend, own_root)
        });
        let (package, backend) = package.await?;
        let mut log = LiveLog::create(NODE, Arc::clone(&self.hub), &project_id, root).await;
        let result = package.run(backend, &cancel, &mut log).await;
        if let Ok(result) = &result {
            let warnings = result.warnings.iter().cloned();
            let warnings = warnings.map(|text| (LogSeverity::Warning, text));
            log.add(warnings.collect()).await;
        }
        let summary = |result: &PackageDigitalMacroResponse| {
            let text = format!(
                "Packaged '{}' ({} x {} um, {} pins) after {:.1} s",
                result.macro_name,
                result.width_um,
                result.height_um,
                result.pin_count,
                result.duration_ms as f64 / 1e3
            );
            (LogSeverity::Info, text)
        };
        log.finish(&cancel, "Packaging", result, summary).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nominal_corner_goes_first() {
        let sorted = |corners: &[&str]| -> Vec<String> {
            let libraries = corners.iter().map(|c| (c.to_string(), String::new()));
            let sorted = nominal_first(libraries.collect()).into_iter();
            sorted.map(|(corner, _)| corner).collect()
        };
        let corners = [
            "max_ff_n40C_1v95",
            "max_tt_025C_1v80",
            "nom_ss_100C_1v60",
            "nom_tt_025C_1v80",
        ];
        assert_eq!(sorted(&corners)[0], "nom_tt_025C_1v80");
        assert_eq!(sorted(&["fast", "slow", "typ"]), ["typ", "fast", "slow"]);
        assert_eq!(sorted(&["a", "b"]), ["a", "b"]);
    }

    #[test]
    fn only_constants_are_kept() {
        for value in ["8", "32'hdead_beef", "'0", "1.5", "\"TRUE\""] {
            assert_eq!(constant(value), value);
        }
        for value in [
            "W - 1",
            "pkg::WIDTH",
            "$clog2(8)",
            "",
            "{8{1'b0}}",
            "\"a\" \"b\"",
        ] {
            assert_eq!(constant(value), "0", "{value}");
        }
    }

    #[test]
    fn blocks_leave_the_top_straps_to_the_chip() {
        let top = TopStraps {
            layer: "met5",
            settings: "with RT_MAX_LAYER".into(),
        };
        let warning = |lef: &str| blocked_straps(lef, Some(&top));
        let found = warning("  OBS\n      LAYER met5 ;\n").unwrap();
        assert!(found.contains("met5") && found.contains("with RT_MAX_LAYER"));
        assert_eq!(warning("  OBS\n      LAYER met4 ;\n"), None);
        assert_eq!(blocked_straps("LAYER met5 ;", None), None);
    }

    #[test]
    fn macros_get_another_name() {
        let lef =
            "MACRO blk\n  FOREIGN blk 0 0 ;\n  PIN blk_en\n  END blk_en\nEND blk\nEND LIBRARY\n";
        let expected =
            "MACRO M2\n  FOREIGN M2 0 0 ;\n  PIN blk_en\n  END blk_en\nEND M2\nEND LIBRARY\n";
        assert_eq!(rename_macro(lef, "blk", "M2"), expected);
        assert_eq!(rename_macro(lef, "blk", "blk"), lef);
        // The name of the statement contains that of the macro.
        assert_eq!(rename_macro("MACRO M\n", "M", "N"), "MACRO N\n");
    }

    #[test]
    fn timing_models_have_no_supply_pins() {
        let text = "library (blk) {
  type (\"d\") {
    bit_width : 2;
  }

  cell (\"blk\") {
    area : 1253.702\x20
    is_macro_cell : true;
    pin(\"VDD\") {
      direction : input;
      timing() {
        values(\"1\");
      }
    }
    pin(\"clk\") {
      direction : input;
    }
  }
}
";
        let expected = "library (\"top_blk\") {
  type (\"d\") {
    bit_width : 2;
  }

  cell (\"top_blk\") {
    area : 4000.500;
    is_macro_cell : true;
    pin(\"clk\") {
      direction : input;
    }
  }
}
";
        let supplies = ["VDD".to_string(), "VSS".into()];
        let cleaned = clean_liberty(text, ["blk", "top_blk"], 4000.5, &supplies);
        assert_eq!(cleaned, expected);
    }
}

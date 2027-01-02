//! Finds the latest design for an analysis of its power, and loads it as the steps of LibreLane do.

use openhighway_backend_common::read_if_exists;
use openhighway_core::{CoreError, ExecutionTargetConfig, Result};
use openhighway_executor::{
    ExecContext, FIND_OPENROAD, PowerDesign, earlier_result_warning, incomplete_design,
};
use openhighway_workspace::{parse_python_json, result_path};
use serde_json::Value;

use crate::exec::{failed, find_state, load_progress, run_dir};

/// Stages with a design that can be analyzed, the best one first.
const STAGES: [&str; 3] = ["signoff", "route", "synth"];

/// Prints those of the given files that are not there. An interrupted step may leave empty ones.
const FIND_MISSING: &str = r#"
for file; do
  if [ ! -s "$file" ] || [ ! -r "$file" ]; then echo "openhighway-missing:$file"; fi
done
"#;

/// Runs a script. Arguments: location of the tools, which may be empty, `openroad` or `sta`, and the script.
/// OpenROAD cannot load a netlist without the layout of the cells, so that is left to OpenSTA.
const RUN: &str = r#"
tool=$(find_openroad "$1")
if [ "$2" = sta ]; then
  own=$(readlink -f "$tool" 2>/dev/null); own=${own%/*}/sta
  if [ -n "$tool" ] && [ -x "$own" ]; then tool=$own; else tool=$(command -v sta); fi
fi
if [ -z "$tool" ]; then
  echo "[ERROR] $2 was not found on the execution target." >&2
  exit 3
fi
exec "$tool" -no_init -no_splash -exit "$3"
"#;

/// The voltage of the supplies is that of the cells, which LibreLane tells to the IR drop analysis as well.
const VOLTAGE: &str = r#"catch {
  set text [exec sh -c {gzip -cdf "$1" | grep -m 1 nom_voltage} sh LIBRARY]
  regexp {[0-9.]+} $text openhighway::supply_voltage
}
"#;

/// Whether a corner belongs to a pattern such as `nom_*`.
fn is_match(pattern: &str, corner: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == corner;
    };
    let Some(corner) = corner.strip_prefix(start) else {
        return false;
    };
    let mut ends = corner.char_indices().map(|(i, _)| i).chain([corner.len()]);
    ends.any(|i| is_match(rest, &corner[i..]))
}

/// What a setting has for a corner. Its keys are patterns, and a value without them is for all corners.
fn of_corner<'a>(value: &'a Value, corner: &str) -> Vec<&'a Value> {
    match value {
        Value::Null => vec![],
        Value::Object(corners) => {
            let own = corners.iter().filter(|(key, _)| is_match(key, corner));
            own.map(|(_, value)| value).collect()
        }
        value => vec![value],
    }
}

/// Paths in a string or a list.
fn paths(values: Vec<&Value>) -> Vec<&str> {
    let all = values.into_iter().flat_map(|value| match value {
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        value => value.as_str().into_iter().collect::<Vec<_>>(),
    });
    all.map(result_path).collect()
}

/// A word of a Tcl script.
fn word(text: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "_./:-".contains(c) || !c.is_ascii();
    let mut word = String::new();
    for c in text.chars() {
        if !is_plain(c) {
            word.push('\\');
        }
        word.push(c);
    }
    word
}

/// The state that a step left, which knows all views of the design.
struct Views<'a> {
    state: &'a Value,
    /// All settings of the run.
    config: &'a Value,
    /// The constraints that the timing analysis after synthesis used.
    sdc: Option<String>,
}

impl Views<'_> {
    fn corner(&self) -> &str {
        self.config["DEFAULT_CORNER"].as_str().unwrap_or_default()
    }

    /// The timing models for the default corner.
    fn libraries(&self) -> Vec<&str> {
        let corner = self.corner();
        // Before LibreLane 3, cells and pads had one setting together.
        let settings = ["CELL_LIBS", "PAD_LIBS", "LIB"];
        let mut values: Vec<&Value> = settings
            .iter()
            .flat_map(|name| of_corner(&self.config[*name], corner))
            .collect();
        if let Value::Object(macros) = &self.config["MACROS"] {
            let libs = macros.values().map(|own| &own["lib"]);
            values.extend(libs.flat_map(|lib| of_corner(lib, corner)));
        }
        values.push(&self.config["EXTRA_LIBS"]);
        let mut libraries: Vec<&str> = Vec::new();
        for path in paths(values) {
            if !libraries.contains(&path) {
                libraries.push(path);
            }
        }
        libraries
    }

    fn view(&self, name: &str) -> Option<&str> {
        self.state[name].as_str().map(result_path)
    }

    /// Resistances and capacitances that a PDK has instead of those in its LEF.
    fn wires(&self) -> String {
        let mut script = String::new();
        let corner = self.corner();
        for (setting, kind) in [("LAYERS_RC", "layer"), ("VIAS_R", "via")] {
            for layers in of_corner(&self.config[setting], corner) {
                for (name, values) in layers.as_object().into_iter().flatten() {
                    // Numbers of LibreLane are often strings.
                    let number = |key: &str| {
                        let value = &values[key];
                        let text = value.as_str().and_then(|text| text.trim().parse().ok());
                        value.as_f64().or(text)
                    };
                    let Some(resistance) = number("res") else {
                        continue;
                    };
                    script += &format!("set_layer_rc -{kind} {}", word(name));
                    script += &format!(" -resistance {resistance}");
                    if let Some(capacitance) = number("cap").filter(|_| kind == "layer") {
                        script += &format!(" -capacitance {capacitance}");
                    }
                    script += "\n";
                }
            }
        }
        script
    }

    /// Commands that load the design. `is_routed` tells whether it is a layout or a netlist. Fails with the
    /// name of what is missing.
    fn load(&self, top: &str, is_routed: bool) -> std::result::Result<String, &'static str> {
        let libraries = self.libraries();
        let cells = libraries.first().ok_or("timing models of the cells")?;
        let mut script = String::new();
        if is_routed {
            script += &VOLTAGE.replace("LIBRARY", &word(cells));
        }
        for library in libraries {
            script += &format!("read_liberty {}\n", word(library));
        }
        if is_routed {
            let odb = self.view("odb").ok_or("OpenROAD database")?;
            script += &format!("read_db {}\n", word(odb));
        } else {
            let netlist = self.view("nl").ok_or("netlist")?;
            script += &format!(
                "read_verilog {}\nlink_design {}\n",
                word(netlist),
                word(top)
            );
        }
        let sdc = self.constraints(is_routed).ok_or("constraints")?;
        script += &format!("read_sdc {}\n", word(sdc));
        if is_routed {
            script += "set_propagated_clock [all_clocks]\n";
            script += &self.wires();
            script += &match self.parasitics() {
                Some(spef) => format!("read_spef {}\n", word(spef)),
                None => "catch {set_wire_rc}\ncatch {estimate_parasitics -placement}\n".into(),
            };
        }
        Ok(script)
    }

    fn constraints(&self, is_routed: bool) -> Option<&str> {
        let own = self.sdc.as_deref().filter(|_| !is_routed);
        own.or_else(|| self.view("sdc"))
    }

    /// The results of the flow that [`Self::load`] reads.
    fn results(&self, is_routed: bool) -> Vec<&str> {
        let design = self.view(if is_routed { "odb" } else { "nl" });
        let parasitics = self.parasitics().filter(|_| is_routed);
        let results = [design, self.constraints(is_routed), parasitics];
        results.into_iter().flatten().collect()
    }

    fn parasitics(&self) -> Option<&str> {
        paths(of_corner(&self.state["spef"], self.corner()))
            .into_iter()
            .next()
    }
}

/// What makes the power of a stage less exact. `missing` is a file that a later one lacks.
fn warnings(stage: &str, has_wires: bool, missing: Option<&str>) -> Vec<String> {
    if let Some(missing) = missing {
        return vec![earlier_result_warning(missing, stage)];
    }
    if stage == "synth" {
        return vec!["There is no routed layout yet, so this is the power of the netlist after synthesis, without the wires and the clock tree. Run the flow up to its last stage for a better result".into()];
    }
    if has_wires {
        return vec![];
    }
    let reason = match stage {
        "signoff" => "The last stage did not extract the parasitics of the wires",
        _ => "The last stage has not completed yet",
    };
    vec![format!(
        "{reason}, so the parasitics of the wires are only estimated"
    )]
}

pub(crate) async fn design(ctx: &ExecContext, script: &str) -> Result<PowerDesign> {
    let (progress, run_dir) = (load_progress(ctx).await?, run_dir(ctx));
    let read = async |path: &str| -> Result<Value> {
        let text = ctx.runtime.read_text_file(path).await?;
        // The slack of a design without paths is infinite.
        parse_python_json(&text).map_err(|e| failed(format!("{path} is not valid: {e}")))
    };
    // What the latest stage lacks that did not leave all of its results.
    let mut missing: Option<String> = None;
    for stage in STAGES {
        let mut completed = progress.stages.iter();
        let Some(completed) = completed.find(|c| c.checkpoint.node_id == stage) else {
            continue;
        };
        let Some(state_path) = find_state(ctx, &run_dir, completed.last_step).await? else {
            missing.get_or_insert("state_out.json".into());
            continue;
        };
        let state = read(&state_path).await?;
        let config = read(&format!("{run_dir}/resolved.json")).await?;
        // The last step after synthesis analyzes the timing. It leaves its constraints, but does not tell so.
        let step = state_path.rsplit_once('/').map_or("", |(step, _)| step);
        let corner = config["DEFAULT_CORNER"].as_str().unwrap_or_default();
        let sdc = format!("{step}/{corner}/resolved.sdc");
        let has_sdc = stage == "synth" && read_if_exists(ctx, &sdc).await?.is_some();
        let views = Views {
            state: &state,
            config: &config,
            sdc: has_sdc.then_some(sdc),
        };
        let is_routed = stage != "synth";
        let load = views.load(&ctx.project.top_module, is_routed);
        let load =
            load.map_err(|what| failed(format!("the results of '{stage}' have no {what}")))?;
        let mut args = vec!["-c", FIND_MISSING, "librelane"];
        args.extend(views.results(is_routed));
        let args = args.into_iter().map(String::from).collect();
        let (_, lines) = ctx.exec_capture("sh", args).await?;
        let mut lines = lines.iter();
        if let Some(file) = lines.find_map(|line| line.strip_prefix("openhighway-missing:")) {
            missing.get_or_insert(file.into());
            continue;
        }
        let tool_root = match &ctx.project.target {
            ExecutionTargetConfig::Local { tool_root } => tool_root.as_deref().unwrap_or_default(),
            _ => "",
        };
        let tool = if is_routed { "openroad" } else { "sta" };
        let shell = format!("{FIND_OPENROAD}{RUN}");
        let command = ["-c", &shell, "librelane", tool_root.trim(), tool, script];
        return Ok(PowerDesign {
            stage: stage.into(),
            is_routed,
            load,
            command: command.map(String::from).to_vec(),
            warnings: warnings(stage, views.parasitics().is_some(), missing.as_deref()),
        });
    }
    Err(match missing {
        Some(missing) => incomplete_design(&missing),
        None => CoreError::Config(
            "there is no design to analyze. Run the flow at least up to synthesis first".into(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RUN_DIR: &str = "/workspace/.openhighway-work/blk/runs/openhighway";

    fn config() -> Value {
        json!({
            "DEFAULT_CORNER": "nom_tt_025C_1v80",
            "CELL_LIBS": {
                "*_tt_025C_1v80": ["/pdk/cells tt.lib.gz"],
                "*_ss_100C_1v60": ["/pdk/cells_ss.lib.gz"],
            },
            "PAD_LIBS": null,
            "EXTRA_LIBS": ["/workspace/ip/extra.lib"],
            "MACROS": {
                "ram": { "lib": { "*": ["/workspace/.openhighway-work/ram/ram.lib"] } },
                "rom": { "lib": {} },
            },
        })
    }

    fn state() -> Value {
        json!({
            "nl": format!("{RUN_DIR}/52-fill/blk.nl.v"),
            "odb": format!("{RUN_DIR}/53-odb/blk.odb"),
            "sdc": format!("{RUN_DIR}/52-fill/blk.sdc"),
            "spef": {
                "max_*": format!("{RUN_DIR}/54-rcx/max/blk.max.spef"),
                "nom_*": format!("{RUN_DIR}/54-rcx/nom/blk.nom.spef"),
            },
        })
    }

    fn load(
        state: &Value,
        config: &Value,
        sdc: Option<&str>,
        is_routed: bool,
    ) -> std::result::Result<String, &'static str> {
        let sdc = sdc.map(String::from);
        Views { state, config, sdc }.load("blk", is_routed)
    }

    #[test]
    fn a_layout_is_loaded_for_the_default_corner() {
        let run = ".openhighway-work/blk/runs/openhighway";
        let script = load(&state(), &config(), None, true).unwrap();
        let voltage = VOLTAGE.replace("LIBRARY", "/pdk/cells\\ tt.lib.gz");
        assert_eq!(
            script,
            format!(
                "{voltage}\
                 read_liberty /pdk/cells\\ tt.lib.gz\n\
                 read_liberty .openhighway-work/ram/ram.lib\n\
                 read_liberty /workspace/ip/extra.lib\n\
                 read_db {run}/53-odb/blk.odb\n\
                 read_sdc {run}/52-fill/blk.sdc\n\
                 set_propagated_clock [all_clocks]\n\
                 read_spef {run}/54-rcx/nom/blk.nom.spef\n"
            )
        );

        // Not extracted yet, and the PDK has its own resistances.
        let (mut state, mut config) = (state(), config());
        state["spef"] = Value::Null;
        config["LAYERS_RC"] = json!({
            "nom_*": { "Metal2": { "res": "0.2256", "cap": 1.35e-4 } },
            "max_*": { "Metal2": { "res": 1, "cap": 1 } },
        });
        config["VIAS_R"] = json!({ "*": { "Via1": { "res": 4.5 } } });
        let script = load(&state, &config, None, true).unwrap();
        let end = "set_propagated_clock [all_clocks]\n\
             set_layer_rc -layer Metal2 -resistance 0.2256 -capacitance 0.000135\n\
             set_layer_rc -via Via1 -resistance 4.5\n\
             catch {set_wire_rc}\ncatch {estimate_parasitics -placement}\n";
        assert!(script.ends_with(end), "{script}");
    }

    #[test]
    fn a_netlist_is_loaded_with_the_constraints_of_its_timing_analysis() {
        let state = json!({ "nl": format!("{RUN_DIR}/06-yosys-synthesis/blk.nl.v") });
        let script = load(&state, &config(), Some("12-sta/resolved.sdc"), false).unwrap();
        let end = "read_verilog .openhighway-work/blk/runs/openhighway/06-yosys-synthesis/blk.nl.v\n\
             link_design blk\nread_sdc 12-sta/resolved.sdc\n";
        assert!(script.ends_with(end), "{script}");
        assert_eq!(load(&state, &config(), None, false), Err("constraints"));
        assert_eq!(
            load(&state, &config(), None, true),
            Err("OpenROAD database")
        );
        let nothing = json!({ "DEFAULT_CORNER": "tt" });
        assert_eq!(
            load(&state, &nothing, None, false),
            Err("timing models of the cells")
        );
    }

    #[test]
    fn the_quality_of_a_stage_is_explained() {
        for (stage, has_wires, missing, expected) in [
            ("signoff", false, None, "did not extract the parasitics"),
            ("route", false, None, "has not completed yet"),
            ("synth", false, None, "no routed layout yet"),
            ("route", false, Some("a/blk.odb"), "The layout (blk.odb) is"),
        ] {
            let warnings = warnings(stage, has_wires, missing);
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains(expected), "{warnings:?}");
        }
        assert!(warnings("signoff", true, None).is_empty());
    }

    #[test]
    fn corners_match_patterns() {
        for (pattern, corner, expected) in [
            ("nom_tt", "nom_tt", true),
            ("*_tt_025C_1v80", "nom_tt_025C_1v80", true),
            ("nom_*", "nom_tt", true),
            ("*", "", true),
            ("n*_t*", "nom_tt", true),
            ("nom_*", "max_tt", false),
            ("*_ss", "nom_ss_x", false),
            ("nom", "nom_tt", false),
        ] {
            assert_eq!(is_match(pattern, corner), expected, "{pattern} {corner}");
        }
    }
}

/// Analyses through `RunManager` and `LocalRuntime` with a stand-in for the tools.
#[cfg(all(test, unix))]
mod flow {
    use super::*;
    use crate::tests::sample_project;
    use openhighway_core::{DynamicPowerRequest, DynamicPowerResult, ProjectManifest, RunMetrics};
    use openhighway_executor::RunManager;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Arc;

    const RUN_DIR: &str = ".openhighway-work/proj-1/runs/openhighway";
    /// Stands in for OpenROAD and OpenSTA.
    const TOOL: &str = r#"#!/bin/sh
for last; do :; done
dir=.openhighway-work/proj-1/power
for file in $(sed -n 's/^read_\(db\|spef\|sdc\|verilog\) //p' "$last"); do
  if [ ! -s "$file" ]; then echo "cannot read file $PWD/$file."; exit 2; fi
done
echo 'Group Internal Switching Leakage Total
Power Power Power Power (Watts)
Total 1e-3 1e-3 1e-3 3e-3 100.0%' > $dir/static.rpt
cp $dir/static.rpt $dir/dynamic.rpt
printf 'nets\t1\t2\ndone\n' > $dir/facts.txt
"#;

    struct Workspace(PathBuf);

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Workspace {
        /// With the results of a run in a container.
        fn new(name: &str) -> Self {
            let name = format!("openhighway-librelane-power-{}-{name}", std::process::id());
            let ws = Self(std::env::temp_dir().join(name));
            for tool in ["openroad", "sta"] {
                ws.write(&format!("tools/{tool}"), TOOL);
                let mode = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(ws.0.join("tools").join(tool), mode).unwrap();
            }
            ws.write("src/counter.v", "module counter(input clk); endmodule");
            ws.write(
                "a.vcd",
                "$timescale 1ns $end\n$scope module counter $end\n$var wire 1 ! clk $end\n\
                 $upscope $end\n$enddefinitions $end\n#0\n0!\n#5\n1!\n",
            );
            let stages = [(12, "synth"), (51, "route"), (76, "signoff")];
            let completed = stages.map(|(step, stage)| {
                let step_dir = format!("{RUN_DIR}/{step}-step");
                let view = |extension: &str| {
                    let path = format!("{step_dir}/counter.{extension}");
                    ws.write(&path, extension);
                    format!("/workspace/{path}")
                };
                let mut state = json!({ "nl": view("nl.v"), "sdc": view("sdc") });
                if stage != "synth" {
                    state["odb"] = json!(view("odb"));
                }
                if stage == "signoff" {
                    state["spef"] = json!({ "nom_*": view("nom.spef"), "max_*": "/lost.spef" });
                }
                // What Python writes for a design without paths between registers.
                let state = state.to_string();
                let state = state.strip_suffix('}').unwrap();
                let metrics = r#""note": "Infinity, NaN", "timing__setup__ws": Infinity, "a": -Infinity, "b": [NaN]"#;
                let state = format!("{state}, \"metrics\": {{{metrics}}}}}");
                ws.write(&format!("{step_dir}/state_out.json"), &state);
                json!({
                    "node_id": stage, "label": stage, "inputs": null, "last_step": step, "warnings": false,
                    "metrics": RunMetrics::default(),
                })
            });
            let progress = json!({ "inputs": [], "stages": completed });
            let work = ".openhighway-work/proj-1";
            ws.write(&format!("{work}/stages.json"), &progress.to_string());
            ws.write(
                &format!("{RUN_DIR}/resolved.json"),
                r#"{"DEFAULT_CORNER": "nom_tt", "CELL_LIBS": {"*": ["/pdk/cells.lib"]}, "MAX": Infinity}"#,
            );
            ws
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn remove(&self, file: &str) {
            std::fs::remove_file(self.0.join(RUN_DIR).join(file)).unwrap();
        }

        async fn run(&self) -> Result<DynamicPowerResult> {
            let tools = self.0.join("tools").display().to_string();
            let project = ProjectManifest {
                target: serde_json::from_value(json!({ "kind": "local", "tool_root": tools }))?,
                ..sample_project()
            };
            let request = json!({ "project": project, "activity_path": "a.vcd" });
            let request: DynamicPowerRequest = serde_json::from_value(request)?;
            let backend = Arc::new(crate::LibreLaneBackend::new());
            let manager = RunManager::new(self.0.clone(), [backend as _]);
            manager.run_dynamic_power(request).await
        }

        /// The stage that was analyzed, and the only warning.
        async fn stage(&self) -> (String, String) {
            let result = self.run().await.unwrap();
            assert!(result.warnings.len() < 2, "{:?}", result.warnings);
            (result.stage.unwrap(), result.warnings.concat())
        }
    }

    #[tokio::test]
    async fn states_with_infinite_numbers_are_read() {
        let ws = Workspace::new("infinity");
        assert_eq!(ws.stage().await, ("signoff".into(), String::new()));
        let script =
            std::fs::read_to_string(ws.0.join(".openhighway-work/proj-1/power/dynamic_power.tcl"));
        let spef = format!("read_spef {RUN_DIR}/76-step/counter.nom.spef\n");
        assert!(script.unwrap().contains(&spef));
    }

    #[tokio::test]
    async fn stages_without_all_of_their_files_are_not_analyzed() {
        let ws = Workspace::new("missing");
        ws.remove("76-step/counter.nom.spef");
        let (stage, warning) = ws.stage().await;
        assert_eq!(stage, "route");
        assert!(
            warning.contains("The parasitics (counter.nom.spef) are missing"),
            "{warning}"
        );
        assert!(warning.contains("result of 'route' was used instead"));

        ws.remove("51-step/counter.odb");
        let (stage, warning) = ws.stage().await;
        assert_eq!(stage, "synth");
        assert!(
            warning.contains("(counter.nom.spef)") && warning.contains("without the wires"),
            "{warning}"
        );

        ws.write(&format!("{RUN_DIR}/12-step/counter.nl.v"), "");
        let error = ws.run().await.unwrap_err();
        assert!(matches!(error, CoreError::Config(_)), "{error:?}");
        let error = error.to_string();
        assert!(error.contains("(counter.nom.spef) are missing"), "{error}");
    }
}

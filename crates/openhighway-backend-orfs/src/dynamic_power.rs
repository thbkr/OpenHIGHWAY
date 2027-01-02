//! Finds the latest design for an analysis of its power, and lets ORFS load it.

use openhighway_core::{CoreError, FlowBackend, Result};
use openhighway_executor::{ExecContext, PowerDesign, earlier_result_warning, incomplete_design};

use crate::OrfsBackend;
use crate::config::{self, CONFIG_MK};
use crate::exec::{make_args_for, results_path};

/// The layout of the last stage.
const FINAL: &str = "6_final.odb";

/// Prints the results in the directory `$1` that can be analyzed, the latest stage first, which of them are older
/// than the netlist, and what an interrupted stage did not leave.
const FIND_RESULTS: &str = r#"
cd "$1" 2>/dev/null || exit 0
has() { [ -s "$1" ] && [ -r "$1" ]; }
for file in 6_final.odb 5_route.odb 1_synth.odb 1_synth.v; do
  if has "$file" && has "${file%.*}.sdc"; then echo "openhighway-result:$file"; fi
done
for file in 6_final.odb 5_route.odb; do
  for earlier in 1_synth.odb 1_synth.v 5_route.odb; do
    if [ -s "$file" ] && [ "$earlier" -nt "$file" ]; then echo "openhighway-old:$file"; fi
  done
done
for stage in 6_final 5_route; do
  for any in "$stage".*; do
    if [ ! -e "$any" ]; then break; fi
    for file in "$stage.odb" "$stage.sdc"; do has "$file" || echo "openhighway-lacks:$file"; done
    break
  done
done
if has 6_final.spef; then echo "openhighway-wires:"; fi
"#;

/// Lets make tell whether the last stage writes the parasitics of the wires, as `final_extracts_parasitics` of
/// ORFS decides it.
const TELL_EXTRACTION: &str = "openhighway-extraction: ; @echo openhighway-extracts:$(if $(RCX_RULES),$(if $(filter-out 0,$(SKIP_DETAILED_ROUTE)),no,yes),no)";

/// The script of ORFS for opening a result knows how to load the libraries, constraints and parasitics.
const LOAD: &str = r#"source $::env(SCRIPTS_DIR)/open.tcl
foreach variable {PWR_NETS_VOLTAGES GND_NETS_VOLTAGES} {
  if {[info exists ::env($variable)]} {
    foreach {net voltage} $::env($variable) { dict set openhighway::voltages $net $voltage }
  }
}
"#;

/// The results that there are.
#[derive(Debug, Default, PartialEq)]
struct Found {
    /// The latest stage first.
    results: Vec<String>,
    old: Vec<String>,
    /// Files that belong to others which are there.
    lacks: Vec<String>,
    has_wires: bool,
}

/// All that lines with a marker have after it.
fn marked(lines: &[String], marker: &str) -> Vec<String> {
    let lines = lines.iter().filter_map(|line| line.strip_prefix(marker));
    lines.map(String::from).collect()
}

fn stage_of(file: &str) -> &'static str {
    match &file[..1] {
        "6" => "finish",
        "5" => "route",
        _ => "synth",
    }
}

impl Found {
    fn parse(lines: &[String]) -> Self {
        Self {
            results: marked(lines, "openhighway-result:"),
            old: marked(lines, "openhighway-old:"),
            lacks: marked(lines, "openhighway-lacks:"),
            has_wires: !marked(lines, "openhighway-wires:").is_empty(),
        }
    }

    /// Whether the final layout is there without its parasitics.
    fn lacks_wires(&self) -> bool {
        !self.has_wires && self.results.iter().any(|file| file == FINAL)
    }

    /// ORFS cannot load the final layout without the parasitics that belong to it.
    fn require_wires(&mut self) {
        self.results.retain(|file| file != FINAL);
        self.lacks.insert(0, "6_final.spef".into());
    }

    /// The best result, and what is wrong with it. Results that were made before the netlist of another run
    /// are only used if there are no others.
    fn choose(&self) -> Option<(&str, Vec<String>)> {
        let is_layout = |file: &str| !file.starts_with("1_");
        let is_old = |file: &str| self.old.iter().any(|old| old == file);
        let mut layouts = self.results.iter().filter(|file| is_layout(file));
        let current = layouts.clone().find(|file| !is_old(file));
        let mut warnings = Vec::new();
        let file = match current.or_else(|| layouts.next()) {
            Some(layout) => {
                if is_old(layout) {
                    warnings.push("The layout is older than the netlist, so this is the power of an earlier design. Run the flow again up to its last stage".to_string());
                }
                layout
            }
            None => self.results.first()?,
        };
        // Names start with the number of the stage.
        let mut later = self.lacks.iter().filter(|lacks| lacks[..1] > file[..1]);
        if let Some(missing) = later.next() {
            warnings.push(earlier_result_warning(missing, stage_of(file)));
        } else if !is_layout(file) {
            warnings.push("There is no routed layout yet, so this is the power of the netlist after synthesis, without the wires and the clock tree. Run the flow up to its last stage for a better result".into());
        } else if file.starts_with("5_") {
            warnings.push(
                "The last stage has not completed yet, so the parasitics of the wires are only estimated"
                    .into(),
            );
        } else if !self.has_wires {
            warnings.push("ORFS does not extract the parasitics of the wires for this platform, so they are only estimated".into());
        }
        Some((file, warnings))
    }
}

pub(crate) async fn design(ctx: &ExecContext, script: &str) -> Result<PowerDesign> {
    let results = results_path(&ctx.project);
    let args = ["-c", FIND_RESULTS, "power", &results].map(String::from);
    let (_, lines) = ctx.exec_capture("sh", args.to_vec()).await?;
    let mut found = Found::parse(&lines);

    // Not those of the last run, which may have had other settings.
    let dir = script.rsplit_once('/').map_or(".", |(dir, _)| dir);
    let schema = OrfsBackend::new().config_schema();
    let rtl = ctx.sources().await?;
    for (name, content) in &config::generate(&ctx.project, &schema, Some(&rtl))?.files {
        let path = format!("{dir}/{name}");
        ctx.runtime.write_text_file(&path, content).await?;
    }
    let config = format!("{dir}/{CONFIG_MK}");
    if found.lacks_wires() {
        let goals = ["--eval", TELL_EXTRACTION, "openhighway-extraction"];
        let args = make_args_for(ctx, &config, &goals);
        let (_, lines) = ctx.exec_capture("sh", args).await?;
        if marked(&lines, "openhighway-extracts:") != ["no"] {
            found.require_wires();
        }
    }
    let Some((file, warnings)) = found.choose() else {
        return Err(match found.lacks.first() {
            Some(missing) => incomplete_design(missing),
            None => CoreError::Config(format!(
                "there is no design to analyze in {results}. Run the flow at least up to synthesis first"
            )),
        });
    };
    let variable = match file.ends_with(".v") {
        true => "V_FILE",
        false => "ODB_FILE",
    };
    // Only make knows the variables that the scripts of ORFS need. They find the parasitics by the name of the
    // directory.
    let rule = format!(
        "openhighway-power: ; RESULTS_DIR={results} {variable}={results}/{file} GUI_TIMING=1 \
         $(OPENROAD_CMD) {script}"
    );
    let goals = ["--eval", &rule, "openhighway-power"];
    let stage = stage_of(file);
    Ok(PowerDesign {
        stage: stage.into(),
        is_routed: stage != "synth",
        load: LOAD.into(),
        command: make_args_for(ctx, &config, &goals),
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choose(lines: &[&str]) -> Option<(String, Vec<String>)> {
        let lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        let found = Found::parse(&lines);
        let (file, warnings) = found.choose()?;
        Some((file.into(), warnings))
    }

    #[test]
    fn the_latest_result_that_is_up_to_date_is_chosen() {
        let all = [
            "openhighway-result:6_final.odb",
            "openhighway-result:5_route.odb",
            "openhighway-result:1_synth.odb",
            "openhighway-wires:",
        ];
        assert_eq!(choose(&all), Some(("6_final.odb".into(), vec![])));

        // Only the last stage is left from before.
        let mut lines = all.to_vec();
        lines.push("openhighway-old:6_final.odb");
        let (file, warnings) = choose(&lines).unwrap();
        assert_eq!(file, "5_route.odb");
        assert!(warnings[0].contains("only estimated"), "{warnings:?}");

        lines.push("openhighway-old:5_route.odb");
        let (file, warnings) = choose(&lines).unwrap();
        assert_eq!(file, "6_final.odb");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("older than the netlist"));

        let (file, warnings) = choose(&all[..1]).unwrap();
        assert_eq!(file, "6_final.odb");
        assert!(
            warnings[0].contains("does not extract the parasitics"),
            "{warnings:?}"
        );
        let (file, warnings) = choose(&["Loading modules", all[2]]).unwrap();
        assert_eq!(file, "1_synth.odb");
        assert!(warnings[0].contains("no routed layout yet"), "{warnings:?}");
        assert_eq!(choose(&["Loading modules"]), None);
    }

    #[test]
    fn incomplete_stages_are_only_mentioned_if_a_later_one_was_not_used() {
        let final_files = ["openhighway-result:6_final.odb", "openhighway-wires:"];
        let route = "openhighway-lacks:5_route.sdc";
        let lines = [final_files[0], final_files[1], route];
        assert_eq!(choose(&lines), Some(("6_final.odb".into(), vec![])));

        let lines = [
            "openhighway-result:5_route.odb",
            "openhighway-result:1_synth.v",
            "openhighway-lacks:6_final.sdc",
        ];
        let (file, warnings) = choose(&lines).unwrap();
        assert_eq!(file, "5_route.odb");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("constraints (6_final.sdc) are missing"));
        let (file, warnings) = choose(&["openhighway-result:5_route.odb"]).unwrap();
        assert_eq!(file, "5_route.odb");
        assert!(warnings[0].contains("has not completed yet"));
        let (file, warnings) = choose(&[lines[1], route]).unwrap();
        assert_eq!(file, "1_synth.v");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("The result of 'synth' was used instead"));
    }
}

/// Analyses through `RunManager` and `LocalRuntime` with a stand-in for the tools.
#[cfg(all(test, unix))]
mod flow {
    use super::*;
    use crate::tests::sample_project;
    use openhighway_core::{DynamicPowerRequest, DynamicPowerResult, ProjectManifest};
    use openhighway_executor::RunManager;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Arc;

    const RESULTS: &str = ".openhighway-work/proj-1/results/sky130hd/counter/base";
    const MAKEFILE: &str =
        "include $(DESIGN_CONFIG)\nRCX_RULES = rules\nOPENROAD_CMD = sh $(FLOW_HOME)/tool.sh\n";
    /// Fails like OpenROAD without the parasitics, if the makefile says that they are needed.
    const TOOL: &str = r#"
dir=.openhighway-work/proj-1/power
if [ ! -s "$ODB_FILE" ]; then echo "[ERROR ORD-0054] odb file $PWD/$ODB_FILE is invalid: end"; exit 1; fi
case $ODB_FILE in
  *6_final.odb) grep -q '^RCX_RULES = r' "$FLOW_HOME/Makefile" && needs=$RESULTS_DIR/6_final.spef ;;
esac
if [ -n "$needs" ] && ! grep -q SPEF "$needs"; then echo "cannot read file $PWD/$needs."; exit 2; fi
echo 'Group Internal Switching Leakage Total
Power Power Power Power (Watts)
Total 1e-3 1e-3 1e-3 3e-3 100.0%' > $dir/static.rpt
cp $dir/static.rpt $dir/dynamic.rpt
echo 'vcd 1' > $dir/annotation.rpt
printf 'nets\t1\t2\ndone\n' > $dir/facts.txt
"#;

    struct Workspace(PathBuf);

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Workspace {
        fn new(name: &str) -> Self {
            let name = format!("openhighway-orfs-power-{}-{name}", std::process::id());
            let ws = Self(std::env::temp_dir().join(name));
            std::fs::create_dir_all(ws.0.join("orfs/flow/platforms")).unwrap();
            ws.write("orfs/flow/Makefile", MAKEFILE);
            ws.write("orfs/flow/tool.sh", TOOL);
            ws.write("src/counter.v", "module counter(input clk); endmodule");
            ws.write(
                "a.vcd",
                "$timescale 1ns $end\n$scope module counter $end\n$var wire 1 ! clk $end\n\
                 $upscope $end\n$enddefinitions $end\n#0\n0!\n#5\n1!\n",
            );
            for file in ["1_synth.odb", "1_synth.sdc", "5_route.odb", "5_route.sdc"] {
                ws.result(file, "earlier");
            }
            for file in ["6_final.odb", "6_final.sdc", "6_final.spef"] {
                ws.result(file, "*SPEF");
            }
            ws
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn result(&self, file: &str, text: &str) {
            self.write(&format!("{RESULTS}/{file}"), text);
        }

        fn remove(&self, file: &str) {
            std::fs::remove_file(self.0.join(RESULTS).join(file)).unwrap();
        }

        async fn run(&self) -> Result<DynamicPowerResult> {
            let tools = self.0.join("orfs").display().to_string();
            let project = ProjectManifest {
                target: serde_json::from_value(json!({ "kind": "local", "tool_root": tools }))?,
                ..sample_project()
            };
            let request = json!({ "project": project, "activity_path": "a.vcd" });
            let request: DynamicPowerRequest = serde_json::from_value(request)?;
            let manager = RunManager::new(self.0.clone(), [Arc::new(OrfsBackend::new()) as _]);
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
    async fn a_last_stage_without_parasitics_is_not_analyzed() {
        let ws = Workspace::new("eco");
        assert_eq!(ws.stage().await, ("finish".into(), String::new()));

        // As an ECO leaves them that changes the logic: ORFS checks this before it extracts the parasitics.
        ws.remove("6_final.spef");
        let (stage, warning) = ws.stage().await;
        assert_eq!(stage, "route");
        for expected in [
            "final parasitics (6_final.spef) are missing",
            "ECO did not complete",
            "result of 'route' was used",
            "Run the flow again",
        ] {
            assert!(warning.contains(expected), "{warning}");
        }
        ws.remove("5_route.sdc");
        let (stage, warning) = ws.stage().await;
        assert_eq!(stage, "synth");
        assert!(warning.contains("(6_final.spef)") && warning.contains("without the wires"));
        ws.remove("1_synth.sdc");
        let error = ws.run().await.unwrap_err();
        assert!(matches!(error, CoreError::Config(_)), "{error:?}");
        let error = error.to_string();
        assert!(error.contains("(6_final.spef) are missing"), "{error}");
        assert!(!error.contains("exit code"), "{error}");
    }

    #[tokio::test]
    async fn some_platforms_have_no_parasitics() {
        let ws = Workspace::new("platform");
        ws.remove("6_final.spef");
        for (rules, stage) in [
            ("RCX_RULES =", "finish"),
            ("SKIP_DETAILED_ROUTE = 1\nRCX_RULES =", "finish"),
            ("SKIP_DETAILED_ROUTE = 0\nRCX_RULES = rules", "route"),
        ] {
            let makefile = MAKEFILE.replace("RCX_RULES = rules", rules);
            ws.write("orfs/flow/Makefile", &makefile);
            let (found, warning) = ws.stage().await;
            assert_eq!(found, stage, "{rules}");
            let is_normal = warning.contains("does not extract the parasitics");
            assert_eq!(is_normal, stage == "finish", "{warning}");
        }
    }

    #[tokio::test]
    async fn files_that_the_tools_cannot_read_are_named() {
        let ws = Workspace::new("broken");
        ws.result("6_final.spef", "cut off");
        let error = ws.run().await.unwrap_err().to_string();
        assert!(
            error.contains("The final parasitics (6_final.spef) are missing or cannot be read")
        );
        assert!(error.contains("Run the flow again") && !error.contains("exit code"));
    }
}

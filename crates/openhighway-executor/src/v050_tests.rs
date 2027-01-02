//! Tests of Monte Carlo analyses with a circuit made of numbers, and of the preview of schematics with
//! a script in place of Xschem.

use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::events::EventHub;
use crate::manager::lock;
use crate::tests::{FakeBackend, project};
use crate::{
    EventStream, ExecContext, ExecutableBackend, MonteCarloPlan, NodeOutcome, RunManager,
    SpecLimits, Trial, TrialOutcome,
};

/// A workspace that is removed at the end.
struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Directory {
    fn new(name: &str) -> Self {
        let name = format!("openhighway-v050-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// Measures the seed. What else a trial does is chosen through the project config.
#[derive(Default)]
struct Circuit {
    base: FakeBackend,
    /// Trials running now, and the most at any time.
    running: Mutex<(usize, usize)>,
}

#[async_trait]
impl FlowBackend for Circuit {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: "circuit".into(),
            ..self.base.info()
        }
    }
    fn config_schema(&self) -> ConfigSchema {
        self.base.config_schema()
    }
    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        self.base.generate_config(project)
    }
    fn build_flow_graph(&self, project: &ProjectManifest) -> Result<FlowGraph> {
        self.base.build_flow_graph(project)
    }
    fn parse_metrics(&self, reports: &BTreeMap<String, String>) -> Result<RunMetrics> {
        self.base.parse_metrics(reports)
    }
}

#[async_trait]
impl ExecutableBackend for Circuit {
    async fn prepare(&self, _: &ExecContext) -> Result<()> {
        Ok(())
    }
    async fn run_node(&self, _: &ExecContext, _: &FlowNode) -> Result<NodeOutcome> {
        Ok(NodeOutcome::default())
    }
    fn plan_monte_carlo(&self, _: &MonteCarloRequest) -> Result<MonteCarloPlan> {
        let limits = SpecLimits {
            min: None,
            max: Some(15.0),
        };
        Ok(MonteCarloPlan {
            max_parallel: 3,
            specs: BTreeMap::from([("seed".into(), limits)]),
            warning: None,
            no_variation: "Add some.".into(),
        })
    }
    fn quantity_unit(&self, _: &ProjectManifest, name: &str) -> Option<String> {
        (name == "seed").then(|| "V".into())
    }
    async fn prepare_monte_carlo(
        &self,
        ctx: &ExecContext,
        _: &MonteCarloRequest,
        dir: &str,
    ) -> Result<Option<String>> {
        if ctx.project.config.contains_key("prepare") {
            return Err(CoreError::Runtime("no tools".into()));
        }
        ctx.runtime
            .write_text_file(&format!("{dir}/bench"), "")
            .await?;
        Ok(Some("Prepared.".into()))
    }
    async fn run_trial(
        &self,
        ctx: &ExecContext,
        _: &MonteCarloRequest,
        trial: &Trial,
    ) -> Result<TrialOutcome> {
        {
            let mut running = lock(&self.running);
            running.0 += 1;
            running.1 = running.1.max(running.0);
        }
        if ctx.project.config.contains_key("hang") && trial.index > 2 {
            ctx.cancel.cancelled().await;
            return Err(CoreError::Cancelled);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        lock(&self.running).0 -= 1;
        let raw = format!("{}/tran.raw", trial.dir);
        ctx.runtime.write_text_file(&raw, "waveform").await?;
        match ctx.project.config.get(&trial.index.to_string()) {
            Some(action) if action == "panic" => panic!("oh no"),
            Some(_) => {
                ctx.log(LogSeverity::Error, "no convergence").await;
                return Err(CoreError::Backend {
                    backend: "circuit".into(),
                    message: "exit code 1".into(),
                });
            }
            None => {}
        }
        let value = trial.seed as f64;
        Ok(TrialOutcome {
            passed: value <= 15.0,
            failed_specs: match value <= 15.0 {
                true => vec![],
                false => vec!["seed: 16 > 15".into(), "nan: not measured".into()],
            },
            measurements: BTreeMap::from([("seed".into(), value), ("nan".into(), f64::NAN)]),
        })
    }
}

fn request(config: &[(&str, serde_json::Value)], trials: u32) -> MonteCarloRequest {
    let mut project = project(&[]);
    project.backend_id = "circuit".into();
    let config = config.iter().cloned();
    project.config = config.map(|(k, v)| (k.to_string(), v)).collect();
    MonteCarloRequest {
        project,
        trials,
        seed: 10,
        corner: "tt_25c".into(),
        mode: MonteCarloMode::Both,
        max_parallel: None,
    }
}

async fn finish(events: &mut EventStream) -> MonteCarloRecord {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.next());
        match event.await.expect("timeout").unwrap() {
            AppEvent::MonteCarloUpdated { run } if run.completed => return run,
            _ => {}
        }
    }
}

/// How many trials have ended, as soon as there is news of an analysis. Busy computers need long for that.
async fn progress(events: &mut EventStream, mc_id: &str) -> u32 {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.next());
        match event.await.expect("timeout").unwrap() {
            AppEvent::MonteCarloUpdated { run } if run.mc_id == mc_id => {
                return run.completed_trials;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn trials_run_side_by_side_within_the_limit() {
    let directory = Directory::new("trials");
    let circuit = Arc::new(Circuit::default());
    let manager = RunManager::new(directory.0.clone(), [Arc::clone(&circuit) as _]);
    let mut events = manager.subscribe();
    let config = [("2", json!("panic")), ("4", json!("fail"))];
    manager.start_monte_carlo(request(&config, 10)).unwrap();
    let run = finish(&mut events).await;
    assert_eq!(lock(&circuit.running).1, 3);
    assert_eq!((run.completed_trials, run.passed_trials), (10, 3));
    assert_eq!(run.overall_yield_pct, 30.0);
    let indices: Vec<u32> = run.trials.iter().map(|t| t.index).collect();
    assert_eq!(indices, (1..=10).collect::<Vec<_>>());

    // Neither a failure nor a bug affects the others.
    assert!(
        run.trials[1]
            .error
            .as_ref()
            .unwrap()
            .contains("internal error")
    );
    let error = run.trials[3].error.as_ref().unwrap();
    assert!(error.ends_with("exit code 1: no convergence"), "{error}");
    assert_eq!(
        run.trials[0].measurements,
        BTreeMap::from([("seed".into(), 11.0)])
    );
    // It says why a trial does not pass, which is not an error.
    let failed = &run.trials[9];
    assert_eq!((failed.succeeded, failed.passed), (true, false));
    let reason = failed.error.as_deref();
    assert_eq!(reason, Some("seed: 16 > 15; nan: not measured"));
    assert_eq!(run.trials[0].error, None);
    let raw = format!(
        ".openhighway-work/{}/mc_{}/trial_1/tran.raw",
        run.project_id, run.mc_id
    );
    assert_eq!(run.trials[0].raw_paths, [raw]);

    let [stats] = &run.stats[..] else {
        panic!("{:?}", run.stats)
    };
    assert_eq!((stats.sample_count, stats.unit.as_deref()), (8, Some("V")));
    assert_eq!(
        (stats.limit_max, stats.worst_trial_index),
        (Some(15.0), Some(10))
    );
    let warning = run.warning.as_deref().unwrap();
    assert!(
        warning.starts_with("Prepared. 2 of 10 trials failed, #2 for example: "),
        "{warning}"
    );
    assert!(!warning.contains("Add some."));

    // The request can say otherwise.
    let mut more = request(&[], 10);
    more.max_parallel = Some(5);
    manager.start_monte_carlo(more).unwrap();
    finish(&mut events).await;
    assert_eq!(lock(&circuit.running).1, 5);
}

#[tokio::test]
async fn cancelled_analyses_keep_their_results() {
    let directory = Directory::new("cancel");
    let manager = RunManager::new(directory.0.clone(), [Arc::new(Circuit::default()) as _]);
    let mut events = manager.subscribe();
    let request = request(&[("hang", json!(true))], 2000);
    let project_id = request.project.id.clone();
    let run = manager.start_monte_carlo(request.clone()).unwrap();
    assert_eq!(run.total_trials, 1000);
    let again = manager.start_monte_carlo(request.clone());
    assert!(matches!(again, Err(CoreError::Conflict(_))));
    let clean = manager.clean_project(project_id.clone(), true).await;
    assert!(matches!(clean, Err(CoreError::Conflict(_))));

    // The trials after the first two wait for the end.
    while progress(&mut events, &run.mc_id).await < 2 {}
    // Clients that connect later see it as well.
    let first = manager.subscribe().next().await.unwrap();
    assert!(matches!(first, AppEvent::MonteCarloUpdated { run: r } if r.mc_id == run.mc_id));

    let last = manager.cancel_monte_carlo(&run.mc_id).await.unwrap();
    assert!(last.completed && last.cancelled && last.finished_at.is_some());
    assert_eq!((last.completed_trials, last.trials.len()), (2, 2));
    assert_eq!(last.stats[0].sample_count, 2);
    // Of those that were completed.
    assert_eq!(last.overall_yield_pct, 100.0);
    let partial = "Cancelled after 2 of 1000 trials; yield reflects completed trials only.";
    let warning = last.warning.as_deref().unwrap();
    assert!(warning.starts_with(partial), "{warning}");
    let event = finish(&mut events).await;
    assert_eq!(event.trials.len(), 2);

    // The next one may start, and both are remembered. One was interrupted by the end of the
    // application.
    let mut damaged = last.clone();
    damaged.mc_id = "mc-old".into();
    damaged.started_at -= chrono::Duration::days(1);
    (damaged.completed, damaged.cancelled) = (false, false);
    damaged.warning = None;
    // Earlier versions reported a yield without any limit.
    damaged.stats[0].limit_max = None;
    openhighway_workspace::save_monte_carlo(&directory.0, &damaged).unwrap();
    let second = manager.start_monte_carlo(request).unwrap();
    let runs = manager
        .list_monte_carlo_runs(project_id.clone())
        .await
        .unwrap();
    let states: Vec<(&str, bool)> = runs.iter().map(|r| (&*r.mc_id, r.completed)).collect();
    assert_eq!(
        states,
        [
            ("mc-old", true),
            (&*run.mc_id, true),
            (&*second.mc_id, false)
        ]
    );
    assert!(runs[0].cancelled);
    assert_eq!(runs[0].overall_yield_pct, 0.0);
    let no_limits = "No specification limits configured; overall yield is not evaluated.";
    assert_eq!(
        runs[0].warning.as_ref().unwrap(),
        &format!("{no_limits} {partial}")
    );
    // Results of this version are what they were.
    assert_eq!(
        (&runs[1].warning, runs[1].overall_yield_pct),
        (&last.warning, 100.0)
    );
    manager.shutdown().await;
    assert!(finish(&mut events).await.cancelled);
    let refused = manager.start_monte_carlo(self::request(&[], 2));
    assert!(refused.is_err());

    // History goes last.
    let work = directory.0.join(".openhighway-work").join(&project_id);
    manager
        .clean_project(project_id.clone(), true)
        .await
        .unwrap();
    assert!(work.join("monte_carlo.json").exists());
    assert!(!work.join(format!("mc_{}", run.mc_id)).exists());
    manager.clean_project(project_id, false).await.unwrap();
    assert!(!work.exists());
}

#[tokio::test]
async fn problems_of_analyses_are_reported() {
    let directory = Directory::new("problems");
    let backends: [Arc<dyn ExecutableBackend>; 2] = [
        Arc::new(Circuit::default()),
        Arc::new(FakeBackend::default()),
    ];
    let manager = RunManager::new(directory.0.clone(), backends);
    let mut events = manager.subscribe();
    let request = |trials| request(&[("prepare", json!(true))], trials);
    manager.start_monte_carlo(request(5)).unwrap();
    let run = finish(&mut events).await;
    assert_eq!((run.completed_trials, run.cancelled), (0, false));
    assert!(run.warning.unwrap().ends_with("no tools"));

    let mut digital = request(5);
    digital.project.backend_id = "fake".into();
    let error = manager.start_monte_carlo(digital).unwrap_err();
    assert!(matches!(error, CoreError::Config(_)), "{error}");
    let error = manager.start_monte_carlo(request(1)).unwrap_err();
    assert!(matches!(error, CoreError::Config(_)), "{error}");
}

#[tokio::test]
async fn lagging_subscriber_learns_that_an_analysis_has_ended() {
    let hub = Arc::new(EventHub::with_capacity(2));
    let update = |id: &str, completed| AppEvent::MonteCarloUpdated {
        run: MonteCarloRecord {
            mc_id: id.into(),
            project_id: String::new(),
            corner: String::new(),
            mode: MonteCarloMode::Both,
            seed: 0,
            total_trials: 2,
            completed_trials: 0,
            passed_trials: 0,
            overall_yield_pct: 0.0,
            started_at: Utc::now(),
            finished_at: None,
            completed,
            cancelled: false,
            warning: None,
            stats: vec![],
            trials: vec![],
        },
    };
    let mut stream = hub.subscribe();
    hub.publish(update("ends", false));
    stream.next().await;
    hub.publish(update("ends", true));
    for _ in 0..4 {
        hub.publish(update("live", false));
    }
    assert!(matches!(stream.next().await, Some(AppEvent::Error { .. })));
    for expected in [("ends", true), ("live", false)] {
        let Some(AppEvent::MonteCarloUpdated { run }) = stream.next().await else {
            panic!("expected {expected:?}")
        };
        assert_eq!((run.mc_id.as_str(), run.completed), expected);
    }
}

#[cfg(unix)]
mod schematic {
    use super::*;

    const SCHEMATIC: &str = "v {xschem version=3.4.8RC}\nC {inv.sym} 0 0 0 0 {name=x1}\n";

    struct Fixture {
        directory: Directory,
        manager: RunManager,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let directory = Directory::new(name);
            directory.put("sch/top level.sch", SCHEMATIC);
            directory.put("sch/inv.sym", "first");
            directory.put("other/used.sym", "first");
            directory.put("pdks/sky130A/libs.tech/xschem/xschemrc", "");
            let manager = RunManager::new(directory.0.clone(), []);
            let fixture = Self { directory, manager };
            fixture.put_xschem("");
            fixture
        }

        /// Draws the arguments, which only the real one understands. `x1` is always at the same place.
        fn put_xschem(&self, code: &str) {
            let report = "echo \"${SCRIPT_MARK}view:0.5 10 20\"\n\
                 printf '%sinstance:0\\tx1\\tsubcircuit\\tx1\\t\\t%s\\t\\n' \"$SCRIPT_MARK\" \
                 'Instance: -9 -9 9 9 Symbol: -5 -10 5 0'";
            let script = format!(
                "#!/bin/sh\n{code}\n{report}\ncat > \"$SCHEMATIC_SVG\" <<EOF\n\
                 <svg width=\"10\" height=\"5\"><script>x</script><g onclick=\"x\"><text>$(basename \"$PWD\") $* $PDK</text></g></svg>\nEOF\n"
            );
            self.directory.put("bin/xschem.sh", &script);
            // See the tests of the exact RTL scan.
            let copy = "cp bin/xschem.sh bin/xschem && chmod +x bin/xschem";
            let mut command = std::process::Command::new("sh");
            let command = command.args(["-c", copy]).current_dir(&self.directory.0);
            assert!(command.status().unwrap().success());
        }

        fn request(&self, path: &str) -> SchematicPreviewRequest {
            let mut project = project(&[]);
            project.pdk = "sky130A".into();
            project.source_files = vec!["other/used.sym".into(), "rtl/a.v".into()];
            let root = |name: &str| self.directory.0.join(name).display().to_string();
            project
                .config
                .insert("pdk_root".into(), json!(root("pdks")));
            project.target = ExecutionTargetConfig::Local {
                tool_root: Some(root("bin")),
            };
            SchematicPreviewRequest {
                project,
                schematic_path: path.into(),
                force_refresh: false,
            }
        }

        async fn render(&self) -> SchematicPreviewResponse {
            let request = self.request("sch/top level.sch");
            self.manager
                .render_schematic_preview(request)
                .await
                .unwrap()
        }

        fn cache(&self) -> Vec<String> {
            let work = self.directory.0.join(".openhighway-work");
            let project = std::fs::read_dir(work)
                .unwrap()
                .map(|entry| entry.unwrap())
                .find(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
                .unwrap();
            let files = std::fs::read_dir(project.path().join("schematic-cache")).unwrap();
            let names = files.map(|f| f.unwrap().file_name().into_string().unwrap());
            names.collect()
        }
    }

    #[tokio::test]
    async fn drawings_are_safe_and_cached_until_something_changes() {
        let f = Fixture::new("preview");
        let first = f.render().await;
        assert!(!first.cache_hit && first.warnings.is_empty(), "{first:?}");
        assert_eq!(first.schematic_path, "sch/top level.sch");
        for part in [
            " viewBox=\"0 0 10 5\"",
            "<g><text>sch --rcfile ",
            "/pdks/sky130A/libs.tech/xschem/xschemrc --no_x --quit",
            "$env(SCHEMATIC_SVG); catch {eval $env(SCHEMATIC_REPORT)} ./top level.sch sky130A</text></g></svg>",
        ] {
            let svg = first
                .svg
                .replace("env(SCHEMATIC_SVG)", "$env(SCHEMATIC_SVG)");
            assert!(
                svg.replace("$$", "$").contains(part),
                "{part} is not in {svg}"
            );
        }
        assert!(!first.svg.contains("script") && !first.svg.contains("onclick"));
        let [probe] = &first.probes[..] else {
            panic!("{first:?}");
        };
        assert_eq!(
            serde_json::to_value(probe).unwrap(),
            json!({ "kind": "device", "name": "x1", "spice_name": "x1", "bbox": [10.0, 20.0, 20.0, 20.0] })
        );

        let second = f.render().await;
        assert!(second.cache_hit);
        assert_eq!(second.svg, first.svg);
        assert_eq!(second.probes, first.probes);
        let mut request = f.request("sch/top level.sch");
        request.force_refresh = true;
        let forced = f.manager.render_schematic_preview(request).await;
        assert!(!forced.unwrap().cache_hit);
        assert_eq!(f.cache().len(), 1);

        for (path, text) in [
            ("sch/inv.sym", "second"),
            ("other/used.sym", "second"),
            ("sch/top level.sch", "v {}\nC {lib/new.sym} 0 0 0 0 {}\n"),
            ("sch/lib/new.sym", "first"),
        ] {
            f.directory.put(path, text);
            assert!(!f.render().await.cache_hit, "{path}");
            assert!(f.render().await.cache_hit);
        }
        f.directory.put("rtl/a.v", "changed");
        assert!(f.render().await.cache_hit);
        // The symbol is somewhere else now, and has another name.
        f.directory.put(
            "sch/top level.sch",
            "v {}\nC {inv.sym} 100 0 0 0 {name=x--1}\n",
        );
        for cache_hit in [false, true] {
            let moved = f.render().await;
            assert_eq!(moved.cache_hit, cache_hit);
            assert_eq!(moved.probes[0].name, "x--1");
            assert_eq!(moved.probes[0].bbox, [160.0, -20.0, 120.0, 120.0]);
        }
        // Nothing else is left behind.
        assert!(f.cache().iter().all(|name| name.ends_with(".svg")));

        // Whoever can write to the workspace cannot put anything dangerous into the cache.
        let tamper = |probes: &str| {
            for name in f.cache() {
                let path = format!(".openhighway-work/p/schematic-cache/{name}");
                let text = format!("<svg><script>x</script><path/></svg>\n{probes}");
                f.directory.put(&path, &text);
            }
        };
        tamper("<!-- probes [] -->\n");
        let cached = f.render().await;
        assert!(cached.cache_hit && cached.probes.is_empty());
        assert!(cached.svg.contains("path") && !cached.svg.contains("script"));
        // Without a list, it is not known what is where.
        for damaged in ["", "<!-- probes [ -->\n", "<!-- probes {} -->\n"] {
            tamper(damaged);
            let again = f.render().await;
            assert!(!again.cache_hit && again.probes.len() == 1, "{damaged}");
        }
    }

    #[tokio::test]
    async fn the_exact_pdk_is_preferred_to_the_usual_one_of_the_foundry() {
        let f = Fixture::new("preview-pdk");
        f.directory
            .put("pdks/gf180mcuD/libs.tech/xschem/xschemrc", "");
        for (pdk, expected) in [
            ("gf180mcuC", "gf180mcuD"),
            ("gf180mcuD", "gf180mcuD"),
            ("sky130hd", "sky130A"),
        ] {
            let mut request = f.request("sch/top level.sch");
            request.project.pdk = pdk.into();
            let drawing = f.manager.render_schematic_preview(request).await.unwrap();
            let end = format!(" {expected}</text></g></svg>");
            assert!(drawing.svg.trim().ends_with(&end), "{}", drawing.svg);
        }
        f.directory
            .put("pdks/gf180mcuC/libs.tech/xschem/xschemrc", "");
        let mut request = f.request("sch/top level.sch");
        request.project.pdk = "gf180mcuC".into();
        request.force_refresh = true;
        let drawing = f.manager.render_schematic_preview(request).await.unwrap();
        assert!(drawing.svg.contains(" gf180mcuC</text>"), "{}", drawing.svg);
    }

    #[tokio::test]
    async fn incomplete_drawings_have_a_warning_and_are_not_cached() {
        let f = Fixture::new("incomplete");
        f.put_xschem("echo 'l_s_d(): Symbol not found: nfet.sym'");
        let mut request = f.request("sch/top level.sch");
        let first = f
            .manager
            .render_schematic_preview(request.clone())
            .await
            .unwrap();
        assert_eq!(first.warnings, ["Symbols that were not found: nfet.sym."]);
        assert!(!f.render().await.cache_hit);
        request
            .project
            .config
            .insert("pdk_root".into(), json!("/does/not/exist"));
        let without = f.manager.render_schematic_preview(request).await.unwrap();
        assert!(without.warnings[0].contains("the PDK sky130A was not found"));

        f.put_xschem("echo 'cannot open display'; exit 1");
        let request = f.request("sch/top level.sch");
        let error = f
            .manager
            .render_schematic_preview(request)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with("(exit code 1): cannot open display"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn only_schematics_of_the_workspace_are_drawn() {
        let f = Fixture::new("jail");
        let outside = Directory::new("jail-outside");
        outside.put("secret.sch", SCHEMATIC);
        std::os::unix::fs::symlink(&outside.0, f.directory.0.join("link")).unwrap();
        let secret = outside.0.join("secret.sch").display().to_string();
        for path in [
            "sch/inv.sym",
            "",
            "../secret.sch",
            "sch/../../x.sch",
            "link/secret.sch",
            &secret,
        ] {
            let result = f.manager.render_schematic_preview(f.request(path)).await;
            assert!(
                matches!(result, Err(CoreError::Config(_))),
                "{path}: {result:?}"
            );
        }
        let missing = f
            .manager
            .render_schematic_preview(f.request("sch/none.sch"))
            .await;
        assert!(matches!(missing, Err(CoreError::NotFound(_))));
    }
}

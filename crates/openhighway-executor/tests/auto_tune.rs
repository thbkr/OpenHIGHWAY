//! The life of an auto-tuner, with a backend whose results are a formula.

use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::{EventStream, ExecContext, ExecutableBackend, NodeOutcome, RunManager};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct Formula;

fn number(project: &ProjectManifest, key: &str, default: f64) -> f64 {
    let value = project.config.get(key).and_then(Value::as_f64);
    value.unwrap_or(default)
}

fn is_set(project: &ProjectManifest, key: &str) -> bool {
    project.config.contains_key(key)
}

#[async_trait]
impl FlowBackend for Formula {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: "formula".into(),
            display_name: String::new(),
            description: String::new(),
            supported_domains: vec![],
            supported_pdks: vec![],
        }
    }

    fn config_schema(&self) -> ConfigSchema {
        let (min, max) = (Some(0.1), Some(1000.0));
        let period = ConfigFieldType::Float {
            min,
            max,
            step: None,
        };
        let percent = ConfigFieldType::Integer {
            min: Some(5),
            max: Some(95),
        };
        let fields = [
            ("clock_period_ns", "Clock Period", period, json!(10.0)),
            ("core_utilization", "Core Utilization", percent, json!(40)),
            ("die_area", "Die Area", ConfigFieldType::String, Value::Null),
            ("block", "Block", ConfigFieldType::Boolean, json!(false)),
        ];
        let field = |(key, label, field_type, default): (&str, &str, _, Value)| ConfigField {
            key: key.into(),
            label: label.into(),
            description: String::new(),
            field_type,
            required: false,
            default_value: (!default.is_null()).then_some(default),
            unit: None,
            advanced: false,
        };
        ConfigSchema {
            backend_id: "formula".into(),
            version: "1".into(),
            sections: vec![ConfigSection {
                id: "all".into(),
                title: String::new(),
                description: None,
                fields: fields.map(field).into(),
            }],
        }
    }

    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        let size = match project.config.get("die_area") {
            Some(area) => area.to_string(),
            None => number(project, "core_utilization", 40.0).to_string(),
        };
        let period = number(project, "clock_period_ns", 10.0);
        if period < 0.0 {
            return Err(CoreError::Config("'clock_period_ns' is negative".into()));
        }
        let files = [
            ("size".to_string(), size),
            ("clock".into(), period.to_string()),
        ];
        Ok(GeneratedConfigBundle {
            files: files.into(),
        })
    }

    fn build_flow_graph(&self, _: &ProjectManifest) -> Result<FlowGraph> {
        let node = |(id, before): (&str, Option<&str>)| FlowNode {
            id: id.into(),
            label: id.into(),
            kind: NodeKind::Custom(id.into()),
            domain: DesignDomain::Digital,
            group: "g".into(),
            depends_on: before.into_iter().map(String::from).collect(),
            inputs: vec![],
            outputs: vec![],
            backend_params: BTreeMap::new(),
            status: NodeStatus::Pending,
            started_at: None,
            finished_at: None,
            produced_artifacts: vec![],
        };
        let nodes = [
            ("synth", None),
            ("place", Some("synth")),
            ("route", Some("place")),
        ];
        Ok(FlowGraph {
            id: "g".into(),
            backend_id: "formula".into(),
            nodes: nodes.map(node).into(),
        })
    }

    fn parse_metrics(&self, _: &BTreeMap<String, String>) -> Result<RunMetrics> {
        Ok(RunMetrics::default())
    }
}

#[async_trait]
impl ExecutableBackend for Formula {
    async fn prepare(&self, _: &ExecContext) -> Result<()> {
        Ok(())
    }

    /// The longest path takes 6 ns, and there are DRC violations above 60 %.
    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        let project = &ctx.project;
        let period = number(project, "clock_period_ns", 10.0);
        let percent = number(project, "core_utilization", 40.0);
        if node.id == "place" {
            // Docker is stopped while the first or the second trial runs.
            let trial = project.id.rsplit('-').next();
            if project.config.get("stop_docker").and_then(Value::as_str) == trial {
                let text = "Docker is not available: failed to connect to the docker API\nStart Docker: it is installed, but not running.\nCommand: colima start";
                return Err(CoreError::Runtime(text.into()));
            }
            if is_set(project, "block") {
                ctx.cancel.cancelled().await;
                return Err(CoreError::Cancelled);
            }
            if percent > 80.0 {
                return Err(CoreError::Backend {
                    backend: "formula".into(),
                    message: "no space".into(),
                });
            }
        }
        let digital = DigitalMetrics {
            wns_ns: Some(period - 6.0),
            hold_wns_ns: Some(0.1),
            die_area_um2: Some(1e6 / percent),
            total_power_mw: Some(10.0 / period),
            drc_violations: (node.id == "route").then_some(if percent > 60.0 { 7 } else { 0 }),
            ..DigitalMetrics::default()
        };
        Ok(NodeOutcome {
            failed: false,
            warnings: false,
            metrics: Some(RunMetrics {
                digital: Some(digital),
                extra: [("overlay_markers".into(), json!([1, 2, 3]))].into(),
                ..RunMetrics::default()
            }),
        })
    }
}

struct Lab {
    root: PathBuf,
    manager: RunManager,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Lab {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-tune-{}-{count}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        Self {
            manager: RunManager::new(root.clone(), [Arc::new(Formula) as _]),
            root,
        }
    }

    async fn list(&self) -> Vec<AutoTuneRecord> {
        self.manager.list_auto_tunes("p".into()).await.unwrap()
    }

    /// Why a request is refused.
    async fn refuses(&self, request: AutoTuneRequest) -> String {
        match self.manager.start_auto_tune(request).await {
            Err(CoreError::Config(text)) => text,
            other => panic!("{other:?}"),
        }
    }
}

fn request(objective: AutoTuneObjective, config: Value) -> AutoTuneRequest {
    let project = json!({
        "id": "p", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
        "backend_id": "formula", "top_module": "top", "source_files": [],
        "target": {"kind": "local"}, "config": config, "macros": [],
        "created_at": Utc::now(), "updated_at": Utc::now(),
    });
    AutoTuneRequest {
        project: serde_json::from_value(project).unwrap(),
        objective,
        max_trials: 8,
        knobs: vec![],
        target_node_id: None,
        require_drc_clean: true,
        require_timing_clean: true,
        require_specs_met: true,
    }
}

fn knob(key: &str, min: f64, max: f64, step: f64) -> AutoTuneKnob {
    AutoTuneKnob {
        key: key.into(),
        label: String::new(),
        min,
        max,
        step,
    }
}

/// Every update of an auto-tuner up to its end. No other events may appear.
async fn follow(events: &mut EventStream) -> Vec<AutoTuneRecord> {
    let mut updates = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.next());
        match event.await.unwrap().unwrap() {
            AppEvent::AutoTuneUpdated { run } => updates.push(run),
            event => panic!("{event:?}"),
        }
        if updates.last().unwrap().completed {
            return updates;
        }
    }
}

#[tokio::test]
async fn closes_timing_and_removes_violations() {
    let lab = Lab::new();
    let mut events = lab.manager.subscribe();
    let config = json!({"clock_period_ns": 5, "core_utilization": 70});
    let started = lab
        .manager
        .start_auto_tune(request(AutoTuneObjective::CloseTiming, config))
        .await
        .unwrap();
    assert!(!started.completed && started.trials.is_empty());
    assert_eq!((started.max_trials, started.pdk.as_str()), (8, "sky130hd"));

    let updates = follow(&mut events).await;
    let first = &updates[0].trials[0];
    assert_eq!((first.index, first.status), (1, SweepPointStatus::Running));
    let last = updates.last().unwrap();
    assert_eq!(last.tune_id, started.tune_id);
    assert!(last.converged && !last.cancelled && last.finished_at.is_some());
    assert_eq!((last.completed_trials, last.trials.len()), (2, 2));
    let [baseline, fixed] = &last.trials[..] else {
        panic!()
    };
    assert_eq!(baseline.rationale, "Baseline configuration");
    assert_eq!(baseline.status, SweepPointStatus::Succeeded);
    assert!(!baseline.constraints_met && baseline.score.unwrap() < 0.0);
    // Markers of violations are too large for this.
    let metrics = baseline.metrics.as_ref().unwrap();
    assert!(metrics.extra.is_empty());
    assert_eq!(metrics.digital.as_ref().unwrap().drc_violations, Some(7));
    assert_eq!(
        json!(fixed.overrides),
        json!({"clock_period_ns": 6.1, "core_utilization": 60})
    );
    assert!(
        fixed
            .rationale
            .contains("7 DRC violations and misses setup timing by 1 ns")
    );
    assert!(fixed.constraints_met && fixed.duration_ms.is_some());
    assert_eq!(last.best_trial_index, Some(2));
    assert_eq!(last.best_overrides, fixed.overrides);

    // It is saved, and its trials are neither runs of the project nor do they touch its results.
    let saved = lab.list().await;
    assert_eq!(json!(saved), json!([last]));
    let work = lab.root.join(".openhighway-work");
    assert!(work.join(format!("p-{}-2/run.log", last.tune_id)).is_file());
    assert!(!work.join("p/runs.json").exists());
}

#[tokio::test]
async fn the_number_of_trials_is_limited() {
    let lab = Lab::new();
    for (asked, given) in [(0, 2), (3, 3), (1000, 50)] {
        let mut events = lab.manager.subscribe();
        let mut request = request(AutoTuneObjective::MaxFmax, json!({"clock_period_ns": 300}));
        request.max_trials = asked;
        request.knobs = vec![knob("clock_period_ns", 0.5, 300.0, 0.01)];
        let started = lab.manager.start_auto_tune(request).await.unwrap();
        assert_eq!(started.max_trials, given);
        assert_eq!(started.knobs[0].label, "Clock Period");
        let last = follow(&mut events).await.pop().unwrap();
        assert!(last.completed_trials <= given && !last.cancelled);
        assert_eq!(last.converged, given == 50);
        if last.converged {
            assert_eq!(last.best_overrides["clock_period_ns"], json!(6.0));
        }
    }
    assert_eq!(lab.list().await.len(), 3);
}

#[tokio::test]
async fn one_at_a_time_and_cancelled_at_once() {
    let lab = Lab::new();
    let request = || request(AutoTuneObjective::MinArea, json!({"block": true}));
    let mut events = lab.manager.subscribe();
    let started = lab.manager.start_auto_tune(request()).await.unwrap();
    loop {
        if let Some(AppEvent::AutoTuneUpdated { run }) = events.next().await
            && run.trials.iter().any(|trial| trial.metrics.is_some())
        {
            break;
        }
    }
    let conflict = lab.manager.start_auto_tune(request()).await;
    assert!(matches!(conflict, Err(CoreError::Conflict(_))));
    let conflict = lab.manager.clean_project("p".into(), true).await;
    let Err(CoreError::Conflict(text)) = conflict else {
        panic!("{conflict:?}")
    };
    assert!(text.contains("active auto-tuner"));
    // Another window opens.
    let mut late = lab.manager.subscribe();
    let listed = lab.list().await;
    assert!(!listed[0].completed && listed[0].trials.len() == 1);

    let stopped = lab
        .manager
        .cancel_auto_tune(&started.tune_id)
        .await
        .unwrap();
    assert!(stopped.completed && stopped.cancelled && !stopped.converged);
    assert_eq!(stopped.trials[0].status, SweepPointStatus::Cancelled);
    assert_eq!(
        (stopped.completed_trials, stopped.best_trial_index),
        (0, None)
    );
    let last = follow(&mut late).await.pop().unwrap();
    assert_eq!(json!(last), json!(stopped));
    assert_eq!(json!(lab.list().await), json!([stopped]));
    // Whoever is too late gets the same answer.
    let again = lab
        .manager
        .cancel_auto_tune(&started.tune_id)
        .await
        .unwrap();
    assert_eq!(json!(again), json!(stopped));
    let unknown = lab.manager.cancel_auto_tune("tune-0").await;
    assert!(matches!(unknown, Err(CoreError::NotFound(_))));

    // The history stays unless somebody asks for more.
    lab.manager.clean_project("p".into(), true).await.unwrap();
    assert_eq!(lab.list().await.len(), 1);
    lab.manager.clean_project("p".into(), false).await.unwrap();
    assert!(lab.list().await.is_empty());

    // Closing the application stops it, too.
    lab.manager.start_auto_tune(request()).await.unwrap();
    lab.manager.shutdown().await;
    let left = lab.list().await.pop().unwrap();
    assert!(left.completed && left.cancelled);
    assert!(lab.manager.start_auto_tune(request()).await.is_err());
}

#[tokio::test]
async fn knobs_suit_the_project() {
    let lab = Lab::new();
    let start = async |objective, config| {
        let request = request(objective, config);
        let tune = lab.manager.start_auto_tune(request).await.unwrap();
        lab.manager.cancel_auto_tune(&tune.tune_id).await.unwrap();
        let knobs = tune.knobs.iter();
        let knobs = knobs.map(|knob| (knob.key.clone(), [knob.min, knob.max, knob.step]));
        knobs.collect::<Vec<_>>()
    };
    let (timing, area) = (AutoTuneObjective::CloseTiming, AutoTuneObjective::MinArea);
    let percent = || ("core_utilization".to_string(), [10.0, 80.0, 5.0]);
    let period = |limits| ("clock_period_ns".to_string(), limits);
    assert_eq!(
        start(timing, json!({})).await,
        [period([3.0, 100.0, 0.2]), percent()]
    );
    assert_eq!(
        start(timing, json!({"clock_period_ns": "0.8"})).await,
        [period([0.24, 8.0, 0.01]), percent()]
    );
    // The utilization means nothing for a die of a given size.
    let fixed = || json!({"die_area": "0 0 100 100"});
    assert_eq!(start(timing, fixed()).await, [period([3.0, 100.0, 0.2])]);
    let text = lab.refuses(request(area, fixed())).await;
    assert!(
        text.contains("minimum area needs the core utilization"),
        "{text}"
    );

    for (knobs, expected) in [
        (
            vec![knob("core_utilization", 10.0, 50.0, 5.0)],
            "has no effect in this project",
        ),
        (
            vec![knob("unknown", 1.0, 2.0, 1.0)],
            "'unknown' is not a setting",
        ),
        (vec![knob("die_area", 1.0, 2.0, 1.0)], "is not a number"),
        (
            vec![knob("clock_period_ns", 2.0, 2.0, 1.0)],
            "minimum below its maximum",
        ),
        (
            vec![knob("clock_period_ns", 2.0, f64::NAN, 1.0)],
            "minimum below its maximum",
        ),
        (
            vec![knob("clock_period_ns", 2.0, 3.0, 0.0)],
            "step above zero",
        ),
        (
            vec![knob("clock_period_ns", 2.0, 3.0, -1.0)],
            "step above zero",
        ),
        (
            vec![knob("clock_period_ns", 2.0, 3000.0, 1.0)],
            "from 0.1 to 1000",
        ),
        (
            vec![knob("core_utilization", 10.0, 50.0, 2.5)],
            "whole numbers",
        ),
        (
            vec![knob("clock_period_ns", 2.0, 3.0, 1.0); 2],
            "given twice",
        ),
    ] {
        let mut request = request(timing, fixed());
        request.knobs = knobs;
        let text = lab.refuses(request).await;
        assert!(text.contains(expected), "{text}");
    }
    let mut wrong = request(AutoTuneObjective::MaxFmax, json!({}));
    wrong.knobs = vec![knob("core_utilization", 10.0, 50.0, 5.0)];
    let text = lab.refuses(wrong).await;
    assert_eq!(
        text,
        "the objective maximum frequency needs the clock period as a knob"
    );
    // Mistakes of the project are told as they are.
    let text = lab
        .refuses(request(timing, json!({"clock_period_ns": -1})))
        .await;
    assert_eq!(text, "'clock_period_ns' is negative");
    let mut wrong = request(timing, json!({}));
    wrong.target_node_id = Some("nowhere".into());
    assert!(lab.manager.start_auto_tune(wrong).await.is_err());
    assert_eq!(lab.list().await.len(), 3);
}

#[tokio::test]
async fn a_part_of_the_flow_can_be_tuned() {
    let lab = Lab::new();
    let mut events = lab.manager.subscribe();
    let mut request = request(AutoTuneObjective::MinArea, json!({"core_utilization": 70}));
    request.target_node_id = Some("place".into());
    lab.manager.start_auto_tune(request).await.unwrap();
    let last = follow(&mut events).await.pop().unwrap();
    // Nobody looks for violations before the wires are there. The default range ends at 80 %.
    let tried: Vec<_> = last
        .trials
        .iter()
        .map(|trial| &trial.overrides["core_utilization"])
        .collect();
    assert_eq!(tried, [70, 80]);
    assert!(last.converged);
    assert_eq!(last.best_overrides["core_utilization"], 80);
}

#[tokio::test]
async fn interrupted_ones_are_not_shown_as_active() {
    let lab = Lab::new();
    let mut events = lab.manager.subscribe();
    let request = request(AutoTuneObjective::CloseTiming, json!({}));
    lab.manager.start_auto_tune(request).await.unwrap();
    let mut record = follow(&mut events).await.pop().unwrap();
    (record.completed, record.converged) = (false, false);
    record.trials[0].status = SweepPointStatus::Running;
    // Of 25 only the latest 20 stay.
    for index in 0..25 {
        record.tune_id = format!("tune-{index}");
        record.started_at = Utc::now();
        openhighway_workspace::save_auto_tune(&lab.root, &record).unwrap();
    }
    let tunes = lab.list().await;
    assert_eq!((tunes.len(), tunes[19].tune_id.as_str()), (20, "tune-24"));
    assert!(tunes.iter().all(|tune| tune.completed && tune.cancelled));
    assert_eq!(tunes[0].trials[0].status, SweepPointStatus::Cancelled);

    // A damaged history is told, and does not keep the next one from being saved.
    let path = lab.root.join(".openhighway-work/p/autotune.json");
    std::fs::write(&path, "{").unwrap();
    assert!(lab.manager.list_auto_tunes("p".into()).await.is_err());
    openhighway_workspace::save_auto_tune(&lab.root, &record).unwrap();
    assert_eq!(lab.list().await.len(), 1);
    assert!(path.with_file_name("autotune.damaged.json").is_file());
    lab.manager.clean_project("p".into(), true).await.unwrap();
    assert!(path.is_file() && path.with_file_name("autotune.damaged.json").is_file());
}

#[tokio::test]
async fn other_settings_are_no_remedy_for_a_stopped_docker() {
    let lab = Lab::new();
    for (trial, best) in [("1", None), ("2", Some(1))] {
        let mut events = lab.manager.subscribe();
        let config = json!({"core_utilization": 40, "stop_docker": trial});
        let request = request(AutoTuneObjective::MinArea, config);
        lab.manager.start_auto_tune(request).await.unwrap();
        let last = follow(&mut events).await.pop().unwrap();
        // It ends there, instead of trying to make room for a design that nothing is wrong with.
        assert_eq!(last.trials.len().to_string(), trial);
        assert!(!last.converged && !last.cancelled);
        assert_eq!(last.best_trial_index, best);
        let failed = last.trials.last().unwrap();
        assert_eq!(failed.status, SweepPointStatus::Failed);
        assert_eq!(
            failed.error.as_deref().unwrap(),
            "place: runtime execution error: Docker is not available: failed to connect to the docker API\n\
             Start Docker: it is installed, but not running.\n\
             Command: colima start"
        );
    }
}

#[tokio::test]
async fn failures_of_a_tool_lead_to_other_settings() {
    let lab = Lab::new();
    let mut events = lab.manager.subscribe();
    let config = json!({"core_utilization": 90});
    let mut request = request(AutoTuneObjective::CloseTiming, config);
    request.knobs = vec![knob("core_utilization", 10.0, 90.0, 5.0)];
    lab.manager.start_auto_tune(request).await.unwrap();
    let last = follow(&mut events).await.pop().unwrap();
    let error = last.trials[0].error.as_deref();
    assert_eq!(error, Some("place: backend 'formula' error: no space"));
    assert!(last.trials.len() > 1 && last.converged, "{last:?}");
}

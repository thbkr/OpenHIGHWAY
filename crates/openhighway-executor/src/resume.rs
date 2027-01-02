//! Runs that start in the middle of a flow, with the results that an earlier run left.

use openhighway_core::{
    CoreError, FlowGraph, FlowNode, FlowResumeOptions, NodeKind, Result, RunRecord,
};
use openhighway_workspace::{Workspace, is_plain_path, load_runs};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;

/// Where a run can start. A backend may have another name for one of them.
const STAGES: [(&str, NodeKind); 5] = [
    ("floorplan", NodeKind::Floorplan),
    ("place", NodeKind::Placement),
    ("cts", NodeKind::ClockTree),
    ("route", NodeKind::Routing),
    ("finish", NodeKind::Finishing),
];

/// What the run started from, in `RunMetrics.extra`.
const RESUME_KEY: &str = "flow_resume";

/// Where a run starts in the middle of the flow, and what it changes there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resume {
    /// The first node that is executed.
    pub from: String,
    /// The node before it, whose results are the start.
    pub after: String,
    /// Commands of OpenROAD that change these results first.
    pub eco_tcl: Option<String>,
    /// Constraints that replace those of these results, relative to the workspace.
    pub eco_sdc: Option<String>,
}

impl Resume {
    /// Checks the options of a request. None if the run starts at the beginning.
    pub(crate) fn new(
        options: FlowResumeOptions,
        graph: &FlowGraph,
        workspace: &Workspace,
    ) -> Result<Option<Self>> {
        let given = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
        let eco_tcl = given(options.eco_tcl);
        let eco_sdc = given(options.eco_sdc_path);
        let Some(from) = given(options.from_node_id) else {
            return match (eco_tcl, eco_sdc) {
                (None, None) => Ok(None),
                _ => Err(CoreError::Config(
                    "ECO commands and constraints need a stage to start from (from_node_id), whose input they change".into(),
                )),
            };
        };
        let (from, after) = start(graph, from.trim())?;
        let eco_sdc = eco_sdc.map(|path| constraints(workspace, path.trim()));
        Ok(Some(Self {
            from,
            after,
            eco_tcl,
            eco_sdc: eco_sdc.transpose()?,
        }))
    }

    /// Whether the run changes the results that it starts from.
    pub fn has_eco(&self) -> bool {
        self.eco_tcl.is_some() || self.eco_sdc.is_some()
    }

    /// The nodes before the first one that is executed.
    pub(crate) fn earlier(&self, graph: &FlowGraph) -> Result<Vec<String>> {
        graph.subgraph_to(&self.after)
    }

    /// Takes these nodes out of a plan. Fails if it ends before the first one that is executed.
    pub(crate) fn skip_earlier(
        &self,
        graph: &FlowGraph,
        waves: &mut Vec<Vec<String>>,
    ) -> Result<()> {
        if !waves.iter().flatten().any(|id| *id == self.from) {
            return Err(CoreError::Config(format!(
                "the run would end before '{}', where it starts",
                self.from
            )));
        }
        let earlier = self.earlier(graph)?;
        for wave in waves.iter_mut() {
            wave.retain(|id| !earlier.contains(id));
        }
        waves.retain(|wave| !wave.is_empty());
        Ok(())
    }

    /// For the name of the run: `ECO from cts`
    pub(crate) fn label(&self) -> String {
        let eco = if self.has_eco() { "ECO " } else { "" };
        format!("{eco}from {}", self.from)
    }

    /// For the history. Without it, nobody could tell what the ECO was.
    pub(crate) fn entry(&self) -> BTreeMap<String, Value> {
        let options = FlowResumeOptions {
            from_node_id: Some(self.from.clone()),
            eco_tcl: self.eco_tcl.clone(),
            eco_sdc_path: self.eco_sdc.clone(),
        };
        BTreeMap::from([(RESUME_KEY.into(), json!(options))])
    }
}

/// Whether a run started in the middle of the flow.
pub(crate) fn is_resumed(run: &RunRecord) -> bool {
    run.metrics.extra.contains_key(RESUME_KEY)
}

/// The node that a client means, which may use the common name of a stage.
pub(crate) fn find_node<'a>(graph: &'a FlowGraph, id: &str) -> Option<&'a FlowNode> {
    let named = graph.nodes.iter().find(|node| node.id == id);
    named.or_else(|| {
        let (_, kind) = STAGES.iter().find(|(name, _)| *name == id)?;
        graph.nodes.iter().find(|node| node.kind == *kind)
    })
}

/// The node to start with, and the one before it.
fn start(graph: &FlowGraph, from: &str) -> Result<(String, String)> {
    let can_start = |node: &&FlowNode| STAGES.iter().any(|(_, kind)| *kind == node.kind);
    let stages: Vec<&FlowNode> = graph.nodes.iter().filter(can_start).collect();
    if stages.is_empty() {
        return Err(CoreError::Config(format!(
            "the flow of backend '{}' has no stages to start from",
            graph.backend_id
        )));
    }
    let node = find_node(graph, from);
    if node.is_some_and(|node| node.kind == NodeKind::Synthesis) {
        return Err(CoreError::Config(format!(
            "'{from}' is the first stage. Run the whole flow to do everything again"
        )));
    }
    let node = node.filter(can_start);
    let start = node.and_then(|node| Some((node.id.clone(), node.depends_on.last()?.clone())));
    start.ok_or_else(|| {
        let names: Vec<&str> = stages.iter().map(|node| node.id.as_str()).collect();
        CoreError::Config(format!(
            "a run cannot start from '{from}'. Choose one of these stages: {}",
            names.join(", ")
        ))
    })
}

fn constraints(workspace: &Workspace, path: &str) -> Result<String> {
    let invalid = |reason: &str| {
        CoreError::Config(format!(
            "the constraints '{path}' of the ECO {reason}. Choose an .sdc file in the workspace"
        ))
    };
    let relative = workspace.relative_path(path);
    let relative = relative.map_err(|_| invalid("are outside of the workspace"))?;
    if !is_plain_path(&relative) {
        return Err(invalid(
            "have spaces or special characters in their path, which the tools do not support",
        ));
    }
    let file = workspace.locate(&relative);
    let metadata = file.ok().and_then(|file| file.metadata().ok());
    match metadata {
        Some(metadata) if metadata.is_file() => Ok(relative),
        _ => Err(invalid("do not exist")),
    }
}

/// The state of the sources when the results were made that a run starts from. None if it is not known.
/// Without the time, which only the execution target knows, the last run counts.
pub(crate) fn fingerprint_before(
    workspace_root: &Path,
    project_id: &str,
    backend_id: &str,
    pdk: &str,
    made: Option<SystemTime>,
) -> Result<Option<String>> {
    let runs = load_runs(workspace_root, project_id)?;
    let run = runs.into_iter().rev().find(|run| {
        let is_while = |time: SystemTime| {
            let finished = run.finished_at.map(SystemTime::from);
            SystemTime::from(run.started_at) <= time && finished.is_some_and(|end| time <= end)
        };
        run.backend_id == backend_id && run.pdk == pdk && made.is_none_or(is_while)
    });
    Ok(run.and_then(|run| run.sources_fingerprint))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{FakeBackend, TestManager, collect, final_statuses, manager, project};
    use openhighway_core::{AppEvent, LogLine, LogSeverity, NodeStatus, ProjectManifest};
    use std::sync::Arc;
    use std::time::Duration;

    fn digital(results: Option<SystemTime>) -> (Arc<FakeBackend>, TestManager) {
        let backend = Arc::new(FakeBackend::digital(results));
        let manager = manager(&backend);
        std::fs::write(manager.workspace.join("top.v"), "module top; endmodule").unwrap();
        std::fs::write(manager.workspace.join("eco.sdc"), "create_clock").unwrap();
        (backend, manager)
    }

    fn design() -> ProjectManifest {
        ProjectManifest {
            source_files: vec!["top.v".into()],
            ..project(&[])
        }
    }

    fn from(stage: &str) -> FlowResumeOptions {
        FlowResumeOptions {
            from_node_id: Some(stage.into()),
            ..Default::default()
        }
    }

    async fn run(
        manager: &TestManager,
        project: ProjectManifest,
        target: Option<&str>,
        options: FlowResumeOptions,
    ) -> (Vec<AppEvent>, RunRecord) {
        let mut events = manager.subscribe();
        let target = target.map(String::from);
        manager.resume_run(project, target, options).unwrap();
        collect(&mut events).await
    }

    fn warnings(events: &[AppEvent]) -> Vec<&LogLine> {
        let lines = events.iter().filter_map(|event| match event {
            AppEvent::LogBatch { lines, .. } => Some(lines),
            _ => None,
        });
        let lines = lines.flatten();
        lines
            .filter(|line| line.severity == LogSeverity::Warning)
            .collect()
    }

    #[tokio::test]
    async fn runs_start_in_the_middle() {
        let (backend, m) = digital(Some(SystemTime::now()));
        let (events, record) = run(&m, design(), Some("finish"), from("cts")).await;
        assert!(record.succeeded);
        assert_eq!(
            *backend.executed.lock().unwrap(),
            ["cts", "route", "signoff"]
        );
        assert_eq!(final_statuses(&events).len(), 3);
        let AppEvent::RunStarted { graph, .. } = &events[0] else {
            panic!("expected RunStarted")
        };
        let statuses: Vec<NodeStatus> = graph.nodes.iter().map(|node| node.status).collect();
        let (done, queued) = (NodeStatus::Succeeded, NodeStatus::Queued);
        assert_eq!(statuses, [done, done, done, queued, queued, queued]);
        // The name that the flow has for the stage.
        assert_eq!(record.target_node_id.as_deref(), Some("signoff"));
        assert_eq!(record.label, "Demo (from cts to signoff)");
        assert!(is_resumed(&record));

        backend.executed.lock().unwrap().clear();
        let eco = FlowResumeOptions {
            eco_tcl: Some("repair_timing -setup".into()),
            eco_sdc_path: Some("./eco.sdc".into()),
            ..from("finish")
        };
        let (_, record) = run(&m, design(), None, eco).await;
        assert_eq!(*backend.executed.lock().unwrap(), ["signoff"]);
        assert_eq!(record.label, "Demo (ECO from signoff)");
        let kept = json!({
            "from_node_id": "signoff",
            "eco_tcl": "repair_timing -setup",
            "eco_sdc_path": "eco.sdc",
        });
        assert_eq!(record.metrics.extra[RESUME_KEY], kept);

        // An ordinary run has nothing of this.
        let blank = FlowResumeOptions {
            from_node_id: Some(String::new()),
            eco_tcl: Some(" \n".into()),
            eco_sdc_path: Some(String::new()),
        };
        let (_, record) = run(&m, design(), Some("synth"), blank).await;
        assert_eq!(record.label, "Demo (to synth)");
        assert!(!is_resumed(&record));
    }

    #[tokio::test]
    async fn failed_runs_keep_where_they_started_and_what_they_changed() {
        let (backend, m) = digital(Some(SystemTime::now()));
        let eco = || FlowResumeOptions {
            eco_tcl: Some("repair_timing -hold".into()),
            eco_sdc_path: Some("eco.sdc".into()),
            ..from("cts")
        };
        let kept = json!({
            "from_node_id": "cts",
            "eco_tcl": "repair_timing -hold",
            "eco_sdc_path": "eco.sdc",
        });
        for (action, executed) in [
            // At its first stage, at a later one, by a mistake of the backend, and before any stage.
            (("cts", "tool error"), &["cts"][..]),
            (("route", "fail"), &["cts", "route"]),
            (("cts", "panic"), &["cts"]),
            (("prepare", "fail"), &[]),
        ] {
            backend.executed.lock().unwrap().clear();
            let mut project = design();
            project.config.insert(action.0.into(), json!(action.1));
            let (_, record) = run(&m, project, None, eco()).await;
            assert!(!record.succeeded, "{action:?}");
            assert_eq!(*backend.executed.lock().unwrap(), executed, "{action:?}");
            assert_eq!(record.metrics.extra[RESUME_KEY], kept, "{action:?}");
            assert!(is_resumed(&record));
            // It is still there after a restart.
            let saved = openhighway_workspace::load_runs(&m.workspace, "p").unwrap();
            let saved = saved.iter().find(|run| run.run_id == record.run_id);
            assert_eq!(saved.unwrap().metrics.extra[RESUME_KEY], kept);
        }

        // Without a change, there is only the stage.
        let mut project = design();
        project.config.insert("route".into(), json!("fail"));
        let (_, record) = run(&m, project, None, from("route")).await;
        assert!(!record.succeeded);
        let resumed = &record.metrics.extra[RESUME_KEY];
        assert_eq!(resumed["from_node_id"], "route");
        assert!(resumed["eco_tcl"].is_null() && resumed["eco_sdc_path"].is_null());
    }

    #[tokio::test]
    async fn resumed_runs_have_the_sources_of_their_start() {
        let (backend, m) = digital(None);
        let (_, first) = run(&m, design(), Some("place"), Default::default()).await;
        let made = SystemTime::from(first.finished_at.unwrap());
        *backend.results.lock().unwrap() = Some(made);

        let (events, same) = run(&m, design(), Some("cts"), from("cts")).await;
        assert!(warnings(&events).is_empty());
        assert_eq!(same.sources_fingerprint, first.sources_fingerprint);

        std::fs::write(m.workspace.join("top.v"), "module top(input a); endmodule").unwrap();
        let (events, changed) = run(&m, design(), None, from("cts")).await;
        let warnings = warnings(&events);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0]
                .text
                .contains("since the results of 'place' were made")
        );
        assert_eq!(changed.sources_fingerprint, first.sources_fingerprint);

        // Of a run that is not in the history.
        *backend.results.lock().unwrap() = Some(made - Duration::from_secs(1000));
        let (_, unknown) = run(&m, design(), None, from("route")).await;
        assert_eq!(unknown.sources_fingerprint, None);
        let (_, full) = run(&m, design(), None, Default::default()).await;
        assert_ne!(full.sources_fingerprint, first.sources_fingerprint);
    }

    #[tokio::test]
    async fn requests_that_cannot_work_are_explained() {
        let (backend, m) = digital(Some(SystemTime::now()));
        let refused = |target: Option<&str>, options: FlowResumeOptions| {
            let error = m.resume_run(design(), target.map(String::from), options);
            match error {
                Err(CoreError::Config(text)) => text,
                other => panic!("expected a Config error, got {other:?}"),
            }
        };
        let eco = |tcl: Option<&str>, sdc: Option<&str>| FlowResumeOptions {
            eco_tcl: tcl.map(String::from),
            eco_sdc_path: sdc.map(String::from),
            ..Default::default()
        };
        assert!(refused(None, from("synth")).contains("is the first stage"));
        let unknown = refused(None, from("gds"));
        assert!(
            unknown.contains("floorplan, place, cts, route, signoff"),
            "{unknown}"
        );
        assert!(refused(Some("place"), from("cts")).contains("would end before 'cts'"));
        assert!(refused(None, eco(Some("puts hi"), None)).contains("from_node_id"));
        assert!(refused(None, eco(None, Some("eco.sdc"))).contains("from_node_id"));
        std::fs::write(m.workspace.join("my eco.sdc"), "").unwrap();
        for (path, problem) in [
            ("missing.sdc", "do not exist"),
            ("../eco.sdc", "are outside of the workspace"),
            ("my eco.sdc", "spaces"),
        ] {
            let options = FlowResumeOptions {
                eco_sdc_path: Some(path.into()),
                ..from("cts")
            };
            let text = refused(None, options);
            assert!(text.contains(problem), "{text}");
        }
        *backend.results.lock().unwrap() = None;
        assert_eq!(refused(None, from("route")), "no result of cts");
        assert!(backend.executed.lock().unwrap().is_empty());

        // Analog flows have no such stages.
        let analog = manager(&Arc::default());
        let error = analog.resume_run(project(&[]), None, from("cts"));
        assert!(error.unwrap_err().to_string().contains("no stages"));
    }
}

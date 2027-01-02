use super::*;
use crate::events::EventHub;
use crate::tests::{FakeBackend, TestManager, collect, manager, project};
use openhighway_core::{AppEvent, FlowBackend, FlowResumeOptions, NodeStatus, RunMetrics};
use std::sync::Arc;
use std::time::Duration;

const WORK: &str = ".openhighway-work/p";
/// Where LibreLane has the results of its last stage.
const LAYOUT: &str = ".openhighway-work/p/runs/openhighway/final/gds/top.gds";

fn minutes_ago(minutes: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(60 * minutes)
}

fn write(root: &Path, path: &str, content: &str, modified: SystemTime) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(modified).unwrap();
}

fn digital() -> TestManager {
    let results = Some(SystemTime::now());
    let manager = manager(&Arc::new(FakeBackend::digital(results)));
    std::fs::write(manager.workspace.join("top.v"), "module top; endmodule").unwrap();
    manager
}

fn design(actions: &[(&str, &str)]) -> ProjectManifest {
    ProjectManifest {
        source_files: vec!["top.v".into()],
        ..project(actions)
    }
}

/// `node: paths`, without the working directory
fn described(graph: &FlowGraph) -> Vec<String> {
    let nodes = graph.nodes.iter();
    let nodes = nodes.filter(|node| !node.produced_artifacts.is_empty());
    let texts = nodes.map(|node| {
        let artifacts = node.produced_artifacts.iter();
        let paths = artifacts.map(|a| a.relative_path.trim_start_matches(WORK));
        format!("{}: {}", node.id, paths.collect::<Vec<_>>().join(" "))
    });
    texts.collect()
}

/// The graphs of all `RunStarted` events, and where they are.
fn graphs(events: &[AppEvent]) -> Vec<(usize, &FlowGraph)> {
    let events = events.iter().enumerate();
    let graphs = events.filter_map(|(i, event)| match event {
        AppEvent::RunStarted { graph, .. } => Some((i, graph)),
        _ => None,
    });
    graphs.collect()
}

#[test]
fn files_belong_to_the_stages_that_made_them() {
    let m = digital();
    let now = SystemTime::now();
    let files = [
        (LAYOUT, "gds"),
        // Of a tool that was interrupted.
        ("/runs/openhighway/final/def/top.def", ""),
        ("/results/max.spef", "spef"),
        ("/results/min.spef", "spef"),
        ("/results/empty.spef", ""),
        ("/results/route.drc", ""),
    ];
    for (path, content) in files {
        let path = format!("{WORK}{}", path.trim_start_matches(WORK));
        write(&m.workspace, &path, content, now);
    }
    write(&m.workspace, "secret.spef", "spef", now);

    let pattern = |node, kind, path| ArtifactPattern::new(node, kind, format!("{WORK}{path}"));
    let patterns = [
        pattern("signoff", ArtifactKind::Spef, "/results/m*.spef"),
        // Has some of the same.
        pattern("signoff", ArtifactKind::Spef, "/results/*.spef"),
        pattern("signoff", ArtifactKind::Spef, "/../../*.spef"),
        pattern(
            "signoff",
            ArtifactKind::Gdsii,
            "/runs/openhighway/final/gds/top.gds",
        ),
        pattern("route", ArtifactKind::DrcReport, "/results/*.drc"),
        pattern("route", ArtifactKind::Netlist, "/results/missing.v"),
    ];
    let files = Files::find(&m.workspace, &design(&[]), &patterns).unwrap();
    let artifacts = files.into_artifacts();
    let nodes: Vec<&String> = artifacts.keys().collect();
    assert_eq!(nodes, ["route", "signoff"]);
    let known = |node: &str| -> Vec<(ArtifactKind, &str, u64)> {
        let own = artifacts[node].iter();
        own.map(|a| {
            assert_eq!(a.id, format!("{node}:{}", a.relative_path));
            let path = a.relative_path.trim_start_matches(WORK);
            (a.kind.clone(), path, a.size_bytes.unwrap())
        })
        .collect()
    };
    assert_eq!(
        known("signoff"),
        [
            (
                ArtifactKind::Gdsii,
                "/runs/openhighway/final/gds/top.gds",
                3
            ),
            (ArtifactKind::Spef, "/results/max.spef", 4),
            (ArtifactKind::Spef, "/results/min.spef", 4),
        ]
    );
    // That it is empty says that there are no violations.
    assert_eq!(
        known("route"),
        [(ArtifactKind::DrcReport, "/results/route.drc", 0)]
    );

    // The layout is left from before the design got another name.
    let renamed = ProjectManifest {
        top_module: "top2".into(),
        ..design(&[])
    };
    let files = Files::find(&m.workspace, &renamed, &[]).unwrap();
    assert!(files.0.is_empty());
}

#[tokio::test]
async fn runs_tell_which_files_they_left() {
    let m = digital();
    // The flow found that this one is up to date, and has nothing to do with the other.
    write(&m.workspace, LAYOUT, "gds", minutes_ago(9));
    let elsewhere = ".openhighway-work/other/synth/other.rpt";
    write(&m.workspace, elsewhere, "slack", minutes_ago(9));
    let mut stream = m.subscribe();
    m.start_run(design(&[("synth", "report")]), None).unwrap();
    let (events, record) = collect(&mut stream).await;
    assert!(record.succeeded);

    let graphs = graphs(&events);
    let [(0, first), (again, last)] = graphs[..] else {
        panic!("expected the run twice: {events:?}")
    };
    assert_eq!(again, events.len() - 2, "right before its end");
    assert!(described(first).is_empty());
    assert_eq!(
        described(last),
        [
            "synth: /synth/new.rpt",
            "signoff: /runs/openhighway/final/gds/top.gds",
        ]
    );
    let nodes = last.nodes.iter();
    assert!(nodes.clone().all(|n| n.status == NodeStatus::Succeeded));
    assert!(nodes.clone().all(|n| n.finished_at.is_some()));
}

#[tokio::test]
async fn failed_stages_have_only_what_is_new() {
    let m = digital();
    let old = format!("{WORK}/place/old.rpt");
    write(&m.workspace, &old, "slack", minutes_ago(9));
    write(&m.workspace, LAYOUT, "gds", minutes_ago(8));
    let mut stream = m.subscribe();
    let actions = [("synth", "report"), ("place", "report and fail")];
    m.start_run(design(&actions), None).unwrap();
    let (events, record) = collect(&mut stream).await;
    assert!(!record.succeeded);
    let (_, graph) = *graphs(&events).last().unwrap();
    // The layout is of an earlier run, because this one did not get there.
    let expected = ["synth: /synth/new.rpt", "place: /place/new.rpt"];
    assert_eq!(described(graph), expected);

    // Without anything to tell, a run is described once.
    m.start_run(design(&[("synth", "fail")]), None).unwrap();
    std::fs::remove_dir_all(m.workspace.join(WORK).join("synth")).unwrap();
    let (events, _) = collect(&mut stream).await;
    assert_eq!(graphs(&events).len(), 1);
}

#[tokio::test]
async fn resumed_runs_have_the_files_of_the_stages_before() {
    let m = digital();
    for (node, minutes) in [("synth", 9), ("cts", 7), ("signoff", 6)] {
        let path = format!("{WORK}/{node}/old.rpt");
        write(&m.workspace, &path, "slack", minutes_ago(minutes));
    }
    let mut stream = m.subscribe();
    let from = FlowResumeOptions {
        from_node_id: Some("route".into()),
        ..Default::default()
    };
    let project = design(&[("route", "report")]);
    m.resume_run(project, Some("route".into()), from).unwrap();
    let (events, record) = collect(&mut stream).await;
    assert!(record.succeeded);
    let (_, graph) = *graphs(&events).last().unwrap();
    let expected = [
        "synth: /synth/old.rpt",
        "cts: /cts/old.rpt",
        "route: /route/new.rpt",
    ];
    assert_eq!(described(graph), expected);
}

#[test]
fn a_run_goes_on_after_it_is_described_again() {
    let hub = Arc::new(EventHub::new());
    let mut stream = hub.subscribe();
    let graph = FakeBackend::default().build_flow_graph(&project(&[]));
    let run_id = || "r".to_string();
    hub.publish(AppEvent::RunStarted {
        run_id: run_id(),
        graph: graph.unwrap(),
    });
    let metrics = RunMetrics {
        extra: [("cells".to_string(), 7.into())].into(),
        ..Default::default()
    };
    hub.publish(AppEvent::RunMetricsUpdated {
        run_id: run_id(),
        metrics,
    });
    let line = || openhighway_core::LogLine {
        seq: 0,
        timestamp: chrono::Utc::now(),
        severity: openhighway_core::LogSeverity::Info,
        node_id: None,
        text: "hello".into(),
    };
    assert_eq!(hub.publish_log("r", vec![line()])[0].seq, 1);

    let artifact = ArtifactRef {
        id: "tt:tt.raw".into(),
        kind: ArtifactKind::SpiceRaw,
        relative_path: "tt.raw".into(),
        size_bytes: Some(1),
        sha256: None,
    };
    let artifacts = || Artifacts::from([("tt".to_string(), vec![artifact.clone()])]);
    hub.publish_artifacts("r", artifacts());
    // Not of a run that has ended.
    hub.publish_artifacts("gone", artifacts());
    assert_eq!(hub.publish_log("r", vec![line()])[0].seq, 2);

    let runtime = tokio::runtime::Builder::new_current_thread().build();
    runtime.unwrap().block_on(async {
        let mut started = 0;
        for _ in 0..5 {
            if let Some(AppEvent::RunStarted { run_id, .. }) = stream.next().await {
                assert_eq!(run_id, "r");
                started += 1;
            }
        }
        assert_eq!(started, 2);
        // Those who come later see both.
        let mut late = hub.subscribe();
        let Some(AppEvent::RunStarted { graph, .. }) = late.next().await else {
            panic!("expected the run")
        };
        assert_eq!(described(&graph), ["tt: tt.raw"]);
        let Some(AppEvent::RunMetricsUpdated { metrics, .. }) = late.next().await else {
            panic!("expected its metrics")
        };
        assert_eq!(metrics.extra["cells"], 7);
    });
}

#[tokio::test]
async fn plans_have_the_files_of_earlier_runs() {
    let m = digital();
    let plan = async |project: ProjectManifest| described(&m.plan_flow(project).await.unwrap());
    let report = |node: &str| format!("{WORK}/{node}/a.rpt");
    write(&m.workspace, &report("synth"), "slack", minutes_ago(9));
    // It is not known what these are about.
    assert!(plan(design(&[])).await.is_empty());

    let mut stream = m.subscribe();
    m.start_run(design(&[]), None).unwrap();
    collect(&mut stream).await;
    write(&m.workspace, &report("cts"), "slack", minutes_ago(7));
    write(&m.workspace, LAYOUT, "gds", minutes_ago(6));
    let layout = "signoff: /runs/openhighway/final/gds/top.gds";
    let expected = ["synth: /synth/a.rpt", "cts: /cts/a.rpt", layout];
    assert_eq!(plan(design(&[])).await, expected);

    // A later run got only this far, so that the files after it are about another netlist.
    write(&m.workspace, &report("floorplan"), "slack", minutes_ago(3));
    let expected = ["synth: /synth/a.rpt", "floorplan: /floorplan/a.rpt"];
    assert_eq!(plan(design(&[])).await, expected);

    let other = |change: fn(&mut ProjectManifest)| {
        let mut project = design(&[]);
        change(&mut project);
        project
    };
    assert!(plan(other(|p| p.pdk = "gf180mcuD".into())).await.is_empty());
    assert!(plan(other(|p| p.id = "other".into())).await.is_empty());

    // They are about to be replaced.
    m.start_run(design(&[("synth", "block")]), None).unwrap();
    assert!(plan(design(&[])).await.is_empty());
    m.shutdown().await;
    assert_eq!(plan(design(&[])).await, expected);
    let unknown = other(|p| p.backend_id = "unknown".into());
    assert!(m.plan_flow(unknown).await.is_err());
}

//! Tests of saved logs, copied results, and layouts made from databases.

use openhighway_core::{CoreError, ExtractOdbDefRequest, LogSeverity, RtlSimRequest};
use openhighway_workspace::load_run_log;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::tests::{FakeBackend, TestManager, collect, manager, project};

fn put(manager: &TestManager, path: &str, text: &str) {
    let path = manager.workspace.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn set_age(manager: &TestManager, path: &str, seconds: u64) {
    let file = std::fs::File::options()
        .write(true)
        .open(manager.workspace.join(path));
    let time = SystemTime::now() - Duration::from_secs(seconds);
    file.unwrap().set_modified(time).unwrap();
}

#[tokio::test]
async fn logs_are_saved_with_the_numbers_of_the_events() {
    let manager = manager(&Arc::new(FakeBackend::default()));
    let mut stream = manager.subscribe();
    let run_id = manager.start_run(project(&[("ss", "fail")]), None).unwrap();
    let (events, record) = collect(&mut stream).await;
    assert!(!record.succeeded);
    let sent: Vec<(u64, String)> = events
        .into_iter()
        .filter_map(|event| match event {
            openhighway_core::AppEvent::LogBatch { lines, .. } => Some(lines),
            _ => None,
        })
        .flatten()
        .map(|line| (line.seq, line.text))
        .collect();
    let saved = load_run_log(&manager.workspace, &run_id).unwrap();
    let saved: Vec<_> = saved.into_iter().map(|l| (l.seq, l.text)).collect();
    assert_eq!(saved, sent);
    assert!(saved.iter().any(|(_, text)| text == "hello from tt"));
    let text = std::fs::read_to_string(manager.workspace.join(format!("logs/{run_id}.log")));
    let text = text.unwrap();
    assert!(text.contains("] [tt] [info] hello from tt\n"), "{text}");
    assert!(text.contains("[ss] [error] "), "{text}");
    // Nothing to keep.
    assert!(!manager.workspace.join("outputs").exists());
}

#[tokio::test]
async fn runs_go_on_if_the_log_cannot_be_saved() {
    let manager = manager(&Arc::new(FakeBackend::default()));
    put(&manager, "logs", "a file");
    let mut stream = manager.subscribe();
    manager.start_run(project(&[]), None).unwrap();
    let (events, record) = collect(&mut stream).await;
    assert!(record.succeeded);
    let errors = events.iter().filter(|event| {
        matches!(event, openhighway_core::AppEvent::Error { message } if message.contains("log"))
    });
    assert_eq!(errors.count(), 1);
}

const WORK: &str = ".openhighway-work/p";
const DIR: &str = ".openhighway-work/p/results/sky130hd/top/base";

fn request(path: &str) -> ExtractOdbDefRequest {
    ExtractOdbDefRequest {
        project: project(&[]),
        odb_path: path.into(),
    }
}

/// A tool location with a stand-in for OpenROAD that copies the database.
fn with_openroad(manager: &TestManager, script: &str) {
    let path = "tools/bin/openroad";
    put(
        manager,
        path,
        &format!("#!/bin/sh\necho run >> runs.txt\n{script}\n"),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(manager.workspace.join(path), mode).unwrap();
    }
}

const CONVERT: &str =
    "echo cells > \"$OPENHIGHWAY_DEF.cells\"; cp \"$OPENHIGHWAY_ODB\" \"$OPENHIGHWAY_DEF\"";

async fn extract(manager: &TestManager, path: &str) -> openhighway_core::Result<String> {
    let mut request = request(path);
    request.project.target = openhighway_core::ExecutionTargetConfig::Local {
        tool_root: Some(manager.workspace.join("tools").display().to_string()),
    };
    let response = manager.extract_odb_def(request).await?;
    Ok(response.def_path)
}

fn runs(workspace: &Path) -> usize {
    let text = std::fs::read_to_string(workspace.join("runs.txt"));
    text.unwrap_or_default().lines().count()
}

#[tokio::test]
async fn layouts_are_only_extracted_when_necessary() {
    let manager = manager(&Arc::new(FakeBackend::default()));
    with_openroad(&manager, CONVERT);
    let odb = format!("{DIR}/3_place.odb");
    put(&manager, &odb, "first");
    put(&manager, &format!("{DIR}/3_place.def"), "sibling");
    let sibling = format!("{DIR}/3_place.def");
    assert_eq!(extract(&manager, &odb).await.unwrap(), sibling);
    assert_eq!(runs(&manager.workspace), 0);

    // It is of an earlier run.
    set_age(&manager, &sibling, 100);
    let cached = format!("{WORK}/odb-cache/3_place.def");
    let read = || std::fs::read_to_string(manager.workspace.join(&cached)).unwrap();
    // Both want the same, but only one does the work.
    let (a, b) = tokio::join!(extract(&manager, &odb), extract(&manager, &odb));
    assert_eq!((a.unwrap(), b.unwrap()), (cached.clone(), cached.clone()));
    assert_eq!((runs(&manager.workspace), read().as_str()), (1, "first"));
    assert!(manager.workspace.join(format!("{cached}.cells")).is_file());

    put(&manager, &odb, "second");
    assert_eq!(extract(&manager, &odb).await.unwrap(), cached);
    assert_eq!((runs(&manager.workspace), read().as_str()), (2, "second"));

    // Steps of LibreLane name their files after the design.
    for step in ["13-openroad-floorplan", "20-openroad-generatepdn"] {
        let odb = format!("{WORK}/runs/openhighway/{step}/top.odb");
        put(&manager, &odb, step);
        let def = extract(&manager, &odb).await.unwrap();
        assert_eq!(def, format!("{WORK}/odb-cache/{step}-top.def"));
    }
}

#[tokio::test]
async fn databases_without_a_layout_are_explained() {
    let manager = manager(&Arc::new(FakeBackend::default()));
    with_openroad(&manager, "exit 5");
    let synthesis = extract(&manager, &format!("{DIR}/1_synth.odb")).await;
    assert!(
        matches!(&synthesis, Err(CoreError::Config(m)) if m.contains("Netlist Inspector")),
        "{synthesis:?}"
    );
    assert_eq!(runs(&manager.workspace), 0);
    put(&manager, "my.odb", "x");
    let empty = extract(&manager, "my.odb").await;
    assert!(matches!(&empty, Err(CoreError::Config(m)) if m.contains("Netlist Inspector")));

    with_openroad(
        &manager,
        "echo '[ERROR ORD-0001] bad file'; echo done; exit 1",
    );
    let broken = extract(&manager, "my.odb").await.unwrap_err().to_string();
    assert!(broken.contains("ORD-0001"), "{broken}");

    let missing = extract(&manager, "gone.odb").await;
    assert!(matches!(missing, Err(CoreError::NotFound(_))));
    for wrong in ["../x.odb", "/etc/x.odb", "my.def", ".odb", ""] {
        let refused = extract(&manager, wrong).await;
        assert!(matches!(refused, Err(CoreError::Config(_))), "{wrong}");
    }
}

#[tokio::test]
async fn simulations_leave_a_log_even_if_they_fail() {
    let manager = manager(&Arc::new(FakeBackend::default()));
    put(&manager, "tb.v", "module tb; broken");
    put(&manager, "a.v", "module a; endmodule");
    let request = |files: Option<Vec<String>>| {
        let mut project = project(&[]);
        project.source_files = vec!["gone.v".into()];
        let mut request: RtlSimRequest = serde_json::from_value(serde_json::json!({
            "project": project, "testbench_file": "tb.v", "simulator": "auto"
        }))
        .unwrap();
        request.source_files_override = files;
        request
    };
    // Without simulators here, that is the result.
    let result = manager.run_rtl_sim(request(Some(vec!["a.v".into()]))).await;
    assert!(!result.unwrap().succeeded);
    let logs = std::fs::read_dir(manager.workspace.join("logs")).unwrap();
    let names: Vec<String> = logs
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 2);
    let id = names[0].rsplit_once('.').unwrap().0;
    assert!(id.starts_with("sim-"));
    let lines = load_run_log(&manager.workspace, id).unwrap();
    assert!(lines.iter().any(|l| l.severity == LogSeverity::Error));
}

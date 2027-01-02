//! `SshRemoteRuntime` and the real agent binary, end to end. By default they are connected by a
//! stand-in for `ssh`. To use a real server as well:
//!
//! ```bash
//! OPENHIGHWAY_TEST_SSH_HOST=myserver cargo test -p openhighway-agent -- --ignored
//! ```
#![cfg(target_os = "linux")]

use openhighway_backend_common::LAYOUT_DOCUMENT_KEY;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_core::{
    AppEvent, CoreError, DesignDomain, ExecutionTargetConfig, LogLine, ProjectManifest, Result,
    RunRecord,
};
use openhighway_runtime::{ExecOutput, ExecRequest, ExecutionRuntime, SshRemoteRuntime, SshTarget};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const AGENT: &str = env!("CARGO_BIN_EXE_openhighway-agent");

/// A local workspace and a "server" home directory.
struct Lab(PathBuf);

impl Lab {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("openhighway-lab-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("local")).unwrap();
        std::fs::create_dir_all(dir.join("home/bin")).unwrap();
        // Linked instead of written: running a just-written file fails with "text file busy" when
        // another thread forks at that moment.
        std::os::unix::fs::symlink(tests_bin("fake-ssh.sh"), dir.join("ssh")).unwrap();
        Self(dir)
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn install(&self, tool: &str) {
        std::os::unix::fs::symlink(tests_bin(tool), self.home().join("bin").join(tool)).unwrap();
    }

    fn write_local(&self, path: &str, content: &str) {
        let full = self.0.join("local").join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }

    fn remote(&self, path: &str) -> PathBuf {
        self.home().join("work").join(path)
    }

    fn runtime(&self) -> SshRemoteRuntime {
        self.runtime_with(|_| {})
    }

    fn runtime_with(&self, edit: impl FnOnce(&mut SshTarget)) -> SshRemoteRuntime {
        let mut target = SshTarget {
            host: "lab".into(),
            port: 2222,
            user: "student".into(),
            remote_workdir: "~/work".into(),
            apptainer_image: None,
            slurm_partition: None,
        };
        edit(&mut target);
        SshRemoteRuntime::new(target, self.0.join("local"))
            .with_ssh_bin(self.0.join("ssh"))
            .with_agent_bin(AGENT.into())
    }

    fn launches(&self) -> String {
        std::fs::read_to_string(self.home().join("launches")).unwrap_or_default()
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tests_bin(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/bin")
        .join(name)
}

fn sh(script: &str, cancel: &CancellationToken) -> ExecRequest {
    ExecRequest {
        program: "sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: ".".into(),
        env: BTreeMap::new(),
        node_id: Some("synth".into()),
        plain_output: false,
        cancel: cancel.clone(),
    }
}

async fn run(rt: &dyn ExecutionRuntime, req: ExecRequest) -> (Result<ExecOutput>, Vec<LogLine>) {
    let (tx, mut rx) = mpsc::channel(16);
    let collect = async {
        let mut lines = Vec::new();
        while let Some(line) = rx.recv().await {
            lines.push(line);
        }
        lines
    };
    tokio::join!(rt.exec(req, tx), collect)
}

/// Polls until `check` holds; panics after ten seconds.
async fn eventually(what: &str, check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn is_running(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
        .is_ok_and(|stat| !stat.rsplit(')').next().unwrap_or("").starts_with(" Z"))
}

/// Starts a grandchild that ignores SIGTERM and records its pid.
const STUBBORN: &str =
    "sh -c 'trap \"\" TERM; echo $$ > pid.tmp; mv pid.tmp pid; while :; do sleep 0.1; done' & wait";

#[tokio::test]
async fn installs_the_agent_once() {
    let lab = Lab::new();
    // Login messages must not confuse the client.
    std::fs::write(
        lab.home().join(".bash_profile"),
        "echo Welcome; export FROM_PROFILE=1",
    )
    .unwrap();
    let rt = lab.runtime();
    let status = rt.health_check().await.unwrap();
    assert!(status.contains("native tools"), "{status}");
    assert!(
        status.contains(lab.remote("").to_str().unwrap().trim_end_matches('/')),
        "{status}"
    );
    let (out, lines) = run(&rt, sh("echo $FROM_PROFILE", &CancellationToken::new())).await;
    assert_eq!(out.unwrap().exit_code, 0);
    assert_eq!(lines[0].text, "1");
    lab.runtime().health_check().await.unwrap();
    let agents = std::fs::read_dir(lab.home().join(".cache/openhighway")).unwrap();
    assert_eq!(agents.count(), 1);
}

/// Without an agent on this computer, the one that somebody has put into the home directory is used,
/// although the shell of `sshd` does not have it on its `PATH`.
#[tokio::test]
async fn an_agent_in_the_home_directory_is_enough() {
    let lab = Lab::new();
    let bin = lab.home().join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(AGENT, bin.join("openhighway-agent")).unwrap();
    let target = SshTarget {
        host: "lab".into(),
        port: 22,
        user: String::new(),
        remote_workdir: "~/work".into(),
        apptainer_image: None,
        slurm_partition: None,
    };
    let rt = SshRemoteRuntime::new(target, lab.0.join("local")).with_ssh_bin(lab.0.join("ssh"));
    let status = rt.health_check().await.unwrap();
    assert!(status.starts_with("SSH server 'lab' ready"), "{status}");
    let (out, lines) = run(&rt, sh("echo works", &CancellationToken::new())).await;
    assert_eq!(out.unwrap().exit_code, 0);
    assert_eq!(lines[0].text, "works");
    assert!(!lab.home().join(".cache").exists());
}

#[tokio::test]
async fn exec_streams_output_and_reports_the_exit_code() {
    let lab = Lab::new();
    let rt = lab.runtime();
    let script = "echo out; echo 'ERROR: bad' >&2; seq 20000; printf 'v=%s' \"$V\"; exit 3";
    let mut req = sh(script, &CancellationToken::new());
    req.env.insert("V".into(), "a 'b' $c\n\u{1F600}".into());
    let (out, lines) = run(&rt, req).await;
    assert_eq!(out.unwrap().exit_code, 3);
    assert_eq!(lines.len(), 2 + 20000 + 2);
    assert!(lines.iter().any(|l| l.text == "ERROR: bad"));
    assert!(lines.iter().any(|l| l.text == "v=a 'b' $c"));
    assert!(lines.iter().all(|l| l.node_id.as_deref() == Some("synth")));

    let mut missing = sh("", &CancellationToken::new());
    missing.program = "no-such-tool".into();
    let error = run(&rt, missing).await.0.unwrap_err().to_string();
    assert!(error.contains("no-such-tool"), "{error}");
}

#[tokio::test]
async fn output_arrives_while_the_command_is_running() {
    let lab = Lab::new();
    let rt = lab.runtime();
    let (tx, mut rx) = mpsc::channel(16);
    let script = "echo started; while [ ! -e go ]; do sleep 0.05; done";
    let (out, ()) = tokio::join!(rt.exec(sh(script, &CancellationToken::new()), tx), async {
        assert_eq!(rx.recv().await.unwrap().text, "started");
        rt.write_text_file("go", "").await.unwrap();
    });
    assert_eq!(out.unwrap().exit_code, 0);
}

#[tokio::test]
async fn cancelling_stops_the_remote_process_tree() {
    let lab = Lab::new();
    let rt = lab.runtime();
    let cancel = CancellationToken::new();
    let ((out, _), ()) = tokio::join!(run(&rt, sh(STUBBORN, &cancel)), async {
        eventually("start", || lab.remote("pid").exists()).await;
        cancel.cancel();
    });
    assert!(matches!(out, Err(CoreError::Cancelled)));
    // Already stopped when `exec` returns, not at some later time.
    assert!(!is_running(
        &std::fs::read_to_string(lab.remote("pid")).unwrap()
    ));
}

#[tokio::test]
async fn losing_the_connection_stops_the_remote_process_tree() {
    let lab = Lab::new();
    let rt = lab.runtime();
    let (tx, _rx) = mpsc::channel(16);
    tokio::select! {
        _ = rt.exec(sh(STUBBORN, &CancellationToken::new()), tx) => panic!("still running"),
        _ = eventually("start", || lab.remote("pid").exists()) => {}
    }
    let pid = std::fs::read_to_string(lab.remote("pid")).unwrap();
    eventually("stop", || !is_running(&pid)).await;
}

#[tokio::test]
async fn transfers_files() {
    let lab = Lab::new();
    let rt = lab.runtime();
    rt.write_text_file("cfg/config.mk", "export A = 1\n")
        .await
        .unwrap();
    assert_eq!(
        rt.read_text_file("cfg/config.mk").await.unwrap(),
        "export A = 1\n"
    );
    assert!(matches!(
        rt.read_text_file("nope").await,
        Err(CoreError::NotFound(_))
    ));
    for path in ["../escape", "/etc/passwd", ""] {
        assert!(rt.write_text_file(path, "x").await.is_err(), "{path}");
        assert!(rt.read_text_file(path).await.is_err(), "{path}");
    }

    let binary: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(lab.remote("chip.gds"), &binary).unwrap();
    let dest = lab.0.join("local/results/chip.gds");
    rt.fetch_artifact_to_local("chip.gds", &dest).await.unwrap();
    assert!(std::fs::read(&dest).unwrap() == binary);

    // A failed download neither damages the previous copy nor leaves anything behind.
    std::fs::remove_file(lab.remote("chip.gds")).unwrap();
    assert!(rt.fetch_artifact_to_local("chip.gds", &dest).await.is_err());
    assert!(std::fs::read(&dest).unwrap() == binary);
    assert_eq!(
        std::fs::read_dir(dest.parent().unwrap()).unwrap().count(),
        1
    );
}

#[tokio::test]
async fn uploads_only_changed_sources() {
    let lab = Lab::new();
    let rt = lab.runtime();
    lab.write_local("src/a.v", "module a; endmodule");
    lab.write_local("src/b.v", "");
    let sources = ["src/a.v", "src/b.v", "/opt/pdk/cells.v"].map(String::from);
    assert_eq!(rt.sync_inputs(&sources).await.unwrap(), 2);
    assert_eq!(rt.sync_inputs(&sources).await.unwrap(), 0);
    lab.write_local("src/a.v", "module a2; endmodule");
    assert_eq!(rt.sync_inputs(&sources).await.unwrap(), 1);
    assert_eq!(
        std::fs::read_to_string(lab.remote("src/a.v")).unwrap(),
        "module a2; endmodule"
    );

    let missing = ["src/missing.v".to_string()];
    let error = rt.sync_inputs(&missing).await.unwrap_err().to_string();
    assert!(error.contains("src/missing.v"), "{error}");
}

#[tokio::test]
async fn runs_through_slurm_and_apptainer() {
    let lab = Lab::new();
    ["srun", "sinfo", "scancel", "apptainer"]
        .iter()
        .for_each(|t| lab.install(t));
    let rt = lab.runtime_with(|t| {
        t.slurm_partition = Some("eda".into());
        t.apptainer_image = Some("orfs.sif".into());
    });
    let error = rt.health_check().await.unwrap_err().to_string();
    assert!(error.contains("orfs.sif' does not exist"), "{error}");
    rt.write_text_file("orfs.sif", "").await.unwrap();
    let status = rt.health_check().await.unwrap();
    assert!(
        status.contains("Slurm partition 'eda', apptainer version 1.3.0"),
        "{status}"
    );

    let cancel = CancellationToken::new();
    let ((out, _), ()) = tokio::join!(run(&rt, sh(STUBBORN, &cancel)), async {
        eventually("start", || lab.remote("pid").exists()).await;
        cancel.cancel();
    });
    assert!(matches!(out, Err(CoreError::Cancelled)));
    let launches = lab.launches();
    let [srun, apptainer, scancel] = launches.lines().collect::<Vec<_>>()[..] else {
        panic!("{launches}");
    };
    let job = srun
        .split("--job-name=")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    assert!(
        srun.contains("--partition=eda") && srun.contains("apptainer exec"),
        "{srun}"
    );
    assert!(apptainer.contains("work/orfs.sif sh -c"), "{apptainer}");
    assert!(scancel.ends_with(&format!("--name={job}")), "{scancel}");
}

#[tokio::test]
async fn explains_what_is_wrong() {
    let lab = Lab::new();
    let error = async |edit: fn(&mut SshTarget)| {
        lab.runtime_with(edit)
            .health_check()
            .await
            .unwrap_err()
            .to_string()
    };
    let e = error(|t| t.host = "unreachable".into()).await;
    assert!(e.contains("Connection refused"), "{e}");
    let e = error(|t| t.host = "-oProxyCommand=x".into()).await;
    assert!(e.contains("invalid SSH host"), "{e}");
    let e = error(|t| t.remote_workdir = " ".into()).await;
    assert!(e.contains("working directory is not set"), "{e}");
    let e = error(|t| t.slurm_partition = Some("eda".into())).await;
    assert!(e.contains("Slurm is not usable"), "{e}");
    lab.install("sinfo");
    let e = error(|t| t.slurm_partition = Some("gpu".into())).await;
    assert!(e.contains("no partition 'gpu'"), "{e}");
    let e = error(|t| t.apptainer_image = Some("x.sif".into())).await;
    assert!(e.contains("neither apptainer nor singularity"), "{e}");
}

/// Runs the whole ORFS flow, with a stand-in for ORFS itself, on a real SSH server.
#[tokio::test]
#[ignore = "needs OPENHIGHWAY_TEST_SSH_HOST, reachable without a password, and OPENHIGHWAY_AGENT_BIN"]
async fn orfs_flow_on_a_real_server() {
    let host = std::env::var("OPENHIGHWAY_TEST_SSH_HOST").expect("OPENHIGHWAY_TEST_SSH_HOST");
    let lab = Lab::new();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/openhighway-backend-orfs/src/fixtures");
    let mut files = vec!["src/counter.v".to_string()];
    lab.write_local("src/counter.v", "module counter; endmodule");
    for name in [
        "fake-orfs/flow/Makefile",
        "fake-orfs/flow/platforms/.gitkeep",
        "5_route_drc.rpt",
        "6_final.def",
        "6_finish.rpt",
        "metadata.json",
    ] {
        let path = format!("lab/{name}");
        lab.write_local(
            &path,
            &std::fs::read_to_string(fixtures.join(name)).unwrap(),
        );
        files.push(path);
    }
    let target = ExecutionTargetConfig::SshRemote {
        host: host.clone(),
        port: 22,
        user: String::new(),
        remote_workdir: format!(".cache/openhighway-test-{}", std::process::id()),
        apptainer_image: None,
        slurm_partition: None,
    };
    let runtime = openhighway_runtime::build_runtime(&target, lab.0.join("local"), &[]);
    assert_eq!(runtime.sync_inputs(&files).await.unwrap(), files.len());

    // More sessions than sshd accepts on one shared connection by default.
    let parallel = (0..24).map(|i| {
        let runtime = &runtime;
        async move {
            let script = format!("sleep 0.5; echo {i}");
            let (out, lines) = run(&**runtime, sh(&script, &CancellationToken::new())).await;
            assert_eq!(out.unwrap().exit_code, 0);
            assert_eq!(lines[0].text, i.to_string());
        }
    });
    futures_util::future::join_all(parallel).await;

    // Dropping the local side must stop the remote side.
    let (tx, mut rx) = mpsc::channel(16);
    let script = "echo $$; trap '' TERM; while :; do sleep 0.1; done";
    let pid = tokio::select! {
        _ = runtime.exec(sh(script, &CancellationToken::new()), tx) => panic!("still running"),
        line = rx.recv() => line.unwrap().text,
    };
    let wait = format!(
        "i=0; while kill -0 {pid} && [ $i -lt 100 ]; do i=$((i+1)); sleep 0.1; done; [ $i -lt 100 ]"
    );
    let stopped = run(&*runtime, sh(&wait, &CancellationToken::new()))
        .await
        .0
        .unwrap();
    assert_eq!(stopped.exit_code, 0, "process {pid} is still running");

    let project = ProjectManifest {
        id: "remote".into(),
        name: "remote".into(),
        top_module: "counter".into(),
        pdk: "sky130hd".into(),
        backend_id: "orfs".into(),
        source_files: files[..1].to_vec(),
        sim_files: vec![],
        sim_profiles: vec![],
        config: BTreeMap::from([("flow_home".into(), "lab/fake-orfs".into())]),
        target,
        domain: DesignDomain::Digital,
        backend_configs: Default::default(),
        macros: vec![],
        floorplan: None,
        analog_setup: None,
        cosim_setup: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    let record = run_flow(&lab, project).await;
    assert!(record.succeeded);
    let layout = record.metrics.extra[LAYOUT_DOCUMENT_KEY].as_str().unwrap();
    assert!(lab.0.join("local").join(layout).is_file());
    let cleanup = sh("rm -rf \"$PWD\"", &CancellationToken::new());
    run(&*runtime, cleanup).await.0.unwrap();
}

async fn run_flow(lab: &Lab, project: ProjectManifest) -> RunRecord {
    let manager = openhighway_executor::RunManager::new(
        lab.0.join("local"),
        [Arc::new(OrfsBackend::new()) as _],
    );
    let mut events = manager.subscribe();
    manager.start_run(project, None).unwrap();
    loop {
        match events.next().await.unwrap() {
            AppEvent::LogBatch { lines, .. } => lines.iter().for_each(|l| println!("{}", l.text)),
            AppEvent::RunFinished { record } => return record,
            _ => {}
        }
    }
}

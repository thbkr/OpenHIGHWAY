//! Process-level tests. Docker behaviour is covered twice: against a scripted `docker` stand-in
//! (always), and against a real daemon (`cargo test -p openhighway-runtime -- --ignored`).

use super::*;
use openhighway_core::LogSeverity;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(crate) struct TempDir(pub(crate) PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "openhighway-runtime-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn sh(script: &str, cancel: &CancellationToken) -> ExecRequest {
    ExecRequest {
        program: "sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: ".".into(),
        env: BTreeMap::new(),
        node_id: Some("n".into()),
        plain_output: false,
        cancel: cancel.clone(),
    }
}

pub(crate) async fn run(
    rt: &dyn ExecutionRuntime,
    req: ExecRequest,
) -> (Result<ExecOutput>, Vec<LogLine>) {
    let (tx, mut rx) = mpsc::channel(1024);
    let collect = async {
        let mut lines = Vec::new();
        while let Some(l) = rx.recv().await {
            lines.push(l);
        }
        lines
    };
    tokio::join!(rt.exec(req, tx), collect)
}

/// Polls until `check` holds; panics after five seconds.
pub(crate) async fn eventually(what: &str, check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(crate) fn is_running(pid: &str) -> bool {
    // A zombie waiting to be reaped by init is not running.
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output()
        .is_ok_and(|o| {
            let stat = String::from_utf8_lossy(&o.stdout).trim().to_string();
            !stat.is_empty() && !stat.starts_with('Z')
        })
}

#[tokio::test]
async fn local_exec_streams_both_streams_and_exit_code() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    let script = "echo out; echo 'ERROR: bad' >&2; exit 3";
    let (out, lines) = run(&rt, sh(script, &CancellationToken::new())).await;
    assert_eq!(out.unwrap().exit_code, 3);
    let find = |t: &str| lines.iter().find(|l| l.text == t).unwrap();
    assert_eq!(find("out").severity, LogSeverity::Stdout);
    assert_eq!(find("ERROR: bad").severity, LogSeverity::Error);
    assert_eq!(find("out").node_id.as_deref(), Some("n"));
}

/// Tools are found where a request says, before anywhere else.
#[tokio::test]
async fn local_exec_keeps_the_path_of_the_request_first() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    let tool = "openhighway-path-probe";
    std::os::unix::fs::symlink("/bin/sh", dir.0.join(tool)).unwrap();
    let path = format!("{}:/usr/bin:/bin", dir.0.display());
    let mut req = sh("echo \"$PATH\"", &CancellationToken::new());
    req.program = tool.into();
    req.env.insert("PATH".into(), path.clone());
    let (out, lines) = run(&rt, req).await;
    assert_eq!(out.unwrap().exit_code, 0);
    let homebrew = match cfg!(target_os = "macos") {
        true => ":/opt/homebrew/bin:/usr/local/bin",
        false => "",
    };
    assert_eq!(lines[0].text, format!("{path}{homebrew}"));
}

#[tokio::test]
async fn local_exec_survives_non_utf8_output() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    // More than a pipe buffer after the bad byte: would block forever if reading stopped there.
    let script = "printf 'bad \\377 byte\\n'; yes x | head -n 100000; echo last";
    let (out, lines) = run(&rt, sh(script, &CancellationToken::new())).await;
    assert_eq!(out.unwrap().exit_code, 0);
    assert_eq!(lines.len(), 100_002);
    assert_eq!(lines.last().unwrap().text, "last");
}

#[tokio::test]
async fn local_cancel_kills_the_whole_process_tree() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    let cancel = CancellationToken::new();
    let pid_file = dir.0.join("pid");
    // The grandchild ignores SIGTERM, like a tool stuck in a long native call.
    let script = "sh -c 'trap \"\" TERM; echo $$ > pid.tmp; mv pid.tmp pid; while :; do sleep 0.1; done' & wait";
    let started = Instant::now();
    let ((out, _), ()) = tokio::join!(run(&rt, sh(script, &cancel)), async {
        eventually("grandchild start", || pid_file.exists()).await;
        cancel.cancel();
    });
    assert!(matches!(out, Err(CoreError::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    eventually("grandchild exit", || !is_running(&pid)).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn nothing_is_left_running_when_a_cancelled_exec_returns() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    let cancel = CancellationToken::new();
    // So many that the last ones still run for a moment after they were killed.
    let script = "for i in $(seq 200); do sh -c 'trap \"\" TERM; echo $$ >> pids; exec sleep 60' > /dev/null 2>&1 & done; wait";
    let pids = || std::fs::read_to_string(dir.0.join("pids")).unwrap_or_default();
    let ((out, _), ()) = tokio::join!(run(&rt, sh(script, &cancel)), async {
        eventually("start", || pids().lines().count() == 200).await;
        cancel.cancel();
    });
    assert!(matches!(out, Err(CoreError::Cancelled)));
    let pids = pids();
    // `ps` would take long enough for all of them to end.
    let is_running = |pid: &&str| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
        stat.is_ok_and(|stat| {
            !stat
                .rsplit(')')
                .next()
                .unwrap_or_default()
                .starts_with(" Z")
        })
    };
    let left = pids.lines().rev().filter(is_running).count();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn dropping_exec_kills_the_process() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    let pid_file = dir.0.join("pid");
    let (tx, _rx) = mpsc::channel(8);
    let req = sh(
        "sleep 60 & echo $! > pid.tmp; mv pid.tmp pid; wait",
        &CancellationToken::new(),
    );
    tokio::select! {
        _ = rt.exec(req, tx) => panic!("should still be running"),
        _ = eventually("start", || pid_file.exists()) => {}
    }
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    eventually("exit after drop", || !is_running(&pid)).await;
}

#[tokio::test]
async fn nothing_is_left_running_when_a_command_ends() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    // One keeps the output open, one writes elsewhere, and one does not listen.
    let script = "sleep 60 & echo $! >> pids
        sleep 60 > /dev/null 2>&1 & echo $! >> pids
        sh -c 'trap \"\" TERM; echo $$ >> pids; touch started; while :; do sleep 0.1; done' > /dev/null 2>&1 &
        while [ ! -f started ]; do sleep 0.01; done
        echo done; exit 3";
    let started = Instant::now();
    let (out, lines) = run(&rt, sh(script, &CancellationToken::new())).await;
    assert_eq!(out.unwrap().exit_code, 3);
    assert_eq!(lines.last().unwrap().text, "done");
    assert!(started.elapsed() < Duration::from_secs(30));
    let pids = std::fs::read_to_string(dir.0.join("pids")).unwrap();
    assert_eq!(pids.lines().count(), 3);
    for pid in pids.lines() {
        eventually("exit of what was left", || !is_running(pid)).await;
    }
}

#[tokio::test]
async fn output_that_comes_after_the_end_is_not_lost() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    let script = "{ sleep 0.3; echo late; } & echo early";
    let started = Instant::now();
    let (out, lines) = run(&rt, sh(script, &CancellationToken::new())).await;
    assert_eq!(out.unwrap().exit_code, 0);
    let lines: Vec<_> = lines.iter().map(|line| &*line.text).collect();
    assert_eq!(lines, ["early", "late"]);
    // It does not wait for longer than there is something to wait for.
    assert!(started.elapsed() < Duration::from_secs(4));
}

/// Links the scripted `docker` stand-in into `dir`. It is not written by the test itself: running
/// a just-written file fails with "text file busy" when another thread forks at that moment.
fn fake_docker(dir: &Path) -> PathBuf {
    let bin = dir.join("docker");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures/fake-docker.sh");
    if !bin.exists() {
        std::os::unix::fs::symlink(script, &bin).unwrap();
    }
    bin
}

fn fake_runtime(dir: &TempDir, image: &str) -> DockerRuntime {
    DockerRuntime::new(image.into(), vec![], dir.0.clone()).with_docker_bin(fake_docker(&dir.0))
}

#[tokio::test]
async fn docker_health_check_auto_detects_or_explains() {
    let dir = TempDir::new();
    let ok = fake_runtime(&dir, "").health_check().await.unwrap();
    assert!(
        ok.contains("99.0") && ok.contains("'openroad/orfs:latest'"),
        "{ok}"
    );

    let err = fake_runtime(&dir, "openroad/orfs:nope")
        .health_check()
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("docker pull openroad/orfs:nope"), "{err}");
    assert!(err.contains("hpretl/iic-osic-tools:latest"), "{err}");

    assert!(
        fake_runtime(&dir, "--privileged")
            .health_check()
            .await
            .is_err()
    );
}

#[tokio::test]
async fn docker_exec_streams_output_and_reports_start_failure() {
    let dir = TempDir::new();
    let rt = fake_runtime(&dir, "openroad/orfs:latest");
    let cancel = CancellationToken::new();
    let (out, lines) = run(&rt, sh("true", &cancel)).await;
    assert_eq!(out.unwrap().exit_code, 0);
    assert!(lines.iter().any(|l| l.text == "hello"));
    assert!(lines.iter().any(|l| l.severity == LogSeverity::Warning));

    std::fs::write(dir.0.join("exit"), "2").unwrap();
    assert_eq!(run(&rt, sh("true", &cancel)).await.0.unwrap().exit_code, 2);
    std::fs::write(dir.0.join("exit"), "125").unwrap();
    assert!(run(&rt, sh("true", &cancel)).await.0.is_err());
}

/// The virtual machine of Docker on macOS shows a file of the host as it was up to a second ago.
#[tokio::test]
async fn containers_never_get_a_file_that_was_there_before() {
    const OUTDATED: Duration = Duration::from_millis(400);
    let dir = TempDir::new();
    let runtime = |outdated| {
        let runtime = fake_runtime(&dir, "openroad/orfs:latest");
        Arc::new(runtime.with_outdated_files(outdated))
    };
    let (rt, cancel) = (runtime(OUTDATED), CancellationToken::new());
    let took = |rt: Arc<DockerRuntime>, cancel: CancellationToken| async move {
        let started = Instant::now();
        let (out, _) = run(&*rt, sh("true", &cancel)).await;
        (out.map(|out| out.exit_code), started.elapsed())
    };
    let inode = || {
        let metadata = dir.0.join("work/config.mk").metadata().unwrap();
        std::os::unix::fs::MetadataExt::ino(&metadata)
    };

    rt.write_text_file("work/config.mk", "a = 1\n")
        .await
        .unwrap();
    let old = std::fs::File::open(dir.0.join("work/config.mk")).unwrap();
    let first = inode();
    let new_file = took(rt.clone(), cancel.clone()).await;
    rt.write_text_file("work/config.mk", "a = 1\nb = 2\n")
        .await
        .unwrap();
    assert_ne!(inode(), first, "it was changed in place");
    assert_eq!(old.metadata().unwrap().len(), 6);
    // Also for a runtime that did not write it.
    let replaced = took(runtime(OUTDATED), cancel.clone()).await;
    let settled = took(rt.clone(), cancel.clone()).await;
    assert!(matches!(new_file.0, Ok(0)) && matches!(replaced.0, Ok(0)));
    let least = OUTDATED - Duration::from_millis(50);
    assert!(replaced.1 >= least, "{replaced:?}");
    assert!(settled.1 < OUTDATED, "{settled:?}");

    // Nobody has to wait for that after cancelling.
    files_changed(&dir.0);
    let started = Instant::now();
    let patient = runtime(Duration::from_secs(60));
    let ((out, _), ()) = tokio::join!(took(patient, cancel.clone()), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    assert!(matches!(out, Err(CoreError::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[tokio::test]
async fn docker_cancel_stops_the_container() {
    let dir = TempDir::new();
    std::fs::write(dir.0.join("block"), "").unwrap();
    let rt = fake_runtime(&dir, "openroad/orfs:latest");
    let cancel = CancellationToken::new();
    let ((out, _), ()) = tokio::join!(run(&rt, sh("true", &cancel)), async {
        eventually("container start", || dir.0.join("started").exists()).await;
        cancel.cancel();
    });
    assert!(matches!(out, Err(CoreError::Cancelled)));
    let calls = std::fs::read_to_string(dir.0.join("calls")).unwrap();
    let run_line = calls.lines().find(|l| l.starts_with("run ")).unwrap();
    let name = run_line.split("--name ").nth(1).unwrap();
    let name = name.split(' ').next().unwrap();
    assert!(calls.contains(&format!("stop -t 5 {name}")), "{calls}");
}

#[tokio::test]
async fn containers_of_dead_applications_are_removed() {
    let dir = TempDir::new();
    let docker = fake_docker(&dir.0);
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let mut sleeper = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let (alive, host) = (sleeper.id(), &*orphans::HOST);
    let containers = format!(
        "openhighway-{dead}-1a-0\t{host}\nopenhighway-{dead}-1a-1\t\nopenhighway-{dead}-1a-2\t{host}\n\
         openhighway-{dead}-1a-3\tanother computer\nopenhighway-{alive}-1a-0\t{host}\nopenhighway-ui\t\n"
    );
    std::fs::write(dir.0.join("containers"), containers).unwrap();
    std::fs::write(dir.0.join("vanished"), format!("openhighway-{dead}-1a-2\n")).unwrap();
    let removed = orphans::remove_orphans(&docker, Duration::ZERO).await;
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    assert_eq!(removed.unwrap(), 2);
    let calls = std::fs::read_to_string(dir.0.join("calls")).unwrap();
    let removals: Vec<&str> = calls.lines().filter(|l| l.starts_with("rm ")).collect();
    let expected = [0, 1, 2].map(|n| format!("rm -f -v openhighway-{dead}-1a-{n}"));
    assert_eq!(removals, expected);

    // Without Docker, there is nothing to remove.
    let missing = orphans::remove_orphans(&dir.0.join("none"), Duration::ZERO).await;
    assert!(missing.is_err());
}

#[tokio::test]
async fn containers_that_are_just_being_removed_are_no_orphans() {
    let dir = TempDir::new();
    let docker = fake_docker(&dir.0);
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let (ending, killed) = (
        format!("openhighway-{dead}-1a-0\t\n"),
        format!("openhighway-{dead}-1b-0\t\n"),
    );
    let calls = |start: &str| {
        let calls = std::fs::read_to_string(dir.0.join("calls")).unwrap();
        let calls = calls.lines().filter(|call| call.starts_with(start));
        calls.map(String::from).collect::<Vec<_>>()
    };
    // The process has ended while Docker was asked, or without waiting for the removal.
    for grace in [Duration::ZERO, Duration::from_secs(20)] {
        std::fs::write(dir.0.join("containers"), &ending).unwrap();
        std::fs::write(dir.0.join("containers.next"), "").unwrap();
        let removed = orphans::remove_orphans(&docker, grace).await;
        assert_eq!(removed.unwrap(), 0);
        assert!(calls("rm ").is_empty());
    }
    // Others are left behind for good. One that has just been started has a name that was not there before.
    std::fs::write(dir.0.join("containers"), format!("{ending}{killed}")).unwrap();
    let next = format!("{killed}openhighway-{dead}-1c-0\t\n");
    std::fs::write(dir.0.join("containers.next"), next).unwrap();
    let start = Instant::now();
    let grace = Duration::from_millis(400);
    let removed = orphans::remove_orphans(&docker, grace).await;
    assert_eq!(removed.unwrap(), 1);
    assert!(start.elapsed() >= grace);
    assert_eq!(calls("rm "), [format!("rm -f -v openhighway-{dead}-1b-0")]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_stopped_docker_is_explained_wherever_a_tool_needs_it() {
    let dir = TempDir::new();
    let docker = |message: &str| {
        std::fs::write(dir.0.join("problem"), message).unwrap();
        fake_runtime(&dir, "auto")
    };
    let (hint, command) = start_docker();
    let stopped = docker("Cannot connect to the Docker daemon at unix:///x.sock.");
    for problem in [
        stopped.image().await.map(String::from),
        stopped.health_check().await,
        stopped.installed_images(&[]).await.map(|_| String::new()),
    ] {
        let problem = problem.unwrap_err().to_string();
        assert!(problem.contains("Cannot connect"), "{problem}");
        assert_eq!(problem.matches(hint).count(), 1, "{problem}");
        assert!(problem.ends_with(command), "{problem}");
    }
    // The Environment Doctor shows both in fields of their own.
    let problem = stopped.server_version().await.unwrap_err().to_string();
    assert!(!problem.contains(hint), "{problem}");

    let missing = fake_runtime(&dir, "auto").with_docker_bin(dir.0.join("no-docker"));
    let problem = missing.image().await.unwrap_err().to_string();
    assert!(problem.ends_with(command), "{problem}");
    let other = docker("Error response from daemon: toomanyrequests");
    let problem = other.image().await.unwrap_err().to_string();
    assert!(!problem.contains(hint), "{problem}");
}

/// Needs a Docker daemon and `docker pull busybox`.
#[tokio::test]
#[ignore = "requires a running Docker daemon with busybox:latest"]
async fn real_docker_bind_mount_and_cancel() {
    let dir = TempDir::new();
    // Each command gets a container of its own. For the others, see `warm::tests`.
    let rt = DockerRuntime::new("busybox:latest".into(), vec![], dir.0.clone())
        .with_docker_bin("docker".into());
    rt.health_check().await.unwrap();
    rt.write_text_file("in.txt", "from-host").await.unwrap();

    let cancel = CancellationToken::new();
    let (out, lines) = run(
        &rt,
        sh("cat in.txt; echo from-container > out.txt; exit 7", &cancel),
    )
    .await;
    assert_eq!(out.unwrap().exit_code, 7);
    assert_eq!(lines[0].text, "from-host");
    assert_eq!(
        rt.read_text_file("out.txt").await.unwrap(),
        "from-container\n"
    );

    let ((out, _), ()) = tokio::join!(
        run(&rt, sh("touch up; while :; do sleep 1; done", &cancel)),
        async {
            eventually("container start", || dir.0.join("up").exists()).await;
            cancel.cancel();
        }
    );
    assert!(matches!(out, Err(CoreError::Cancelled)));
    let mount = format!("volume={}", dir.0.display());
    eventually("container removal", || {
        std::process::Command::new("docker")
            .args(["ps", "-aq", "--filter", &mount])
            .output()
            .is_ok_and(|o| o.status.success() && o.stdout.is_empty())
    })
    .await;
}

#[tokio::test]
async fn plain_output_tells_where_lines_were_printed() {
    let dir = TempDir::new();
    let rt = LocalRuntime::new(dir.0.clone());
    let script = "echo 'ERROR: a'; echo 'WARNING: b' >&2";
    let severities = async |plain_output| {
        let request = ExecRequest {
            plain_output,
            ..sh(script, &CancellationToken::new())
        };
        let (_, mut lines) = run(&rt, request).await;
        lines.sort_by_key(|line| line.text.clone());
        lines.iter().map(|line| line.severity).collect::<Vec<_>>()
    };
    let (by_source, by_text) = (severities(true).await, severities(false).await);
    assert_eq!(by_source, [LogSeverity::Stdout, LogSeverity::Stderr]);
    assert_eq!(by_text, [LogSeverity::Error, LogSeverity::Warning]);
}

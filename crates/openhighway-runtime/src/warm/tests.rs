//! Against a scripted `docker` whose containers are processes of this computer, and against a real
//! daemon (`cargo test -p openhighway-runtime -- --ignored warm`).

use super::*;
use crate::DockerRuntime;
use crate::tests::{TempDir, eventually, is_running, run, sh};
use openhighway_core::LogLine;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

/// A workspace with its own `docker`.
struct Lab {
    dir: TempDir,
    warm: Arc<WarmContainers>,
}

impl Lab {
    fn new() -> Self {
        Self::with_idle_timeout(IDLE_TIMEOUT)
    }

    fn with_idle_timeout(timeout: Duration) -> Self {
        let dir = TempDir::new();
        let docker = dir.0.join("docker");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures/fake-warm-docker.sh");
        std::os::unix::fs::symlink(script, &docker).unwrap();
        let warm = WarmContainers::new(docker, timeout);
        Self { dir, warm }
    }

    fn runtime(&self, mounts: &[&str]) -> DockerRuntime {
        let mounts = mounts.iter().map(|mount| mount.to_string()).collect();
        self.runtime_of("lab/tools", mounts)
    }

    fn runtime_of(&self, image: &str, mounts: Vec<String>) -> DockerRuntime {
        DockerRuntime::new(image.into(), mounts, self.dir.0.clone())
            .with_docker_bin(self.dir.0.join("docker"))
            .with_warm_containers(Arc::clone(&self.warm))
    }

    /// Runs a command of a runtime that exists only for it, like those of the application.
    async fn sh(&self, script: &str) -> (Result<ExecOutput>, Vec<String>) {
        sh_in(&self.runtime(&[]), script).await
    }

    fn calls(&self, start: &str) -> Vec<String> {
        let calls = std::fs::read_to_string(self.dir.0.join("calls")).unwrap_or_default();
        let calls = calls.lines().filter(|call| call.starts_with(start));
        calls.map(|call| call.trim_end().to_string()).collect()
    }

    /// Those that exist, whether or not they are known to be there.
    fn containers(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.dir.0).unwrap();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        names
            .filter_map(|name| name.strip_prefix("container-").map(String::from))
            .collect()
    }

    fn has(&self, file: &str) -> bool {
        self.dir.0.join(file).exists()
    }

    fn write(&self, file: &str, content: &str) {
        std::fs::write(self.dir.0.join(file), content).unwrap();
    }

    /// The process that a command has written into a file.
    async fn pid(&self, file: &str) -> String {
        let read = || std::fs::read_to_string(self.dir.0.join(file)).unwrap_or_default();
        eventually(file, || read().ends_with('\n')).await;
        read().trim().into()
    }
}

async fn sh_in(rt: &DockerRuntime, script: &str) -> (Result<ExecOutput>, Vec<String>) {
    let (output, lines) = run(rt, sh(script, &CancellationToken::new())).await;
    (output, texts(lines))
}

fn texts(lines: Vec<LogLine>) -> Vec<String> {
    lines.into_iter().map(|line| line.text).collect()
}

#[tokio::test]
async fn commands_share_a_container() {
    let lab = Lab::new();
    let (output, lines) = lab.sh("echo one; exit 3").await;
    assert_eq!(output.unwrap().exit_code, 3);
    assert_eq!(lines, ["one"]);

    std::fs::create_dir(lab.dir.0.join("sub")).unwrap();
    let mut req = sh("pwd; echo \"$A $HOME\"", &CancellationToken::new());
    req.cwd = "./sub".into();
    req.env.insert("A".into(), "it's  \"$HOME\"".into());
    req.env.insert("HOME".into(), "/home/x".into());
    let (output, lines) = run(&lab.runtime(&[]), req).await;
    assert_eq!(output.unwrap().exit_code, 0);
    let sub = lab.dir.0.join("sub").canonicalize().unwrap();
    assert_eq!(
        texts(lines),
        [sub.to_str().unwrap(), "it's  \"$HOME\" /home/x"]
    );

    let starts = lab.calls("run ");
    let [start] = &starts[..] else {
        panic!("{starts:?}")
    };
    let options = "run -d --rm --init --pull=never --name openhighway-";
    assert!(start.starts_with(options), "{start}");
    let mount = format!("-v {}:/workspace -w /workspace ", lab.dir.0.display());
    assert!(start.contains(&mount), "{start}");
    assert!(start.contains(" --label openhighway.warm=1 "), "{start}");
    assert!(
        start.contains("--entrypoint sh lab/tools -c sleep infinity"),
        "{start}"
    );
    assert_eq!(lab.containers().len(), 1);
}

#[tokio::test]
async fn commands_that_start_together_wait_for_the_same_container() {
    let lab = Lab::new();
    lab.write("slow", "");
    let outputs = tokio::join!(lab.sh("exit 1"), lab.sh("exit 2"), lab.sh("exit 3"));
    let codes = [outputs.0, outputs.1, outputs.2].map(|(output, _)| output.unwrap().exit_code);
    assert_eq!(codes, [1, 2, 3]);
    assert_eq!(lab.calls("run ").len(), 1);
}

#[tokio::test]
async fn temporary_files_of_a_command_end_with_it() {
    let lab = Lab::new();
    let script = "touch \"$TMPDIR/x\"; echo \"$TMPDIR\"; ls -a /tmp | grep \"${TMPDIR#/tmp/}\"";
    let ((_, first), (_, second)) = tokio::join!(lab.sh(script), lab.sh(script));
    assert_ne!(first[0], second[0]);
    for lines in [first, second] {
        assert!(lines[0].starts_with("/tmp/openhighway-"), "{lines:?}");
        assert_eq!(lines.len(), 3, "{lines:?}");
        for name in &lines[1..] {
            assert!(!Path::new("/tmp").join(name).exists(), "{name}");
        }
    }
    let mut req = sh("echo \"$TMPDIR\"", &CancellationToken::new());
    req.env.insert("TMPDIR".into(), "/var/tmp".into());
    let (_, lines) = run(&lab.runtime(&[]), req).await;
    assert_eq!(texts(lines), ["/var/tmp"]);
}

/// In a container of its own, a command takes everything with it. Children that are left would keep the
/// output open as well, so that the command never seemed to end.
#[tokio::test]
async fn children_that_a_command_leaves_behind_are_stopped() {
    let lab = Lab::new();
    let start = Instant::now();
    let script = "sleep 60 & echo $! > child\n\
                  setsid sh -c 'echo $$ > session; exec sleep 60' &\n\
                  env -i sleep 60 & echo $! > no-variables\n\
                  while [ ! -s session ]; do sleep 0.01; done; exit 4";
    let (output, _) = lab.sh(script).await;
    assert_eq!(output.unwrap().exit_code, 4);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    for file in ["child", "session", "no-variables"] {
        assert!(!is_running(&lab.pid(file).await), "{file}");
    }
}

#[tokio::test]
async fn cancelling_stops_the_process_tree_of_that_command_only() {
    let lab = Lab::new();
    let other_runtime = lab.runtime(&[]);
    let other = "echo $$ > other; while [ ! -f done ]; do sleep 0.02; done; echo alive; exit 5";
    let tree = "echo $$ > shell; sleep 60 & echo $! > child\n\
                setsid sh -c 'echo $$ > session; exec sleep 60' &\n\
                env -i sleep 60 & echo $! > no-variables\n\
                echo \"$TMPDIR\" > scratch; wait";
    let cancel = CancellationToken::new();
    let runtime = lab.runtime(&[]);
    let cancelled = async {
        lab.pid("other").await;
        let (output, ()) = tokio::join!(run(&runtime, sh(tree, &cancel)), async {
            lab.pid("scratch").await;
            lab.pid("session").await;
            cancel.cancel();
        });
        assert!(matches!(output.0, Err(CoreError::Cancelled)));
        // Nothing is left as soon as it returns.
        for file in ["shell", "child", "session", "no-variables"] {
            assert!(!is_running(&lab.pid(file).await), "{file}");
        }
        assert!(!Path::new(&lab.pid("scratch").await).exists());
        assert!(is_running(&lab.pid("other").await));
        lab.write("done", "");
    };
    let ((output, lines), ()) = tokio::join!(sh_in(&other_runtime, other), cancelled);
    assert_eq!(output.unwrap().exit_code, 5);
    assert_eq!(lines, ["alive"]);

    // The container goes on for others.
    assert_eq!(lab.sh("exit 6").await.0.unwrap().exit_code, 6);
    assert_eq!(lab.calls("run ").len(), 1);
    assert_eq!(lab.calls("rm "), Vec::<String>::new());
}

#[tokio::test]
async fn commands_that_ignore_the_signal_are_killed() {
    let lab = Lab::new();
    let script = "trap '' TERM; echo $$ > shell; while :; do sleep 0.1; done";
    let cancel = CancellationToken::new();
    let runtime = lab.runtime(&[]);
    let start = Instant::now();
    let ((output, _), ()) = tokio::join!(run(&runtime, sh(script, &cancel)), async {
        lab.pid("shell").await;
        cancel.cancel();
    });
    assert!(matches!(output, Err(CoreError::Cancelled)));
    assert!(!is_running(&lab.pid("shell").await));
    assert!(
        start.elapsed() < TERMINATE_GRACE * 2,
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn a_command_can_be_cancelled_while_its_container_starts() {
    let lab = Lab::new();
    lab.write("slow", "");
    let runtime = lab.runtime(&[]);
    let cancel = CancellationToken::new();
    let start = Instant::now();
    let ((output, _), ()) = tokio::join!(run(&runtime, sh("touch ran", &cancel)), async {
        eventually("start", || !lab.calls("run ").is_empty()).await;
        cancel.cancel();
    });
    assert!(matches!(output, Err(CoreError::Cancelled)));
    assert!(
        start.elapsed() < Duration::from_millis(900),
        "{:?}",
        start.elapsed()
    );
    // The next one gets that container.
    assert_eq!(lab.sh("exit 2").await.0.unwrap().exit_code, 2);
    assert_eq!(lab.calls("run ").len(), 1);
    assert!(!lab.has("ran"));
}

/// The client may be killed before the command has begun, but Docker starts it nevertheless.
#[tokio::test]
async fn a_command_does_not_begin_after_it_was_stopped() {
    let lab = Lab::new();
    assert_eq!(lab.sh("exit 0").await.0.unwrap().exit_code, 0);
    let containers = lab.containers();
    let docker_bin = lab.dir.0.join("docker");
    let id = command_id();
    let stop = stop_args(&containers[0], &id, "5");
    docker(&docker_bin, &stop).await.unwrap();
    let late = ["exec", &containers[0], "sh", "-c", &RUN, "sh", &id, "0"];
    let late = [&late[..], &["touch", "ran"]].concat();
    assert!(docker(&docker_bin, &late).await.is_err());
    assert!(!lab.has("ran"));
}

#[tokio::test]
async fn dropping_exec_stops_the_command() {
    let lab = Lab::new();
    let runtime = lab.runtime(&[]);
    let script = "echo $$ > shell; sleep 60 & echo $! > child; wait";
    tokio::select! {
        _ = run(&runtime, sh(script, &CancellationToken::new())) => panic!("not dropped"),
        _ = lab.pid("child") => {}
    }
    for file in ["shell", "child"] {
        let pid = lab.pid(file).await;
        eventually(file, || !is_running(&pid)).await;
    }
    assert_eq!(lab.sh("exit 2").await.0.unwrap().exit_code, 2);
    assert_eq!(lab.calls("run ").len(), 1);
}

#[tokio::test]
async fn containers_that_have_ended_are_replaced() {
    let lab = Lab::new();
    assert_eq!(lab.sh("exit 2").await.0.unwrap().exit_code, 2);
    let first = lab.containers();
    std::fs::remove_file(lab.dir.0.join(format!("container-{}", first[0]))).unwrap();
    assert_eq!(lab.sh("exit 3").await.0.unwrap().exit_code, 3);
    let second = lab.containers();
    assert_ne!(first, second);

    // Nor can commands run in one that was paused.
    lab.write(&format!("container-{}", second[0]), "paused");
    assert_eq!(lab.sh("exit 4").await.0.unwrap().exit_code, 4);
    assert_eq!(lab.calls("run ").len(), 3);
    eventually("removal", || lab.containers().len() == 1).await;

    // While a command runs: it may have done something already, so that is up to the caller.
    let container = lab.containers().remove(0);
    let docker_bin = lab.dir.0.join("docker");
    let ((output, _), ()) = tokio::join!(lab.sh("echo $$ > shell; sleep 60"), async {
        lab.pid("shell").await;
        docker(&docker_bin, &["rm", "-f", "-v", &container])
            .await
            .unwrap();
    });
    let error = output.unwrap_err().to_string();
    assert!(error.contains("container"), "{error}");
    assert_eq!(lab.sh("exit 5").await.0.unwrap().exit_code, 5);
}

#[tokio::test]
async fn idle_containers_are_removed() {
    let lab = Lab::with_idle_timeout(Duration::from_millis(300));
    // Not while a command runs, however long that takes.
    assert_eq!(lab.sh("sleep 1; exit 2").await.0.unwrap().exit_code, 2);
    let containers = lab.containers();
    assert_eq!(containers.len(), 1);
    eventually("removal", || lab.containers().is_empty()).await;
    assert_eq!(
        lab.calls("rm "),
        [format!("rm -f -v {}", containers[0]).as_str()]
    );
    // Then it begins again.
    assert_eq!(lab.sh("exit 3").await.0.unwrap().exit_code, 3);
    assert_eq!(lab.calls("run ").len(), 2);
    eventually("removal", || lab.containers().is_empty()).await;
}

#[tokio::test]
async fn containers_end_with_their_last_owner() {
    let Lab { dir, warm } = Lab::new();
    let runtime = DockerRuntime::new("lab/tools".into(), vec![], dir.0.clone())
        .with_docker_bin(dir.0.join("docker"))
        .with_warm_containers(warm);
    assert_eq!(sh_in(&runtime, "exit 2").await.0.unwrap().exit_code, 2);
    let is_there = || {
        let mut files = std::fs::read_dir(&dir.0).unwrap();
        files.any(|file| {
            let name = file.unwrap().file_name();
            name.to_string_lossy().starts_with("container-")
        })
    };
    assert!(is_there());
    drop(runtime);
    eventually("removal", || !is_there()).await;
}

#[tokio::test]
async fn shutdown_removes_everything_and_waits_for_it() {
    let lab = Lab::new();
    let idle = lab.runtime(&["/pdk:/pdk:ro"]);
    assert_eq!(sh_in(&idle, "exit 0").await.0.unwrap().exit_code, 0);
    let starting = lab.runtime(&["/other:/other"]);
    let ((output, _), (late, lines), ()) = tokio::join!(
        lab.sh("echo $$ > shell; sleep 60"),
        async {
            lab.pid("shell").await;
            lab.write("slow", "");
            sh_in(&starting, "exit 7").await
        },
        async {
            eventually("third start", || lab.calls("run -d").len() == 3).await;
            lab.warm.shutdown().await;
            assert_eq!(lab.containers(), Vec::<String>::new());
            assert!(!is_running(&lab.pid("shell").await));
        }
    );
    assert!(output.is_err());
    // From then on, commands get containers that end with them.
    assert_eq!(late.unwrap().exit_code, 0);
    assert_eq!(lines, ["cold"]);
    assert_eq!(lab.sh("exit 8").await.1, ["cold"]);
    assert_eq!(lab.calls("run -d").len(), 3);
}

#[tokio::test]
async fn shutdown_waits_for_containers_that_are_removed_in_the_background() {
    let lab = Lab::new();
    assert_eq!(lab.sh("exit 0").await.0.unwrap().exit_code, 0);
    lab.write("slow-removal", "");
    let Lab { dir, warm } = lab;
    let lab = Lab {
        warm: WarmContainers::new(dir.0.join("docker"), IDLE_TIMEOUT),
        dir,
    };
    // The end of the last owner cannot wait for Docker, but the end of the application does.
    drop(warm);
    assert_eq!(lab.containers().len(), 1);
    lab.warm.shutdown().await;
    assert!(lab.containers().is_empty());
}

#[tokio::test]
async fn only_commands_with_the_same_image_and_mounts_share_a_container() {
    let lab = Lab::new();
    let run = async |rt: DockerRuntime| assert!(sh_in(&rt, "exit 0").await.0.is_ok());
    run(lab.runtime(&["/b:/b", "/a:/a:ro"])).await;
    run(lab.runtime(&[" /a:/a:ro", "/b:/b", "/b:/b", ""])).await;
    let starts = lab.calls("run ");
    assert_eq!(starts.len(), 1);
    assert!(starts[0].contains(" -v /a:/a:ro -v /b:/b "), "{starts:?}");
    run(lab.runtime(&["/a:/a", "/b:/b"])).await;
    run(lab.runtime(&[])).await;
    // Only another name for the image. Which one is found first can change.
    run(lab.runtime_of("mirror/lab/tools", vec![])).await;
    assert_eq!(lab.calls("run ").len(), 3);
    // An image of another family, which needs other variables.
    run(lab.runtime_of("lab/iic-osic-tools", vec![])).await;
    assert_eq!(lab.calls("run ").len(), 4);
    assert_eq!(lab.containers().len(), 4);

    lab.write("image", r#"{"Id": "sha256:2", "Config": {}}"#);
    run(lab.runtime_of("lab/other", vec![])).await;
    assert_eq!(lab.calls("run ").len(), 5);
    // Another image was pulled under this name: nobody needs the old one any more.
    lab.write("image", r#"{"Id": "sha256:3", "Config": {}}"#);
    run(lab.runtime_of("lab/other", vec![])).await;
    assert_eq!(lab.calls("run ").len(), 6);
    eventually("removal", || lab.containers().len() == 5).await;
}

/// The container would go on with the directory that was deleted.
#[tokio::test]
async fn a_replaced_directory_gets_a_new_container() {
    let lab = Lab::new();
    let pdk = TempDir::new();
    let mount = format!("{}:/pdk", pdk.0.display());
    let run = async || assert!(sh_in(&lab.runtime(&[&mount]), "exit 0").await.0.is_ok());
    run().await;
    // It stays for a moment, so that the new one cannot get its number.
    let old = pdk.0.with_extension("old");
    std::fs::rename(&pdk.0, &old).unwrap();
    std::fs::create_dir(&pdk.0).unwrap();
    run().await;
    run().await;
    std::fs::remove_dir(old).unwrap();
    assert_eq!(lab.calls("run ").len(), 2);
    eventually("removal", || lab.containers().len() == 1).await;
}

#[tokio::test]
async fn images_without_a_shell_get_a_container_for_every_command() {
    let lab = Lab::new();
    lab.write("refuse", "");
    for _ in 0..3 {
        let (output, lines) = lab.sh("exit 2").await;
        assert_eq!(output.unwrap().exit_code, 0);
        assert_eq!(lines, ["cold"]);
    }
    // It is not tried again and again.
    assert_eq!(lab.calls("run -d").len(), 1);
    assert_eq!(lab.calls("run --rm").len(), 3);
}

#[tokio::test]
async fn commands_go_through_the_entrypoint_of_the_image() {
    let lab = Lab::new();
    // Like that of `docker run`, it gets the options and the command.
    let entrypoint = r#"["sh", "-c", "[ $1 = --skip ] && shift; ENTRY=1 exec \"$@\"", "sh"]"#;
    let config = format!(r#"{{"Id": "sha256:1", "Config": {{"Entrypoint": {entrypoint}}}}}"#);
    lab.write("image", &config);
    let iic = "hpretl/iic-osic-tools:latest";
    let (other, iic) = (lab.runtime(&[]), lab.runtime_of(iic, vec![]));
    let script = "echo \"$ENTRY\"; [ ! -e /proc/$$/fd/9 ] || echo open; exit 3";
    let outputs = tokio::join!(
        sh_in(&other, script),
        sh_in(&iic, script),
        sh_in(&iic, script)
    );
    for (output, lines) in [outputs.0, outputs.1, outputs.2] {
        assert_eq!(output.unwrap().exit_code, 3);
        assert_eq!(lines, ["1"]);
    }
}

/// The containers of this process, as `docker ps` lists them.
fn real_containers(filter: &str) -> Vec<String> {
    let name = format!("name=openhighway-{}-", std::process::id());
    let args = ["ps", "-aq", "--filter", &name, "--filter", filter];
    let output = std::process::Command::new("docker").args(args).output();
    let output = String::from_utf8(output.unwrap().stdout).unwrap();
    output.lines().map(String::from).collect()
}

/// Needs a Docker daemon and `docker pull busybox`.
#[tokio::test]
#[ignore = "requires a running Docker daemon with busybox:latest"]
async fn real_warm_containers_run_stop_and_end() {
    let dir = TempDir::new();
    let label = format!("volume={}", dir.0.display());
    let warm = WarmContainers::new("docker".into(), IDLE_TIMEOUT);
    let runtime = |image: &str| {
        DockerRuntime::new(image.into(), vec![], dir.0.clone())
            .with_warm_containers(Arc::clone(&warm))
    };
    let rt = runtime("busybox:latest");
    std::fs::write(dir.0.join("in.txt"), "from-host\n").unwrap();
    let script = "cat in.txt; echo x > out.txt; id -u; echo \"$HOME\"; sleep 60 & exit 7";
    let (output, lines) = sh_in(&rt, script).await;
    assert_eq!(output.unwrap().exit_code, 7);
    use std::os::unix::fs::MetadataExt;
    let user = std::fs::metadata(dir.0.join("out.txt")).unwrap().uid();
    assert_eq!(lines, ["from-host", &user.to_string(), "/tmp"]);
    let first = real_containers(&label);
    assert_eq!(first.len(), 1);

    // What runs in the container, without its first processes and `ps` itself.
    let processes = async || {
        let ps = ["exec", &first[0], "ps", "-o", "args"];
        let listing = docker(Path::new("docker"), &ps).await.unwrap();
        let lines = listing.lines().filter(|line| line.contains("sleep 6"));
        lines.map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(processes().await, Vec::<String>::new());

    // Cancels one of two commands.
    let cancel = CancellationToken::new();
    let tree = "sleep 61 & setsid sleep 62 & env -i sleep 63 & \
                (trap '' TERM; while :; do sleep 6.4; done) & touch up; wait";
    let other = "while [ ! -e done ]; do sleep 0.1; done; exit 5";
    let ((other, _), (cancelled, _), ()) =
        tokio::join!(sh_in(&rt, other), run(&rt, sh(tree, &cancel)), async {
            eventually("command", || dir.0.join("up").exists()).await;
            assert!(processes().await.len() >= 4);
            cancel.cancel();
            let start = Instant::now();
            while !processes().await.is_empty() {
                assert!(start.elapsed() < TERMINATE_GRACE * 2);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            std::fs::write(dir.0.join("done"), "").unwrap();
        });
    assert!(matches!(cancelled, Err(CoreError::Cancelled)));
    assert_eq!(other.unwrap().exit_code, 5);
    assert_eq!(real_containers(&label), first);

    // Someone else removes the container.
    let remove = ["rm", "-f", &first[0]];
    docker(Path::new("docker"), &remove).await.unwrap();
    assert_eq!(sh_in(&rt, "exit 3").await.0.unwrap().exit_code, 3);
    let second = real_containers(&label);
    assert!(second.len() == 1 && second != first);

    warm.shutdown().await;
    assert_eq!(real_containers(&label), Vec::<String>::new());
}

/// Needs a Docker daemon and `docker pull hpretl/iic-osic-tools`. Its entrypoint sets variables, and
/// must not be run by several commands at once.
#[tokio::test]
#[ignore = "requires a running Docker daemon with hpretl/iic-osic-tools:latest"]
async fn real_warm_commands_have_the_same_variables() {
    let dir = TempDir::new();
    let image = "hpretl/iic-osic-tools:latest";
    let runtime = || DockerRuntime::new(image.into(), vec![], dir.0.clone());
    let warm = WarmContainers::new("docker".into(), IDLE_TIMEOUT);
    let shared = runtime().with_warm_containers(Arc::clone(&warm));
    let own = runtime().with_docker_bin("docker".into());

    let variables = async |rt: &DockerRuntime| {
        let mut req = sh("env | sort", &CancellationToken::new());
        req.env.insert("PDK".into(), "ihp-sg13g2".into());
        let (output, lines) = run(rt, req).await;
        assert_eq!(output.unwrap().exit_code, 0);
        let mut lines = texts(lines);
        // The prompt is only for people, and Bash drops it in scripts.
        let differs = [
            "PS1=",
            "HOSTNAME=",
            "TMPDIR=",
            "OPENHIGHWAY_EXEC=",
            "OLDPWD=",
            "SHLVL=",
            "_=",
        ];
        lines.retain(|line| !differs.iter().any(|name| line.starts_with(name)));
        lines
    };
    let start = Instant::now();
    let expected = variables(&own).await;
    let own_time = start.elapsed();
    assert!(expected.iter().any(|line| line.starts_with("PDK_ROOT=")));
    assert_eq!(variables(&shared).await, expected);
    let start = Instant::now();
    assert_eq!(variables(&shared).await, expected);
    println!("own container {own_time:?}, shared {:?}", start.elapsed());

    let commands: Vec<_> = (0..12)
        .map(|n| {
            let rt = runtime().with_warm_containers(Arc::clone(&warm));
            let script =
                format!("getent passwd $(id -u) >/dev/null && magic --version && exit {n}");
            tokio::spawn(async move { sh_in(&rt, &script).await })
        })
        .collect();
    for (n, command) in commands.into_iter().enumerate() {
        let (output, lines) = command.await.unwrap();
        assert_eq!(output.unwrap().exit_code, n as i32, "{lines:?}");
        assert_eq!(lines.len(), 1, "{lines:?}");
    }
    warm.shutdown().await;
}

#[test]
fn paths_in_mounts_are_told_from_volumes() {
    let path = |mount| host_path(mount).map(|path| path.to_str().unwrap());
    assert_eq!(path("/pdk:/pdk:ro"), Some("/pdk"));
    assert_eq!(path("pdk:/pdk"), None);
    assert_eq!(path("/pdk"), None);
    assert_eq!(path(""), None);
}

#[test]
fn the_variable_turns_it_off() {
    for (value, expected) in [("", false), ("0", false), ("1", true), ("true", true)] {
        assert_eq!(is_set(OsStr::new(value)), expected, "{value}");
    }
}

/// Windows allows 32,767 characters for a command with all of its arguments.
#[test]
fn scripts_are_short() {
    for script in [&*RUN, &*STOP] {
        assert!(script.len() < 2500, "{} characters", script.len());
        assert!(!script.contains("# ") && !script.contains('\r'), "{script}");
    }
}

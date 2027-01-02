use async_trait::async_trait;
use openhighway_core::LogSeverity;
use openhighway_runtime::{DockerRuntime, LocalRuntime};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::manager::{lock, new_id};
use crate::script::Script;

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("openhighway-{}", new_id("scripts")));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn scripts(&self) -> Vec<String> {
        let entries = self.0.join(SCRIPTS_DIR).read_dir();
        let names = entries.into_iter().flatten().flatten();
        names
            .map(|e| e.file_name().into_string().unwrap())
            .collect()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs commands on this computer, and remembers them together with the script as it was then.
struct Recorder {
    local: LocalRuntime,
    root: PathBuf,
    is_remote: bool,
    commands: Mutex<Vec<(String, String)>>,
}

impl Recorder {
    fn new(directory: &Directory, is_remote: bool) -> Self {
        Self {
            local: LocalRuntime::new(directory.0.clone()),
            root: directory.0.clone(),
            is_remote,
            commands: Mutex::default(),
        }
    }
}

#[async_trait]
impl ExecutionRuntime for Recorder {
    fn kind_name(&self) -> &'static str {
        "recorder"
    }
    fn local_root(&self) -> Option<&Path> {
        (!self.is_remote).then_some(&*self.root)
    }
    async fn health_check(&self) -> Result<String> {
        self.local.health_check().await
    }
    async fn exec(&self, req: ExecRequest, log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
        let env = req
            .env
            .iter()
            .map(|(name, value)| format!("{name}={value}"));
        let words = std::iter::once(req.program.clone())
            .chain(req.args.iter().cloned())
            .chain(env);
        let line = words.collect::<Vec<_>>().join(" ");
        let script = req.args.last().map(|path| self.root.join(path));
        let script = script.and_then(|path| std::fs::read_to_string(path).ok());
        lock(&self.commands).push((line, script.unwrap_or_default()));
        self.local.exec(req, log_tx).await
    }
    async fn write_text_file(&self, path: &str, content: &str) -> Result<()> {
        self.local.write_text_file(path, content).await
    }
    async fn read_text_file(&self, path: &str) -> Result<String> {
        self.local.read_text_file(path).await
    }
    async fn fetch_artifact_to_local(&self, path: &str, dest: &Path) -> Result<()> {
        self.local.fetch_artifact_to_local(path, dest).await
    }
}

/// More than 100 KB, as if it was checked out on Windows.
fn long_code() -> String {
    let comment = "# nothing to see here, but it has to get to the shell nevertheless\r\n";
    let code = "say \"count:$#\"\r\nsay \"second:$2\"\r\nsay \"variable:$VALUE\"\r\necho out\r\necho err >&2\r\nexit 7\r\n";
    comment.repeat(100 * 1024 / comment.len() + 1) + code
}

fn long_script(code: &str) -> Script<'_> {
    let mut args = vec!["first".into(), "it's $HOME `x`\n\"two\"".into()];
    args.extend((0..400).map(|i| format!("rtl/subsystem_{i}/some_module_of_the_design_{i}.sv")));
    Script {
        code,
        args,
        env: BTreeMap::from([("VALUE".into(), "a 'b' $c".into())]),
        timeout: Duration::from_secs(60),
    }
}

#[tokio::test]
async fn long_scripts_have_a_short_command_line() {
    for is_remote in [false, true] {
        let directory = Directory::new();
        let runtime = Recorder::new(&directory, is_remote);
        let code = long_code();
        assert!(code.len() > 100 * 1024);
        let script = long_script(&code);
        let cancel = CancellationToken::new();
        let finished = script.run(&runtime, "/opt/tools", &cancel).await.unwrap();
        assert_eq!(finished.exit_code, 7);
        assert_eq!(finished.value("count"), Some("402"));
        assert_eq!(finished.value("second"), Some("it's $HOME `x`"));
        assert_eq!(finished.value("variable"), Some("a 'b' $c"));
        assert!(finished.output.contains("out") && finished.output.contains("err"));

        let commands = lock(&runtime.commands);
        let [(line, content)] = &commands[..] else {
            panic!("{} commands", commands.len());
        };
        assert!(line.starts_with("sh .openhighway-work/.scripts/"), "{line}");
        assert!(line.len() < 500, "{} characters: {line}", line.len());
        assert!(content.len() > 100 * 1024);
        assert!(!content.contains('\r'));
        assert_eq!(directory.scripts(), Vec::<String>::new());
    }
}

/// The command line of `docker run` is what overflows on Windows.
#[tokio::test]
async fn containers_get_long_scripts_through_the_workspace() {
    let directory = Directory::new();
    let docker = directory.0.join("docker");
    let root = directory.0.display();
    let fake = format!(
        "#!/bin/sh\ncase $1 in run) ;; *) echo ok; exit 0 ;; esac\nprintf '%s' \"$*\" > '{root}/line'\n\
         while [ \"$1\" != sh ]; do shift; done\ncd '{root}' && cp \"$2\" copy && exec \"$@\"\n"
    );
    std::fs::write(&docker, fake).unwrap();
    std::fs::set_permissions(&docker, PermissionsExt::from_mode(0o755)).unwrap();
    let runtime = DockerRuntime::new("lab/tools".into(), vec![], directory.0.clone());
    let runtime = runtime.with_docker_bin(docker);
    let code = long_code();
    let script = long_script(&code);
    let finished = script.run(&runtime, "", &CancellationToken::new()).await;
    assert_eq!(finished.unwrap().value("count"), Some("402"));
    let line = std::fs::read_to_string(directory.0.join("line")).unwrap();
    assert!(line.len() < 1000, "{} characters: {line}", line.len());
    let copy = std::fs::read(directory.0.join("copy")).unwrap();
    assert!(copy.len() > 100 * 1024 && !copy.contains(&b'\r'));
    assert_eq!(directory.scripts(), Vec::<String>::new());
}

#[tokio::test]
async fn scripts_that_are_stopped_are_deleted() {
    let directory = Directory::new();
    let started = directory.0.join("started");
    let script = || Script {
        code: ": > started\nsleep 60\n",
        args: vec![],
        env: BTreeMap::new(),
        timeout: Duration::from_secs(60),
    };
    let wait = async || {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        std::fs::remove_file(&started).unwrap();
    };
    let runtime = LocalRuntime::new(directory.0.clone());

    // Cancelled
    let cancel = CancellationToken::new();
    let (result, ()) = tokio::join!(script().run(&runtime, "", &cancel), async {
        wait().await;
        assert_eq!(directory.scripts().len(), 1);
        cancel.cancel();
    });
    assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
    assert_eq!(directory.scripts(), Vec::<String>::new());

    // Dropped
    let cancel = CancellationToken::new();
    tokio::select! {
        result = script().run(&runtime, "", &cancel) => panic!("{result:?}"),
        () = async {
            wait().await;
            assert_eq!(directory.scripts().len(), 1);
        } => {}
    }
    assert_eq!(directory.scripts(), Vec::<String>::new());

    // Cancelled before it began
    cancel.cancel();
    let result = script().run(&runtime, "", &cancel).await;
    assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
    assert!(!started.exists());
}

#[tokio::test]
async fn other_commands_stay_as_they_are_unless_they_are_long() {
    let directory = Directory::new();
    let runtime = Recorder::new(&directory, false);
    std::fs::write(directory.0.join("a.txt"), "x\n- u1 \n- it's \n").unwrap();
    for count in [2, 2000] {
        let mut args = vec!["-F".to_string()];
        args.extend((0..count).flat_map(|i| ["-e".to_string(), format!("- u{i} ")]));
        args.extend(["-e".into(), "- it's ".into(), "--".into(), "a.txt".into()]);
        let request = ExecRequest {
            program: "grep".into(),
            args,
            cwd: ".".into(),
            env: BTreeMap::new(),
            node_id: None,
            plain_output: true,
            cancel: CancellationToken::new(),
        };
        let (tx, mut rx) = mpsc::channel(16);
        assert_eq!(exec(&runtime, request, tx).await.unwrap().exit_code, 0);
        let mut lines = Vec::new();
        while let Some(line) = rx.recv().await {
            assert_eq!(line.severity, LogSeverity::Stdout);
            lines.push(line.text.trim_end().to_string());
        }
        assert_eq!(lines, ["- u1", "- it's"]);
    }
    let commands = lock(&runtime.commands);
    assert!(commands[0].0.starts_with("grep -F "));
    assert!(commands[1].0.starts_with("sh ") && commands[1].0.len() < 500);
}

#[test]
fn scripts_of_dead_processes_are_deleted() {
    let directory = Directory::new();
    let dir = directory.0.join(SCRIPTS_DIR);
    assert_eq!(remove_stale_scripts(&directory.0), 0);
    std::fs::create_dir_all(&dir).unwrap();
    let own = ProcessTag::current().to_string();
    let host = own.split('-').next().unwrap();
    let own = format!("{own}-1.sh");
    let dead = format!("{host}-{}-1-1.sh", i32::MAX);
    let elsewhere = "0123456789abcdef-1-1-1.sh";
    let old = "0123456789abcdef-1-1-2.sh";
    for name in [&own, &dead, elsewhere, old] {
        std::fs::write(dir.join(name), "").unwrap();
    }
    let long_ago = SystemTime::now() - MAX_AGE * 2;
    let file = std::fs::File::options().write(true).open(dir.join(old));
    file.unwrap().set_modified(long_ago).unwrap();
    assert_eq!(remove_stale_scripts(&directory.0), 2);
    let mut left = directory.scripts();
    left.sort();
    let mut expected = vec![own.clone(), elsewhere.to_string()];
    expected.sort();
    assert_eq!(left, expected);

    for name in left {
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    assert_eq!(remove_stale_scripts(&directory.0), 0);
    assert!(dir.is_dir());
}

/// Containers may not see a directory that has just taken the place of another one.
#[tokio::test]
async fn the_directory_outlives_the_scripts() {
    let directory = Directory::new();
    let dir = directory.0.join(SCRIPTS_DIR);
    let runtime = LocalRuntime::new(directory.0.clone());
    for _ in 0..3 {
        let script = Script {
            code: "say \"file:$0\"\n",
            args: vec![],
            env: BTreeMap::new(),
            timeout: Duration::from_secs(60),
        };
        let finished = script.run(&runtime, "", &CancellationToken::new()).await;
        let finished = finished.unwrap();
        let file = finished.value("file").unwrap();
        assert!(file.starts_with(SCRIPTS_DIR), "{file}");
        // Only the file is gone.
        assert_eq!(directory.scripts(), Vec::<String>::new());
        assert!(dir.is_dir());
        // Every start of the application does this, and so does deleting the results of a project.
        assert_eq!(remove_stale_scripts(&directory.0), 0);
        assert!(dir.is_dir());
    }
}

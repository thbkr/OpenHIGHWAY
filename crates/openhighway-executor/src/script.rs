//! Runs shell scripts that use tools of the execution target, and finds a target that has them.

use openhighway_core::{CoreError, ExecutionTargetConfig, LogLine, LogSeverity, Result};
use openhighway_runtime::{DockerImageFamily, ExecRequest, ExecutionRuntime};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::live_log::{LiveLog, Output};
use crate::manager::new_id;
use crate::script_file;

/// Images with simulators, linters, and tools for signoff. `openroad/orfs` has none of them.
pub(crate) const IMAGES: &[DockerImageFamily] = &[DockerImageFamily::IicOsicTools];

/// First lines of every script. `SCRIPT_TOOLS` is the tool location of the target, which may be empty,
/// and `SCRIPT_MARK` goes in front of lines that are not output of the tools. Whatever containers and login
/// scripts print comes before `begin`. Images have variables of their own, such as `TOOLS`, which
/// must not be replaced.
const START: &str = r#"
if [ -n "$SCRIPT_TOOLS" ]; then PATH="$SCRIPT_TOOLS:$SCRIPT_TOOLS/bin:$PATH"; export PATH; fi
has() { command -v "$1" >/dev/null 2>&1; }
say() { printf '%s%s\n' "$SCRIPT_MARK" "$1"; }
say begin
say begin >&2
"#;

/// Exit code of scripts if there is no such tool.
pub(crate) const TOOL_MISSING: i32 = 93;

/// Name of marked lines that tell what a script does next. They are only shown.
const STEP: &str = "step";
/// Lines are shown together, since every batch is an event for all clients.
const LOG_INTERVAL: Duration = Duration::from_millis(100);
/// Tools that print nothing for so long get a line that says that they still run.
const QUIET: Duration = Duration::from_secs(30);

/// Where the output of a script is shown while it runs.
pub(crate) struct Progress<'a> {
    pub(crate) log: &'a mut LiveLog,
    /// Lines that nobody needs to see.
    pub(crate) is_noise: fn(&str) -> bool,
}

/// Where the tools of [`IMAGES`] may be, most likely first: the image of the flow may lack them, but
/// another one that is installed may have them.
pub(crate) fn targets(target: &ExecutionTargetConfig) -> Vec<ExecutionTargetConfig> {
    let mut targets = vec![target.clone()];
    if let ExecutionTargetConfig::Docker { image, mounts } = target {
        let other = ExecutionTargetConfig::Docker {
            image: "auto".into(),
            mounts: mounts.clone(),
        };
        match DockerImageFamily::of(image) {
            _ if ["", "auto"].contains(&image.trim()) => {}
            DockerImageFamily::Orfs => targets.insert(0, other),
            _ => targets.push(other),
        }
    }
    targets
}

pub(crate) fn tool_root(target: &ExecutionTargetConfig) -> &str {
    match target {
        ExecutionTargetConfig::Local { tool_root } => tool_root.as_deref().unwrap_or("").trim(),
        _ => "",
    }
}

/// A script that ended.
#[derive(Debug, Default)]
pub(crate) struct Finished {
    pub(crate) exit_code: i32,
    /// Everything that was printed, except for marked lines.
    pub(crate) output: String,
    marked: Vec<(String, String)>,
}

impl Finished {
    /// A script that gave these values.
    #[cfg(test)]
    pub(crate) fn of(marked: &[(&str, &str)]) -> Self {
        let marked = marked.iter();
        let marked = marked.map(|(name, value)| (name.to_string(), value.to_string()));
        Self {
            marked: marked.collect(),
            ..Self::default()
        }
    }

    /// The value that the script gave for a name.
    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        let mut marked = self.marked.iter();
        marked.find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// All values that the script gave for a name.
    pub(crate) fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        let marked = self.marked.iter().filter(move |(n, _)| n == name);
        marked.map(|(_, value)| value.as_str())
    }

    /// The last line that is not empty, which tells most about a failure.
    pub(crate) fn last_line(&self) -> &str {
        let mut lines = self.output.lines().rev().map(str::trim);
        lines.find(|line| !line.is_empty()).unwrap_or("no output")
    }
}

pub(crate) struct Script<'a> {
    pub(crate) code: &'a str,
    pub(crate) args: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) timeout: Duration,
}

impl Script<'_> {
    /// Runs it in the workspace of the target. Dropping the future stops it.
    pub(crate) async fn run(
        self,
        runtime: &dyn ExecutionRuntime,
        tool_root: &str,
        cancel: &CancellationToken,
    ) -> Result<Finished> {
        self.execute(runtime, tool_root, cancel, None).await
    }

    /// Like [`Self::run`], and shows the output meanwhile.
    pub(crate) async fn run_with_progress(
        self,
        runtime: &dyn ExecutionRuntime,
        tool_root: &str,
        cancel: &CancellationToken,
        progress: Progress<'_>,
    ) -> Result<Finished> {
        self.execute(runtime, tool_root, cancel, Some(progress))
            .await
    }

    async fn execute(
        self,
        runtime: &dyn ExecutionRuntime,
        tool_root: &str,
        cancel: &CancellationToken,
        mut progress: Option<Progress<'_>>,
    ) -> Result<Finished> {
        // Unknown to the tools, which may print anything.
        let mark = format!("openhighway-{}:", new_id("mark"));
        let mut env = self.env;
        env.insert("SCRIPT_TOOLS".into(), tool_root.into());
        env.insert("SCRIPT_MARK".into(), mark.clone());
        let fixed = ["-c".into(), format!("{START}{}", self.code), "sh".into()];
        let request = ExecRequest {
            program: "sh".into(),
            args: fixed.into_iter().chain(self.args).collect(),
            cwd: ".".into(),
            env,
            node_id: None,
            plain_output: true,
            cancel: cancel.clone(),
        };
        let (tx, mut rx) = mpsc::channel::<LogLine>(1024);
        let collect = async {
            let mut finished = Finished::default();
            let (mut output, mut before) = (Output::default(), String::new());
            let mut began = [false; 2];
            let mut batch = Vec::new();
            let start = Instant::now();
            loop {
                match tokio::time::timeout(QUIET, rx.recv_many(&mut batch, 1024)).await {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(_) => {
                        if let Some(progress) = &mut progress {
                            let text =
                                format!("... still running ({} s)", start.elapsed().as_secs());
                            progress.log.add(vec![(LogSeverity::Info, text)]).await;
                        }
                        continue;
                    }
                }
                let mut shown = Vec::new();
                for line in batch.drain(..) {
                    let stream = usize::from(line.severity == LogSeverity::Stderr);
                    let (text, marked) = match line.text.split_once(&mark) {
                        Some((text, marked)) => (text, Some(marked)),
                        None => (line.text.as_str(), None),
                    };
                    if began[stream] {
                        if marked.is_none() || !text.is_empty() {
                            output.add(text);
                            shown.push((line.severity, text.to_string()));
                        }
                    } else if !text.trim().is_empty() {
                        before = text.into();
                    }
                    match marked.map(|marked| marked.split_once(':').unwrap_or((marked, ""))) {
                        None => {}
                        Some(("begin", _)) => began[stream] = true,
                        Some((STEP, value)) => shown.push((LogSeverity::Info, value.into())),
                        Some((name, value)) => finished.marked.push((name.into(), value.into())),
                    }
                }
                if let Some(Progress { log, is_noise }) = &mut progress {
                    shown.retain(|(_, text)| !text.trim().is_empty() && !is_noise(text));
                    log.add(shown).await;
                    tokio::time::sleep(LOG_INTERVAL).await;
                }
            }
            finished.output = output.text();
            (finished, began[0], before)
        };
        let run = async { tokio::join!(script_file::exec(runtime, request, tx), collect) };
        let Ok((exit, (mut finished, began, before))) =
            tokio::time::timeout(self.timeout, run).await
        else {
            let time = match self.timeout.as_secs() {
                seconds if seconds < 120 => format!("{seconds} seconds"),
                seconds => format!("{} minutes", seconds / 60),
            };
            return Err(CoreError::Runtime(format!("stopped after {time}")));
        };
        finished.exit_code = exit?.exit_code;
        if !began {
            return Err(CoreError::Runtime(format!(
                "the tools could not be started (exit code {}): {before}",
                finished.exit_code
            )));
        }
        Ok(finished)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_with_the_tools_go_first() {
        let images = |image: &str| -> Vec<String> {
            let target = ExecutionTargetConfig::Docker {
                image: image.into(),
                mounts: vec!["a:b".into()],
            };
            let targets = targets(&target).into_iter();
            let images = targets.map(|target| match target {
                ExecutionTargetConfig::Docker { image, mounts } => {
                    assert_eq!(mounts, ["a:b"]);
                    image
                }
                _ => panic!("{target:?}"),
            });
            images.collect()
        };
        assert_eq!(
            images("openroad/orfs:latest"),
            ["auto", "openroad/orfs:latest"]
        );
        assert_eq!(images("lab/tools"), ["lab/tools", "auto"]);
        assert_eq!(images("auto"), ["auto"]);
        assert_eq!(
            targets(&ExecutionTargetConfig::Local { tool_root: None }).len(),
            1
        );
    }
}

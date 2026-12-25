//! Environment Doctor: finds out what is missing on an execution target before a flow needs it.

use openhighway_core::{
    CoreError, DiagnosticSeverity, DoctorCheck, DoctorReport, DoctorStatus, ExecutionTargetConfig,
    LogLine, LogSeverity, PreflightIssue, QuickFix, QuickFixAction, Result,
};
use openhighway_diagnostics::explain_ssh;
use openhighway_runtime::{
    DockerImageFamily, DockerRuntime, ExecRequest, ExecutionRuntime, build_runtime,
};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::script::tool_root;
use crate::script_file;
use crate::{ExecutableBackend, ToolCheck};

/// Enough to start a container and ask a few tools for their version. A job scheduler may keep
/// commands waiting for longer.
const TIMEOUT: Duration = Duration::from_secs(120);
/// The tools as a whole, if they could not be checked.
const TOOLS: &str = "tools";
/// Marks our lines among whatever containers and login scripts print.
const MARKER: &str = "openhighway-check:";

pub(crate) async fn examine(
    target: &ExecutionTargetConfig,
    workspace_root: PathBuf,
    backends: &[&dyn ExecutableBackend],
    tool_location: Option<&str>,
) -> DoctorReport {
    // Without a selected backend, images of all kinds are welcome.
    let images = match backends {
        [backend] => backend.docker_images(),
        _ => DockerImageFamily::EDA,
    };
    let runtime = build_runtime(target, workspace_root.clone(), images);
    let mut checks = match target {
        ExecutionTargetConfig::Docker { image, mounts } => {
            let docker = DockerRuntime::new(image.clone(), mounts.clone(), workspace_root)
                .with_auto_images(images);
            let mut checks = check_docker(&docker, image, images).await;
            let is_reachable = checks
                .iter()
                .any(|c| c.id == DAEMON && c.status == DoctorStatus::Ok);
            if is_reachable && matches!(backends, [backend] if backend.info().id == "orfs") {
                checks.push(check_simulator_image(&docker).await);
            }
            checks
        }
        _ => vec![check_connection(target, &*runtime).await],
    };
    let mut ready = checks.iter().all(|c| c.status != DoctorStatus::Error);
    if ready {
        let tool_root = tool_location.unwrap_or(tool_root(target)).trim();
        match find_tools(&*runtime, tool_root, backends).await {
            Ok((tools, complete)) => {
                checks.extend(tools);
                ready = complete;
            }
            Err(e) => {
                let mut check = failure(TOOLS, "EDA Tools", &e);
                if matches!(target, ExecutionTargetConfig::Local { .. }) && cfg!(windows) {
                    check.hint = Some(
                        "Flows need a POSIX shell. Use Docker, or run OpenHIGHWAY inside WSL."
                            .into(),
                    );
                }
                checks.push(check);
                ready = false;
            }
        }
    }
    DoctorReport {
        target_kind: runtime.kind_name().into(),
        checks,
        ready,
    }
}

/// The errors of a report as problems of a project that would run there.
pub(crate) fn issues(
    report: DoctorReport,
    target: &ExecutionTargetConfig,
    backend: &dyn ExecutableBackend,
) -> Vec<PreflightIssue> {
    let is_error = |check: &DoctorCheck| check.status == DoctorStatus::Error;
    let errors = report.checks.into_iter().filter(is_error);
    let tools: Vec<&str> = backend.tool_checks().iter().map(|tool| tool.id).collect();
    let issue = |check: DoctorCheck| {
        let is_tool = tools.contains(&check.id.as_str()) || check.id == TOOLS;
        let (code, title) = match is_tool {
            true => ("missing_tool", "is missing on the execution target"),
            false => ("target_not_ready", "is not ready"),
        };
        let sentence = |text: &str| match text.trim().trim_end_matches('.') {
            "" => String::new(),
            text => format!("{text}."),
        };
        let hint = check.hint.as_deref().map(sentence).unwrap_or_default();
        let detail = format!("{} {hint}", sentence(&check.detail));
        // The images have all tools.
        let switch = match is_tool {
            true => use_docker(target, backend.docker_images()),
            false => None,
        };
        let command = check.command_hint.map(|command| QuickFix {
            id: "run_setup_command".into(),
            label: "Copy the command".into(),
            description: "For a terminal on the computer that lacks it.".into(),
            action: QuickFixAction::RunCommandHint { command },
        });
        PreflightIssue {
            severity: DiagnosticSeverity::Error,
            code: code.into(),
            title: format!("{} {title}", check.label),
            detail: detail.trim().into(),
            quick_fix: switch.or(command),
        }
    };
    errors.map(issue).collect()
}

/// What to tell if the target needs too long for a check before a run.
pub(crate) fn no_answer(waited: Duration) -> PreflightIssue {
    PreflightIssue {
        severity: DiagnosticSeverity::Warning,
        code: "target_not_checked".into(),
        title: "Execution target did not answer in time".into(),
        detail: format!(
            "It is not known whether the tools are there, because the target did not answer within {} seconds. It may be busy.",
            waited.as_secs()
        ),
        quick_fix: None,
    }
}

/// None if the project runs in such an image already.
fn use_docker(target: &ExecutionTargetConfig, images: &[DockerImageFamily]) -> Option<QuickFix> {
    let family = images.first()?;
    let mounts = match target {
        ExecutionTargetConfig::Docker { image, .. }
            if ["", "auto"].contains(&image.trim())
                || images.contains(&DockerImageFamily::of(image)) =>
        {
            return None;
        }
        ExecutionTargetConfig::Docker { mounts, .. } => mounts.clone(),
        _ => vec![],
    };
    let image = family.default_image();
    Some(QuickFix {
        id: "use_docker".into(),
        label: format!("Run in Docker ({image})"),
        description: "The image contains the tools and the PDKs.".into(),
        action: QuickFixAction::SwitchTarget {
            target: ExecutionTargetConfig::Docker {
                image: image.into(),
                mounts,
            },
        },
    })
}

fn success(id: &str, label: &str, detail: impl Into<String>) -> DoctorCheck {
    DoctorCheck {
        id: id.into(),
        label: label.into(),
        status: DoctorStatus::Ok,
        detail: detail.into(),
        hint: None,
        command_hint: None,
    }
}

fn failure(id: &str, label: &str, error: &CoreError) -> DoctorCheck {
    // The kind of error adds nothing next to a failed check, and may even be nested.
    let detail = error.to_string().replace("runtime execution error: ", "");
    DoctorCheck {
        status: DoctorStatus::Error,
        ..success(id, label, detail)
    }
}

/// Something that cannot be there, or cannot be checked, because of another problem. That one is reported
/// already, and is what has to be solved.
fn skipped(id: &str, label: &str, cause: &str) -> DoctorCheck {
    DoctorCheck {
        status: DoctorStatus::Warning,
        ..success(
            id,
            label,
            format!("Not checked, because it needs '{cause}', which is not ready"),
        )
    }
}

const DAEMON: &str = "docker_daemon";

/// Starts Docker if it is installed.
const START_DOCKER: &str = if cfg!(target_os = "macos") {
    "open -a Docker"
} else if cfg!(windows) {
    "docker desktop start"
} else {
    "sudo systemctl start docker"
};

/// The images of ORFS have no simulators. Whoever only wants a layout does not need any.
async fn check_simulator_image(docker: &DockerRuntime) -> DoctorCheck {
    const ID: &str = "docker_sim_image";
    const LABEL: &str = "RTL Simulator Image (optional)";
    let family = DockerImageFamily::IicOsicTools;
    let found = docker.installed_images(&[family]).await;
    match found.map(|images| images.into_iter().next()) {
        Ok(Some(image)) => success(
            ID,
            LABEL,
            format!("{image} has Icarus Verilog, Verilator, LibreLane, and ngspice"),
        ),
        missing => DoctorCheck {
            status: DoctorStatus::Warning,
            hint: Some(
                "Download it once if you want to simulate. It takes several gigabytes.".into(),
            ),
            command_hint: Some(format!("docker pull {}", family.default_image())),
            ..success(
                ID,
                LABEL,
                match missing {
                    Err(e) => format!("The images cannot be listed: {e}"),
                    Ok(_) => format!(
                        "openroad/orfs handles synthesis and place & route. Run RTL Sim, LibreLane and SPICE need {}",
                        family.default_image()
                    ),
                },
            )
        },
    }
}

async fn check_docker(
    docker: &DockerRuntime,
    image: &str,
    families: &[DockerImageFamily],
) -> Vec<DoctorCheck> {
    const IMAGE: &str = "docker_image";
    let mut checks = match docker.server_version().await {
        Ok(version) => vec![success(
            DAEMON,
            "Docker Engine",
            format!("Version {version}"),
        )],
        Err(e) => {
            let mut check = failure(DAEMON, "Docker Engine", &e);
            check.hint = Some(
                "Install Docker (https://docs.docker.com/get-started/get-docker/), start it, and make sure that your user may access it."
                    .into(),
            );
            check.command_hint = Some(START_DOCKER.into());
            let image = skipped(IMAGE, "Docker Image", &check.label);
            return vec![check, image];
        }
    };
    checks.push(match docker.image().await {
        Ok(found) => success(IMAGE, "Docker Image", found),
        Err(e) => {
            let wanted = match image.trim() {
                "" | "auto" => families.first().map_or("", |f| f.default_image()),
                image => image,
            };
            let mut check = failure(IMAGE, "Docker Image", &e);
            check.hint = Some(
                "Download the image once. EDA images take several gigabytes, so this is never done automatically."
                    .into(),
            );
            check.command_hint = is_plain(wanted).then(|| format!("docker pull {wanted}"));
            check
        }
    });
    if checks.iter().all(|c| c.status == DoctorStatus::Ok) {
        checks.push(match docker.health_check().await {
            Ok(_) => success("workspace", "Workspace", "Mounted into the container"),
            Err(e) => failure("workspace", "Workspace", &e),
        });
    }
    checks
}

/// Local workspace or SSH server.
async fn check_connection(
    target: &ExecutionTargetConfig,
    runtime: &dyn ExecutionRuntime,
) -> DoctorCheck {
    let (id, label) = match target {
        ExecutionTargetConfig::SshRemote { .. } => ("ssh_connection", "SSH Connection & Agent"),
        _ => ("workspace", "Workspace"),
    };
    let status = tokio::time::timeout(TIMEOUT, runtime.health_check()).await;
    let error = match status {
        Ok(Ok(detail)) => return success(id, label, detail),
        Ok(Err(e)) => e,
        Err(_) => timed_out(),
    };
    let mut check = failure(id, label, &error);
    if let ExecutionTargetConfig::SshRemote {
        host, port, user, ..
    } = target
    {
        if let Some(problem) = explain_ssh(target, &error.to_string()) {
            check.hint = Some(problem.summary);
            check.command_hint = problem.command.map(|(_, command)| command);
            return check;
        }
        check.hint = Some(
            "Log in once in a terminal to accept the host key. Logging in must work without a password: use a key that is in the SSH agent or has no passphrase."
                .into(),
        );
        let destination = match user.trim() {
            "" => host.trim().to_string(),
            user => format!("{user}@{}", host.trim()),
        };
        check.command_hint =
            is_plain(&destination).then(|| format!("ssh -p {port} {destination} true"));
    }
    check
}

/// Whether a value can be pasted into a terminal as part of a command.
fn is_plain(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@.:/_-".contains(c))
}

fn timed_out() -> CoreError {
    CoreError::Runtime(format!("no answer within {} seconds", TIMEOUT.as_secs()))
}

/// Looks for the tools of the backends. Also tells if one of the backends has all it requires.
async fn find_tools(
    runtime: &dyn ExecutionRuntime,
    tool_root: &str,
    backends: &[&dyn ExecutableBackend],
) -> Result<(Vec<DoctorCheck>, bool)> {
    let wanted: Vec<Vec<ToolCheck>> = backends.iter().map(|b| b.tool_checks()).collect();
    let mut unique: Vec<&ToolCheck> = Vec::new();
    for tool in wanted.iter().flatten() {
        if !unique.iter().any(|t| t.id == tool.id) {
            unique.push(tool);
        }
    }
    let found = run_checks(runtime, tool_root, &unique).await?;

    let is_found = |tool: &ToolCheck| found.get(tool.id).is_some_and(|(ok, _)| *ok);
    let is_complete =
        |tools: &Vec<ToolCheck>| tools.iter().filter(|t| t.required).all(|t| is_found(t));
    let checks = unique.iter().map(|tool| {
        let detail = found.get(tool.id).map(|(_, detail)| detail.trim());
        let detail = detail.map(|d| d.strip_prefix("[ERROR] ").unwrap_or(d));
        let detail = detail.filter(|d| !d.is_empty());
        if is_found(tool) {
            return success(tool.id, tool.label, detail.unwrap_or("Found"));
        }
        let whole = tool
            .part_of
            .and_then(|id| unique.iter().find(|t| t.id == id));
        if let Some(whole) = whole.filter(|whole| !is_found(whole)) {
            return skipped(tool.id, tool.label, whole.label);
        }
        DoctorCheck {
            // Among several backends, nobody needs the tools of all.
            status: if tool.required && backends.len() == 1 {
                DoctorStatus::Error
            } else {
                DoctorStatus::Warning
            },
            hint: Some(tool.hint.into()),
            command_hint: tool.command_hint.map(String::from),
            ..success(tool.id, tool.label, detail.unwrap_or("Not found"))
        }
    });
    Ok((checks.collect(), wanted.iter().any(is_complete)))
}

/// Runs all checks in one command: starting a container for each would take long. Returns whether
/// they succeeded and what they printed.
async fn run_checks(
    runtime: &dyn ExecutionRuntime,
    tool_root: &str,
    tools: &[&ToolCheck],
) -> Result<HashMap<String, (bool, String)>> {
    let mut script = String::new();
    for ToolCheck { id, script: s, .. } in tools {
        // Command substitution is a subshell: `exit` and variables stay inside.
        script += &format!(
            "out=$( {{ {s}\n}} 2>&1 </dev/null ); ok=$?\nprintf '{MARKER}{id}:%s:%s\\n' \"$ok\" \"$(printf '%s' \"$out\" | grep '[^[:space:]]' | tail -n 1)\"\n"
        );
    }
    let cancel = CancellationToken::new();
    let request = ExecRequest {
        program: "sh".into(),
        args: ["-c", &script, "openhighway-doctor", tool_root]
            .map(String::from)
            .to_vec(),
        cwd: ".".into(),
        env: BTreeMap::new(),
        node_id: None,
        plain_output: false,
        cancel: cancel.clone(),
    };
    let (tx, mut rx) = mpsc::channel::<LogLine>(256);
    let collect = async {
        let (mut results, mut last_error) = (HashMap::new(), String::new());
        while let Some(line) = rx.recv().await {
            let text = line.text.trim();
            if let Some((_, result)) = text.split_once(MARKER) {
                let mut parts = result.splitn(3, ':');
                if let (Some(id), Some(status)) = (parts.next(), parts.next()) {
                    let detail = parts.next().unwrap_or_default().to_string();
                    results.insert(id.to_string(), (status == "0", detail));
                }
            } else if line.severity != LogSeverity::Stdout && !text.is_empty() {
                last_error = text.to_string();
            }
        }
        (results, last_error)
    };
    let expire = async {
        tokio::time::sleep(TIMEOUT).await;
        cancel.cancel();
        // The command below ends now, and with it everything.
        std::future::pending::<()>().await
    };
    let (output, (results, last_error)) = tokio::select! {
        done = async { tokio::join!(script_file::exec(runtime, request, tx), collect) } => done,
        _ = expire => unreachable!("waits forever"),
    };
    match output {
        Err(CoreError::Cancelled) => Err(timed_out()),
        Err(e) if last_error.is_empty() => Err(e),
        Err(e) => Err(CoreError::Runtime(format!("{e}: {last_error}"))),
        Ok(output) if results.is_empty() && !tools.is_empty() => Err(CoreError::Runtime(format!(
            "the tools could not be checked (exit code {}): {last_error}",
            output.exit_code
        ))),
        Ok(_) => Ok(results),
    }
}

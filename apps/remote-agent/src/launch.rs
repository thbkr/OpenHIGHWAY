//! Wraps commands in `srun` and/or `apptainer exec`, as requested by the project.

use openhighway_core::{CoreError, Result};
use openhighway_runtime::agent_protocol::{ExecCommand, LaunchOptions};
use openhighway_runtime::hide_console_window;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::process::Command;

const HELPER_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(crate) struct Wrapped {
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
    /// Unique job name, for [`cancel_job`].
    pub(crate) slurm_job: Option<String>,
}

/// Builds `[srun ...] [apptainer exec ...] program args`.
pub(crate) fn wrap(command: &ExecCommand, workdir: &Path) -> Result<Wrapped> {
    let launch = &command.launch;
    let mut line = Vec::new();
    let mut env = command.env.clone();
    let slurm_job = launch.slurm_partition.as_ref().map(|_| job_name());

    if let (Some(partition), Some(job)) = (&launch.slurm_partition, &slurm_job) {
        // One task: srun would otherwise start a copy per CPU if the user's environment asks for
        // several. CPUs, memory and time limit follow the user's `SRUN_*`/`SLURM_*` settings.
        line.extend([
            "srun".into(),
            format!("--partition={partition}"),
            "--ntasks=1".into(),
            format!("--job-name={job}"),
            "--unbuffered".into(),
        ]);
    }
    if let Some(image) = &launch.apptainer_image {
        let workdir = workdir.to_str().filter(|d| !d.contains([':', ',']));
        let workdir = workdir.ok_or_else(|| {
            CoreError::Config(
                "the working directory cannot be mounted: ':' or ',' in its path".into(),
            )
        })?;
        let cwd = Path::new(workdir).join(&command.cwd);
        line.extend([
            // On a cluster it may be installed on the compute nodes only.
            container_tool().unwrap_or("apptainer").into(),
            "exec".into(),
            format!("--bind={workdir}"),
            format!("--pwd={}", cwd.display()),
            image_reference(image, Path::new(workdir))?,
        ]);
        // Inside the container these win over variables that the image defines, unlike `--env`
        // without interpreting the values.
        for (key, value) in &command.env {
            for prefix in ["APPTAINERENV_", "SINGULARITYENV_"] {
                env.insert(format!("{prefix}{key}"), value.clone());
            }
        }
    }
    line.push(command.program.clone());
    line.extend(command.args.iter().cloned());
    Ok(Wrapped {
        program: line.remove(0),
        args: line,
        env,
        slurm_job,
    })
}

/// Verifies that commands can be launched this way. Returns a description of it.
pub(crate) async fn check(launch: &LaunchOptions, workdir: &Path) -> Result<String> {
    let mut parts = Vec::new();
    if let Some(partition) = &launch.slurm_partition {
        let args = [
            "-h".into(),
            "-o".into(),
            "%P".into(),
            format!("--partition={partition}"),
        ];
        let found = output_of("sinfo", &args)
            .await
            .map_err(|e| CoreError::Config(format!("Slurm is not usable: {e}")))?;
        if found.is_empty() {
            return Err(CoreError::Config(format!(
                "Slurm has no partition '{partition}'"
            )));
        }
        parts.push(format!("Slurm partition '{partition}'"));
    }
    if let Some(image) = &launch.apptainer_image {
        match container_tool() {
            Some(tool) => parts.push(output_of(tool, &["--version".into()]).await?),
            None if launch.slurm_partition.is_some() => {
                parts.push("Apptainer on the compute node".into());
            }
            None => {
                return Err(CoreError::Config(
                    "neither apptainer nor singularity is in PATH".into(),
                ));
            }
        }
        let reference = image_reference(image, workdir)?;
        if !reference.contains("://") && !Path::new(&reference).exists() {
            return Err(CoreError::Config(format!(
                "container image '{reference}' does not exist"
            )));
        }
    }
    if parts.is_empty() {
        return Ok("native tools".into());
    }
    Ok(parts.join(", "))
}

/// Cancels a job by name. Stopping `srun` normally ends its job too, but not reliably if it had
/// to be killed.
pub(crate) async fn cancel_job(name: &str) {
    let _ = output_of("scancel", &["--quiet".into(), format!("--name={name}")]).await;
}

/// URIs such as `docker://openroad/orfs` stay as they are; files are relative to the project.
fn image_reference(image: &str, workdir: &Path) -> Result<String> {
    if image.contains("://") && !image.starts_with('-') {
        return Ok(image.into());
    }
    let path = if image.starts_with("~/") {
        crate::expand_home(image)?
    } else {
        workdir.join(image)
    };
    Ok(path.to_string_lossy().into_owned())
}

fn container_tool() -> Option<&'static str> {
    ["apptainer", "singularity"]
        .into_iter()
        .find(|tool| find_in_path(tool).is_some())
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

fn job_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "openhighway-{:x}-{}-{}",
        time.as_micros(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

async fn output_of(program: &str, args: &[String]) -> Result<String> {
    let mut command = Command::new(program);
    hide_console_window(command.as_std_mut());
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(HELPER_TIMEOUT, output)
        .await
        .map_err(|_| CoreError::Runtime(format!("{program} did not answer")))?
        .map_err(|e| CoreError::Runtime(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(CoreError::Runtime(format!("{program} failed: {message}")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(launch: LaunchOptions) -> ExecCommand {
        ExecCommand {
            program: "make".into(),
            args: vec!["synth".into()],
            cwd: ".".into(),
            env: BTreeMap::from([("K".into(), "a,b=c".into())]),
            node_id: None,
            plain_output: false,
            launch,
        }
    }

    #[test]
    fn native_commands_are_not_changed() {
        let w = wrap(&command(LaunchOptions::default()), Path::new("/w")).unwrap();
        assert_eq!(
            (w.program.as_str(), w.args.as_slice()),
            ("make", &["synth".to_string()][..])
        );
        assert_eq!(w.env.len(), 1);
        assert!(w.slurm_job.is_none());
    }

    #[test]
    fn slurm_and_apptainer_are_combined() {
        let launch = LaunchOptions {
            apptainer_image: Some("img/orfs.sif".into()),
            slurm_partition: Some("eda".into()),
        };
        let w = wrap(&command(launch), Path::new("/w")).unwrap();
        assert_eq!(w.program, "srun");
        let job = format!("--job-name={}", w.slurm_job.unwrap());
        assert_eq!(
            w.args[..4],
            ["--partition=eda", "--ntasks=1", &job, "--unbuffered"]
        );
        assert_eq!(
            w.args[5..],
            [
                "exec",
                "--bind=/w",
                "--pwd=/w/.",
                "/w/img/orfs.sif",
                "make",
                "synth"
            ]
        );
        assert_eq!(w.env["APPTAINERENV_K"], "a,b=c");
    }

    #[test]
    fn image_uris_are_not_treated_as_files() {
        let reference = |image| image_reference(image, Path::new("/w")).unwrap();
        assert_eq!(
            reference("docker://openroad/orfs"),
            "docker://openroad/orfs"
        );
        assert_eq!(reference("/lab/x.sif"), "/lab/x.sif");
        assert_eq!(reference("--help"), "/w/--help");
        assert_eq!(reference("--x://y"), "/w/--x://y");
    }
}

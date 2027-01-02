//! `DockerRuntime`: runs commands in containers with the project workspace bind-mounted, so generated
//! files and results stay on the host. Commands with the same image, workspace and mounts share a
//! container that waits for them, see [`crate::warm`]. Where that is not possible or not wanted, each
//! one gets a `docker run --rm` of its own.
//!
//! The `docker` CLI is used instead of the daemon API so Docker contexts, rootless setups and
//! credential helpers configured by the user keep working unchanged.

use async_trait::async_trait;
use openhighway_core::{CoreError, LogLine, Result};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::{OnceCell, mpsc};
use tokio_util::task::TaskTracker;

use crate::locate;
use crate::orphans::{HOST, HOST_LABEL, NAME_PREFIX};
use crate::process::StreamedProcess;
use crate::replace::last_change;
use crate::start_docker::{advice, is_stopped};
use crate::warm::{self, Lease, WarmContainers, WarmKey};
use crate::{ExecOutput, ExecRequest, ExecutionRuntime, LocalRuntime, hide_console_window};

/// Mount point of the project workspace inside every container.
pub const CONTAINER_WORKSPACE: &str = "/workspace";

/// Marks the containers that wait for commands.
const WARM_LABEL: &str = "openhighway.warm=1";

/// `docker run` exit code meaning the container itself could not be started.
const DOCKER_RUN_FAILED: i32 = 125;

/// Tells whether Docker is there.
const VERSION: [&str; 3] = ["version", "--format", "{{.Server.Version}}"];

/// For how long containers may see the old file after a new one took its place. Docker runs in a virtual machine on
/// macOS, which remembers the names and sizes of the files of the host for a second (virtiofs of Colima and Docker
/// Desktop). That a file is new does not help: the machine also remembers which one the name belongs to.
const OUTDATED: Duration = match cfg!(target_os = "macos") {
    true => Duration::from_millis(1200),
    false => Duration::ZERO,
};

/// EDA images with known conventions, in auto-detection order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockerImageFamily {
    /// Official `openroad/orfs` image: flow scripts and tools under `/OpenROAD-flow-scripts`.
    Orfs,
    /// `hpretl/iic-osic-tools`: tools on `PATH`, no ORFS makefile, UI-starting entrypoint.
    IicOsicTools,
    Other,
}

impl DockerImageFamily {
    /// Families with EDA tools, preferred first.
    pub const EDA: &'static [Self] = &[Self::Orfs, Self::IicOsicTools];

    /// What `docker pull` gets a usable image of this family with.
    pub fn default_image(self) -> &'static str {
        match self {
            Self::IicOsicTools => "hpretl/iic-osic-tools:latest",
            Self::Orfs | Self::Other => "openroad/orfs:latest",
        }
    }

    pub fn of(image: &str) -> Self {
        // Compare the repository only: strip digest and tag, keep a possible registry port.
        let repo = image.split('@').next().unwrap_or(image);
        let repo = match repo.rsplit_once(':') {
            Some((name, tag)) if !tag.contains('/') => name,
            _ => repo,
        };
        let ends_with = |name: &str| repo == name || repo.ends_with(&format!("/{name}"));
        if ends_with("openroad/orfs") {
            Self::Orfs
        } else if ends_with("iic-osic-tools") {
            Self::IicOsicTools
        } else {
            Self::Other
        }
    }
}

/// Runs EDA tools inside a local Docker container (e.g., `openroad/orfs`, `hpretl/iic-osic-tools`).
pub struct DockerRuntime {
    /// Configured image; blank or `auto` selects a known EDA image that is already installed.
    image: String,
    /// Which images may be selected automatically, preferred first.
    auto_images: &'static [DockerImageFamily],
    /// Extra `host:container[:options]` bind mounts.
    mounts: Vec<String>,
    /// Host side of the workspace mount. File I/O goes through it directly.
    files: LocalRuntime,
    workspace: PathBuf,
    docker_bin: PathBuf,
    resolved_image: OnceCell<String>,
    /// Containers that wait for commands. None if every command gets one of its own.
    warm: Option<Arc<WarmContainers>>,
    warm_image: OnceCell<ImageConfig>,
    /// See [`OUTDATED`].
    outdated: Duration,
}

/// What `docker exec` does not do by itself, unlike `docker run`.
#[derive(Debug)]
struct ImageConfig {
    id: String,
    entrypoint: Vec<String>,
}

impl ImageConfig {
    /// Reads the output of `docker image inspect`.
    fn parse(json: &str) -> Option<Self> {
        let image: serde_json::Value = serde_json::from_str(json).ok()?;
        let entrypoint = match &image["Config"]["Entrypoint"] {
            serde_json::Value::Null => vec![],
            entrypoint => serde_json::from_value(entrypoint.clone()).ok()?,
        };
        Some(Self {
            id: image["Id"].as_str()?.into(),
            entrypoint,
        })
    }
}

impl DockerRuntime {
    pub fn new(image: String, mounts: Vec<String>, local_workspace: PathBuf) -> Self {
        // `docker run -v` needs an absolute host path; a relative one would name a volume.
        let workspace = std::path::absolute(&local_workspace).unwrap_or(local_workspace);
        Self {
            image: image.trim().to_string(),
            auto_images: DockerImageFamily::EDA,
            mounts,
            files: LocalRuntime::new(workspace.clone()),
            workspace,
            docker_bin: locate::docker(),
            resolved_image: OnceCell::new(),
            warm: warm::is_enabled().then(WarmContainers::shared),
            warm_image: OnceCell::new(),
            outdated: OUTDATED,
        }
    }

    /// Uses a specific `docker`-compatible executable instead of the installed `docker`. Every command
    /// gets a container of its own then.
    pub fn with_docker_bin(mut self, docker_bin: PathBuf) -> Self {
        self.docker_bin = docker_bin;
        self.warm = None;
        self
    }

    /// Gives every command a container of its own, which ends with it. For a workspace that is about to be
    /// deleted, because a container that waits for more commands would keep it.
    pub fn without_reuse(mut self) -> Self {
        self.warm = None;
        self
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn with_warm_containers(mut self, warm: Arc<WarmContainers>) -> Self {
        self.warm = Some(warm);
        self
    }

    #[cfg(all(test, unix))]
    pub(crate) fn with_outdated_files(mut self, outdated: Duration) -> Self {
        self.outdated = outdated;
        self
    }

    /// Waits until no container sees a file any more that was replaced before.
    async fn settle(&self) {
        if let Some(age) = last_change(&self.workspace) {
            tokio::time::sleep(self.outdated.saturating_sub(age)).await;
        }
    }

    /// Restricts automatic selection to images with the tools of a flow.
    pub fn with_auto_images(mut self, families: &'static [DockerImageFamily]) -> Self {
        self.auto_images = families;
        self
    }

    /// Lists installed images that can be selected automatically, preferred first.
    pub async fn detect_eda_images(&self) -> Result<Vec<String>> {
        self.installed_images(self.auto_images).await
    }

    /// Lists installed images of some families.
    pub async fn installed_images(&self, families: &[DockerImageFamily]) -> Result<Vec<String>> {
        let listing = self
            .docker(&["image", "ls", "--format", "{{.Repository}}:{{.Tag}}"])
            .await?;
        Ok(known_eda_images(&listing, families))
    }

    /// Version of the Docker daemon. Fails if it cannot be reached, without what to do about it: see
    /// [`crate::start_docker`].
    pub async fn server_version(&self) -> Result<String> {
        answer(&self.docker_bin, &VERSION)
            .await
            .map_err(|problem| problem.error)
    }

    /// The image that commands are run in. Fails if it is not installed.
    pub async fn image(&self) -> Result<&str> {
        self.resolve_image().await
    }

    async fn resolve_image(&self) -> Result<&str> {
        self.resolved_image
            .get_or_try_init(|| async {
                if self.image.starts_with('-') {
                    return Err(CoreError::Config(format!(
                        "invalid Docker image name '{}'",
                        self.image
                    )));
                }
                let auto = self.image.is_empty() || self.image == "auto";
                let problem = if auto {
                    String::new()
                } else {
                    let inspect = ["image", "inspect", "--format", "{{.Id}}", &self.image];
                    match self.docker(&inspect).await {
                        Ok(_) => return Ok(self.image.clone()),
                        Err(e) => e.to_string(),
                    }
                };

                let detected = self.detect_eda_images().await?;
                if auto {
                    return detected.into_iter().next().ok_or_else(|| {
                        let family = self.auto_images.first();
                        let image = family.map_or("<image>", |f| f.default_image());
                        CoreError::Runtime(format!(
                            "no Docker image with the tools of this flow is installed; run `docker pull {image}`"
                        ))
                    });
                }
                // Never pull implicitly: these images are several gigabytes.
                let hint = if detected.is_empty() {
                    String::new()
                } else {
                    format!(" (installed EDA images: {})", detected.join(", "))
                };
                Err(CoreError::Runtime(format!(
                    "Docker image '{0}' is not available ({problem}); run `docker pull {0}`{hint}",
                    self.image
                )))
            })
            .await
            .map(String::as_str)
    }

    /// Runs a short `docker` management command and returns its stdout.
    async fn docker(&self, args: &[&str]) -> Result<String> {
        docker(&self.docker_bin, args).await
    }

    fn run_args(&self, image: &str, container: &str, req: &ExecRequest) -> Vec<String> {
        let mut args = strings(&["run", "--rm"]);
        args.extend(self.container_options(container, &self.mounts, &req.cwd));
        args.extend(variables(&container_env(image)));
        args.extend(variables(&request_env(req)));
        args.push(image.to_string());
        args.extend(entrypoint_options(image));
        args.push(req.program.clone());
        args.extend(req.args.iter().cloned());
        args
    }

    /// The arguments of `docker run` that all containers have.
    fn container_options(&self, container: &str, mounts: &[String], cwd: &str) -> Vec<String> {
        let mut args = strings(&["--init", "--pull=never", "--name", container]);
        let workspace = format!("{}:{CONTAINER_WORKSPACE}", self.workspace.display());
        for mount in std::iter::once(&workspace).chain(mounts) {
            args.extend(["-v".into(), mount.clone()]);
        }
        args.extend(["-w".into(), container_directory(cwd)]);
        args.extend(["--user".into(), container_user()]);
        args.extend(["--label".into(), format!("{HOST_LABEL}={}", *HOST)]);
        args
    }

    /// Starts a container that waits for commands.
    fn warm_run_args(&self, image: &str, container: &str, key: &WarmKey) -> Vec<String> {
        let mut args = strings(&["run", "-d", "--rm"]);
        args.extend(self.container_options(container, key.mounts(), "."));
        args.extend(strings(&["--label", WARM_LABEL]));
        args.extend(variables(&container_env(image)));
        args.extend(strings(&["--entrypoint", "sh", image, "-c", warm::SLEEP]));
        args
    }

    /// A container that waits for commands. None if there cannot be one, and the command needs its own.
    async fn lease(&self, image: &str) -> Option<(Lease, &ImageConfig)> {
        let warm = self.warm.as_ref()?;
        let config = self.warm_image.get_or_try_init(|| async {
            let args = ["image", "inspect", "--format", "{{json .}}", image];
            let json = self.docker(&args).await.ok();
            json.and_then(|json| ImageConfig::parse(&json)).ok_or(())
        });
        let config = config.await.ok()?;
        let key = WarmKey::new(
            &config.id,
            &self.workspace,
            &self.mounts,
            container_user(),
            container_env(image),
        )?;
        let run_args = |container: &str| self.warm_run_args(image, container, &key);
        let lease = warm.lease(&key, image, run_args).await?;
        Some((lease, config))
    }

    /// Stops the container, covering the window in which the client is still creating it.
    async fn stop_container(&self, container: &str, client: &mut StreamedProcess) {
        for _ in 0..50 {
            let stopped = self.docker(&["stop", "-t", "5", container]).await.is_ok();
            if stopped || client.has_exited() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        client.terminate().await;
    }
}

#[async_trait]
impl ExecutionRuntime for DockerRuntime {
    fn kind_name(&self) -> &'static str {
        "docker"
    }

    fn local_root(&self) -> Option<&Path> {
        Some(&self.workspace)
    }

    async fn health_check(&self) -> Result<String> {
        let version = self.docker(&VERSION).await?;
        let image = self.resolve_image().await?;
        self.files.health_check().await?;
        Ok(format!(
            "Docker {version} ready with image '{image}', workspace {}",
            self.workspace.display()
        ))
    }

    async fn exec(&self, req: ExecRequest, log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
        if req.cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let image = self.resolve_image().await?;
        let lease = tokio::select! {
            (lease, ()) = async { tokio::join!(self.lease(image), self.settle()) } => lease,
            _ = req.cancel.cancelled() => return Err(CoreError::Cancelled),
        };
        if let Some((lease, config)) = lease {
            let mut options = vec!["-w".into(), container_directory(&req.cwd)];
            options.extend(variables(&request_env(&req)));
            let mut prefix = config.entrypoint.clone();
            prefix.extend(entrypoint_options(image));
            // Its entrypoint replaces a file in /tmp, and fails if another one does so as well.
            let is_exclusive = DockerImageFamily::of(image) == DockerImageFamily::IicOsicTools;
            return lease
                .exec(options, &prefix, is_exclusive, req, log_tx)
                .await;
        }

        let container = unique_container_name();
        let mut cmd = Command::new(&self.docker_bin);
        cmd.args(self.run_args(image, &container, &req));

        let mut client = StreamedProcess::spawn(cmd, "docker", &req, log_tx)?;
        // Killing the client does not stop the container, so an aborted `exec` must do it.
        let mut guard = ContainerGuard::new(&self.docker_bin, &container);
        tokio::select! {
            output = client.wait() => {
                let output = output?;
                guard.disarm();
                if output.exit_code == DOCKER_RUN_FAILED {
                    return Err(CoreError::Runtime(format!(
                        "Docker could not start a container from image '{image}' (see log)"
                    )));
                }
                Ok(output)
            }
            _ = req.cancel.cancelled() => {
                self.stop_container(&container, &mut client).await;
                // The guard still runs `rm -f`, in case the container appeared late.
                Err(CoreError::Cancelled)
            }
        }
    }

    async fn write_text_file(&self, relative_path: &str, content: &str) -> Result<()> {
        self.files.write_text_file(relative_path, content).await
    }

    async fn read_text_file(&self, relative_path: &str) -> Result<String> {
        self.files.read_text_file(relative_path).await
    }

    async fn fetch_artifact_to_local(
        &self,
        remote_rel_path: &str,
        local_dest: &Path,
    ) -> Result<()> {
        self.files
            .fetch_artifact_to_local(remote_rel_path, local_dest)
            .await
    }
}

/// Force-removes a container that was not observed to finish.
pub(crate) struct ContainerGuard {
    docker_bin: PathBuf,
    container: Option<String>,
}

impl ContainerGuard {
    pub(crate) fn new(docker_bin: &Path, container: &str) -> Self {
        Self {
            docker_bin: docker_bin.into(),
            container: Some(container.into()),
        }
    }

    /// The container has ended, or somebody else looks after it.
    pub(crate) fn disarm(&mut self) {
        self.container = None;
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        remove_in_background(&self.docker_bin, self.container.as_slice());
    }
}

/// Clients that remove containers while the application goes on.
static REMOVALS: LazyLock<TaskTracker> = LazyLock::new(TaskTracker::new);

/// Waits until everything is gone that [`remove_in_background`] was asked for.
pub(crate) async fn removals_done() {
    REMOVALS.close();
    REMOVALS.wait().await;
}

/// Removes containers with everything that runs in them. That goes on if this process ends, and does
/// not need a runtime of Tokio.
pub(crate) fn remove_in_background(docker_bin: &Path, containers: &[String]) {
    if containers.is_empty() {
        return;
    }
    let mut command = std::process::Command::new(docker_bin);
    hide_console_window(&mut command)
        .args(["rm", "-f", "-v"])
        .args(containers)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Ctrl+C in a terminal is meant for this process only.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    if let Ok(mut client) = command.spawn() {
        let removal = REMOVALS.token();
        std::thread::spawn(move || {
            let _ = client.wait();
            drop(removal);
        });
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

/// The place of a directory of the workspace in the container.
fn container_directory(cwd: &str) -> String {
    match cwd.trim_start_matches("./") {
        "" | "." => CONTAINER_WORKSPACE.into(),
        cwd => format!("{CONTAINER_WORKSPACE}/{cwd}"),
    }
}

/// The variables that an image needs.
fn container_env(image: &str) -> Vec<String> {
    match DockerImageFamily::of(image) {
        // The entrypoint of this image sets HOME and PATH up by itself.
        DockerImageFamily::IicOsicTools => vec!["IIC_OSIC_TOOLS_QUIET=1".into()],
        // The host uid has no home directory inside the image.
        _ => vec!["HOME=/tmp".into()],
    }
}

fn request_env(req: &ExecRequest) -> Vec<String> {
    let variables = req.env.iter();
    variables
        .map(|(key, value)| format!("{key}={value}"))
        .collect()
}

/// Passes variables to `docker run` or `docker exec`.
fn variables(env: &[String]) -> Vec<String> {
    env.iter()
        .flat_map(|variable| ["-e".into(), variable.clone()])
        .collect()
}

/// What the entrypoint of an image needs in front of a command.
fn entrypoint_options(image: &str) -> Option<String> {
    // Without this the image starts a VNC desktop instead of the command.
    (DockerImageFamily::of(image) == DockerImageFamily::IicOsicTools).then(|| "--skip".into())
}

/// Runs a short `docker` management command and returns its stdout. If Docker is not there at all, the error says
/// how to start it.
pub(crate) async fn docker(docker_bin: &Path, args: &[&str]) -> Result<String> {
    answer(docker_bin, args)
        .await
        .map_err(|problem| match (problem.is_stopped, problem.error) {
            (true, CoreError::Runtime(message)) => CoreError::Runtime(message + &advice()),
            (_, error) => error,
        })
}

struct Problem {
    error: CoreError,
    /// Whether no command can work.
    is_stopped: bool,
}

async fn answer(docker_bin: &Path, args: &[&str]) -> std::result::Result<String, Problem> {
    let mut command = Command::new(docker_bin);
    hide_console_window(command.as_std_mut());
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| Problem {
            is_stopped: e.kind() == ErrorKind::NotFound,
            error: CoreError::Runtime(format!(
                "failed to run '{}': {e} (is Docker installed?)",
                docker_bin.display()
            )),
        })?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    let message = String::from_utf8_lossy(&output.stderr);
    let command = args.first().copied().unwrap_or_default();
    Err(Problem {
        is_stopped: is_stopped(&message),
        error: CoreError::Runtime(format!("docker {command} failed: {}", message.trim())),
    })
}

/// The host user, so results are not left behind owned by root.
#[cfg(unix)]
fn container_user() -> String {
    // SAFETY: getuid/getgid cannot fail and touch no memory.
    unsafe { format!("{}:{}", libc::getuid(), libc::getgid()) }
}

/// Windows has no such user, and Docker Desktop lets every container user write to the files of the
/// host. It does remember which one has created a directory, however. Images have different default
/// users (`root` in `openroad/orfs`, 1000 in `hpretl/iic-osic-tools`), so without a common one, a
/// container could not write to the directories of another. The files do not belong to `root` on
/// the host.
#[cfg(not(unix))]
fn container_user() -> String {
    "0:0".into()
}

/// Number of containers that this process has started.
static CONTAINERS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn has_started_containers() -> bool {
    CONTAINERS.load(Ordering::Relaxed) > 0
}

pub(crate) fn unique_container_name() -> String {
    let number = CONTAINERS.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{NAME_PREFIX}{}-{nanos:x}-{number}", std::process::id())
}

/// Filters a `repository:tag` listing down to known EDA images, preferred family first.
fn known_eda_images(listing: &str, families: &[DockerImageFamily]) -> Vec<String> {
    let tagged = || {
        listing
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.contains("<none>"))
    };
    families
        .iter()
        .flat_map(|family| tagged().filter(move |l| DockerImageFamily::of(l) == *family))
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tokio_util::sync::CancellationToken;

    fn request() -> ExecRequest {
        ExecRequest {
            program: "make".into(),
            args: vec!["synth".into()],
            cwd: ".".into(),
            env: BTreeMap::from([("NUM_CORES".into(), "4".into())]),
            node_id: None,
            plain_output: false,
            cancel: CancellationToken::new(),
        }
    }

    #[test]
    fn recognises_image_families() {
        let of = DockerImageFamily::of;
        assert_eq!(of("openroad/orfs"), DockerImageFamily::Orfs);
        assert_eq!(of("docker.io/openroad/orfs:26Q1"), DockerImageFamily::Orfs);
        assert_eq!(
            of("hpretl/iic-osic-tools:latest"),
            DockerImageFamily::IicOsicTools
        );
        assert_eq!(
            of("localhost:5000/iic-osic-tools@sha256:abc"),
            DockerImageFamily::IicOsicTools
        );
        assert_eq!(of("evil/not-openroad/orfsx"), DockerImageFamily::Other);
    }

    #[test]
    fn filters_and_ranks_installed_images() {
        let listing = "ubuntu:24.04\nhpretl/iic-osic-tools:2026.10\nopenroad/orfs:<none>\nopenroad/orfs:latest\n";
        assert_eq!(
            known_eda_images(listing, DockerImageFamily::EDA),
            ["openroad/orfs:latest", "hpretl/iic-osic-tools:2026.10"]
        );
        assert_eq!(
            known_eda_images(listing, &[DockerImageFamily::IicOsicTools]),
            ["hpretl/iic-osic-tools:2026.10"]
        );
    }

    #[test]
    fn builds_run_arguments_with_mounts_and_env() {
        let rt = DockerRuntime::new(
            "openroad/orfs".into(),
            vec!["/pdk:/pdk:ro".into()],
            "/proj".into(),
        );
        let joined = rt.run_args("openroad/orfs", "c1", &request()).join(" ");
        assert!(joined.starts_with("run --rm --init --pull=never --name c1 "));
        assert!(joined.contains("-v /proj:/workspace -v /pdk:/pdk:ro -w /workspace "));
        assert!(joined.contains("-e HOME=/tmp -e NUM_CORES=4 "));
        assert!(joined.ends_with("openroad/orfs make synth"));
    }

    /// Otherwise, one could not write to the directories that the other has created.
    #[test]
    fn all_images_run_as_the_same_user() {
        let rt = DockerRuntime::new(String::new(), vec![], "/proj".into());
        let user = if cfg!(unix) {
            format!("--user {}", container_user())
        } else {
            "--user 0:0".into()
        };
        for image in ["openroad/orfs", "hpretl/iic-osic-tools", "lab/tools"] {
            let joined = rt.run_args(image, "c1", &request()).join(" ");
            assert_eq!(joined.matches("--user").count(), 1, "{joined}");
            assert!(joined.contains(&user), "{joined}");
        }
    }

    #[test]
    fn iic_osic_tools_skips_its_desktop_entrypoint() {
        let rt = DockerRuntime::new("hpretl/iic-osic-tools".into(), vec![], "/proj".into());
        let mut req = request();
        req.cwd = "./sub".into();
        let joined = rt.run_args("hpretl/iic-osic-tools", "c1", &req).join(" ");
        assert!(joined.contains("-w /workspace/sub "));
        assert!(!joined.contains("HOME=/tmp"));
        assert!(joined.ends_with("hpretl/iic-osic-tools --skip make synth"));
    }
}

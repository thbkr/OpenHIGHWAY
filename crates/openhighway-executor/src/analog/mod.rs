//! Checks, extracts and packages the layouts of analog circuits with Magic and Netgen.

use openhighway_core::{CoreError, ExecutionTargetConfig, ProjectManifest, Result};
use openhighway_runtime::{ExecutionRuntime, build_runtime};
use openhighway_workspace::{Workspace, analog_verify_fingerprint, is_plain_path, work_dir};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::live_log::LiveLog;
use crate::lvs::{MAGIC, WRITABLE_DIR, is_noise};
use crate::pdk::{foundry_name, pdk_names};
use crate::script::{self, Finished, IMAGES, Progress, Script, TOOL_MISSING};
use crate::spice::analog_top;

mod jobs;
mod package;
mod pex;
mod reference;
mod saved;
mod technology;
mod verify;
mod views;

pub(crate) use jobs::AnalogJobs;
pub(crate) use saved::{AnalogSignoff, LayoutCheck, Saved, analog_signoff, report_of};
pub(crate) use views::annotate_lef;

/// Extraction of large layouts takes long.
const TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

/// Goes in front of all scripts below.
const LAYOUT: &str = include_str!("layout.sh");
const NO_PDK: i32 = 94;
/// The script says what the `problem` is.
const INVALID_INPUT: i32 = 95;
const NO_RESULT: i32 = 96;

/// What is said about PDKs without rules for Magic and Netgen.
const UNSUPPORTED: &str = "It needs the files of a foundry PDK for Magic and Netgen (supported: sky130, gf180mcu, ihp-sg13g2).";

/// A checked layout of a project, and where the tools for it are.
#[derive(Clone)]
struct Layout {
    workspace_root: PathBuf,
    target: ExecutionTargetConfig,
    /// Relative to the workspace.
    path: String,
    /// All that it consists of.
    files: Vec<String>,
    /// Name of the circuit.
    cell: String,
    /// Names that the PDK can have.
    pdks: Vec<String>,
    pdk_root: String,
    /// Where results go, relative to the workspace.
    dir: String,
}

/// The given name of the circuit, or that of the project.
fn cell_name<'a>(project: &'a ProjectManifest, given: Option<&'a str>) -> &'a str {
    let given = given.map(str::trim).filter(|name| !name.is_empty());
    given.unwrap_or(analog_top(project))
}

fn is_supported(project: &ProjectManifest) -> bool {
    foundry_name(&project.pdk).is_some()
}

impl Layout {
    /// Looks into the workspace, so it blocks.
    fn new(
        project: &ProjectManifest,
        workspace_root: &Path,
        path: &str,
        cell: &str,
        dir: &str,
    ) -> Result<Self> {
        let workspace = Workspace::open(workspace_root)?;
        let path = workspace.relative_path(path.trim())?;
        let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
        let is_layout = extension == "mag" || extension.eq_ignore_ascii_case("gds");
        if !is_layout || !is_plain_path(&path) {
            return Err(CoreError::Config(format!(
                "'{path}' cannot be used as the layout: it must end with .gds or .mag, and have no spaces and special characters"
            )));
        }
        if cell.is_empty() || cell.contains('/') || !is_plain_path(cell) {
            return Err(CoreError::Config(format!("invalid cell name '{cell}'")));
        }
        // Fails if it leads out of the workspace, or is a directory.
        workspace.read_start(&path, 1)?;
        technology::check(&workspace, &path, &project.pdk)?;
        let mut files = vec![path.clone()];
        if extension == "mag" {
            files.extend(siblings(workspace_root, &path)?);
        }
        let pdk_root = project.config.get("pdk_root").and_then(|v| v.as_str());
        Ok(Self {
            workspace_root: workspace_root.into(),
            target: project.target.clone(),
            path,
            files,
            cell: cell.into(),
            pdks: pdk_names(&project.pdk),
            pdk_root: pdk_root.unwrap_or_default().trim().into(),
            dir: format!("{}/{dir}", work_dir(&project.id)),
        })
    }

    /// The state of what a check or an extraction depends on, before anyone can change it meanwhile. It compares to
    /// that of a project with the same layout. `given` is the path as it was requested. Blocks.
    fn fingerprint(&self, project: &ProjectManifest, given: &str) -> Option<String> {
        let mut project = project.clone();
        let setup = project.analog_setup.get_or_insert_default();
        setup.layout_path = Some(given.into());
        // Without a workspace, the work fails anyway.
        analog_verify_fingerprint(&self.workspace_root, &project)
            .ok()
            .flatten()
    }

    /// Runs one of the scripts for layouts where `tools` are installed. `ports` are those that the
    /// circuit should have.
    async fn run(
        &self,
        (script, tools): (&str, &str),
        ports: &[String],
        env: &[(&str, &str)],
        inputs: &[String],
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<(Box<dyn ExecutionRuntime>, Finished)> {
        let code = format!("{WRITABLE_DIR}{MAGIC}{LAYOUT}{script}");
        let (ports, pdks) = (ports.join(" "), self.pdks.join(" "));
        let own = [
            ("ANALOG_LAYOUT", self.path.as_str()),
            ("ANALOG_CELL", &self.cell),
            ("ANALOG_PORTS", &ports),
            ("ANALOG_PDKS", &pdks),
            ("ANALOG_PDK_ROOT", &self.pdk_root),
            ("ANALOG_DIR", &self.dir),
        ];
        let variables = own.iter().chain(env);
        let env: BTreeMap<String, String> = variables
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let inputs: Vec<String> = self.files.iter().chain(inputs).cloned().collect();

        let mut problem = None;
        for target in script::targets(&self.target) {
            let runtime = build_runtime(&target, self.workspace_root.clone(), IMAGES);
            let script = Script {
                code: &code,
                args: vec![],
                env: env.clone(),
                timeout: TIMEOUT,
            };
            let progress = Progress {
                log: &mut *log,
                is_noise,
            };
            let run = async {
                runtime.sync_inputs(&inputs).await?;
                let tool_root = script::tool_root(&target);
                script
                    .run_with_progress(&*runtime, tool_root, cancel, progress)
                    .await
            };
            // Another image may have what this one lacks.
            let lacking = match run.await {
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => e,
                Ok(finished) => match finished.exit_code {
                    0 => return Ok((runtime, finished)),
                    TOOL_MISSING => CoreError::Runtime(format!(
                        "{tools} not found on the execution target. Install what is missing, or use the Docker image hpretl/iic-osic-tools"
                    )),
                    NO_PDK => CoreError::Runtime(format!(
                        "the PDK {} was not found{}. Install it with open_pdks (e.g. `ciel enable --pdk-family`) and set 'PDK Location' or PDK_ROOT, or use the Docker image hpretl/iic-osic-tools",
                        self.pdks.join(" or "),
                        match self.pdk_root.as_str() {
                            "" => " on the execution target".into(),
                            root => format!(" in '{root}'"),
                        }
                    )),
                    INVALID_INPUT => {
                        let problem = finished.value("problem").unwrap_or("invalid input");
                        return Err(CoreError::Config(problem.into()));
                    }
                    NO_RESULT => {
                        return Err(CoreError::Runtime(format!(
                            "{tools} gave no result: {}",
                            reason(&finished)
                        )));
                    }
                    code => {
                        return Err(CoreError::Runtime(format!(
                            "{tools} failed with exit code {code}: {}",
                            reason(&finished)
                        )));
                    }
                },
            };
            problem.get_or_insert(lacking);
        }
        Err(problem.unwrap_or(CoreError::Cancelled))
    }
}

/// Other layouts of Magic in the directory of one, which may be parts of it.
fn siblings(workspace_root: &Path, path: &str) -> Result<Vec<String>> {
    const MAX_FILES: usize = 10_000;
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut found = Vec::new();
    for entry in std::fs::read_dir(workspace_root.join(dir))?
        .take(MAX_FILES)
        .flatten()
    {
        if let Some(other) = entry.file_name().to_str()
            && other.ends_with(".mag")
            && other != name
            && entry.path().is_file()
        {
            found.push(match dir {
                "" => other.into(),
                dir => format!("{dir}/{other}"),
            });
        }
    }
    found.sort();
    Ok(found)
}

/// The line that tells most about a failure.
fn reason(finished: &Finished) -> &str {
    // Magic says so about every cell that it reads as a part of others before its own turn.
    let is_harmless =
        |line: &str| line.ends_with("duplicate definition") || line.contains("already defined in");
    let mut lines = finished.output.lines().rev().map(str::trim);
    let error =
        lines.find(|line| line.to_ascii_lowercase().contains("error") && !is_harmless(line));
    error.unwrap_or(finished.last_line())
}

/// Gets a result with the given name from the target. Returns its path in the workspace.
async fn fetch(
    layout: &Layout,
    runtime: &dyn ExecutionRuntime,
    finished: &Finished,
    name: &str,
) -> Result<String> {
    let path = finished
        .value(name)
        .ok_or_else(|| CoreError::Runtime(format!("Magic gave no {name}: {}", reason(finished))))?;
    let local = layout.workspace_root.join(path);
    runtime.fetch_artifact_to_local(path, &local).await?;
    Ok(path.into())
}

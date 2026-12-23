//! Starts external viewers on this computer.

use openhighway_core::{CoreError, ExternalViewerKind, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::files::Workspace;

/// A viewer that fails, e.g. for lack of a display, does so within this time.
const STARTUP: Duration = Duration::from_millis(700);

/// The path is passed in the environment, where Tcl does not interpret it.
const OPEN_DATABASE: &str = "read_db $::env(OPENHIGHWAY_ARTIFACT)\n";
const OPEN_DATABASE_FILE: &str = ".openhighway-work/open_database.tcl";

struct Viewer {
    name: &'static str,
    /// Tried in this order. The last ones are where installers put them outside of `PATH`.
    programs: &'static [&'static str],
    extensions: &'static [&'static str],
    install_hint: &'static str,
}

fn viewer(kind: ExternalViewerKind) -> Viewer {
    match kind {
        ExternalViewerKind::OpenRoadGui => Viewer {
            name: "OpenROAD",
            programs: &["openroad"],
            extensions: &["odb"],
            install_hint: "https://openroad.readthedocs.io",
        },
        ExternalViewerKind::KLayout => Viewer {
            name: "KLayout",
            programs: &[
                "klayout",
                "klayout_app",
                "/Applications/klayout.app/Contents/MacOS/klayout",
                "/Applications/KLayout/klayout.app/Contents/MacOS/klayout",
            ],
            extensions: &["gds", "oas", "def", "lef", "lyrdb"],
            install_hint: "https://www.klayout.de",
        },
        ExternalViewerKind::Surfer => Viewer {
            name: "Surfer",
            programs: &["surfer"],
            extensions: &["vcd", "fst", "ghw"],
            install_hint: "https://surfer-project.org",
        },
        ExternalViewerKind::Xschem => Viewer {
            name: "Xschem",
            programs: &["xschem"],
            extensions: &["sch", "sym"],
            install_hint: "https://xschem.sourceforge.io",
        },
    }
}

/// How a viewer is started.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ViewerLaunch {
    pub(crate) programs: Vec<PathBuf>,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: Vec<(&'static str, OsString)>,
}

impl ViewerLaunch {
    /// For showing it to the user.
    fn describe(&self, program: &Path) -> String {
        let args = self.args.iter().map(|a| a.to_string_lossy());
        let words = std::iter::once(program.to_string_lossy()).chain(args);
        let quoted = words.map(|w| {
            if w.contains(char::is_whitespace) {
                format!("\"{w}\"")
            } else {
                w.into_owned()
            }
        });
        quoted.collect::<Vec<_>>().join(" ")
    }

    /// Starts the viewer. Returns the command once it has been running for a moment.
    pub(crate) fn start(&self, name: &str, install_hint: &str) -> Result<String> {
        for program in &self.programs {
            let mut command = Command::new(program);
            command
                .args(&self.args)
                .envs(self.env.iter().map(|(k, v)| (k, v)))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // It should stay open when this program is stopped with Ctrl-C.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            match command.spawn() {
                Ok(child) => {
                    let shown = self.describe(program);
                    return watch(child, name, &shown).map(|()| shown);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(CoreError::Runtime(format!("{name} could not start: {e}")));
                }
            }
        }
        Err(CoreError::NotFound(format!(
            "{name} is not installed on this computer, or not on PATH ({install_hint})"
        )))
    }
}

fn watch(mut child: Child, name: &str, command: &str) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < STARTUP {
        if let Some(status) = child.try_wait()? {
            // Some viewers hand the file to a window that is already open.
            return if status.success() {
                Ok(())
            } else {
                Err(CoreError::Runtime(format!(
                    "{name} closed at once ({status}). A graphical desktop is required. Command: {command}"
                )))
            };
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // Finished processes remain in the process table until someone waits for them.
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub(crate) fn plan(
    workspace: &Workspace,
    kind: ExternalViewerKind,
    artifact_path: &str,
) -> Result<ViewerLaunch> {
    let viewer = viewer(kind);
    let mut path = workspace.locate(artifact_path)?;
    let mut extension = path.extension().unwrap_or_default().to_ascii_lowercase();
    // OpenROAD needs a LEF for a DEF, but the database next to it has everything.
    if kind == ExternalViewerKind::OpenRoadGui && extension == "def" {
        let database = Path::new(artifact_path).with_extension("odb");
        path = workspace.locate(&database.to_string_lossy()).map_err(|_| {
            CoreError::NotFound(format!(
                "OpenROAD opens .odb databases, and there is none next to '{artifact_path}'"
            ))
        })?;
        extension = "odb".into();
    }
    // Also keeps scripts away from viewers, which would run them.
    if !viewer.extensions.iter().any(|e| extension == *e) || !path.is_file() {
        return Err(CoreError::Config(format!(
            "{} cannot open '{artifact_path}'; it needs a file of type .{}",
            viewer.name,
            viewer.extensions.join(", .")
        )));
    }
    let mut env = Vec::new();
    let args = match kind {
        ExternalViewerKind::OpenRoadGui => {
            workspace.write(OPEN_DATABASE_FILE, OPEN_DATABASE, true)?;
            env.push(("OPENHIGHWAY_ARTIFACT", path.into_os_string()));
            let script = workspace.locate(OPEN_DATABASE_FILE)?;
            vec!["-gui".into(), script.into_os_string()]
        }
        _ => vec![path.into_os_string()],
    };
    Ok(ViewerLaunch {
        programs: viewer.programs.iter().map(PathBuf::from).collect(),
        args,
        env,
    })
}

/// Opens a file of the workspace in an external viewer. Returns the command that was run.
/// Blocks for a moment to notice viewers that fail to start.
pub fn open_viewer(
    workspace: &Workspace,
    kind: ExternalViewerKind,
    artifact_path: &str,
) -> Result<String> {
    let viewer = viewer(kind);
    plan(workspace, kind, artifact_path)?.start(viewer.name, viewer.install_hint)
}

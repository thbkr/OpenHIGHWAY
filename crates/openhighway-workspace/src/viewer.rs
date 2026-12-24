//! Finds and starts external viewers on this computer.

use openhighway_core::{CoreError, ExternalViewerKind, ExternalViewerStatus, Result};
use openhighway_runtime::find_program;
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
    /// Names of the command, tried in this order.
    programs: &'static [&'static str],
    /// Where installers put it outside of `PATH`, on any system.
    locations: &'static [&'static str],
    extensions: &'static [&'static str],
    install_hint: &'static str,
}

fn viewer(kind: ExternalViewerKind) -> Viewer {
    match kind {
        ExternalViewerKind::OpenRoadGui => Viewer {
            name: "OpenROAD",
            programs: &["openroad"],
            locations: &[],
            extensions: &["odb"],
            install_hint: "https://openroad.readthedocs.io",
        },
        ExternalViewerKind::KLayout => Viewer {
            name: "KLayout",
            // On Windows, the plain name is the variant for the console.
            programs: if cfg!(windows) {
                &["klayout_app", "klayout"]
            } else {
                &["klayout", "klayout_app"]
            },
            locations: &[
                r"%APPDATA%\KLayout\klayout_app.exe",
                r"%ProgramFiles%\KLayout\klayout_app.exe",
                r"%ProgramFiles(x86)%\KLayout\klayout_app.exe",
                "/Applications/klayout.app/Contents/MacOS/klayout",
                "/Applications/KLayout/klayout.app/Contents/MacOS/klayout",
            ],
            extensions: &["gds", "oas", "def", "lef", "lyrdb"],
            install_hint: "https://www.klayout.de",
        },
        ExternalViewerKind::Surfer => Viewer {
            name: "Surfer",
            programs: &["surfer"],
            locations: &[
                r"%USERPROFILE%\.cargo\bin\surfer.exe",
                r"%ProgramFiles%\Surfer\surfer.exe",
                "/Applications/Surfer.app/Contents/MacOS/surfer",
                "%HOME%/.cargo/bin/surfer",
            ],
            extensions: &["vcd", "fst", "ghw"],
            install_hint: "https://surfer-project.org",
        },
        ExternalViewerKind::Xschem => Viewer {
            name: "Xschem",
            programs: &["xschem"],
            locations: &[
                r"%ProgramFiles%\XSCHEM\bin\Xschem.exe",
                r"%ProgramFiles(x86)%\XSCHEM\bin\Xschem.exe",
            ],
            extensions: &["sch", "sym"],
            install_hint: "https://xschem.sourceforge.io",
        },
    }
}

impl Viewer {
    fn find(&self) -> Option<PathBuf> {
        let mut names = self.programs.iter();
        names
            .find_map(|name| find_program(name, &[]))
            .or_else(|| find_program(self.programs[0], self.locations))
    }
}

/// Looks for all viewers on this computer, without starting any.
pub fn external_viewers() -> Vec<ExternalViewerStatus> {
    let kinds = [
        ExternalViewerKind::OpenRoadGui,
        ExternalViewerKind::KLayout,
        ExternalViewerKind::Surfer,
        ExternalViewerKind::Xschem,
    ];
    let status = |kind| status(kind, viewer(kind).find(), cfg!(windows));
    kinds.into_iter().map(status).collect()
}

pub(crate) fn status(
    kind: ExternalViewerKind,
    path: Option<PathBuf>,
    is_windows: bool,
) -> ExternalViewerStatus {
    let Viewer {
        name, install_hint, ..
    } = viewer(kind);
    let hint = match (&path, kind) {
        (Some(path), _) => format!("{name} is installed at {}", path.display()),
        (None, ExternalViewerKind::OpenRoadGui) if is_windows => {
            "OpenROAD runs inside Docker \u{2014} use built-in Layout Viewer or Netlist Inspector"
                .into()
        }
        (None, ExternalViewerKind::OpenRoadGui) => format!(
            "OpenROAD is not installed on this computer. Use the built-in Layout Viewer or Netlist Inspector, \
             or install it ({install_hint})"
        ),
        (None, _) => format!(
            "{name} is not installed on this computer, or not on PATH. Install it from {install_hint}"
        ),
    };
    ExternalViewerStatus {
        viewer: kind,
        available: path.is_some(),
        path: path.map(|path| path.to_string_lossy().into_owned()),
        hint,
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
    // Without the program, starting it fails with a message that tells how to install it.
    let program = viewer.find();
    Ok(ViewerLaunch {
        programs: vec![program.unwrap_or_else(|| viewer.programs[0].into())],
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

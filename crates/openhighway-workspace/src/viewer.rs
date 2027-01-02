//! Finds and starts external viewers on this computer.

use openhighway_core::{
    CoreError, ExternalViewerKind, ExternalViewerLaunchOptions, ExternalViewerStatus, Result,
};
use openhighway_runtime::find_program;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::files::Workspace;
use crate::pdk::{PdkFile, find_pdk_file, named_file, pdk_roots};
#[cfg(windows)]
use crate::reveal::explorer_path;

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
    /// Empty if it shows every file as text.
    extensions: &'static [&'static str],
    install_hint: &'static str,
}

fn viewer(kind: ExternalViewerKind) -> Viewer {
    match kind {
        ExternalViewerKind::OpenRoadGui => Viewer {
            name: "OpenROAD",
            programs: &["openroad"],
            locations: &[
                "/usr/local/bin/openroad",
                "/opt/openroad/bin/openroad",
                "%HOME%/.local/bin/openroad",
                "%HOME%/OpenROAD-flow-scripts/tools/install/OpenROAD/bin/openroad",
            ],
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
                "/usr/local/bin/klayout",
                "/opt/klayout/klayout",
            ],
            extensions: &["gds", "gdsii", "oas", "oasis", "def", "lef", "lyrdb"],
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
                "%HOME%/.local/bin/surfer",
                "/usr/local/bin/surfer",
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
                "/usr/local/bin/xschem",
                "/opt/local/bin/xschem",
                "/opt/xschem/bin/xschem",
                "%HOME%/.local/bin/xschem",
            ],
            extensions: &["sch", "sym"],
            install_hint: "https://xschem.sourceforge.io",
        },
        ExternalViewerKind::Magic => Viewer {
            name: "Magic",
            programs: &["magic"],
            locations: &[
                "/usr/local/bin/magic",
                "/opt/local/bin/magic",
                "/opt/magic/bin/magic",
                "%HOME%/.local/bin/magic",
            ],
            extensions: &["mag", "gds", "gdsii"],
            install_hint: "http://opencircuitdesign.com/magic/",
        },
        ExternalViewerKind::VsCode => Viewer {
            name: "VS Code",
            // The last ones are variants with the same options. On Windows, the application itself does not
            // understand all of them.
            programs: if cfg!(windows) {
                &["code.cmd", "code-insiders.cmd", "codium.cmd"]
            } else {
                &["code", "code-insiders", "codium"]
            },
            locations: &[
                r"%LOCALAPPDATA%\Programs\Microsoft VS Code\bin\code.cmd",
                r"%ProgramFiles%\Microsoft VS Code\bin\code.cmd",
                r"%ProgramFiles(x86)%\Microsoft VS Code\bin\code.cmd",
                "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
                "%HOME%/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
                "/usr/share/code/bin/code",
                "/snap/bin/code",
                "/var/lib/flatpak/exports/bin/com.visualstudio.code",
            ],
            extensions: &[],
            install_hint: "https://code.visualstudio.com",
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
        ExternalViewerKind::Magic,
        ExternalViewerKind::VsCode,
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
        (None, ExternalViewerKind::Magic) if is_windows => {
            "Magic has no version for Windows \u{2014} use KLayout or the built-in Layout Viewer"
                .into()
        }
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
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ViewerLaunch {
    pub(crate) programs: Vec<PathBuf>,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: Vec<(&'static str, OsString)>,
    /// None for the directory of this program.
    pub(crate) directory: Option<PathBuf>,
    /// What people should know although it starts.
    pub(crate) note: Option<String>,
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
            if let Some(directory) = &self.directory {
                // Shells set the variable, and settings of Xschem use it.
                command.current_dir(directory).env("PWD", directory);
            }
            // Otherwise a window for the output of a script appears.
            #[cfg(windows)]
            if program.extension().is_some_and(|e| e == "cmd") {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                std::os::windows::process::CommandExt::creation_flags(
                    &mut command,
                    CREATE_NO_WINDOW,
                );
            }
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

/// Settings of the PDK for a viewer that shows a file of this type.
fn pdk_settings(
    kind: ExternalViewerKind,
    extension: &OsStr,
    pdk: &str,
    roots: &[PathBuf],
) -> Option<PdkFile> {
    find_pdk_file(pdk, roots, |tech, name| match kind {
        ExternalViewerKind::Xschem => {
            Some(tech.join("xschem").join("xschemrc")).filter(|path| path.is_file())
        }
        // A list of violations has no layers.
        ExternalViewerKind::KLayout if extension != "lyrdb" => {
            let directory = tech.join("klayout");
            // Older versions of open_pdks have it one level above.
            named_file(&directory.join("tech"), name, "lyp")
                .or_else(|| named_file(&directory, name, "lyp"))
        }
        ExternalViewerKind::Magic => named_file(&tech.join("magic"), name, "magicrc"),
        _ => None,
    })
}

/// What to expect without the settings of the PDK. None for files that do not need them. Flows also work without
/// a PDK on this computer, since the Docker images have them.
fn missing_pdk_note(kind: ExternalViewerKind, extension: &OsStr, pdk: &str) -> Option<String> {
    let (effect, built_in) = match kind {
        ExternalViewerKind::KLayout if extension != "lyrdb" => (
            "layers have generic names and colors",
            "The built-in Layout Viewer knows its layers",
        ),
        ExternalViewerKind::Magic => (
            "Magic uses its default technology and may not show all layers",
            "The built-in Layout Viewer knows its layers",
        ),
        ExternalViewerKind::Xschem => (
            "symbols of the PDK may be missing",
            "The built-in schematic preview has them",
        ),
        _ => return None,
    };
    let (name, pdk) = (viewer(kind).name, pdk.trim());
    (!pdk.is_empty()).then(|| {
        format!(
            "Note: this computer has no {name} settings of the PDK '{pdk}', so {effect}. {built_in}. For {name}, install the PDK here and set PDK_ROOT"
        )
    })
}

/// The path for programs that do not understand the form that Windows has for real paths.
fn for_programs(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    let path = PathBuf::from(explorer_path(&path.to_string_lossy()));
    path
}

/// The name of a cell, unless Magic would take it for something else.
fn cell_argument(name: &str) -> Option<&str> {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let name = name.trim();
    (!name.is_empty() && !name.starts_with('-') && name.chars().all(is_plain)).then_some(name)
}

/// `roots` are directories that can contain PDKs.
pub(crate) fn plan(
    workspace: &Workspace,
    kind: ExternalViewerKind,
    artifact_path: &str,
    options: &ExternalViewerLaunchOptions,
    roots: &[PathBuf],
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
    if !path.is_file() {
        return Err(CoreError::Config(format!(
            "'{artifact_path}' is not a file"
        )));
    }
    // Also keeps scripts away from viewers, which would run them.
    if !viewer.extensions.is_empty() && !viewer.extensions.iter().any(|e| extension == *e) {
        return Err(CoreError::Config(format!(
            "{} cannot open '{artifact_path}'; it needs a file of type .{}",
            viewer.name,
            viewer.extensions.join(", .")
        )));
    }
    let path = for_programs(path);

    let mut launch = ViewerLaunch::default();
    let pdk = options.pdk.as_deref().unwrap_or_default();
    let settings = pdk_settings(kind, &extension, pdk, roots);
    if settings.is_none() {
        // The file can still be opened.
        launch.note = missing_pdk_note(kind, &extension, pdk);
    }
    if let Some(settings) = settings {
        let option = match kind {
            ExternalViewerKind::Xschem => "--rcfile",
            ExternalViewerKind::KLayout => "-l",
            _ => "-rcfile",
        };
        launch.args = vec![option.into(), settings.path.into_os_string()];
        // The settings refer to other files of the PDK this way.
        launch.env = vec![
            ("PDK_ROOT", settings.root.into_os_string()),
            ("PDK", settings.name.into()),
        ];
    }
    match kind {
        ExternalViewerKind::OpenRoadGui => {
            workspace.write(OPEN_DATABASE_FILE, OPEN_DATABASE, true)?;
            let script = workspace.locate(OPEN_DATABASE_FILE)?;
            launch.args = vec!["-gui".into(), for_programs(script).into_os_string()];
            launch.env = vec![("OPENHIGHWAY_ARTIFACT", path.into_os_string())];
        }
        ExternalViewerKind::KLayout => {
            // Otherwise, it only shows layouts, unless its own settings say something else.
            launch.args.insert(0, "-e".into());
            launch.args.push(path.into_os_string());
        }
        ExternalViewerKind::Surfer => launch.args.push(path.into_os_string()),
        ExternalViewerKind::Xschem => {
            // Symbols are searched in the current directory.
            launch.directory = path.parent().map(PathBuf::from);
            launch.args.push(path.into_os_string());
        }
        ExternalViewerKind::Magic => {
            // Its start script evaluates its arguments.
            if path.to_string_lossy().contains(['$', '[', ']', '\\', '"']) {
                return Err(CoreError::Config(format!(
                    "Magic cannot open '{artifact_path}': its path must not contain any of $ [ ] \\ \""
                )));
            }
            launch.directory = path.parent().map(PathBuf::from);
            launch.args.push(path.into_os_string());
            // A file of its own format is a cell already, but others have many.
            let cell = options.cell_name.as_deref().and_then(cell_argument);
            let cell = cell.filter(|_| extension != "mag");
            launch.args.extend(cell.map(OsString::from));
        }
        ExternalViewerKind::VsCode => match options.line.filter(|line| *line > 0) {
            Some(line) => {
                let mut position = path.into_os_string();
                position.push(format!(":{line}"));
                launch.args = vec!["-g".into(), position];
            }
            None => launch.args = vec![path.into_os_string()],
        },
    }
    // Without the program, starting it fails with a message that tells how to install it.
    let program = viewer.find();
    launch.programs = vec![program.unwrap_or_else(|| viewer.programs[0].into())];
    Ok(launch)
}

/// Opens a file of the workspace in an external viewer, with the settings of the PDK if it is installed on
/// this computer. Returns the command that was run, for showing it to people, and after it a note if the settings
/// are missing. Blocks for a moment to notice viewers that fail to start.
pub fn open_viewer(
    workspace: &Workspace,
    kind: ExternalViewerKind,
    artifact_path: &str,
    options: &ExternalViewerLaunchOptions,
) -> Result<String> {
    let viewer = viewer(kind);
    let launch = plan(workspace, kind, artifact_path, options, &pdk_roots())?;
    let command = launch.start(viewer.name, viewer.install_hint)?;
    Ok(match &launch.note {
        Some(note) => format!("{command} · {note}"),
        None => command,
    })
}

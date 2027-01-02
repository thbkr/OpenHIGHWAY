//! What the application was started with: a project file to open, and the initial workspace.

use openhighway_core::OHW_EXTENSION;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use tauri::Url;

/// A project file waiting to be opened by the UI. It cannot be sent there right away, because
/// the page may not have been loaded yet.
#[derive(Default)]
pub struct LaunchProject(Mutex<Option<String>>);

impl LaunchProject {
    pub fn set(&self, file: PathBuf) {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *pending = Some(file.to_string_lossy().into_owned());
    }

    pub fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// Directory that the user started the application in.
pub fn start_dir() -> Option<PathBuf> {
    // The launcher inside an AppImage changes the directory, its runtime keeps the original one.
    let original = std::env::var_os("APPIMAGE").and(std::env::var_os("OWD"));
    original
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
}

/// Finds the project file among the command line arguments: `openhighway-desktop chip.ohw`.
pub fn project_argument(
    arguments: impl Iterator<Item = OsString>,
    start_dir: Option<&Path>,
) -> Option<PathBuf> {
    arguments
        .filter_map(|argument| match argument.to_str() {
            Some(text) if text.starts_with("file:") => project_of_url(&Url::parse(text).ok()?),
            _ => project_file(PathBuf::from(argument)),
        })
        .map(|file| start_dir.map_or(file.clone(), |dir| dir.join(&file)))
        .next()
}

/// macOS passes files as URLs.
pub fn project_of_url(url: &Url) -> Option<PathBuf> {
    project_file(url.to_file_path().ok()?)
}

fn project_file(file: PathBuf) -> Option<PathBuf> {
    let extension = file.extension()?;
    let is_project =
        extension.eq_ignore_ascii_case(OHW_EXTENSION) || extension.eq_ignore_ascii_case("json");
    is_project.then_some(file)
}

/// Whether the application was started in a directory that somebody chose to work in. Menus,
/// archive extractors, and file managers start it in the home directory, in `/`, in a system or
/// temp directory, or where it is installed.
pub fn is_chosen_workspace(dir: &Path, home: Option<&Path>, installed_in: Option<&Path>) -> bool {
    let temp = std::env::temp_dir();
    is_chosen_workspace_with_temp(dir, home, installed_in, Some(temp.as_path()))
}

fn is_chosen_workspace_with_temp(
    dir: &Path,
    home: Option<&Path>,
    installed_in: Option<&Path>,
    temp_dir: Option<&Path>,
) -> bool {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from);
    dir.parent().is_some()
        && Some(dir) != home
        && Some(dir) != installed_in
        && !system.as_deref().is_some_and(|s| is_inside(dir, s))
        && !temp_dir.is_some_and(|t| is_inside(dir, t))
}

fn is_inside(dir: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut dir_parts = dir.components();
        for root_part in root.components() {
            let Some(dir_part) = dir_parts.next() else {
                return false;
            };
            if !dir_part
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&root_part.as_os_str().to_string_lossy())
            {
                return false;
            }
        }
        true
    }
    #[cfg(not(windows))]
    {
        dir.starts_with(root)
    }
}

/// The workspace for a start without a project: `OpenHIGHWAY` among the documents. macOS asks the user
/// whether the application may use these, and a company may keep them on a drive that is read-only. The data
/// directory of the application and the temp directory take their place then. Never fails, because
/// projects elsewhere can be opened whatever is wrong here.
///
/// If it is not the directory that comes first, there is a warning with the reasons. Whoever starts the application
/// from a file manager sees no terminal, so the UI has to show it.
pub fn default_workspace(
    documents: Option<PathBuf>,
    app_data: Option<PathBuf>,
    temp: PathBuf,
) -> (PathBuf, Option<String>) {
    let last = temp.join("openhighway");
    let wanted = [
        documents.map(|dir| dir.join("OpenHIGHWAY")),
        app_data.map(|dir| dir.join("workspace")),
        Some(last.clone()),
    ];
    let mut failures = Vec::new();
    for dir in wanted.into_iter().flatten() {
        match make_writable(&dir) {
            Ok(()) => {
                let warning = (!failures.is_empty()).then(|| {
                    format!(
                        "OpenHIGHWAY cannot write to {}. The workspace is '{}' instead. {}, or set OPENHIGHWAY_WORKSPACE to another one.",
                        failures.join(", "),
                        dir.display(),
                        access_advice()
                    )
                });
                return (dir, warning);
            }
            Err(e) => failures.push(format!("'{}' ({e})", dir.display())),
        }
    }
    let warning = format!(
        "OpenHIGHWAY has no workspace that it can write to: {}. {}, or set OPENHIGHWAY_WORKSPACE to another one.",
        failures.join(", "),
        access_advice()
    );
    (last, Some(warning))
}

fn access_advice() -> &'static str {
    match cfg!(target_os = "macos") {
        true => {
            "Allow access to that directory in System Settings > Privacy & Security > Files and Folders"
        }
        false => "Allow access to that directory",
    }
}

/// Creates a directory if necessary, and tries to write there: macOS shows no sign of a missing permission
/// before that.
fn make_writable(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!(".openhighway-{}.tmp", std::process::id()));
    match std::fs::File::create_new(&file) {
        Ok(_) => std::fs::remove_file(&file),
        // Left by a process that was killed right here.
        Err(e) if e.kind() == ErrorKind::AlreadyExists => std::fs::remove_file(&file),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(arguments: &[&str]) -> Option<PathBuf> {
        let arguments = arguments.iter().map(OsString::from);
        project_argument(arguments, Some(Path::new("/work")))
    }

    #[test]
    fn finds_the_project_argument() {
        assert_eq!(find(&["chip.ohw"]), Some("/work/chip.ohw".into()));
        assert_eq!(
            find(&["--flag", "/a/Chip 1.OHW", "/b.ohw"]),
            Some("/a/Chip 1.OHW".into())
        );
        assert_eq!(find(&["old.json"]), Some("/work/old.json".into()));
        assert_eq!(find(&[]), None);
        assert_eq!(find(&["--flag", "chip.v", "https://a.b/c.ohw.html"]), None);
    }

    #[cfg(unix)]
    #[test]
    fn understands_file_urls() {
        assert_eq!(
            find(&["file:///a/my%20chip.ohw"]),
            Some("/a/my chip.ohw".into())
        );
    }

    #[test]
    fn a_launch_project_is_taken_once() {
        let launch = LaunchProject::default();
        assert_eq!(launch.take(), None);
        launch.set("/a.ohw".into());
        launch.set("/b.ohw".into());
        assert_eq!(launch.take().as_deref(), Some("/b.ohw"));
        assert_eq!(launch.take(), None);
    }

    #[test]
    fn does_not_work_where_it_is_installed_or_in_temp() {
        let chosen = |dir: &str| {
            is_chosen_workspace_with_temp(
                Path::new(dir),
                Some(Path::new("/home/me")),
                Some(Path::new("/opt/app")),
                Some(Path::new("/tmp")),
            )
        };
        assert!(chosen("/home/me/chips"));
        assert!(chosen("/opt/app/chips"));
        assert!(!chosen("/home/me"));
        assert!(!chosen("/"));
        assert!(!chosen("/opt/app"));
        assert!(!chosen("/tmp"));
        assert!(!chosen("/tmp/BNZ.6b2be2262"));
    }

    /// A home directory that is deleted at the end, whatever permissions its directories have.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let dir = format!("openhighway-home-{}-{name}", std::process::id());
            let dir = std::env::temp_dir().join(dir);
            std::fs::create_dir_all(dir.join("Documents")).unwrap();
            Self(dir)
        }

        fn start(&self) -> (PathBuf, Option<String>) {
            let dir = |name: &str| self.0.join(name);
            default_workspace(Some(dir("Documents")), Some(dir("data")), dir("temp"))
        }

        /// The workspace, if the user is told that it is not where it should be: each of the others with a reason,
        /// and what is used instead.
        fn fallback(&self, others: &[&str]) -> PathBuf {
            let (workspace, warning) = self.start();
            let warning = warning.expect("a warning");
            for other in others {
                let failed = format!("'{}' (", self.0.join(other).display());
                assert!(warning.contains(&failed), "{failed}: {warning}");
            }
            let used = format!("The workspace is '{}' instead.", workspace.display());
            assert!(warning.contains(&used), "{warning}");
            assert!(warning.contains("OPENHIGHWAY_WORKSPACE"), "{warning}");
            workspace
        }

        #[cfg(unix)]
        fn chmod(&self, path: &str, mode: u32) {
            let permissions = std::os::unix::fs::PermissionsExt::from_mode(mode);
            std::fs::set_permissions(self.0.join(path), permissions).unwrap();
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            #[cfg(unix)]
            for path in ["Documents", "Documents/OpenHIGHWAY"] {
                if self.0.join(path).is_dir() {
                    self.chmod(path, 0o755);
                }
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn is_empty(dir: &Path) -> bool {
        dir.read_dir().unwrap().next().is_none()
    }

    #[test]
    fn the_workspace_is_among_the_documents() {
        let home = Home::new("usual");
        let documents = home.0.join("Documents/OpenHIGHWAY");
        for _ in 0..2 {
            assert_eq!(home.start(), (documents.clone(), None));
            assert!(is_empty(&documents));
        }
        // Without a home directory
        let temp = home.0.join("temp");
        let (found, warning) = default_workspace(None, None, temp.clone());
        assert_eq!(found, temp.join("openhighway"));
        assert_eq!(warning, None, "nothing better has failed");
        assert!(is_empty(&found));
    }

    #[cfg(unix)]
    #[test]
    fn read_only_documents_do_not_stop_the_start() {
        let home = Home::new("read-only");
        home.chmod("Documents", 0o555);
        let probe = home.0.join("Documents/probe");
        if std::fs::write(&probe, "").is_ok() {
            // Permissions do not hold back root. The next test covers the same for everybody.
            eprintln!("skipped: this user may write to read-only directories");
            return;
        }
        let data = home.0.join("data/workspace");
        assert_eq!(home.fallback(&["Documents/OpenHIGHWAY"]), data);
        assert!(is_empty(&data));

        // The directory is there from an earlier start, but nobody may write to it any more.
        home.chmod("Documents", 0o755);
        std::fs::create_dir(home.0.join("Documents/OpenHIGHWAY")).unwrap();
        home.chmod("Documents/OpenHIGHWAY", 0o555);
        assert_eq!(home.fallback(&["Documents/OpenHIGHWAY"]), data);
    }

    #[test]
    fn the_start_goes_on_whatever_is_in_the_way() {
        let home = Home::new("blocked");
        // A file fails for everybody, also for root.
        let block = |path: &str| std::fs::write(home.0.join(path), "").unwrap();
        block("Documents/OpenHIGHWAY");
        let data = home.0.join("data/workspace");
        assert_eq!(home.fallback(&["Documents/OpenHIGHWAY"]), data);
        assert!(is_empty(&data));

        std::fs::remove_dir_all(home.0.join("data")).unwrap();
        block("data");
        let temp = home.0.join("temp/openhighway");
        let others = ["Documents/OpenHIGHWAY", "data/workspace"];
        assert_eq!(home.fallback(&others), temp);
        assert!(is_empty(&temp));

        // The application starts even then. It can still open projects in other places.
        std::fs::remove_dir_all(home.0.join("temp")).unwrap();
        block("temp");
        let (workspace, warning) = home.start();
        assert_eq!(workspace, temp);
        let warning = warning.unwrap();
        assert!(
            warning.contains("has no workspace that it can write to"),
            "{warning}"
        );
        assert!(!warning.contains("instead"), "{warning}");

        // Once there is nothing in the way any more, there is nothing to tell either.
        std::fs::remove_file(home.0.join("Documents/OpenHIGHWAY")).unwrap();
        let documents = home.0.join("Documents/OpenHIGHWAY");
        assert_eq!(home.start(), (documents, None));
    }
}

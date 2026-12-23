//! What the application was started with: a project file to open, and the initial workspace.

use openhighway_core::OHW_EXTENSION;
use std::ffi::OsString;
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
}

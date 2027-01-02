//! Files that people save somewhere on their computer, outside of the workspace as well.

use openhighway_core::{CoreError, Result};
use std::path::Path;

use crate::atomic;
use crate::files::write_failed;

/// Like [`export_file`], for a text.
pub fn export_text(path: &str, text: &str) -> Result<()> {
    export_file(path, text.as_bytes())
}

/// Writes a file to an absolute path that someone has chosen, in a dialog of the system for example, creating the
/// directories above it. A file that is there is replaced in one step, or stays as it is if that fails.
///
/// Nothing confines the path to the workspace, so this is not for requests from other computers.
pub fn export_file(path: &str, content: &[u8]) -> Result<()> {
    if path.trim().is_empty() {
        let problem = "the path of the file to save is required";
        return Err(CoreError::Config(problem.into()));
    }
    let target = Path::new(path);
    // Applications that are started from a desktop have no directory that anyone would look into.
    if !target.is_absolute() {
        let problem = format!("'{path}' is not an absolute path");
        return Err(CoreError::Config(problem));
    }
    // What a link points to is replaced, and not the link.
    let real = target.canonicalize();
    let target = real.as_deref().unwrap_or(target);
    if target.is_dir() || path.ends_with(std::path::is_separator) {
        return Err(CoreError::Config(format!("'{path}' is a directory")));
    }
    atomic::write_path(target, content).map_err(write_failed(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Fixture;

    #[test]
    fn texts_are_saved_as_they_are() {
        let fixture = Fixture::new();
        let names = |dir: &str| {
            let entries = std::fs::read_dir(fixture.root.join(dir)).unwrap();
            let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<String> = names.collect();
            names.sort();
            names
        };
        let save = |path: &str, text: &str| {
            let path = fixture.root.join(path);
            export_text(path.to_str().unwrap(), text)
        };
        let read = |path: &str| std::fs::read_to_string(fixture.root.join(path)).unwrap();
        // The directories are new, and then the file is replaced by a shorter one.
        for text in ["µm → Ω\r\nlast line without an end", "short\n", ""] {
            save("my logs/2026/run 1.log", text).unwrap();
            assert_eq!(read("my logs/2026/run 1.log"), text);
            assert_eq!(names("my logs/2026"), ["run 1.log"]);
        }

        // Nothing is left behind if it fails.
        fixture.put("logs/kept/a.log", "a");
        fixture.put("file", "text");
        for (path, expected) in [
            ("logs/kept", "is a directory"),
            ("logs/new/", "is a directory"),
            ("file/a.log", "file/a.log'"),
        ] {
            let error = save(path, "text").unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert_eq!(names("logs"), ["kept"]);
        assert_eq!(names("logs/kept"), ["a.log"]);
        assert_eq!(read("file"), "text");
        for path in ["", " \t", "run.log", "../run.log"] {
            let error = export_text(path, "text").unwrap_err();
            assert!(matches!(error, CoreError::Config(_)), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_and_permissions_stay() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let fixture = Fixture::new();
        fixture.put("real/run.log", "old");
        let (real, link) = (
            fixture.root.join("real/run.log"),
            fixture.root.join("run.log"),
        );
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&real, &link).unwrap();
        export_text(link.to_str().unwrap(), "new").unwrap();
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        assert!(link.is_symlink());
        let mode = real.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }
}

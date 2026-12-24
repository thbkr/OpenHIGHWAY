//! Finds command line tools that are installed, but missing from `PATH`: applications started from
//! a desktop often get a shorter one than terminals do.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The `docker` command. Just its name if it is on `PATH`, or if it is nowhere.
pub(crate) fn docker() -> PathBuf {
    installed("docker", docker_locations)
}

/// The `ssh` command, see [`docker`].
pub(crate) fn ssh() -> PathBuf {
    installed("ssh", ssh_locations)
}

fn installed(name: &str, locations: fn(System, Variable) -> Vec<PathBuf>) -> PathBuf {
    let Some(system) = System::CURRENT else {
        return name.into();
    };
    let variable: Variable = &|name| std::env::var_os(name).filter(|value| !value.is_empty());
    choose(
        name,
        variable("PATH").as_deref(),
        locations(system, variable),
        Path::is_file,
    )
}

/// Systems on which tools have a usual location that may be missing from `PATH`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum System {
    Windows,
    MacOs,
}

impl System {
    const CURRENT: Option<Self> = if cfg!(windows) {
        Some(Self::Windows)
    } else if cfg!(target_os = "macos") {
        Some(Self::MacOs)
    } else {
        None
    };
}

/// Looks up an environment variable.
type Variable<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// Where Docker Desktop and others put the command, most likely first.
fn docker_locations(system: System, variable: Variable) -> Vec<PathBuf> {
    if system == System::MacOs {
        return [
            "/usr/local/bin/docker",
            "/opt/homebrew/bin/docker",
            "/Applications/Docker.app/Contents/Resources/bin/docker",
        ]
        .map(PathBuf::from)
        .to_vec();
    }
    const DESKTOP: &[&str] = &["Docker", "Docker", "resources", "bin", "docker.exe"];
    let below = |directory: Option<OsString>, parts: &[&str]| {
        Some(PathBuf::from(directory?).join(parts.iter().collect::<PathBuf>()))
    };
    let locations = [
        below(variable("ProgramFiles"), DESKTOP),
        below(Some(r"C:\Program Files".into()), DESKTOP),
        below(
            variable("ProgramData"),
            &["DockerDesktop", "version-bin", "docker.exe"],
        ),
        below(
            variable("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs").into()),
            DESKTOP,
        ),
        below(variable("USERPROFILE"), &[".docker", "bin", "docker.exe"]),
    ];
    locations.into_iter().flatten().collect()
}

/// OpenSSH is an optional feature of Windows. Other systems have it on `PATH`.
fn ssh_locations(system: System, variable: Variable) -> Vec<PathBuf> {
    let root = variable("SystemRoot").filter(|_| system == System::Windows);
    let ssh = |root| PathBuf::from(root).join("System32").join("OpenSSH");
    root.map(|root| ssh(root).join("ssh.exe"))
        .into_iter()
        .collect()
}

/// The name alone if it is on `path`, so that the system resolves it as usual, and otherwise the
/// first location that exists.
fn choose(
    name: &str,
    path: Option<&OsStr>,
    locations: Vec<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut directories = path.into_iter().flat_map(std::env::split_paths);
    let on_path = directories.any(|dir| !dir.as_os_str().is_empty() && exists(&dir.join(&file)));
    let location = locations
        .into_iter()
        .find(|location| !on_path && exists(location));
    location.unwrap_or_else(|| name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(name: &str) -> Option<OsString> {
        let value = match name {
            "ProgramFiles" => "P",
            "ProgramData" => "D",
            "LOCALAPPDATA" => "L",
            "USERPROFILE" => "U",
            "SystemRoot" => "W",
            _ => return None,
        };
        Some(value.into())
    }

    fn path(parts: &[&str]) -> PathBuf {
        parts.iter().collect()
    }

    #[test]
    fn usual_locations_of_docker() {
        let desktop = ["Docker", "Docker", "resources", "bin", "docker.exe"];
        let below = |parts: &[&str]| path(&[parts, &desktop[..]].concat());
        assert_eq!(
            docker_locations(System::Windows, &windows),
            [
                below(&["P"]),
                below(&[r"C:\Program Files"]),
                path(&["D", "DockerDesktop", "version-bin", "docker.exe"]),
                below(&["L", "Programs"]),
                path(&["U", ".docker", "bin", "docker.exe"]),
            ]
        );
        // Without the variables, only the fixed location is left.
        assert_eq!(
            docker_locations(System::Windows, &|_| None),
            [below(&[r"C:\Program Files"])]
        );
        assert_eq!(docker_locations(System::MacOs, &|_| None).len(), 3);
    }

    #[test]
    fn usual_location_of_ssh() {
        let expected = path(&["W", "System32", "OpenSSH", "ssh.exe"]);
        assert_eq!(ssh_locations(System::Windows, &windows), [expected]);
        assert!(ssh_locations(System::Windows, &|_| None).is_empty());
        assert!(ssh_locations(System::MacOs, &windows).is_empty());
    }

    #[test]
    fn path_goes_first() {
        let file = format!("docker{}", std::env::consts::EXE_SUFFIX);
        let search = std::env::join_paths(["a", "b"]).unwrap();
        let locations = || vec![path(&["x", "docker"]), path(&["y", "docker"])];
        let chosen = |existing: &[PathBuf]| {
            let exists = |p: &Path| existing.iter().any(|e| e == p);
            choose("docker", Some(&search), locations(), exists)
        };
        let on_path = Path::new("b").join(&file);
        let [first, second] = [path(&["x", "docker"]), path(&["y", "docker"])];
        assert_eq!(chosen(&[on_path, first.clone()]), Path::new("docker"));
        assert_eq!(chosen(&[second.clone()]), second);
        assert_eq!(chosen(&[second, first.clone()]), first);
        // The error message then tells how to install it.
        assert_eq!(chosen(&[]), Path::new("docker"));
        let without_path = choose("docker", None, locations(), |p| p == first);
        assert_eq!(without_path, first);
    }
}

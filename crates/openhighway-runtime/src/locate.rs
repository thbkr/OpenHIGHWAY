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
    choose(
        name,
        environment("PATH").as_deref(),
        || system_path(&environment),
        locations(system, &environment),
        Path::is_file,
    )
}

/// An environment variable, unless it is empty.
fn environment(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// Location of a program on this computer: on `PATH`, where the system has it for new processes, or else
/// at one of the given paths. The program is not started.
///
/// Those paths may begin with a variable, such as `%ProgramFiles%\KLayout` or `%HOME%/.cargo`.
pub fn find_program(name: &str, locations: &[&str]) -> Option<PathBuf> {
    let locations = locations.iter().filter_map(|path| {
        let path = expand(path, &environment);
        // The variable is not set.
        (!path.contains('%')).then(|| PathBuf::from(path))
    });
    let path = environment("PATH").into_iter();
    let search = path.chain(std::iter::once_with(|| system_path(&environment)).flatten());
    let file = file_name(name);
    let mut found = search.filter_map(|path| find_on(&path, &file, Path::is_file));
    found
        .next()
        .or_else(|| locations.into_iter().find(|path| path.is_file()))
}

fn file_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn find_on(path: &OsStr, file: &str, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let directories = std::env::split_paths(path).filter(|dir| !dir.as_os_str().is_empty());
    directories.map(|dir| dir.join(file)).find(|p| exists(p))
}

/// The search path that programs get which are started from now on. An installer changes it only for
/// those, and also the application that it starts at its end still has the old one.
#[cfg(windows)]
fn system_path(variable: Variable) -> Option<OsString> {
    let parts = crate::registry::path_values();
    // In this order, as Windows itself does it.
    let parts: Vec<String> = parts.iter().map(|text| expand(text, variable)).collect();
    Some(parts.join(";").into()).filter(|path: &OsString| !path.is_empty())
}

/// Package managers for macOS, which only terminals search.
#[cfg(target_os = "macos")]
fn system_path(_: Variable) -> Option<OsString> {
    Some("/usr/local/bin:/opt/homebrew/bin".into())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_path(_: Variable) -> Option<OsString> {
    None
}

/// Replaces `%NAME%`. Unknown variables stay as they are, and values are not expanded again.
fn expand(text: &str, variable: Variable) -> String {
    let mut expanded = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        let (before, after) = rest.split_at(start);
        expanded += before;
        let Some(end) = after[1..].find('%') else {
            rest = after;
            break;
        };
        let name = &after[1..=end];
        match variable(name) {
            Some(value) if !name.is_empty() => {
                expanded += &value.to_string_lossy();
                rest = &after[end + 2..];
            }
            // The second sign may begin the next name.
            _ => {
                expanded += &after[..=end];
                rest = &after[end + 1..];
            }
        }
    }
    expanded + rest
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
        // Docker Desktop, installed for one user.
        below(
            variable("LOCALAPPDATA"),
            &[
                "Programs",
                "DockerDesktop",
                "resources",
                "bin",
                "docker.exe",
            ],
        ),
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

/// The name alone if it is on `path`, so that the system resolves it as usual. Otherwise the file on the
/// path of the system, or the first location that exists.
fn choose(
    name: &str,
    path: Option<&OsStr>,
    system_path: impl FnOnce() -> Option<OsString>,
    locations: Vec<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let file = file_name(name);
    if path.is_some_and(|path| find_on(path, &file, &exists).is_some()) {
        return name.into();
    }
    let found = system_path().and_then(|path| find_on(&path, &file, &exists));
    found
        .or_else(|| locations.into_iter().find(|location| exists(location)))
        .unwrap_or_else(|| name.into())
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
                path(&[
                    "L",
                    "Programs",
                    "DockerDesktop",
                    "resources",
                    "bin",
                    "docker.exe"
                ]),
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
            let system_path = || Some("s".into());
            choose("docker", Some(&search), system_path, locations(), exists)
        };
        let on_path = Path::new("b").join(&file);
        let [first, second] = [path(&["x", "docker"]), path(&["y", "docker"])];
        let on_system_path = Path::new("s").join(&file);
        assert_eq!(
            chosen(&[on_path, on_system_path.clone(), first.clone()]),
            Path::new("docker")
        );
        assert_eq!(
            chosen(&[first.clone(), on_system_path.clone()]),
            on_system_path
        );
        assert_eq!(chosen(&[second.clone()]), second);
        assert_eq!(chosen(&[second, first.clone()]), first);
        // The error message then tells how to install it.
        assert_eq!(chosen(&[]), Path::new("docker"));
        let without_path = choose("docker", None, || None, locations(), |p| p == first);
        assert_eq!(without_path, first);
    }

    #[test]
    fn variables_are_expanded_once() {
        let variable = |name: &str| match name {
            "A" => Some("%B%".into()),
            "B" => Some("b".into()),
            _ => None,
        };
        for (text, expected) in [
            (r"C:\x;%B%\bin", r"C:\x;b\bin"),
            ("%A%%B%", "%B%b"),
            ("%NONE%/x", "%NONE%/x"),
            ("%NONE%B%", "%NONEb"),
            ("50%", "50%"),
            ("%%B%", "%b"),
            ("", ""),
        ] {
            assert_eq!(expand(text, &variable), expected, "{text}");
        }
    }

    #[test]
    fn programs_are_found_without_starting_them() {
        let dir = std::env::temp_dir().join(format!("openhighway-locate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("openhighway-no-such-tool");
        std::fs::write(&program, "").unwrap();
        let find = |locations: &[&str]| find_program("openhighway-no-such-tool", locations);
        assert_eq!(find(&["%OPENHIGHWAY_NONE%/x", "/none/x"]), None);
        let location = program.to_string_lossy();
        assert_eq!(find(&["/none/x", &location]), Some(program));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

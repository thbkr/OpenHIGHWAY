//! How to start Docker on this computer.

use std::path::Path;

use crate::find_program;

const GET_DOCKER: &str = "Install Docker (https://docs.docker.com/get-started/get-docker/), start it, and make sure that your user may access it.";

/// What to do if Docker does not answer, and a command that does it.
pub fn start_docker() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        start_docker_on_macos(
            Path::new("/Applications/Docker.app").exists(),
            find_program("colima", &[]).is_some(),
        )
    } else if cfg!(windows) {
        (GET_DOCKER, "docker desktop start")
    } else {
        (GET_DOCKER, "sudo systemctl start docker")
    }
}

/// What the client says if it does not get an answer, in lower case. That depends on its version and on the system.
const NO_ANSWER: [&str; 5] = [
    "cannot connect to the docker daemon",
    "failed to connect to the docker api",
    "docker daemon is not running",
    "error during connect",
    "open //./pipe/docker",
];

/// Whether the message of a client is about Docker as a whole, and not about an image or a container.
pub(crate) fn is_stopped(message: &str) -> bool {
    let message = message.to_lowercase();
    NO_ANSWER.iter().any(|text| message.contains(text))
}

/// Lines for the end of an error message, with what [`start_docker`] knows. They begin with a new one, because
/// messages of Docker have no end that could be told apart from it, and the command is alone in its line, so that it
/// can be copied.
pub(crate) fn advice() -> String {
    advice_with(start_docker())
}

fn advice_with((hint, command): (&str, &str)) -> String {
    format!("\nDocker is not installed or not running. {hint}\nCommand: {command}")
}

/// There are several ways to have Docker on macOS, and only one of them has an application of this name.
fn start_docker_on_macos(has_desktop: bool, has_colima: bool) -> (&'static str, &'static str) {
    match (has_desktop, has_colima) {
        (true, _) => (
            "Docker Desktop is installed. Start it, and wait until it is ready.",
            "open -a Docker",
        ),
        (false, true) => (
            "Colima is installed. Start it, and give it enough memory for the tools, for example with `--memory 8`.",
            "colima start",
        ),
        (false, false) => (
            "Install Docker Desktop (https://docs.docker.com/desktop/setup/install/mac-install/) or Colima (https://github.com/abiosoft/colima), and start it.",
            "brew install colima docker && colima start",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_only_opens_docker_desktop_if_it_is_there() {
        let (_, command) = start_docker_on_macos(true, true);
        assert_eq!(command, "open -a Docker");
        let (hint, command) = start_docker_on_macos(false, true);
        assert_eq!(command, "colima start");
        assert!(hint.contains("Colima"), "{hint}");
        let (hint, command) = start_docker_on_macos(false, false);
        assert!(!command.contains("open -a"), "{command}");
        assert!(
            hint.contains("Docker Desktop") && hint.contains("Colima"),
            "{hint}"
        );
    }

    #[test]
    fn errors_tell_how_to_start_docker() {
        let advice = advice_with(start_docker_on_macos(false, true));
        assert!(advice.contains("Colima is installed. Start it"), "{advice}");
        assert!(advice.ends_with("Command: colima start"), "{advice}");
        for message in [
            "Cannot connect to the Docker daemon at unix:///Users/me/.colima/default/docker.sock. Is the docker daemon running?",
            "failed to connect to the docker API at unix:///var/run/docker.sock; check if the path is correct",
            "error during connect: Get \"http://%2F%2F.%2Fpipe%2FdockerDesktopLinuxEngine/v1.51/version\": open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified.",
        ] {
            assert!(is_stopped(message), "{message}");
        }
        assert!(!is_stopped(
            "Error response from daemon: No such image: a:b"
        ));
    }
}

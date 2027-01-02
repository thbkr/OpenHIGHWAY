//! What to tell somebody whose execution target lacks a tool.

use openhighway_core::ExecutionTargetConfig;
use openhighway_runtime::DockerImageFamily;

/// How to install a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    /// A command that works on Linux and macOS.
    Command(&'static str),
    /// The names of its packages for Debian and Ubuntu, and for Homebrew.
    Package {
        apt: &'static str,
        brew: &'static str,
    },
}

pub(crate) const VERILATOR: Install = Install::Package {
    apt: "verilator",
    brew: "verilator",
};
pub(crate) const ICARUS_VERILOG: Install = Install::Package {
    apt: "iverilog",
    brew: "icarus-verilog",
};

/// What an execution target runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    Linux,
    MacOs,
    /// Has no POSIX shell, which all flows need, so the tools have to run in Docker.
    Windows,
}

impl System {
    fn of(target: &ExecutionTargetConfig) -> Self {
        match target {
            ExecutionTargetConfig::Local { .. } if cfg!(target_os = "macos") => Self::MacOs,
            ExecutionTargetConfig::Local { .. } if cfg!(windows) => Self::Windows,
            // Containers and lab servers do, whatever this computer is.
            _ => Self::Linux,
        }
    }
}

const INSTALL_DOCKER: &str = "winget install --exact --id Docker.DockerDesktop";

impl Install {
    /// For a terminal on the target.
    pub(crate) fn command(self, target: &ExecutionTargetConfig) -> String {
        self.command_on(System::of(target))
    }

    fn command_on(self, system: System) -> String {
        match (system, self) {
            (System::Windows, _) => INSTALL_DOCKER.into(),
            (_, Self::Command(command)) => command.into(),
            (System::Linux, Self::Package { apt, .. }) => format!("sudo apt install {apt}"),
            (System::MacOs, Self::Package { brew, .. }) => format!("brew install {brew}"),
        }
    }

    /// Ends an error message, without a period. `install` is the advice for a target that can have the
    /// tool, such as "Install it". The image of ngspice and the simulators always works.
    pub(crate) fn advice(self, target: &ExecutionTargetConfig, install: &str) -> String {
        self.advice_on(System::of(target), install)
    }

    fn advice_on(self, system: System, install: &str) -> String {
        let command = self.command_on(system);
        let image = DockerImageFamily::IicOsicTools.default_image();
        match system {
            System::Windows => format!(
                "Choose Docker as the execution target, with the image {image}. `{command}` installs Docker Desktop"
            ),
            _ => format!("{install} (e.g. `{command}`), or use the Docker image {image}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_those_of_the_system() {
        for (system, command) in [
            (System::Linux, "sudo apt install iverilog"),
            (System::MacOs, "brew install icarus-verilog"),
            (System::Windows, INSTALL_DOCKER),
        ] {
            assert_eq!(ICARUS_VERILOG.command_on(system), command);
            let advice = ICARUS_VERILOG.advice_on(system, "Install it");
            assert!(advice.contains(&format!("`{command}`")), "{advice}");
            assert!(advice.contains("hpretl/iic-osic-tools"), "{advice}");
        }
        let pip = Install::Command("pip install it");
        assert_eq!(pip.command_on(System::MacOs), "pip install it");
        assert_eq!(pip.command_on(System::Windows), INSTALL_DOCKER);
    }

    /// Whatever this computer is.
    #[test]
    fn containers_and_servers_run_linux() {
        let docker = ExecutionTargetConfig::Docker {
            image: "auto".into(),
            mounts: vec![],
        };
        let server = ExecutionTargetConfig::SshRemote {
            host: "lab".into(),
            user: "eda".into(),
            port: 22,
            remote_workdir: "work".into(),
            apptainer_image: None,
            slurm_partition: None,
        };
        for target in [docker, server] {
            assert_eq!(System::of(&target), System::Linux, "{target:?}");
        }
        let local = System::of(&ExecutionTargetConfig::Local { tool_root: None });
        assert_eq!(local == System::Linux, cfg!(target_os = "linux"));
    }
}

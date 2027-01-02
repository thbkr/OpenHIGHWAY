//! Keeps console windows of background tools off the screen.

/// `CREATE_NO_WINDOW` of the Windows API.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Must be called for every command that is started in the background. On Windows, console programs
/// such as `docker` and `ssh` would otherwise flash up a window each time, because the desktop
/// application has no console that they could share. Does nothing on other systems.
///
/// Not for programs with a window of their own, which would stay hidden, too. For commands of
/// Tokio, pass `command.as_std_mut()`.
pub fn hide_console_window(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
    command
}

#[cfg(test)]
mod tests {
    /// A command without the call is only noticed on Windows, where these tests do not run.
    #[test]
    fn every_command_is_hidden() {
        let sources = [
            ("docker.rs", include_str!("docker.rs")),
            ("lib.rs", include_str!("lib.rs")),
            ("locate.rs", include_str!("locate.rs")),
            ("process.rs", include_str!("process.rs")),
            ("ssh.rs", include_str!("ssh.rs")),
        ];
        for (name, code) in sources {
            let code = code.split("#[cfg(test)]").next().unwrap();
            for call in code.split("Command::new(").skip(1) {
                // Either hidden at once, or passed to `StreamedProcess`, which does it.
                let next: String = call.chars().take(200).collect();
                assert!(
                    next.contains("hide_console_window") || next.contains("StreamedProcess::spawn"),
                    "{name}: {next}"
                );
            }
        }
        let process = include_str!("process.rs");
        let spawn = process.split(".spawn()").next().unwrap();
        assert!(spawn.contains("hide_console_window(cmd.as_std_mut())"));
    }
}

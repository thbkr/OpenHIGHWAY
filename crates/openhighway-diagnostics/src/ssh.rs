//! Why a Linux server cannot be reached, from what `ssh` says about it.

use openhighway_core::{ExecutionTargetConfig, LogLine, LogSeverity};

use crate::scan::{Evidence, Found, Signal, scan};

/// A failed connection in words that tell what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshProblem {
    pub title: &'static str,
    pub summary: String,
    /// Label and command for a terminal, if the host can be pasted there.
    pub command: Option<(&'static str, String)>,
}

/// Explains an error of a connection to a server. None if it is of another kind.
pub fn explain_ssh(target: &ExecutionTargetConfig, error: &str) -> Option<SshProblem> {
    let line = |text: &str| LogLine {
        seq: 0,
        timestamp: Default::default(),
        node_id: None,
        severity: LogSeverity::Error,
        text: text.into(),
    };
    let lines: Vec<LogLine> = error.lines().map(line).collect();
    Some(find(target, &scan(&lines))?.0)
}

/// The first cause among everything that a log says about the connection.
pub(crate) fn find<'a>(
    target: &ExecutionTargetConfig,
    found: &'a Found,
) -> Option<(SshProblem, &'a Evidence)> {
    let ExecutionTargetConfig::SshRemote {
        host, port, user, ..
    } = target
    else {
        return None;
    };
    let mut signals = Signal::SSH.into_iter();
    let (signal, evidence) = signals.find_map(|s| Some((s, found.get(s)?)))?;

    let (host, user) = (host.trim(), user.trim());
    let destination = match user {
        "" => host.to_string(),
        user => format!("{user}@{host}"),
    };
    let login = (
        "Log in from a terminal",
        format!("ssh -p {port} {destination}"),
    );
    let (title, summary, command) = match signal {
        Signal::SshNoClient => (
            "The SSH client is missing",
            "The program `ssh` was not found on this computer. Install the OpenSSH client, and make sure that `ssh` works in a terminal.".into(),
            None,
        ),
        Signal::SshNoHost => (
            "The server name is unknown",
            format!(
                "No server with the name '{host}' was found. Check the host in the target settings for typing mistakes, connect to the VPN if the server is in a private network, or enter its IP address."
            ),
            Some(login),
        ),
        Signal::SshRefused => (
            "The server refused the connection",
            format!(
                "'{host}' can be reached, but nothing accepts SSH connections on port {port}. Check the port in the target settings, and whether the SSH server (sshd) is running there."
            ),
            Some(login),
        ),
        Signal::SshTimeout => (
            "The server did not answer",
            format!(
                "There was no answer from '{host}' on port {port}. Check whether the server is switched on, whether you are connected to its network or VPN, and whether a firewall blocks the port."
            ),
            Some(login),
        ),
        Signal::SshChangedKey => {
            let known_as = match port {
                22 => host.to_string(),
                port => format!("\"[{host}]:{port}\""),
            };
            (
                "The host key of the server has changed",
                format!(
                    "'{host}' identified itself with another key than before. This happens after a new installation, but also if somebody intercepts the connection. Ask the administrator whether the key was changed. Only then remove the old one, and log in once from a terminal to accept the new one."
                ),
                Some((
                    "Remove the old host key",
                    format!("ssh-keygen -R {known_as}"),
                )),
            )
        }
        Signal::SshUnknownKey => (
            "The host key of the server is not accepted yet",
            format!(
                "This computer has never confirmed the identity of '{host}'. Log in once from a terminal, compare the fingerprint with the one of the administrator, and accept it."
            ),
            Some(login),
        ),
        Signal::SshDenied => {
            let who = match user {
                "" => "your user name".into(),
                user => format!("the user '{user}'"),
            };
            let copy = match cfg!(windows) {
                // Windows comes without `ssh-copy-id`.
                true => login,
                false => (
                    "Copy your key to the server",
                    format!("ssh-copy-id -p {port} {destination}"),
                ),
            };
            (
                "The server denied the login",
                format!(
                    "'{host}' did not accept the login of {who}. Check the user name. Nobody can type a password here, so that the login needs a key: its public part has to be in ~/.ssh/authorized_keys on the server, and the private one must be in the SSH agent (ssh-add) or have no passphrase."
                ),
                Some(copy),
            )
        }
        _ => (
            "The connection to the server was lost",
            format!(
                "The connection to '{host}' broke off while it was in use. Check the network or VPN and whether the server is still running, then try again."
            ),
            Some(login),
        ),
    };
    let problem = SshProblem {
        title,
        summary,
        command: command.filter(|_| is_plain(&destination)),
    };
    Some((problem, evidence))
}

/// Whether a value can be pasted into a terminal as part of a command.
fn is_plain(value: &str) -> bool {
    let is_safe = |c: char| c.is_ascii_alphanumeric() || "@.:_-".contains(c);
    !value.is_empty() && !value.starts_with('-') && value.chars().all(is_safe)
}

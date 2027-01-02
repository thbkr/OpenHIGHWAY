use super::*;
use crate::tests::TempDir;

fn runtime(host: &str, dir: &TempDir) -> SshRemoteRuntime {
    let target = SshTarget {
        host: host.into(),
        port: 22,
        user: String::new(),
        remote_workdir: "work".into(),
        apptainer_image: None,
        slurm_partition: None,
    };
    SshRemoteRuntime {
        // Whoever runs the tests may have set one.
        agent_bin: None,
        ..SshRemoteRuntime::new(target, dir.0.clone())
    }
}

/// The start of a program for Linux.
fn put_elf(path: &Path, machine: u8) {
    let mut header = [0u8; 20];
    header[..4].copy_from_slice(b"\x7fELF");
    header[18] = machine;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, header).unwrap();
}

#[test]
fn the_agent_of_the_release_package_is_found() {
    const NAME: &str = "openhighway-agent-Linux-x86_64";
    let (x86_64, aarch64) = (62, 183);
    let dir = TempDir::new();
    let bin = dir.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("openhighway-desktop");
    let mut runtime = runtime("lab", &dir);
    let find = |runtime: &SshRemoteRuntime, platform: &str| {
        runtime.find_agent_binary(platform, Some(&program))
    };
    assert_eq!(find(&runtime, "Linux-x86_64").unwrap(), None);
    assert_eq!(
        runtime.find_agent_binary("Linux-x86_64", None).unwrap(),
        None
    );

    // Whatever is added comes before the others: `.deb` and AppImage, macOS, and archives and Windows.
    for bundle in [
        "../share/openhighway",
        "../lib/OpenHIGHWAY",
        "../Resources",
        "resources",
        "",
    ] {
        let agent = bin.join(bundle).join(NAME);
        put_elf(&agent, x86_64);
        assert_eq!(find(&runtime, "Linux-x86_64").unwrap(), Some(agent));
        assert_eq!(find(&runtime, "Linux-aarch64").unwrap(), None);
    }
    // The one of a developer, for the computer that it was built on.
    let own = bin.join("openhighway-agent");
    put_elf(&own, aarch64);
    assert_eq!(find(&runtime, "Linux-aarch64").unwrap(), Some(own.clone()));
    // Neither a download that went wrong nor one for another platform.
    std::fs::write(bin.join(NAME), "Not Found").unwrap();
    let found = find(&runtime, "Linux-x86_64").unwrap().unwrap();
    assert_eq!(found, bin.join("resources").join(NAME));

    // The configured one goes first, and is never replaced by another one.
    let configured = dir.0.join("configured");
    put_elf(&configured, x86_64);
    runtime = runtime.with_agent_bin(configured.clone());
    assert_eq!(find(&runtime, "Linux-x86_64").unwrap(), Some(configured));
    let error = find(&runtime, "Linux-aarch64").unwrap_err().to_string();
    assert!(error.contains("is for Linux-x86_64, but 'lab' is Linux-aarch64"));
}

#[test]
fn a_package_for_debian_has_it_below_usr_lib() {
    let locations = bundled_locations(Some(Path::new("/usr/bin/openhighway-desktop")), "agent");
    assert!(locations.contains(&"/usr/bin/../lib/OpenHIGHWAY/agent".into()));
}

/// Connects through a stand-in for `ssh`, whose server has the home directory `home`.
fn connected(host: &str, dir: &TempDir) -> SshRemoteRuntime {
    let ssh = dir.0.join("ssh");
    if !ssh.exists() {
        let fake = "../../apps/remote-agent/tests/bin/fake-ssh.sh";
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join(fake);
        std::os::unix::fs::symlink(fake, &ssh).unwrap();
    }
    runtime(host, dir).with_ssh_bin(ssh)
}

#[tokio::test]
async fn an_agent_on_the_server_is_found_without_a_login_shell() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let install = |path: &str, mode| {
        let agent = dir.0.join("home").join(path);
        std::fs::create_dir_all(agent.parent().unwrap()).unwrap();
        std::fs::write(&agent, "").unwrap();
        std::fs::set_permissions(&agent, PermissionsExt::from_mode(mode)).unwrap();
    };
    let agent = async || connected("lab", &dir).install_agent().await;
    std::fs::create_dir_all(dir.0.join("home")).unwrap();
    assert!(agent().await.is_err());
    // One that nobody can start does not count.
    install(".local/bin/openhighway-agent", 0o644);
    assert!(agent().await.is_err());
    install(".local/bin/openhighway-agent", 0o755);
    assert_eq!(agent().await.unwrap(), IN_HOME);
    // This one is on the `PATH`.
    install("bin/openhighway-agent", 0o755);
    assert_eq!(agent().await.unwrap(), ON_PATH);
}

#[tokio::test]
async fn a_missing_agent_is_not_a_failed_login() {
    let dir = TempDir::new();
    // The server has no home directory yet.
    let error = connected("lab", &dir).install_agent().await.unwrap_err();
    assert!(is_login_failure(&error), "{error}");
    let error = connected("unreachable", &dir).install_agent().await;
    assert!(is_login_failure(&error.unwrap_err()));

    std::fs::create_dir_all(dir.0.join("home")).unwrap();
    let error = connected("lab", &dir).install_agent().await.unwrap_err();
    assert!(!is_login_failure(&error), "{error}");
    let platform = std::process::Command::new("uname").arg("-sm").output();
    let platform = String::from_utf8(platform.unwrap().stdout).unwrap();
    let name = format!("openhighway-agent-{}", platform.trim().replace(' ', "-"));
    for text in [
        "the login on 'lab' works",
        &name,
        DOWNLOADS,
        "cargo build --release -p openhighway-agent",
        "OPENHIGHWAY_AGENT_BIN",
        "~/.local/bin/openhighway-agent",
    ] {
        assert!(error.to_string().contains(text), "{text}: {error}");
    }

    let no_client = runtime("lab", &dir).with_ssh_bin(dir.0.join("none"));
    assert!(is_login_failure(
        &no_client.install_agent().await.unwrap_err()
    ));
    let elsewhere = CoreError::Config("login".into());
    assert!(!is_login_failure(&elsewhere));
}

//! The links to the PDK in a run directory, which several simulations may set up at the same time.

use super::flow::{Workspace, run};
use super::*;
use crate::exec::{LINK_PDK, NO_PDK, link_failure};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn link_command(ws: &Workspace, pdk: &str, required: bool) -> Command {
    let mut command = Command::new("sh");
    command
        .args(["-c", LINK_PDK, "openhighway"])
        .arg(ws.path().join("pdk"))
        .arg(pdk)
        .arg(ws.root().join("pdks"))
        .args([if required { "true" } else { "false" }, "false"]);
    command
}

fn link(ws: &Workspace, pdk: &str, required: bool) -> Output {
    link_command(ws, pdk, required).output().unwrap()
}

/// Where the links lead to, and which files they are.
fn links(ws: &Workspace) -> [(PathBuf, u64); 2] {
    ["pdk", "pdk-models"].map(|name| {
        let path = ws.path().join(name);
        let inode = path.symlink_metadata().unwrap().ino();
        (path.read_link().unwrap(), inode)
    })
}

#[test]
fn simulations_link_the_same_pdk_at_the_same_time() {
    let ws = Workspace::new("links-parallel", AMPLIFIER);
    let pdk = ws.root().join("pdks/sky130A");
    for round in 0..15 {
        let processes: Vec<_> = (0..12)
            .map(|_| {
                let mut command = link_command(&ws, "sky130A", true);
                command.stdout(Stdio::piped()).stderr(Stdio::piped());
                command.spawn().unwrap()
            })
            .collect();
        for process in processes {
            let output = process.wait_with_output().unwrap();
            assert!(output.status.success(), "round {round}: {output:?}");
        }
        let [(to_pdk, _), (to_models, _)] = links(&ws);
        assert_eq!(to_pdk, pdk);
        assert_eq!(to_models, pdk.join("libs.tech/ngspice"));
        // The next round finds either no links or those of another PDK.
        for name in ["pdk", "pdk-models"] {
            let path = ws.path().join(name);
            std::fs::remove_file(&path).unwrap();
            if round % 2 == 0 {
                std::os::unix::fs::symlink(ws.root(), path).unwrap();
            }
        }
    }
}

#[test]
fn links_are_only_replaced_if_they_are_wrong() {
    let ws = Workspace::new("links-again", AMPLIFIER);
    std::fs::create_dir_all(ws.root().join("pdks/gf180mcuD/libs.tech")).unwrap();
    assert!(link(&ws, "sky130A", true).status.success());
    let first = links(&ws);
    // Another simulation may be reading through them.
    assert!(link(&ws, "sky130A", true).status.success());
    assert_eq!(links(&ws), first);

    assert!(link(&ws, "gf180mcuD", true).status.success());
    let [(to_pdk, _), (to_models, _)] = links(&ws);
    assert!(to_pdk.ends_with("pdks/gf180mcuD"), "{to_pdk:?}");
    assert!(to_models.ends_with("pdks/gf180mcuD/libs.tech/ngspice"));
    // Not into the PDK that the old link led to.
    let pdk = ws.root().join("pdks/sky130A");
    assert_eq!(pdk.read_dir().unwrap().count(), 1);

    // Nobody shall use those of another PDK if this one is not there.
    assert!(link(&ws, "none", false).status.success());
    assert!(ws.path().join("pdk").symlink_metadata().is_err());
    assert!(ws.path().join("pdk-models").symlink_metadata().is_err());
    assert_eq!(link(&ws, "none", true).status.code(), Some(NO_PDK));
}

#[tokio::test]
async fn only_a_missing_pdk_is_reported_as_missing() {
    const MISSING: &str = "PDK 'sky130A' is not available";
    const OTHER: &str = "the link to the models of 'sky130A' could not be created";

    let ws = Workspace::new("links-missing", AMPLIFIER);
    let mut project = ws.project(&[]);
    let place = json!("/does/not/exist");
    project.config.insert("pdk_root".into(), place);
    let done = run(&ws, project).await;
    assert!(!done.record.succeeded);
    assert!(done.has_log(MISSING) && !done.has_log(OTHER));

    // The PDK is there, but something is in the way.
    let ws = Workspace::new("links-blocked", AMPLIFIER);
    std::fs::create_dir_all(ws.path().join("pdk")).unwrap();
    let done = run(&ws, ws.project(&[])).await;
    assert!(!done.record.succeeded);
    assert!(!done.has_log(MISSING));
    assert!(done.has_log(&format!("{OTHER} (exit code 1): Cannot create the link")));
    assert!(done.has_log("pdk' is a directory"));

    // The shell cannot open the script, which a container may not see yet.
    let script = Path::new(".openhighway-work/.scripts/1.sh");
    let output = Command::new("sh").arg(script).output().unwrap();
    let reason = String::from_utf8(output.stderr).unwrap();
    let code = output.status.code().unwrap();
    let error = link_failure("sky130A", code, Some(reason.trim())).to_string();
    assert!(error.contains(OTHER) && !error.contains(MISSING), "{error}");
    assert!(error.contains(".scripts/1.sh"), "{error}");
    let race = "ln: failed to create symbolic link 'pdk': File exists";
    let error = link_failure("sky130A", 1, Some(race)).to_string();
    assert!(error.ends_with(race) && !error.contains(MISSING), "{error}");
}

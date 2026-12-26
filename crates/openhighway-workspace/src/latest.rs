//! The latest results of checks that are not runs of a flow, kept in the run directory of a project so that
//! they are there after a restart.

use openhighway_core::{AnalogVerifyResult, MixedSignalCosimResult, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::ErrorKind;
use std::path::Path;

use crate::{atomic, work_dir};

pub(crate) const ANALOG_VERIFY: &str = "analog_verify.json";
pub(crate) const COSIM: &str = "cosim_result.json";

fn save(root: &Path, project_id: &str, file: &str, result: &impl Serialize) -> Result<()> {
    let path = root.join(work_dir(project_id)).join(file);
    Ok(atomic::write_path(&path, &serde_json::to_vec(result)?)?)
}

/// Damaged results, and those of a version that is too different, count as none: the next ones replace
/// them.
fn load<T: DeserializeOwned>(root: &Path, project_id: &str, file: &str) -> Result<Option<T>> {
    match std::fs::read(root.join(work_dir(project_id)).join(file)) {
        Ok(json) => Ok(serde_json::from_slice(&json).ok()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Forgets a file that is gone, because the project was cleaned.
fn keep_existing(root: &Path, path: &mut Option<String>) {
    if path.as_ref().is_some_and(|path| !root.join(path).is_file()) {
        *path = None;
    }
}

/// Replaces the result of the last DRC and LVS of an analog layout.
pub fn save_analog_verify(
    workspace_root: &Path,
    project_id: &str,
    result: &AnalogVerifyResult,
) -> Result<()> {
    save(workspace_root, project_id, ANALOG_VERIFY, result)
}

/// The last DRC and LVS of an analog layout. None if there was none yet.
pub fn load_analog_verify(
    workspace_root: &Path,
    project_id: &str,
) -> Result<Option<AnalogVerifyResult>> {
    let mut result: Option<AnalogVerifyResult> = load(workspace_root, project_id, ANALOG_VERIFY)?;
    if let Some(result) = &mut result {
        let drc = result.drc.as_mut().map(|drc| &mut drc.report_path);
        let lvs = result.lvs.as_mut().map(|lvs| &mut lvs.report_path);
        for path in drc.into_iter().chain(lvs) {
            keep_existing(workspace_root, path);
        }
    }
    Ok(result)
}

/// Replaces the result of the last mixed-signal co-simulation.
pub fn save_cosim_result(
    workspace_root: &Path,
    project_id: &str,
    result: &MixedSignalCosimResult,
) -> Result<()> {
    save(workspace_root, project_id, COSIM, result)
}

/// The last mixed-signal co-simulation. None if there was none yet.
pub fn load_cosim_result(
    workspace_root: &Path,
    project_id: &str,
) -> Result<Option<MixedSignalCosimResult>> {
    let mut result: Option<MixedSignalCosimResult> = load(workspace_root, project_id, COSIM)?;
    if let Some(result) = &mut result {
        keep_existing(workspace_root, &mut result.waveform_path);
        keep_existing(workspace_root, &mut result.bridge_spice_path);
    }
    Ok(result)
}

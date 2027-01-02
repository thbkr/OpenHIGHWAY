//! The latest results of checks that are not runs of a flow, kept in the run directory of a project so that
//! they are there after a restart.

use openhighway_core::{
    AnalogPexResult, AnalogVerifyResult, CdcAuditResponse, DynamicPowerResult, LvsResult,
    MixedSignalCosimResult, ProjectManifest, Result, SdcAuditResponse,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::Path;
use std::time::SystemTime;

use crate::{atomic, cdc_fingerprint, sdc_fingerprint, sources_fingerprint, work_dir};

pub(crate) const ANALOG_VERIFY: &str = "analog_verify.json";
pub(crate) const COSIM: &str = "cosim_result.json";
/// Next to the report that it was read from.
const DYNAMIC_POWER: &str = "power/dynamic_power.json";
/// Like the results of a run, these go when the project is cleaned.
const ANALOG_PEX: &str = "analog_pex.json";
const LVS_RESULT: &str = "lvs_result.json";
const CDC_AUDIT: &str = "audits/cdc.json";
const SDC_AUDIT: &str = "audits/sdc.json";

pub(crate) fn save(
    root: &Path,
    project_id: &str,
    file: &str,
    result: &impl Serialize,
) -> Result<()> {
    let path = root.join(work_dir(project_id)).join(file);
    Ok(atomic::save(&path, &serde_json::to_vec(result)?)?)
}

/// Damaged results, and those of a version that is too different, count as none: the next ones replace
/// them.
pub(crate) fn load<T: DeserializeOwned>(
    root: &Path,
    project_id: &str,
    file: &str,
) -> Result<Option<T>> {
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

/// Replaces the result of the last extraction of parasitics from an analog layout.
pub fn save_analog_pex(
    workspace_root: &Path,
    project_id: &str,
    result: &AnalogPexResult,
) -> Result<()> {
    save(workspace_root, project_id, ANALOG_PEX, result)
}

/// The last extraction of parasitics from an analog layout. None if there was none yet, or if the project was
/// cleaned since. The path of the netlist is empty if the file is gone.
pub fn load_analog_pex(workspace_root: &Path, project_id: &str) -> Result<Option<AnalogPexResult>> {
    let mut result: Option<AnalogPexResult> = load(workspace_root, project_id, ANALOG_PEX)?;
    if let Some(result) = &mut result
        && !workspace_root.join(&result.pex_netlist_path).is_file()
    {
        result.pex_netlist_path.clear();
    }
    Ok(result)
}

/// Replaces the result of the last LVS of a digital layout.
pub fn save_lvs_result(workspace_root: &Path, project_id: &str, result: &LvsResult) -> Result<()> {
    save(workspace_root, project_id, LVS_RESULT, result)
}

/// The last LVS of a digital layout. None if there was none yet, or if the project was cleaned since.
pub fn load_lvs_result(workspace_root: &Path, project_id: &str) -> Result<Option<LvsResult>> {
    let mut result: Option<LvsResult> = load(workspace_root, project_id, LVS_RESULT)?;
    if let Some(result) = &mut result {
        keep_existing(workspace_root, &mut result.report_path);
    }
    Ok(result)
}

/// Replaces the result of the last analysis of dynamic power.
pub fn save_dynamic_power(
    workspace_root: &Path,
    project_id: &str,
    result: &DynamicPowerResult,
) -> Result<()> {
    save(workspace_root, project_id, DYNAMIC_POWER, result)
}

/// The last analysis of dynamic power. None if there was none yet.
pub fn load_dynamic_power(
    workspace_root: &Path,
    project_id: &str,
) -> Result<Option<DynamicPowerResult>> {
    let mut result: Option<DynamicPowerResult> = load(workspace_root, project_id, DYNAMIC_POWER)?;
    if let Some(result) = &mut result {
        keep_existing(workspace_root, &mut result.report_path);
    }
    Ok(result)
}

/// The activity file that the last analysis of dynamic power has read. None if there was no analysis yet. The
/// rest of the result, which may have a large map, is not kept in memory.
pub(crate) fn dynamic_power_activity(workspace_root: &Path, project_id: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Saved {
        activity_path: String,
    }
    let saved: Option<Saved> = load(workspace_root, project_id, DYNAMIC_POWER).ok()?;
    Some(saved?.activity_path).filter(|path| !path.trim().is_empty())
}

/// When the last analysis of dynamic power ended.
pub fn dynamic_power_time(workspace_root: &Path, project_id: &str) -> Option<SystemTime> {
    let path = workspace_root
        .join(work_dir(project_id))
        .join(DYNAMIC_POWER);
    path.metadata().ok()?.modified().ok()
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

/// An audit, and what it is about.
#[derive(Serialize, Deserialize)]
struct SavedAudit<T> {
    /// Unlike the `sources_fingerprint` of the result, this one is not about the floorplan. None if the project
    /// could not be read.
    inputs: Option<String>,
    result: T,
}

fn save_audit<T: Serialize>(
    root: &Path,
    project_id: &str,
    file: &str,
    inputs: Option<String>,
    result: T,
) -> Result<()> {
    save(root, project_id, file, &SavedAudit { inputs, result })
}

/// The saved result gets the fingerprint that the project has now if everything that the audit is about is still the
/// same. So whoever compares the two only finds a difference if the audit is outdated, and not because a macro was
/// moved.
fn load_audit<T: DeserializeOwned>(
    root: &Path,
    project: &ProjectManifest,
    file: &str,
    inputs: impl Fn(&Path, &ProjectManifest) -> Result<Option<String>>,
    stamp: impl Fn(&mut T) -> &mut Option<String>,
) -> Result<Option<T>> {
    let Some(mut saved) = load::<SavedAudit<T>>(root, &project.id, file)? else {
        return Ok(None);
    };
    if saved.inputs.is_some() && saved.inputs == inputs(root, project)? {
        *stamp(&mut saved.result) = Some(sources_fingerprint(root, project)?);
    }
    Ok(Some(saved.result))
}

/// Replaces the result of the last audit of clock domains. `inputs` is the [`cdc_fingerprint`] from before the
/// audit.
pub fn save_cdc_audit(
    workspace_root: &Path,
    project_id: &str,
    inputs: Option<String>,
    result: &CdcAuditResponse,
) -> Result<()> {
    save_audit(workspace_root, project_id, CDC_AUDIT, inputs, result)
}

/// The last audit of clock domains, whose `sources_fingerprint` is that of the project unless the RTL or the way to
/// read it has changed since. None if there was none yet.
pub fn load_cdc_audit(
    workspace_root: &Path,
    project: &ProjectManifest,
) -> Result<Option<CdcAuditResponse>> {
    load_audit(
        workspace_root,
        project,
        CDC_AUDIT,
        cdc_fingerprint,
        |result: &mut CdcAuditResponse| &mut result.sources_fingerprint,
    )
}

/// Replaces the result of the last audit of the constraints. `inputs` is the [`sdc_fingerprint`] from before the
/// audit.
pub fn save_sdc_audit(
    workspace_root: &Path,
    project_id: &str,
    inputs: Option<String>,
    result: &SdcAuditResponse,
) -> Result<()> {
    save_audit(workspace_root, project_id, SDC_AUDIT, inputs, result)
}

/// The last audit of the constraints, whose `sources_fingerprint` is that of the project unless the RTL or the
/// constraints have changed since. None if there was none yet.
pub fn load_sdc_audit(
    workspace_root: &Path,
    project: &ProjectManifest,
) -> Result<Option<SdcAuditResponse>> {
    load_audit(
        workspace_root,
        project,
        SDC_AUDIT,
        sdc_fingerprint,
        |result: &mut SdcAuditResponse| &mut result.sources_fingerprint,
    )
}

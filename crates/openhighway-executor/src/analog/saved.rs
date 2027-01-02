//! Keeps the latest result of each check of an analog layout, so that a report can tell what was
//! checked, and whether that still holds.

use chrono::{DateTime, Utc};
use openhighway_core::{AnalogDrcResult, AnalogPexResult, LvsResult, Result};
use openhighway_runtime::{Access, explain_in_use};
use openhighway_workspace::work_dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

use super::Layout;

const FILE: &str = "analog_signoff.json";
/// Earlier results that are kept for each check.
const MAX_EARLIER: usize = 50;

/// The layout that a result is about, and when it was checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LayoutCheck {
    /// Relative to the workspace.
    pub(crate) layout_path: String,
    pub(crate) cell_name: String,
    pub(crate) pdk: String,
    /// All that the layout consists of.
    files: Vec<String>,
    /// Of these files, before the check began.
    sha256: Option<String>,
    pub(crate) started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Saved<T> {
    pub(crate) result: T,
    pub(crate) about: LayoutCheck,
}

/// Each is None if it was never done.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AnalogSignoff {
    pub(crate) drc: Option<Saved<AnalogDrcResult>>,
    pub(crate) lvs: Option<Saved<LvsResult>>,
    pub(crate) pex: Option<Saved<AnalogPexResult>>,
    /// The latest results for each of the other cells. A mixed-signal chip can have several analog macros,
    /// which are checked one after the other.
    pub(crate) earlier_drc: Vec<Saved<AnalogDrcResult>>,
    pub(crate) earlier_lvs: Vec<Saved<LvsResult>>,
}

impl<T> Saved<T> {
    fn is_about(&self, cell: &str) -> bool {
        self.about.cell_name.eq_ignore_ascii_case(cell)
    }
}

impl AnalogSignoff {
    pub(super) fn set_drc(&mut self, new: Saved<AnalogDrcResult>) {
        replace(&mut self.drc, &mut self.earlier_drc, new);
    }

    pub(super) fn set_lvs(&mut self, new: Saved<LvsResult>) {
        replace(&mut self.lvs, &mut self.earlier_lvs, new);
    }

    /// The latest result of DRC for a cell.
    pub(crate) fn drc_of(&self, cell: &str) -> Option<&Saved<AnalogDrcResult>> {
        let mut all = self.drc.iter().chain(&self.earlier_drc);
        all.find(|saved| saved.is_about(cell))
    }

    /// The latest result of LVS for a cell.
    pub(crate) fn lvs_of(&self, cell: &str) -> Option<&Saved<LvsResult>> {
        let mut all = self.lvs.iter().chain(&self.earlier_lvs);
        all.find(|saved| saved.is_about(cell))
    }
}

/// Makes a result the latest one. The one before is kept if it is about another cell.
fn replace<T>(latest: &mut Option<Saved<T>>, earlier: &mut Vec<Saved<T>>, new: Saved<T>) {
    earlier.retain(|saved| !saved.is_about(&new.about.cell_name));
    let before = latest.take();
    earlier.extend(before.filter(|saved| !saved.is_about(&new.about.cell_name)));
    if earlier.len() > MAX_EARLIER {
        earlier.remove(0);
    }
    *latest = Some(new);
}

impl LayoutCheck {
    /// Reads the layout, so it blocks.
    pub(super) fn of(layout: &Layout, pdk: &str) -> Self {
        Self {
            layout_path: layout.path.clone(),
            cell_name: layout.cell.clone(),
            pdk: pdk.trim().into(),
            files: layout.files.clone(),
            sha256: digest(&layout.workspace_root, &layout.files),
            started_at: Utc::now(),
        }
    }

    #[cfg(test)]
    pub(crate) fn of_files(workspace_root: &Path, path: &str, cell: &str, pdk: &str) -> Self {
        let files = vec![path.to_string()];
        Self {
            layout_path: path.into(),
            cell_name: cell.into(),
            pdk: pdk.into(),
            sha256: digest(workspace_root, &files),
            files,
            started_at: Utc::now(),
        }
    }

    /// Whether the layout is still the same.
    pub(crate) fn is_current(&self, workspace_root: &Path) -> bool {
        self.sha256.is_some() && self.sha256 == digest(workspace_root, &self.files)
    }

    /// Whether two results are about the same circuit.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        (&self.layout_path, &self.cell_name, &self.sha256)
            == (&other.layout_path, &other.cell_name, &other.sha256)
    }
}

/// Where the report about a cell is kept: `dir/drc.rpt` is that of the latest cell, `dir/amp_drc.rpt` that of `amp`.
pub(crate) fn report_of(report: &str, cell: &str) -> String {
    let (dir, name) = report.rsplit_once('/').unwrap_or((".", report));
    format!("{dir}/{cell}_{name}")
}

/// None if a file cannot be read.
fn digest(workspace_root: &Path, files: &[String]) -> Option<String> {
    let mut hash = Sha256::new();
    for file in files {
        let mut content = std::fs::File::open(workspace_root.join(file)).ok()?;
        let size = content.metadata().ok()?.len();
        hash.update(format!("{file}\0{size}\0"));
        std::io::copy(&mut content, &mut hash).ok()?;
    }
    Some(format!("{:x}", hash.finalize()))
}

/// Results of the checks of an analog layout. Those of another version count as none.
pub(crate) fn analog_signoff(workspace_root: &Path, project_id: &str) -> AnalogSignoff {
    let path = workspace_root.join(work_dir(project_id)).join(FILE);
    let text = std::fs::read(path).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

/// Replaces some of the results. Only one job of a project may do that at a time.
pub(super) fn update(
    workspace_root: &Path,
    project_id: &str,
    change: impl FnOnce(&mut AnalogSignoff),
) -> Result<()> {
    let mut signoff = analog_signoff(workspace_root, project_id);
    change(&mut signoff);
    let dir = workspace_root.join(work_dir(project_id));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(FILE);
    let written = std::fs::write(&path, serde_json::to_vec_pretty(&signoff)?);
    let shown = path.display().to_string();
    Ok(written.map_err(|e| explain_in_use(&shown, Access::Write, e))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_kept_for_each_cell() {
        let root = format!("openhighway-saved-{}", std::process::id());
        let root = &std::env::temp_dir().join(root);
        let check = |cell: &str, violation_count: u64| {
            let result = AnalogDrcResult {
                passed: violation_count == 0,
                violation_count,
                rules: vec![],
                report_path: None,
                duration_ms: 1,
                detail: String::new(),
            };
            let about = LayoutCheck::of_files(root, "a.gds", cell, "sky130A");
            update(root, "p", |signoff| {
                signoff.set_drc(Saved { result, about })
            })
            .unwrap();
        };
        let counts = || {
            let signoff = analog_signoff(root, "p");
            let of = |cell| signoff.drc_of(cell).map(|s| s.result.violation_count);
            assert!(signoff.lvs_of("amp").is_none());
            let latest = signoff.drc.as_ref().map(|s| s.about.cell_name.clone());
            (latest.unwrap(), of("amp"), of("bias"))
        };
        check("amp", 3);
        assert_eq!(counts(), ("amp".into(), Some(3), None));
        check("bias", 0);
        assert_eq!(counts(), ("bias".into(), Some(3), Some(0)));
        check("AMP", 1);
        assert_eq!(counts(), ("AMP".into(), Some(1), Some(0)));
        check("amp", 0);
        assert_eq!(counts(), ("amp".into(), Some(0), Some(0)));
        assert_eq!(analog_signoff(root, "p").earlier_drc.len(), 1);
        for index in 0..60 {
            check(&format!("cell{index}"), 0);
        }
        assert_eq!(analog_signoff(root, "p").earlier_drc.len(), MAX_EARLIER);

        // Files of earlier versions have only the latest ones.
        let path = root.join(work_dir("p")).join(FILE);
        std::fs::write(&path, r#"{"drc": null, "lvs": null, "pex": null}"#).unwrap();
        assert!(analog_signoff(root, "p").earlier_drc.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}

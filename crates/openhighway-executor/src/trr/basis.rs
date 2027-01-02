//! Tells whether a report still says what a package would say. Whoever finds an outdated one in a package would take
//! it for the review of the layout next to it.

use chrono::{DateTime, Utc};
use openhighway_core::{ProjectManifest, Result};
use openhighway_workspace::{analog_verify_fingerprint, sdc_fingerprint, sources_fingerprint};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

use super::page::escape;
use super::{latest_report, start_of};
use crate::tapeout::{Checklist, Layout, Subject, modified};

/// Name of the element with the inputs of a report and with what it has found.
const NAME: &str = "openhighway-trr-inputs";
/// Another one would make all earlier reports outdated.
const VERSION: &str = "openhighway-trr-inputs-1";

/// SHA-256 of the sources, the constraints, the circuits and the settings of a project. It has to be from before
/// anything is judged, so that a change in the meantime is noticed.
pub(crate) fn inputs_fingerprint(root: &Path, project: &ProjectManifest) -> Result<String> {
    Ok(sha256(&json!([
        VERSION,
        sources_fingerprint(root, project)?,
        sdc_fingerprint(root, project)?,
        analog_verify_fingerprint(root, project)?,
    ])))
}

/// What a report is about, and what it says about that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Basis {
    inputs: String,
    verdict: String,
    /// SHA-256 of all checks with their results and details.
    checks: String,
}

/// The latest report about a project.
pub(crate) struct Reviewed {
    /// Relative to the workspace.
    pub(crate) path: String,
    /// Why it does not count any more, as a sentence. None if it still does.
    pub(crate) outdated: Option<String>,
}

impl Basis {
    /// `inputs` is the [`inputs_fingerprint`].
    pub(crate) fn new(inputs: String, checklist: &Checklist) -> Self {
        let items = checklist.items().into_iter();
        // No objects: the desktop app has another order of their keys than the command line.
        let items = items.map(|item| [item.name, item.status, item.detail]);
        Self {
            inputs,
            verdict: checklist.verdict(),
            checks: sha256(&json!(items.collect::<Vec<_>>())),
        }
    }

    /// The element that a report has in its head.
    pub(super) fn element(&self) -> String {
        format!(
            "<meta name=\"{NAME}\" content=\"{}\" data-checks=\"{}\" data-verdict=\"{}\">",
            escape(&self.inputs),
            escape(&self.checks),
            escape(&self.verdict)
        )
    }

    /// Finds the latest report, and compares it to what is known now.
    pub(crate) fn review(&self, subject: &Subject, layout: &Layout) -> Option<Reviewed> {
        let root = &subject.workspace_root;
        let path = latest_report(root, &subject.project)?;
        let outdated = self.outdated(subject, &root.join(&path), &root.join(&layout.path));
        Some(Reviewed { path, outdated })
    }

    fn outdated(&self, subject: &Subject, report: &Path, layout: &Path) -> Option<String> {
        let written = modified(report);
        if written < modified(layout) {
            return Some("It is older than the layout.".into());
        }
        let changed = written.map(|time| subject.changed_since(DateTime::<Utc>::from(time)));
        let changed = changed.unwrap_or_default();
        if !changed.is_empty() {
            let changed = changed.join(", ");
            return Some(format!(
                "Files were changed after it was written: {changed}."
            ));
        }
        let start = start_of(report);
        // All of its texts are escaped, so that nothing else can look like the element.
        if start.contains(&self.element()) {
            return None;
        }
        let Some(element) = start.lines().find(|line| line.contains(NAME)) else {
            return Some(
                "It is from an earlier version of OpenHIGHWAY, and does not tell which sources and settings it is about."
                    .into(),
            );
        };
        if !element.contains(&format!("content=\"{}\"", self.inputs)) {
            return Some(
                "The sources or the settings of the project have changed since it was written."
                    .into(),
            );
        }
        let verdict = &self.verdict;
        let is_same = element.contains(&format!("data-verdict=\"{}\"", escape(verdict)));
        Some(match is_same {
            true => "Its checks have other results or details now.".into(),
            false => format!("Its verdict does not hold any more. Now it is: {verdict}"),
        })
    }
}

fn sha256(value: &serde_json::Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
}

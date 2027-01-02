//! Tells whether a design can be handed over. Packages and reports both ask here, so that they never
//! disagree.

use openhighway_core::TapeoutChecklistItem;
use openhighway_reports::is_manufacturable;
use std::path::Path;

/// PDKs for teaching and research, which no foundry can manufacture. Names may have a suffix.
const EDUCATIONAL_PDKS: [&str; 3] = ["asap7", "freepdk", "nangate45"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Pass,
    /// Worth a look, but no reason to wait.
    Warn,
    /// Something has changed since the check, so its result says nothing. Shown as a warning.
    Outdated,
    Fail,
    Missing,
}

pub(crate) fn name_of(status: Status) -> &'static str {
    match status {
        Status::Pass => "pass",
        Status::Warn | Status::Outdated => "warn",
        Status::Fail => "fail",
        Status::Missing => "missing",
    }
}

/// The result of one check.
#[derive(Debug, Clone)]
pub(crate) struct Check {
    pub(crate) name: &'static str,
    pub(crate) status: Status,
    pub(crate) detail: String,
    /// Whether a design cannot be handed over without it.
    pub(crate) is_required: bool,
}

impl Check {
    pub(crate) fn required(name: &'static str, (status, detail): (Status, String)) -> Self {
        Self {
            name,
            status,
            detail,
            is_required: true,
        }
    }

    pub(crate) fn optional(name: &'static str, result: (Status, String)) -> Self {
        Self {
            is_required: false,
            ..Self::required(name, result)
        }
    }

    fn is_open(&self) -> bool {
        match self.status {
            Status::Pass | Status::Warn => false,
            Status::Outdated | Status::Fail => true,
            Status::Missing => self.is_required,
        }
    }
}

/// All checks of a design.
pub(crate) struct Checklist(Vec<Check>);

impl Checklist {
    /// Adds a failed check if nobody can manufacture the design.
    pub(crate) fn new(workspace_root: &Path, pdk: &str, mut checks: Vec<Check>) -> Self {
        let pdk = pdk.trim();
        let kind = if is_educational(pdk) {
            Some("an educational PDK")
        } else if is_manufacturable(workspace_root, pdk) == Some(false) {
            Some("a PDK for research")
        } else {
            None
        };
        if let Some(kind) = kind {
            let detail = format!(
                "'{pdk}' is {kind}, which no foundry can manufacture. Use the PDK of a foundry, such as sky130, gf180mcu or ihp-sg13g2."
            );
            checks.push(Check::required("Foundry PDK", (Status::Fail, detail)));
        }
        Self(checks)
    }

    pub(crate) fn items(&self) -> Vec<TapeoutChecklistItem> {
        let items = self.0.iter().map(|check| TapeoutChecklistItem {
            name: check.name.into(),
            status: name_of(check.status).into(),
            detail: check.detail.clone(),
        });
        items.collect()
    }

    pub(crate) fn is_ready(&self) -> bool {
        !self.0.iter().any(Check::is_open)
    }

    /// Checks that nobody has made, required or not.
    pub(crate) fn missing(&self) -> Vec<&'static str> {
        let missing = self.0.iter().filter(|c| c.status == Status::Missing);
        missing.map(|check| check.name).collect()
    }

    /// What the checks come to, in a few words.
    pub(crate) fn verdict(&self) -> String {
        if self.is_ready() {
            let missing = self.missing();
            return match &missing[..] {
                [] => "Ready for tapeout: every check has passed or has only warnings.".into(),
                missing => format!("Ready for tapeout. Not checked: {}.", missing.join(", ")),
            };
        }
        let mut text = String::from("Not ready for tapeout.");
        for (title, status) in [
            ("Failed", Status::Fail),
            ("Outdated", Status::Outdated),
            ("Missing", Status::Missing),
        ] {
            let checks = self.0.iter().filter(|c| c.is_open() && c.status == status);
            let names: Vec<&str> = checks.map(|check| check.name).collect();
            if !names.is_empty() {
                text += &format!(" {title}: {}.", names.join(", "));
            }
        }
        text
    }
}

fn is_educational(pdk: &str) -> bool {
    let pdk = pdk.to_ascii_lowercase();
    EDUCATIONAL_PDKS.iter().any(|name| pdk.starts_with(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two required checks and an optional one.
    fn list(statuses: [Status; 3]) -> Checklist {
        let [layout, rules, supply] = statuses.map(|status| (status, String::new()));
        let checks = vec![
            Check::required("Final GDSII", layout),
            Check::required("DRC Clean", rules),
            Check::optional("IR Drop", supply),
        ];
        Checklist::new(Path::new("/none"), "sky130hd", checks)
    }

    #[test]
    fn everything_that_is_required_must_have_passed() {
        use Status::{Fail, Missing, Outdated, Pass, Warn};
        for (statuses, is_ready, verdict) in [
            (
                [Pass, Pass, Pass],
                true,
                "Ready for tapeout: every check has passed or has only warnings.",
            ),
            (
                [Pass, Warn, Warn],
                true,
                "Ready for tapeout: every check has passed or has only warnings.",
            ),
            (
                [Pass, Pass, Missing],
                true,
                "Ready for tapeout. Not checked: IR Drop.",
            ),
            (
                [Pass, Missing, Missing],
                false,
                "Not ready for tapeout. Missing: DRC Clean.",
            ),
            (
                [Outdated, Pass, Fail],
                false,
                "Not ready for tapeout. Failed: IR Drop. Outdated: Final GDSII.",
            ),
        ] {
            let list = list(statuses);
            assert_eq!(list.is_ready(), is_ready, "{statuses:?}");
            assert_eq!(list.verdict(), verdict);
        }
        let shown = list([Outdated, Missing, Fail]).items();
        let shown: Vec<&str> = shown.iter().map(|item| item.status.as_str()).collect();
        assert_eq!(shown, ["warn", "missing", "fail"]);
    }

    #[test]
    fn nobody_manufactures_educational_pdks() {
        for (pdk, expected) in [
            ("nangate45", false),
            ("asap7", false),
            (" ASAP7 ", false),
            ("sky130hd", true),
            ("gf180mcuD", true),
            ("ihp-sg13g2", true),
        ] {
            let passed = Check::required("Final GDSII", (Status::Pass, String::new()));
            let list = Checklist::new(Path::new("/none"), pdk, vec![passed]);
            assert_eq!(list.is_ready(), expected, "{pdk}");
            let mut items = list.items().into_iter();
            let item = items.find(|item| item.name == "Foundry PDK");
            assert_eq!(item.is_none(), expected);
            assert!(item.is_none_or(|i| i.status == "fail" && i.detail.contains(pdk.trim())));
        }
    }
}

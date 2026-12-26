//! Checks the design rules of a layout with Magic, and compares it to its schematic with Netgen.

use openhighway_core::{
    AnalogDrcResult, AnalogDrcRuleCount, AnalogVerifyRequest, AnalogVerifyResult, CoreError,
    LogSeverity, LvsResult, Result,
};
use openhighway_workspace::analog_verify_fingerprint;
use std::path::{Path, PathBuf};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

use super::reference::{Reference, save};
use super::saved::{self, LayoutCheck, Saved};
use super::{Layout, UNSUPPORTED, cell_name, fetch, is_supported};
use crate::live_log::LiveLog;
use crate::lvs;
use crate::run::blocking;

/// Name of the log, and of the directory for results.
pub(super) const NODE: &str = "analog_verify";
const DIR: &str = "analog-verify";

const DRC: (&str, &str) = (include_str!("drc.sh"), "Magic");
const LVS: (&str, &str) = (include_str!("lvs.sh"), "Magic and Netgen");

/// A checked request.
pub(super) struct Verification {
    request: AnalogVerifyRequest,
    layout: Layout,
}

/// The state of the inputs, before anyone can change them during the check. It compares to that of a project
/// with the same layout.
fn fingerprint(workspace_root: &Path, request: &AnalogVerifyRequest) -> Option<String> {
    let mut project = request.project.clone();
    let setup = project.analog_setup.get_or_insert_default();
    setup.layout_path = Some(request.layout_path.clone());
    // Without a workspace, the check fails anyway.
    analog_verify_fingerprint(workspace_root, &project)
        .ok()
        .flatten()
}

/// The answer for PDKs without rules for Magic and Netgen.
fn unsupported(request: AnalogVerifyRequest) -> AnalogVerifyResult {
    let cell = cell_name(&request.project, request.cell_name.as_deref());
    AnalogVerifyResult {
        supported: false,
        pdk_mapped: None,
        cell_name: cell.into(),
        layout_path: request.layout_path,
        drc: None,
        lvs: None,
        passed: false,
        duration_ms: 0,
        detail: format!("DRC and LVS are not possible. {UNSUPPORTED}"),
        sources_fingerprint: None,
    }
}

impl Verification {
    /// Looks into the workspace, so it blocks. The error is the answer if the PDK is not supported.
    pub(super) fn new(
        request: AnalogVerifyRequest,
        workspace_root: PathBuf,
    ) -> Result<std::result::Result<Self, AnalogVerifyResult>> {
        if !is_supported(&request.project) {
            return Ok(Err(unsupported(request)));
        }
        if !request.run_drc && !request.run_lvs {
            return Err(CoreError::Config("choose DRC, LVS or both".into()));
        }
        let project = &request.project;
        let cell = cell_name(project, request.cell_name.as_deref());
        let layout = Layout::new(project, &workspace_root, &request.layout_path, cell, DIR)?;
        Ok(Ok(Self { request, layout }))
    }

    /// Violations and mismatches are the result. Fails if the tools cannot find any.
    pub(super) async fn run(
        &self,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<AnalogVerifyResult> {
        let start = Instant::now();
        let (layout, request) = (self.layout.clone(), self.request.clone());
        let (about, sources_fingerprint) = blocking(move || {
            let fingerprint = fingerprint(&layout.workspace_root, &request);
            Ok((LayoutCheck::of(&layout, &request.project.pdk), fingerprint))
        })
        .await?;
        // Before the rules are checked, which may take long.
        let reference = match self.request.run_lvs {
            true => {
                let given = self.request.schematic_path.as_deref();
                let project = &self.request.project;
                Some(Reference::find(&self.layout, project, given, cancel, log).await?)
            }
            false => None,
        };
        let search = start.elapsed();
        let mut pdk = None;
        let mut detail = Vec::new();
        let drc = match self.request.run_drc {
            true => {
                let ports = reference.as_ref().map_or(&[][..], |r| &r.ports);
                let (result, name) = self.check_rules(ports, cancel, log).await?;
                log.add(vec![(LogSeverity::Info, format!("DRC: {}", result.detail))])
                    .await;
                detail.push(format!("DRC: {}", result.detail));
                pdk = name;
                Some(result)
            }
            false => None,
        };
        let lvs = match &reference {
            Some(reference) => {
                let (mut result, name) = self.compare(reference, cancel, log).await?;
                result.duration_ms += search.as_millis() as u64;
                detail.push(format!("LVS: {}", result.detail));
                pdk = name;
                Some(result)
            }
            None => None,
        };
        // What was not asked for stays as it was.
        let results = (drc.clone(), lvs.clone());
        let (root, id) = (
            self.layout.workspace_root.clone(),
            self.request.project.id.clone(),
        );
        let save = move || {
            saved::update(&root, &id, |signoff| {
                if let Some(result) = results.0 {
                    let about = about.clone();
                    signoff.drc = Some(Saved { result, about });
                }
                if let Some(result) = results.1 {
                    signoff.lvs = Some(Saved { result, about });
                }
            })
        };
        if let Err(e) = blocking(save).await {
            detail.push(format!("The result could not be saved for reports: {e}"));
        }
        Ok(AnalogVerifyResult {
            supported: true,
            pdk_mapped: pdk,
            cell_name: self.layout.cell.clone(),
            layout_path: self.layout.path.clone(),
            passed: drc.as_ref().is_none_or(|drc| drc.passed)
                && lvs.as_ref().is_none_or(|lvs| lvs.passed),
            drc,
            lvs,
            duration_ms: start.elapsed().as_millis() as u64,
            detail: detail.join(" "),
            sources_fingerprint,
        })
    }

    /// Also returns the name of the PDK.
    async fn check_rules(
        &self,
        ports: &[String],
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<(AnalogDrcResult, Option<String>)> {
        let start = Instant::now();
        let run = self.layout.run(DRC, ports, &[], &[], cancel, log);
        let (runtime, finished) = run.await?;
        let report = fetch(&self.layout, &*runtime, &finished, "report").await?;
        let mut result = parse_rules(&self.read(&report).await?);
        result.report_path = Some(report);
        result.duration_ms = start.elapsed().as_millis() as u64;
        Ok((result, finished.value("pdk").map(String::from)))
    }

    /// Also returns the name of the PDK.
    async fn compare(
        &self,
        reference: &Reference,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<(LvsResult, Option<String>)> {
        let start = Instant::now();
        let netlist = format!("{}/reference.spice", self.layout.dir);
        save(
            &self.layout.workspace_root,
            &netlist,
            reference.netlist.clone(),
        )
        .await?;
        let cells = reference.library_cells.join(" ");
        let env = [
            ("ANALOG_REFERENCE", netlist.as_str()),
            ("ANALOG_LIBRARY_CELLS", &cells),
        ];
        let inputs = [netlist.clone()];
        let run = self
            .layout
            .run(LVS, &reference.ports, &env, &inputs, cancel, log);
        let (runtime, finished) = run.await?;
        let report = fetch(&self.layout, &*runtime, &finished, "report").await?;
        let pdk = finished.value("pdk").map(String::from);
        let mut result = lvs::parse_report(&self.read(&report).await?);
        if !result.passed && finished.value("ports") == Some("0") && !reference.ports.is_empty() {
            result.detail +=
                " The layout has no ports: put labels with the names of the pins on it.";
        }
        for warning in &reference.warnings {
            result.detail += &format!(" {warning}");
        }
        result.pdk_mapped = pdk.clone();
        result.report_path = Some(report);
        result.duration_ms = start.elapsed().as_millis() as u64;
        Ok((result, pdk))
    }

    async fn read(&self, report: &str) -> Result<String> {
        let path = self.layout.workspace_root.join(report);
        blocking(move || Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())).await
    }
}

/// `1 violation`, `2 violations`
fn counted(count: u64, what: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {what}{plural}")
}

/// Reads the report that `drc.sh` writes: rules with the boxes that violate them, between lines.
fn parse_rules(report: &str) -> AnalogDrcResult {
    let lines: Vec<&str> = report.lines().collect();
    let sections: Vec<&[&str]> = lines.split(|line| line.starts_with("-----")).collect();
    let mut rules: Vec<AnalogDrcRuleCount> = sections
        .get(1..)
        .unwrap_or_default()
        .chunks_exact(2)
        .map(|pair| AnalogDrcRuleCount {
            rule: pair[0].join(" ").trim().into(),
            count: pair[1]
                .iter()
                .filter(|line| !line.trim().is_empty())
                .count() as u64,
        })
        .filter(|rule| rule.count > 0)
        .collect();
    rules.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.rule.cmp(&b.rule)));
    let marked = report
        .lines()
        .filter_map(|line| line.strip_prefix("[INFO] MARKED:"));
    let marked: u64 = marked.filter_map(|n| n.trim().parse::<u64>().ok()).sum();
    let mut count = rules.iter().map(|rule| rule.count).sum();
    let mut detail = match count {
        0 => "No violations.".into(),
        count => format!(
            "{} of {}.",
            counted(count, "violation"),
            counted(rules.len() as u64, "rule")
        ),
    };
    if count == 0 && marked > 0 {
        count = marked;
        detail = format!(
            "{} that Magic did not explain.",
            counted(count, "violation")
        );
    }
    AnalogDrcResult {
        passed: count == 0,
        violation_count: count,
        rules,
        report_path: None,
        duration_ms: 0,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_violations_by_rule() {
        let report = "\
stage
----------------------------------------
Metal1 spacing < 0.14um (met1.2)
----------------------------------------
 1.000um 2.000um 1.100um 2.500um
----------------------------------------
Local interconnect width < 0.17um (li.1)
----------------------------------------
 1.000um 2.000um 1.100um 2.500um
 3.000um 2.000um 3.100um 2.500um
----------------------------------------
[INFO] COUNT: 3
[INFO] MARKED: 2
";
        let result = parse_rules(report);
        assert!(!result.passed);
        assert_eq!(result.violation_count, 3);
        let rules: Vec<(&str, u64)> = result
            .rules
            .iter()
            .map(|rule| (rule.rule.as_str(), rule.count))
            .collect();
        assert_eq!(
            rules,
            [
                ("Local interconnect width < 0.17um (li.1)", 2),
                ("Metal1 spacing < 0.14um (met1.2)", 1)
            ]
        );
        assert_eq!(result.detail, "3 violations of 2 rules.");
    }

    #[test]
    fn clean_layouts_pass() {
        let line = "-".repeat(40);
        let clean = parse_rules(&format!(
            "stage\n{line}\n[INFO] COUNT: 0\n[INFO] MARKED: 0\n"
        ));
        assert!(clean.passed && clean.rules.is_empty());
        assert_eq!(clean.detail, "No violations.");
        // Errors without an explanation are errors.
        let marked = parse_rules(&format!(
            "stage\n{line}\n[INFO] COUNT: 0\n[INFO] MARKED: 4\n"
        ));
        assert!(!marked.passed);
        assert_eq!(marked.violation_count, 4);
    }
}

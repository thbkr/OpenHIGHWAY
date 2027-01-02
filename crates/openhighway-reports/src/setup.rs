//! What OpenSTA says about the completeness of the constraints.

use openhighway_core::{
    DiagnosticSeverity, Result, SdcAuditIssue, SdcAuditRequest, SdcAuditResponse,
};
use openhighway_rtl::{SetupChecks, audit_constraints, changed_since};
use openhighway_workspace::{
    Workspace, save_sdc_audit, sdc_fingerprint, sources_fingerprint, work_dir,
};
use std::path::{Path, PathBuf};

use crate::{directories, librelane, modified, orfs, read};

/// Checks what the timing constraints of a project miss, with the results of the last run if they are
/// up to date. `load_sdc_audit` finds the result again. Blocking.
pub fn sdc_audit(workspace: &Workspace, request: &SdcAuditRequest) -> Result<SdcAuditResponse> {
    let project = &request.project;
    // Before anything is read, so that a change in the meantime is noticed.
    let fingerprint = sources_fingerprint(workspace.root(), project).ok();
    let about = sdc_fingerprint(workspace.root(), project).ok().flatten();
    // There is no such directory before the first run.
    let work = workspace.locate(&work_dir(&project.id)).ok();
    let report = match (project.backend_id.as_str(), &work) {
        ("orfs", Some(work)) => of_orfs(work)?,
        ("librelane", Some(work)) => of_librelane(work)?,
        _ => None,
    };
    let checks = report.as_ref().and_then(|path| read(path));
    let checks = checks.map(|text| setup_checks(&text));
    let mut response = audit_constraints(workspace, project, checks.as_ref())?;

    // Which file the constraints are in is only known now.
    let time = report.as_ref().and_then(|path| modified(path));
    let inputs: Vec<String> = project
        .source_files
        .iter()
        .chain(&response.sdc_path)
        .cloned()
        .collect();
    if let Some(changed) = time.and_then(|time| changed_since(workspace, &inputs, time)) {
        response = audit_constraints(workspace, project, None)?;
        response.issues.push(SdcAuditIssue {
            severity: DiagnosticSeverity::Info,
            code: "outdated_report".into(),
            title: "Results of OpenSTA are out of date".into(),
            detail: format!(
                "{changed} has changed since the last run. Run the flow again to see what OpenSTA says."
            ),
            port_or_pin: None,
        });
    }
    response.sources_fingerprint = fingerprint;
    // It is as good if it cannot be kept.
    let _ = save_sdc_audit(workspace.root(), &project.id, about, &response);
    Ok(response)
}

fn of_orfs(work: &Path) -> Result<Option<PathBuf>> {
    let latest = orfs::latest(work)?;
    let path = latest.map(|(_, reports, _)| reports.join(orfs::SETUP_CHECKS));
    Ok(path.filter(|path| modified(path).is_some()))
}

/// The constraints do not depend on the corner.
fn of_librelane(work: &Path) -> Result<Option<PathBuf>> {
    let steps = librelane::steps(&work.join(librelane::RUN_DIR))?;
    let steps = steps.into_iter().rev();
    for step in steps.filter(|step| step.name.starts_with("openroad-sta")) {
        let corners = directories(&step.dir)?.into_iter();
        let mut reports = corners.map(|corner| corner.join("checks.rpt"));
        if let Some(path) = reports.find(|path| modified(path).is_some()) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Reads the output of `check_setup -verbose`: a count with a title, and the names below it.
pub fn setup_checks(report: &str) -> SetupChecks {
    let mut checks = SetupChecks::default();
    // LibreLane has other checks in the same file, and tells the command in front of each.
    let (options, report) = match report.rsplit_once("check_setup") {
        Some((_, rest)) => rest.split_once('\n').unwrap_or((rest, "")),
        None => ("", report),
    };
    let is_everything = !options.contains("-no_") && !options.contains("-unconstrained");
    if is_everything || options.contains("-no_output_delay") {
        checks.outputs_without_delay = Some(vec![]);
    }
    let mut names: Option<&mut Vec<String>> = None;
    for line in report.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let count = words.iter().position(|word| *word == "There");
        let count = count.and_then(|i| words.get(i + 2)?.parse::<u64>().ok());
        let Some(count) = count else {
            if line.starts_with(' ')
                && let ([name], Some(names)) = (&words[..], &mut names)
            {
                names.push(name.replace('\\', ""));
            }
            continue;
        };
        names = None;
        if line.contains("missing set_input_delay") {
            names = Some(&mut checks.inputs_without_delay);
        } else if line.contains("missing set_output_delay") {
            names = Some(checks.outputs_without_delay.get_or_insert_default());
        } else if line.contains("unconstrained endpoint") {
            checks.unconstrained_endpoints = count;
            names = Some(&mut checks.endpoint_names);
        } else if line.contains("unclocked register") {
            checks.unclocked_pins = count;
        } else if line.contains("combinational loop") {
            checks.combinational_loops = count;
        }
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::ProjectManifest;
    use serde_json::json;
    use std::time::{Duration, SystemTime};

    const ORFS: &str = "Warning: There is 1 input port missing set_input_delay.
  rst_n
Warning: There are 2 output ports missing set_output_delay.
  data\\[0\\]
  data[1]
Warning: There are 3 unclocked register/latch pins.
  _1_/CLK
Warning: There is 1 combinational loop in the design.
  u1/A
  --------------------------------
Warning: There are 1204 unconstrained endpoints.
  data[0]
";
    const LIBRELANE: &str = "====
max slew violation count 0
====
check_setup -verbose -unconstrained_endpoints -multiple_clock -no_clock -no_input_delay -loops -generated_clocks
====
Warning: There are 2 unconstrained endpoints.
  done
  q
";

    #[test]
    fn counts_and_names_are_read() {
        let checks = setup_checks(ORFS);
        assert_eq!(checks.inputs_without_delay, ["rst_n"]);
        let outputs = ["data[0]", "data[1]"].map(String::from);
        assert_eq!(checks.outputs_without_delay.as_deref(), Some(&outputs[..]));
        assert_eq!(checks.unclocked_pins, 3);
        assert_eq!(checks.combinational_loops, 1);
        assert_eq!(checks.unconstrained_endpoints, 1204);
        assert_eq!(checks.endpoint_names, ["data[0]"]);

        let checks = setup_checks(LIBRELANE);
        assert_eq!(checks.unconstrained_endpoints, 2);
        assert_eq!(checks.outputs_without_delay, None, "was not checked");
        assert!(checks.inputs_without_delay.is_empty());
        let clean = setup_checks("# End of the checks\n");
        assert_eq!(clean.outputs_without_delay, Some(vec![]));
    }

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn results_of_the_last_run_are_used_while_they_are_current() {
        let dir = std::env::temp_dir().join(format!("oh-setup-{}", std::process::id()));
        let dir = Dir(dir);
        let file = |path: &str, text: &str, age: u64| {
            let path = dir.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            let time = SystemTime::now() - Duration::from_secs(age);
            file.set_modified(time).unwrap();
        };
        let audit = |backend: &str, key: &str| {
            let project: ProjectManifest = serde_json::from_value(json!({
                "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd",
                "backend_id": backend, "top_module": "top", "source_files": ["top.v"],
                "target": { "kind": "local" }, "config": { key: "top.sdc" }, "macros": [],
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            }))
            .unwrap();
            let workspace = Workspace::open(&dir.0).unwrap();
            sdc_audit(&workspace, &SdcAuditRequest { project }).unwrap()
        };
        let source =
            "module top (input clk, d, output reg q); always @(posedge clk) q <= d; endmodule";
        file("top.v", source, 100);
        let sdc = "create_clock -period 5 [get_ports clk]\nset_input_delay 1 [get_ports d]\n";
        file("top.sdc", sdc, 100);
        let response = audit("orfs", "custom_sdc_file");
        assert_eq!(response.unconstrained_outputs, ["q"]);
        // Another constraint makes the audit outdated.
        let before = response.sources_fingerprint.unwrap();
        assert_eq!(before.len(), 64);
        assert_eq!(
            audit("orfs", "custom_sdc_file")
                .sources_fingerprint
                .as_ref(),
            Some(&before)
        );
        file("top.sdc", &format!("{sdc}# slower\n"), 100);
        assert_ne!(
            audit("orfs", "custom_sdc_file").sources_fingerprint,
            Some(before)
        );
        file("top.sdc", sdc, 100);
        assert_eq!(response.unconstrained_endpoints, 0);
        assert!(dir.0.join(".openhighway-work/p/audits/sdc.json").is_file());

        let orfs = ".openhighway-work/p/reports/sky130hd/top/base";
        file(&format!("{orfs}/6_finish.rpt"), "wns 0\n", 50);
        let checks = "Warning: There is 1 unconstrained endpoint.\n  q\n";
        file(&format!("{orfs}/{}", orfs::SETUP_CHECKS), checks, 50);
        assert_eq!(audit("orfs", "custom_sdc_file").unconstrained_endpoints, 1);

        let run = ".openhighway-work/p/runs/openhighway";
        file(
            &format!("{run}/12-openroad-staprepnr/tt/checks.rpt"),
            ORFS,
            50,
        );
        file(
            &format!("{run}/55-openroad-stapostpnr/tt/checks.rpt"),
            LIBRELANE,
            40,
        );
        file(&format!("{run}/55-openroad-stapostpnr/summary.rpt"), "", 40);
        assert_eq!(
            audit("librelane", "PNR_SDC_FILE").unconstrained_endpoints,
            2
        );

        // The constraints have been changed after the run.
        file("top.sdc", sdc, 10);
        for (backend, key) in [("orfs", "custom_sdc_file"), ("librelane", "PNR_SDC_FILE")] {
            let response = audit(backend, key);
            assert_eq!(response.unconstrained_endpoints, 0);
            let last = response.issues.last().unwrap();
            assert_eq!(last.code, "outdated_report");
            assert!(last.detail.contains("top.sdc"));
        }
    }
}

//! Tells from the results of the tools whether a layout can be handed over.

use openhighway_core::{
    DesignReport, IrDropNetSummary, LecTargetStage, RunRecord, StaCornerSummary,
    TapeoutChecklistItem,
};
use serde_json::Value;

use crate::lec::SavedLec;

/// More than this is not a matter of rounding or of a better power grid any more.
const MAX_IR_DROP_PCT: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Pass,
    Warn,
    Fail,
    Missing,
}

/// A proof that a netlist does the same as the RTL.
pub(crate) struct Proof {
    pub(crate) saved: SavedLec,
    /// Whether netlist and RTL are still the same.
    pub(crate) is_current: bool,
}

/// What is known about the final layout.
#[derive(Default)]
pub(crate) struct Evidence {
    /// Path and size of the layout, if there is one.
    pub(crate) layout: Option<(String, u64)>,
    /// Why the layout is not that of the project as it is now.
    pub(crate) outdated: Option<String>,
    /// The run that made the layout.
    pub(crate) run: Option<RunRecord>,
    /// None if the reports are about an earlier stage.
    pub(crate) report: Option<DesignReport>,
    /// The one of the final netlist first.
    pub(crate) proofs: Vec<Proof>,
}

/// Whether the package counts as ready.
pub(crate) fn is_ready(checklist: &[TapeoutChecklistItem]) -> bool {
    let has = |status| checklist.iter().any(|item| item.status == name_of(status));
    let layout = checklist.first();
    layout.is_some_and(|item| item.status == name_of(Status::Pass)) && !has(Status::Fail)
}

/// Checks that nobody has made.
pub(crate) fn missing(checklist: &[TapeoutChecklistItem]) -> Vec<&str> {
    let missing = checklist.iter();
    let missing = missing.filter(|item| item.status == name_of(Status::Missing));
    missing.map(|item| item.name.as_str()).collect()
}

pub(crate) fn name_of(status: Status) -> &'static str {
    match status {
        Status::Pass => "pass",
        Status::Warn => "warn",
        Status::Fail => "fail",
        Status::Missing => "missing",
    }
}

impl Evidence {
    /// All checks, in the order of the contract.
    pub(crate) fn checklist(&self) -> Vec<TapeoutChecklistItem> {
        let digital = self
            .run
            .as_ref()
            .and_then(|run| run.metrics.digital.as_ref());
        let report = self.report.as_ref();
        let checks = [
            ("Final GDSII", self.layout()),
            (
                "DRC Clean",
                self.count(
                    digital.and_then(|d| d.drc_violations),
                    "DRC",
                    self.drc_tools(),
                ),
            ),
            (
                "LVS Clean",
                self.count(digital.and_then(|d| d.lvs_errors), "LVS", None),
            ),
            (
                "Antenna Clean",
                self.count(
                    digital.and_then(|d| d.antenna_violations),
                    "antenna check",
                    None,
                ),
            ),
            (
                "Timing Signoff (STA)",
                timing(report.map_or(&[], |r| &r.sta_corners)),
            ),
            (
                "IR Drop (PSM <= 5%)",
                ir_drop(report.map_or(&[], |r| &r.ir_drop)),
            ),
            ("Formal LEC", self.equivalence()),
        ];
        let checks = checks.into_iter();
        let items = checks.map(|(name, (status, detail))| TapeoutChecklistItem {
            name: name.into(),
            status: name_of(status).into(),
            detail,
        });
        items.collect()
    }

    fn layout(&self) -> (Status, String) {
        match (&self.outdated, &self.layout) {
            (_, None) => (
                Status::Missing,
                "There is no final GDSII layout yet. Run the flow to its last step.".into(),
            ),
            (Some(outdated), _) => (Status::Fail, outdated.clone()),
            (None, Some((path, size))) => {
                let size = *size as f64 / 1e6;
                (Status::Pass, format!("{path} ({size:.1} MB)"))
            }
        }
    }

    /// A check that ends with a number of errors.
    fn count(&self, count: Option<u64>, what: &str, by: Option<String>) -> (Status, String) {
        let by = by.map(|by| format!(" ({by})")).unwrap_or_default();
        match count {
            None => (
                Status::Missing,
                format!("There is no result of the {what} for this layout."),
            ),
            Some(0) => (Status::Pass, format!("The {what} found no errors{by}.")),
            Some(1) => (Status::Fail, format!("The {what} found 1 error{by}.")),
            Some(count) => (
                Status::Fail,
                format!("The {what} found {count} errors{by}."),
            ),
        }
    }

    /// Number of errors by tool. Only LibreLane tells them apart.
    pub(crate) fn drc_counts(&self) -> Vec<(&'static str, u64)> {
        let extra = self.run.as_ref().map(|run| &run.metrics.extra);
        let signoff = extra.and_then(|extra| extra.get("signoff"));
        let tools = [
            ("Magic", "magic_drc"),
            ("KLayout", "klayout_drc"),
            ("router", "route_drc"),
        ];
        let tools = tools.into_iter();
        tools
            .filter_map(|(tool, key)| Some((tool, signoff?.get(key).and_then(Value::as_u64)?)))
            .collect()
    }

    fn drc_tools(&self) -> Option<String> {
        let counts = self.drc_counts();
        if counts.is_empty() {
            return Some("only the router of the flow has checked".into());
        }
        let counts = counts
            .iter()
            .map(|(tool, count)| format!("{tool}: {count}"));
        Some(counts.collect::<Vec<_>>().join(", "))
    }

    /// The router only knows the rules of the metal layers that it uses.
    pub(crate) fn has_no_foundry_drc(&self) -> bool {
        let digital = self
            .run
            .as_ref()
            .and_then(|run| run.metrics.digital.as_ref());
        digital.is_some_and(|d| d.drc_violations.is_some())
            && !self.drc_counts().iter().any(|(tool, _)| *tool != "router")
    }

    fn equivalence(&self) -> (Status, String) {
        let Some(proof) = self.proof() else {
            return (
                Status::Missing,
                "No netlist was compared to the RTL.".into(),
            );
        };
        let result = &proof.saved.result;
        let stage = match result.target_stage {
            LecTargetStage::PostPnr => "after place and route",
            LecTargetStage::PostSynth => "after synthesis",
        };
        if !proof.is_current {
            return (
                Status::Warn,
                format!(
                    "The netlist {stage} was compared, but since then the netlist or the RTL has changed. Run LEC again."
                ),
            );
        }
        let status = match result.passed {
            true => Status::Pass,
            false => Status::Fail,
        };
        (status, format!("Netlist {stage}: {}", result.detail))
    }

    /// The one that counts.
    pub(crate) fn proof(&self) -> Option<&Proof> {
        let current = self.proofs.iter().find(|proof| proof.is_current);
        current.or(self.proofs.first())
    }
}

fn timing(corners: &[StaCornerSummary]) -> (Status, String) {
    /// The corner with the worst slack.
    fn worst(
        corners: &[StaCornerSummary],
        slack: fn(&StaCornerSummary) -> Option<f64>,
    ) -> Option<(f64, &str)> {
        let slacks = corners.iter();
        let slacks = slacks.filter_map(|c| Some((slack(c)?, c.corner_name.as_str())));
        slacks.min_by(|a, b| a.0.total_cmp(&b.0))
    }
    let setup = worst(corners, |c| c.setup_wns_ns);
    let hold = worst(corners, |c| c.hold_wns_ns);
    if setup.is_none() && hold.is_none() {
        let detail = "There is no static timing analysis of this layout.";
        return (Status::Missing, detail.into());
    }
    let describe = |name: &str, worst: Option<(f64, &str)>| match worst {
        Some((slack, corner)) => format!("Worst {name} slack: {slack:.3} ns ({corner})."),
        None => format!("The {name} was not checked."),
    };
    let mut detail = format!(
        "{} {} Corners: {}.",
        describe("setup", setup),
        describe("hold", hold),
        corners.len()
    );
    let is_violated = |worst: Option<(f64, &str)>| worst.is_some_and(|(slack, _)| slack < 0.0);
    if is_violated(setup) || is_violated(hold) {
        return (Status::Fail, detail);
    }
    let most = |count: fn(&StaCornerSummary) -> Option<u64>| {
        corners.iter().filter_map(count).max().unwrap_or(0)
    };
    let (slew, cap) = (
        most(|c| c.max_slew_violations),
        most(|c| c.max_cap_violations),
    );
    if slew > 0 || cap > 0 {
        detail += &format!(" Pins over their limit: {slew} of slew, {cap} of capacitance.");
        return (Status::Warn, detail);
    }
    match setup.is_some() && hold.is_some() {
        true => (Status::Pass, detail),
        false => (Status::Warn, detail),
    }
}

fn ir_drop(nets: &[IrDropNetSummary]) -> (Status, String) {
    if nets.is_empty() {
        let detail = "There is no analysis of the power grid of this layout.";
        return (Status::Missing, detail.into());
    }
    let describe = |net: &IrDropNetSummary| match net.drop_pct {
        Some(pct) => format!("{}: {:.2} mV ({pct:.2} %)", net.net_name, net.worst_drop_mv),
        None => format!("{}: {:.2} mV", net.net_name, net.worst_drop_mv),
    };
    let detail = nets.iter().map(describe).collect::<Vec<_>>().join(", ");
    let is_too_much = |net: &IrDropNetSummary| net.drop_pct.is_some_and(|p| p > MAX_IR_DROP_PCT);
    let status = match nets.iter().all(|net| net.passed) {
        true => Status::Pass,
        false if nets.iter().any(is_too_much) => Status::Fail,
        false => Status::Warn,
    };
    (status, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::{DigitalMetrics, LecResult};
    use serde_json::json;

    fn corner(name: &str, setup: f64, hold: f64) -> StaCornerSummary {
        StaCornerSummary {
            corner_name: name.into(),
            setup_wns_ns: Some(setup),
            setup_tns_ns: None,
            hold_wns_ns: Some(hold),
            hold_tns_ns: None,
            max_slew_violations: Some(0),
            max_cap_violations: None,
            total_power_mw: None,
            passed: setup >= 0.0 && hold >= 0.0,
        }
    }

    fn net(pct: f64) -> IrDropNetSummary {
        IrDropNetSummary {
            net_name: "VDD".into(),
            corner_name: None,
            supply_v: Some(1.8),
            worst_drop_mv: 18.0 * pct,
            avg_drop_mv: None,
            drop_pct: Some(pct),
            passed: pct <= 5.0,
        }
    }

    fn proof(stage: LecTargetStage, passed: bool, is_current: bool) -> Proof {
        let result = LecResult {
            passed,
            engine: "eqy".into(),
            target_stage: stage,
            netlist_path: "top.v".into(),
            checked_points: 4,
            unproven_points: u64::from(!passed),
            mismatches: vec![],
            report_path: None,
            duration_ms: 1,
            detail: "Compared.".into(),
        };
        Proof {
            saved: SavedLec {
                result,
                netlist_sha256: None,
                rtl_sha256: None,
            },
            is_current,
        }
    }

    fn clean() -> Evidence {
        let run = json!({
            "run_id": "run-1", "label": "", "project_id": "p", "backend_id": "librelane",
            "pdk": "sky130A", "started_at": "2026-01-01T00:00:00Z", "finished_at": null,
            "duration_secs": null, "succeeded": true,
            "metrics": {
                "digital": DigitalMetrics {
                    drc_violations: Some(0),
                    lvs_errors: Some(0),
                    antenna_violations: Some(0),
                    ..DigitalMetrics::default()
                },
                "analog_corners": [],
                "extra": {"signoff": {"magic_drc": 0, "klayout_drc": null, "route_drc": 0}},
            },
        });
        Evidence {
            layout: Some(("top.gds".into(), 2_500_000)),
            run: Some(serde_json::from_value(run).unwrap()),
            report: Some(DesignReport {
                sta_corners: vec![corner("ss", 0.5, 0.2), corner("ff", 1.0, 0.0)],
                ir_drop: vec![net(1.0)],
                ..DesignReport::default()
            }),
            proofs: vec![proof(LecTargetStage::PostPnr, true, true)],
            outdated: None,
        }
    }

    fn statuses(evidence: &Evidence) -> Vec<String> {
        let checklist = evidence.checklist();
        checklist.into_iter().map(|item| item.status).collect()
    }

    fn digital(evidence: &mut Evidence) -> &mut DigitalMetrics {
        let metrics = &mut evidence.run.as_mut().unwrap().metrics;
        metrics.digital.as_mut().unwrap()
    }

    #[test]
    fn a_clean_layout_is_ready() {
        let evidence = clean();
        assert_eq!(statuses(&evidence), ["pass"; 7]);
        let checklist = evidence.checklist();
        assert!(is_ready(&checklist));
        assert!(missing(&checklist).is_empty());
        assert_eq!(checklist[0].detail, "top.gds (2.5 MB)");
        assert_eq!(
            checklist[1].detail,
            "The DRC found no errors (Magic: 0, router: 0)."
        );
        assert_eq!(
            checklist[4].detail,
            "Worst setup slack: 0.500 ns (ss). Worst hold slack: 0.000 ns (ff). Corners: 2."
        );
        assert!(!evidence.has_no_foundry_drc());
    }

    #[test]
    fn without_results_checks_are_missing() {
        assert_eq!(statuses(&Evidence::default()), ["missing"; 7]);
        assert!(!is_ready(&Evidence::default().checklist()));
        let evidence = Evidence {
            layout: clean().layout,
            ..Evidence::default()
        };
        let expected = [
            "pass", "missing", "missing", "missing", "missing", "missing", "missing",
        ];
        assert_eq!(statuses(&evidence), expected);
        let checklist = evidence.checklist();
        // Nobody has found a mistake. The package has a warning about it.
        assert!(is_ready(&checklist));
        assert_eq!(missing(&checklist).len(), 6);
    }

    #[test]
    fn an_outdated_layout_is_not_ready() {
        let evidence = Evidence {
            outdated: Some("Old.".into()),
            ..clean()
        };
        assert_eq!(evidence.checklist()[0].status, "fail");
        assert!(!is_ready(&evidence.checklist()));
    }

    #[test]
    fn errors_fail() {
        for (index, spoil) in [
            (
                1,
                (|d| d.drc_violations = Some(3)) as fn(&mut DigitalMetrics),
            ),
            (2, |d| d.lvs_errors = Some(1)),
            (3, |d| d.antenna_violations = Some(2)),
        ] {
            let mut evidence = clean();
            spoil(digital(&mut evidence));
            let checklist = evidence.checklist();
            assert_eq!(checklist[index].status, "fail");
            assert!(!is_ready(&checklist));
        }
    }

    #[test]
    fn a_drc_of_the_router_alone_is_told() {
        let mut evidence = clean();
        evidence.run.as_mut().unwrap().metrics.extra.clear();
        assert_eq!(evidence.checklist()[1].status, "pass");
        assert!(evidence.has_no_foundry_drc());
        digital(&mut evidence).drc_violations = None;
        assert!(!evidence.has_no_foundry_drc());
    }

    #[test]
    fn every_corner_must_meet_its_timing() {
        let good = corner("tt", 0.1, 0.1);
        for (other, expected) in [
            (corner("ss", -0.1, 0.1), Status::Fail),
            (corner("ff", 0.1, -0.001), Status::Fail),
            (corner("ss", 0.0, 0.0), Status::Pass),
            (
                StaCornerSummary {
                    max_slew_violations: Some(3),
                    ..corner("ss", 0.1, 0.1)
                },
                Status::Warn,
            ),
        ] {
            assert_eq!(timing(&[good.clone(), other]).0, expected);
        }
        let setup_only = StaCornerSummary {
            hold_wns_ns: None,
            ..good
        };
        let (status, detail) = timing(&[setup_only]);
        assert_eq!(status, Status::Warn);
        assert!(detail.contains("The hold was not checked."), "{detail}");
    }

    #[test]
    fn the_ir_drop_has_a_budget() {
        for (pct, expected) in [
            (5.0, Status::Pass),
            (5.1, Status::Warn),
            (10.0, Status::Warn),
            (10.1, Status::Fail),
        ] {
            assert_eq!(ir_drop(&[net(0.1), net(pct)]).0, expected, "{pct}");
        }
    }

    #[test]
    fn the_proof_of_the_current_netlist_counts() {
        use LecTargetStage::{PostPnr, PostSynth};
        for (proofs, expected) in [
            (vec![proof(PostPnr, false, true)], "fail"),
            (vec![proof(PostPnr, true, false)], "warn"),
            // It may have been fixed since then.
            (vec![proof(PostPnr, false, false)], "warn"),
            (
                vec![proof(PostPnr, false, false), proof(PostSynth, true, true)],
                "pass",
            ),
            (
                vec![proof(PostPnr, true, true), proof(PostSynth, false, true)],
                "pass",
            ),
        ] {
            let evidence = Evidence { proofs, ..clean() };
            assert_eq!(evidence.checklist()[6].status, expected);
        }
    }
}

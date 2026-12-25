//! Timing at a corner of process, voltage and temperature.

use openhighway_core::StaCornerSummary;

use crate::round;

/// OpenSTA reports about 1e30 (or more) if there is no constrained path.
const NO_PATH: f64 = 1e29;

/// What a flow measured at a corner, as far as it is known. Times are in the unit of its reports.
#[derive(Debug, Default)]
pub(crate) struct Corner {
    /// Of the worst path, also if it meets its constraint.
    pub(crate) setup_wns: Option<f64>,
    pub(crate) setup_tns: Option<f64>,
    pub(crate) hold_wns: Option<f64>,
    pub(crate) hold_tns: Option<f64>,
    pub(crate) max_slew_violations: Option<f64>,
    pub(crate) max_cap_violations: Option<f64>,
    pub(crate) total_power_mw: Option<f64>,
}

impl Corner {
    /// Adds what is not known yet from a report of ORFS, with lines such as `worst slack max 2.12`.
    /// Only the setup is meant if there is no `max` or `min`.
    pub(crate) fn fill(&mut self, report: &str) {
        for line in report.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let Some((value, name)) = words.split_last() else {
                continue;
            };
            let field = match name {
                ["worst", "slack"] | ["worst", "slack", "max"] => &mut self.setup_wns,
                ["worst", "slack", "min"] => &mut self.hold_wns,
                ["tns"] | ["tns", "max"] => &mut self.setup_tns,
                ["tns", "min"] => &mut self.hold_tns,
                ["max", "slew", "violation", "count"] => &mut self.max_slew_violations,
                ["max", "cap", "violation", "count"] => &mut self.max_cap_violations,
                _ => continue,
            };
            *field = field.or_else(|| value.parse().ok());
        }
    }

    /// None if nothing is known about its timing.
    pub(crate) fn summary(&self, name: &str, unit_ns: f64) -> Option<StaCornerSummary> {
        let time = |time: Option<f64>| {
            let time = time.filter(|time| time.abs() < NO_PATH);
            time.map(|time| round(time * unit_ns))
        };
        let count = |count: Option<f64>| count.map(|count| count as u64);
        let (setup_wns_ns, hold_wns_ns) = (time(self.setup_wns), time(self.hold_wns));
        if setup_wns_ns.is_none() && hold_wns_ns.is_none() {
            return None;
        }
        let max_slew_violations = count(self.max_slew_violations);
        let max_cap_violations = count(self.max_cap_violations);
        let is_met = |slack: Option<f64>| slack.is_none_or(|slack| slack >= 0.0);
        let has_none = |count: Option<u64>| count.is_none_or(|count| count == 0);
        Some(StaCornerSummary {
            corner_name: name.into(),
            setup_wns_ns,
            setup_tns_ns: time(self.setup_tns),
            hold_wns_ns,
            hold_tns_ns: time(self.hold_tns),
            max_slew_violations,
            max_cap_violations,
            total_power_mw: self.total_power_mw,
            passed: is_met(setup_wns_ns)
                && is_met(hold_wns_ns)
                && has_none(max_slew_violations)
                && has_none(max_cap_violations),
        })
    }
}

/// The corner that LibreLane names in its reports: `======= nom_tt_025C_1v80 Corner =======`.
pub(crate) fn corner_in_report(report: &str) -> Option<String> {
    report.lines().find_map(|line| {
        let title = line.trim().strip_prefix("==")?.trim_matches('=').trim();
        title.strip_suffix(" Corner").map(String::from)
    })
}

//! Parsers for the output of OpenSTA, which ORFS and LibreLane both use.

use openhighway_core::PowerBreakdown;
use std::collections::HashSet;

/// One path of a `report_checks` listing, in the time unit of the report.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub startpoint: String,
    pub endpoint: String,
    pub group: String,
    /// `max` (setup) or `min` (hold).
    pub path_type: String,
    pub arrival: f64,
    /// NaN if the report does not have it.
    pub required: f64,
    pub slack: f64,
    /// Data path cells in signal order, without the launching clock tree.
    pub instances: Vec<String>,
    /// Where it starts in the report, from 1.
    pub line: u32,
}

impl Path {
    /// Cells between the startpoint and the endpoint, including buffers.
    pub fn logic_levels(&self) -> u32 {
        let is_logic = |i: &&String| **i != self.startpoint && **i != self.endpoint;
        self.instances.iter().filter(is_logic).count() as u32
    }
}

/// Extracts the constrained paths. A path listed in several sections is returned once.
pub fn timing_paths(report: &str) -> Vec<Path> {
    let mut paths: Vec<Path> = Vec::new();
    let mut known = HashSet::new();
    let mut current: Option<Path> = None;
    for (number, line) in (1..).zip(report.lines()) {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("Startpoint:") {
            current = Some(Path {
                startpoint: first_word(name),
                endpoint: String::new(),
                group: String::new(),
                path_type: String::new(),
                arrival: f64::NAN,
                required: f64::NAN,
                slack: f64::NAN,
                instances: vec![],
                line: number,
            });
            continue;
        }
        let Some(path) = current.as_mut() else {
            continue;
        };
        if let Some(name) = line.strip_prefix("Endpoint:") {
            path.endpoint = first_word(name);
        } else if let Some(group) = line.strip_prefix("Path Group:") {
            path.group = group.trim().into();
        } else if let Some(kind) = line.strip_prefix("Path Type:") {
            path.path_type = kind.trim().into();
        } else if let Some(time) = line.strip_suffix("data arrival time") {
            // Repeated, negated, in the slack calculation at the end.
            if path.arrival.is_nan() {
                path.arrival = time.trim().parse().unwrap_or(f64::NAN);
            }
        } else if let Some(time) = line.strip_suffix("data required time") {
            // Repeated in the same place, negated for hold checks.
            if path.required.is_nan() {
                path.required = time.trim().parse().unwrap_or(f64::NAN);
            }
        } else if let Some((slack, _)) = line.split_once("slack (") {
            path.slack = slack.trim().parse().unwrap_or(f64::NAN);
            let mut path = current.take().expect("inside a path");
            if let Some(launch) = path.instances.iter().position(|i| *i == path.startpoint) {
                path.instances.drain(..launch);
            }
            let key = (&path.startpoint, &path.endpoint, &path.path_type);
            let key = (key.0.clone(), key.1.clone(), key.2.clone());
            if path.slack.is_finite() && known.insert(key) {
                paths.push(path);
            }
        } else if path.arrival.is_nan()
            && let Some(instance) = instance_of_pin_line(line)
            && path.instances.last() != Some(&instance)
        {
            path.instances.push(instance);
        }
    }
    paths
}

fn first_word(text: &str) -> String {
    text.split_whitespace().next().unwrap_or_default().into()
}

/// `... 0.60 ^ u1/_391_/B2 (cell)` -> `u1/_391_`. Net and top-level port lines yield nothing.
fn instance_of_pin_line(line: &str) -> Option<String> {
    let mut words = line.split_whitespace().rev();
    let cell = words.next()?;
    let pin = words.next()?;
    let edge = words.next()?;
    let is_cell = cell.starts_with('(') && !["(net)", "(in)", "(out)", "(inout)"].contains(&cell);
    if !is_cell || !["^", "v"].contains(&edge) {
        return None;
    }
    pin.rsplit_once('/').map(|(instance, _)| instance.into())
}

/// The totals of `report_power`. If a report covers several corners, the first one counts, which is
/// the one that the tools use by default.
pub fn power(report: &str) -> Option<PowerBreakdown> {
    let mut to_mw = None;
    for line in report.lines() {
        let line = line.trim();
        // `Power  Power  Power  Power (Watts)`, below the names of the columns.
        if let Some((columns, unit)) = line.strip_suffix(')').and_then(|l| l.rsplit_once('('))
            && columns.split_whitespace().eq(["Power"; 4])
        {
            to_mw = match unit {
                "Watts" | "W" => Some(1e3),
                "mW" => Some(1.0),
                "uW" => Some(1e-3),
                "nW" => Some(1e-6),
                "pW" => Some(1e-9),
                _ => None,
            };
        }
        if let Some(values) = line.strip_prefix("Total ")
            && let Some(to_mw) = to_mw
        {
            let mut values = values.split_whitespace().map(|v| {
                let watts = v.parse::<f64>().ok().filter(|v| v.is_finite());
                watts.map(|v| significant(v * to_mw))
            });
            let mut next = || values.next().flatten();
            return Some(PowerBreakdown {
                internal_mw: next(),
                switching_mw: next(),
                leakage_mw: next(),
                total_mw: next(),
            })
            .filter(|power| power.total_mw.is_some());
        }
    }
    None
}

/// Removes the noise that changing the unit adds to a number. Leakage can be very small, so the
/// number of decimal places is no good measure.
fn significant(value: f64) -> f64 {
    format!("{value:.9e}").parse().unwrap_or(value)
}

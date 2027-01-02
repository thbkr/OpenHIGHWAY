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

/// One row of a path: the input or the output of a cell, or a port of the design.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PathPin {
    /// None for ports.
    pub instance: Option<String>,
    /// Name of the pin or port.
    pub pin: String,
    /// What the report has in parentheses: the cell, or `in`, `out` or `inout` for ports.
    pub cell: String,
    pub is_rising: bool,
    pub fanout: Option<u32>,
    pub cap: Option<f64>,
    pub slew: Option<f64>,
    /// Since the row before.
    pub delay: f64,
    /// Since the clock edge at the start.
    pub time: f64,
    /// What a driver is connected to.
    pub net: Option<String>,
}

impl PathPin {
    /// Only drivers have a load.
    fn is_driver(&self) -> bool {
        self.net.is_some() || self.fanout.is_some() || self.cap.is_some()
    }
}

/// A cell or port that a path goes through.
#[derive(Debug, Clone, PartialEq)]
pub struct PathStage {
    /// Where the path comes in. None for the port that a path starts at, and if the report only has outputs.
    pub input: Option<PathPin>,
    /// Where it goes out. None at the end of a path.
    pub output: Option<PathPin>,
}

impl PathStage {
    /// The row that tells when the signal is through.
    pub fn last(&self) -> &PathPin {
        let last = self.output.as_ref().or(self.input.as_ref());
        last.expect("a stage has at least one row")
    }
}

/// The columns of a report by where they end, because the numbers are aligned to the right.
#[derive(Default)]
struct Columns<'a>(Vec<(&'a str, usize)>);

impl<'a> Columns<'a> {
    fn new(header: &'a str) -> Self {
        Self(words(header).map(|(word, _, end)| (word, end)).collect())
    }

    fn is_header(line: &str) -> bool {
        let mut words = line.split_whitespace();
        words.any(|word| word == "Delay") && words.next() == Some("Time")
    }

    /// The column that a number belongs to, by where it ends.
    fn of(&self, end: usize) -> &'a str {
        let closest = self.0.iter().min_by_key(|(_, column)| column.abs_diff(end));
        closest.map_or("", |(name, _)| name)
    }
}

/// Words of a line, and where they begin and end.
fn words(line: &str) -> impl Iterator<Item = (&str, usize, usize)> {
    line.split_whitespace().map(|word| {
        let start = word.as_ptr() as usize - line.as_ptr() as usize;
        (word, start, start + word.len())
    })
}

/// The cells of the data path that starts in a line of a report, see [`Path::line`]. The clock tree before
/// the startpoint is left out. Values are in the units of the report. Empty if there is no such path.
pub fn data_path(report: &str, line: u32) -> Vec<PathStage> {
    let skipped = (line as usize).saturating_sub(1);
    let mut lines = report.lines().skip(skipped);
    let first = lines.next().unwrap_or_default().trim();
    let Some(start) = first.strip_prefix("Startpoint:").map(first_word) else {
        return vec![];
    };
    let mut columns = Columns::default();
    let mut rows: Vec<PathPin> = Vec::new();
    for line in lines {
        let text = line.trim();
        if text.ends_with("data arrival time") || text.starts_with("Startpoint:") {
            break;
        } else if Columns::is_header(line) {
            columns = Columns::new(line);
        } else if let Some(row) = pin_row(line, &columns) {
            rows.push(row);
        } else if let Some(text) = text.strip_suffix("(net)")
            && let Some(row) = rows.last_mut()
        {
            add_net(row, line, text, &columns);
        }
    }
    let is_start = |row: &PathPin| *row.instance.as_ref().unwrap_or(&row.pin) == start;
    if let Some(launch) = rows.iter().position(is_start) {
        rows.drain(..launch);
    }
    stages(rows)
}

/// `1    0.01    0.05    0.40    0.40 ^ u1/Y (inv)`
fn pin_row(line: &str, columns: &Columns) -> Option<PathPin> {
    let words: Vec<_> = words(line).collect();
    let [numbers @ .., (edge, ..), (name, ..), (cell, ..)] = words.as_slice() else {
        return None;
    };
    let cell = cell.strip_prefix('(')?.strip_suffix(')')?;
    if cell == "net" || !["^", "v"].contains(edge) {
        return None;
    }
    let is_port = ["in", "out", "inout"].contains(&cell);
    let (instance, pin) = match name.rsplit_once('/') {
        Some((instance, pin)) if !is_port => (Some(instance.into()), pin),
        _ if is_port => (None, *name),
        _ => return None,
    };
    // All rows of this kind end with both.
    let (others, [(delay, ..), (time, ..)]) = numbers.split_last_chunk()?;
    let mut row = PathPin {
        instance,
        pin: pin.into(),
        cell: cell.into(),
        is_rising: *edge == "^",
        delay: number(delay)?,
        time: number(time)?,
        ..PathPin::default()
    };
    for (value, _, end) in others {
        match columns.of(*end) {
            "Fanout" => row.fanout = value.parse().ok(),
            "Cap" => row.cap = number(value),
            "Slew" => row.slew = number(value),
            _ => {}
        }
    }
    Some(row)
}

/// The name of a net. Older versions have the load in this row instead of that of the driver.
fn add_net(row: &mut PathPin, line: &str, text: &str, columns: &Columns) {
    let name = text.split_whitespace().next_back();
    row.net = name.map(String::from);
    for (value, _, end) in words(line) {
        if Some(value) == name {
            break;
        }
        match columns.of(end) {
            "Fanout" => row.fanout = row.fanout.or(value.parse().ok()),
            "Cap" => row.cap = row.cap.or(number(value)),
            _ => {}
        }
    }
}

fn number(text: &str) -> Option<f64> {
    text.parse().ok().filter(|value: &f64| value.is_finite())
}

/// Puts the input and the output of each cell together.
fn stages(rows: Vec<PathPin>) -> Vec<PathStage> {
    let mut stages: Vec<PathStage> = Vec::new();
    let mut rows = rows.into_iter().peekable();
    while let Some(row) = rows.next() {
        // A flip-flop may be connected to itself, so that it comes twice in a row.
        let is_pair = |next: &PathPin| row.instance.is_some() && next.instance == row.instance;
        let stage = if !row.is_driver()
            && let Some(output) = rows.next_if(is_pair)
        {
            PathStage {
                input: Some(row),
                output: Some(output),
            }
        } else if row.cell == "out" || (rows.peek().is_none() && !stages.is_empty()) {
            PathStage {
                input: Some(row),
                output: None,
            }
        } else {
            PathStage {
                input: None,
                output: Some(row),
            }
        };
        stages.push(stage);
    }
    stages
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

//! Parsers for the violations that the design rule checkers of the flows report.

use openhighway_core::{OverlayKind, OverlayMarker};
use std::collections::HashMap;

/// Broken routing can produce a million violations. The full count is always known.
pub const MAX_DRC_MARKERS: usize = 2000;

/// A place that breaks a design rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Violation {
    /// Unique in the report, such as `magic-3`.
    pub id: String,
    pub rule: String,
    /// The rule, and what it was found on or by.
    pub label: String,
    pub bounds_um: [f64; 4],
    pub details: Option<String>,
    /// In the report, from 1.
    pub line: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Violations {
    /// At most [`MAX_DRC_MARKERS`], without those that have no position in the layout.
    pub found: Vec<Violation>,
    pub total: u64,
}

impl Violations {
    pub fn markers(&self) -> Vec<OverlayMarker> {
        let markers = self.found.iter().map(|violation| OverlayMarker {
            id: violation.id.clone(),
            kind: OverlayKind::DrcViolation,
            label: violation.label.clone(),
            bounds_um: violation.bounds_um,
            details: violation.details.clone(),
        });
        markers.collect()
    }

    /// Counts a violation. Only the first ones are worth reading any further.
    fn count(&mut self) -> bool {
        self.total += 1;
        self.found.len() < MAX_DRC_MARKERS
    }
}

/// What TritonRoute, the detailed router of OpenROAD, was not able to fix.
pub fn route(report: &str) -> Violations {
    let mut violations = Violations::default();
    let (mut rule, mut sources) = ("", "");
    for (number, line) in (1..).zip(report.lines().map(str::trim)) {
        if let Some(value) = line.strip_prefix("violation type:") {
            (rule, sources) = (value.trim(), "");
        } else if let Some(value) = line.strip_prefix("srcs:") {
            sources = value.trim();
        } else if let Some(value) = line.strip_prefix("bbox =") {
            if !violations.count() {
                continue;
            }
            let (coords, layer) = value.split_once(" on Layer ").unwrap_or((value, "?"));
            if let [x1, y1, x2, y2] = numbers(coords)[..] {
                violations.found.push(Violation {
                    id: format!("drc-{}", violations.total),
                    rule: rule.into(),
                    label: format!("{rule} ({})", layer.trim()),
                    bounds_um: [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)],
                    details: Some(sources.replace('\\', "")).filter(|s| !s.is_empty()),
                    line: number,
                });
            }
        }
    }
    violations
}

/// Violations from Magic: a rule, a separator, its boxes, a separator, the next rule, ...
pub fn magic(report: &str) -> Violations {
    let mut violations = Violations::default();
    let mut rule = "";
    for (number, line) in (1..).zip(report.lines().map(str::trim)) {
        if line.is_empty() || line.starts_with("---") || line.contains("[INFO]") {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let coordinates: Vec<f64> = words
            .iter()
            .filter_map(|word| word.strip_suffix("um")?.parse().ok())
            .collect();
        if words.len() != 4 || coordinates.len() != 4 {
            rule = line;
            continue;
        }
        if violations.count()
            && let Some(bounds_um) = bounds(&coordinates)
        {
            // `Metal1 spacing < 0.14um (met1.2)`: the short name is in the last parentheses.
            let name = rule
                .strip_suffix(')')
                .and_then(|r| r.rsplit_once('('))
                .map_or(rule, |(_, name)| name);
            violations.found.push(Violation {
                id: format!("magic-{}", violations.total),
                rule: name.into(),
                label: format!("{name} (Magic)"),
                bounds_um,
                details: Some(rule.into()),
                line: number,
            });
        }
    }
    violations
}

/// Violations in a report database of KLayout.
pub fn klayout(report: &str) -> Violations {
    let (head, items) = report.split_once("<items>").unwrap_or((report, ""));
    let top_cell = element(head, "top-cell").map(unescape);
    let mut descriptions = HashMap::new();
    for category in head.split("<category>").skip(1) {
        if let (Some(name), Some(text)) =
            (element(category, "name"), element(category, "description"))
        {
            descriptions.insert(unescape(name), unescape(text));
        }
    }

    let newlines = |text: &str| text.matches('\n').count() as u32;
    let mut violations = Violations::default();
    let mut items = items.split("<item>");
    let mut line = 1 + newlines(head) + newlines(items.next().unwrap_or_default());
    for item in items {
        let start = line;
        line += newlines(item);
        if !violations.count() {
            continue;
        }
        // Positions inside of other cells are relative to these.
        let cell = element(item, "cell").map(unescape);
        if top_cell.is_some() && cell != top_cell {
            continue;
        }
        let shapes: Vec<f64> = item
            .split("<value>")
            .skip(1)
            .filter_map(|value| {
                let (kind, shape) = value.split("</value>").next()?.split_once(':')?;
                let known = ["box", "edge", "edge-pair", "polygon"].contains(&kind.trim());
                known.then(|| numbers(shape))
            })
            .flatten()
            .collect();
        let Some(bounds_um) = bounds(&shapes) else {
            continue;
        };
        let rule = unescape(element(item, "category").unwrap_or("?"));
        let rule = rule.trim_matches('\'');
        violations.found.push(Violation {
            id: format!("klayout-{}", violations.total),
            rule: rule.into(),
            label: format!("{rule} (KLayout)"),
            bounds_um,
            details: descriptions.get(rule).cloned().filter(|d| !d.is_empty()),
            line: start,
        });
    }
    violations
}

/// All numbers in a text, whatever separates them.
fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c)))
        .filter_map(|t| t.parse().ok())
        .collect()
}

/// Bounding box of `x, y, x, y, ...`.
fn bounds(coordinates: &[f64]) -> Option<[f64; 4]> {
    if coordinates.len() < 4 || coordinates.len() % 2 != 0 {
        return None;
    }
    let start = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    Some(coordinates.chunks(2).fold(start, |b, p| {
        [
            b[0].min(p[0]),
            b[1].min(p[1]),
            b[2].max(p[0]),
            b[3].max(p[1]),
        ]
    }))
}

/// Text of the first XML element with this name.
fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    let (text, _) = rest.split_once(&format!("</{name}>"))?;
    Some(text.trim())
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// A gate that the antenna effect may damage while a layer is made.
#[derive(Debug, Clone, PartialEq)]
pub struct AntennaViolation {
    pub net: String,
    /// `instance/pin`, or the name of a port.
    pub pin: String,
    pub layer: String,
    /// What was compared, such as `Side area`.
    pub rule: String,
    pub ratio: f64,
    pub limit: f64,
    /// In the report, from 1.
    pub line: u32,
}

/// Violations in the report of the OpenROAD command `check_antennas`, which lists every layer of every
/// net that has one.
pub fn antennas(report: &str) -> Vec<AntennaViolation> {
    let mut violations = Vec::new();
    let (mut net, mut pin, mut layer) = ("", "", "");
    let mut ratio = f64::NAN;
    for (number, line) in (1..).zip(report.lines()) {
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "Net" => (net, pin, layer) = (value, "", ""),
            // `output23/A (sky130_fd_sc_hd__buf_2)`
            "Pin" => pin = value.split_whitespace().next().unwrap_or_default(),
            "Layer" => layer = value,
            "Partial area ratio" | "Cumulative area ratio" => {
                ratio = value.parse().unwrap_or(f64::NAN);
            }
            // `400.00 (Side area) (VIOLATED)`
            "Required ratio" if value.ends_with("(VIOLATED)") => {
                let (limit, rest) = value.split_once('(').unwrap_or((value, ""));
                let rule = rest.split(')').next().unwrap_or_default();
                violations.push(AntennaViolation {
                    net: net.into(),
                    pin: pin.into(),
                    layer: layer.into(),
                    rule: rule.into(),
                    ratio,
                    limit: limit.trim().parse().unwrap_or(f64::NAN),
                    line: number,
                });
            }
            _ => {}
        }
    }
    violations
}

//! Which I/O pins go to which edge. Both flows take regular expressions, but people also write names of
//! ports, bits of buses, and file name patterns.

use openhighway_core::{CoreError, FloorplanPlan, PinEdge, ProjectManifest, Result};
use std::collections::HashSet;

/// Bits of a bus that a pattern may list.
const MAX_BITS: u32 = 4096;

/// The pins of one edge, in their order.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgePins {
    pub edge: PinEdge,
    /// Regular expressions for whole names, without anchors. No pin matches more than one of all edges.
    pub patterns: Vec<String>,
    /// How much further apart than usual the pins are.
    pub spacing: Option<f64>,
}

/// Regular expression for all pins that have no edge in a project.
pub fn other_pins(edges: &[EdgePins]) -> String {
    let patterns = edges.iter().flat_map(|edge| &edge.patterns);
    let patterns: Vec<&str> = patterns.map(String::as_str).collect();
    format!("(?!(?:{})$).*", patterns.join("|"))
}

/// The pin groups of a project, one for each edge that has any. A pin can only be in one place, so if
/// several patterns match, the most specific one gets it, and then the first one.
pub fn edge_pins(project: &ProjectManifest) -> Result<Vec<EdgePins>> {
    let groups = groups(project.floorplan.as_ref());
    let mut all: Vec<(PinEdge, Pattern)> = Vec::new();
    let mut known = HashSet::new();
    for group in groups {
        if let Some(problem) = spacing_problem(group.spacing_multiplier) {
            return Err(CoreError::Config(problem));
        }
        for text in &group.patterns {
            let pattern = Pattern::parse(text).map_err(CoreError::Config)?;
            if known.insert(pattern.regex.clone()) {
                all.push((group.edge, pattern));
            }
        }
    }
    let mut edges: Vec<EdgePins> = Vec::new();
    for (i, (edge, pattern)) in all.iter().enumerate() {
        let others = all.iter().enumerate();
        let first = others.filter(|(j, (_, other))| other.goes_before(pattern, *j < i));
        let first: Vec<&str> = first.map(|(_, (_, other))| other.regex.as_str()).collect();
        let mut regex = pattern.regex.clone();
        if regex.contains('|') {
            regex = format!("(?:{regex})");
        }
        if !first.is_empty() {
            regex = format!("(?!(?:{})$){regex}", first.join("|"));
        }
        match edges.iter_mut().find(|e| e.edge == *edge) {
            Some(edge) => edge.patterns.push(regex),
            None => {
                // The tools have one distance for the whole edge.
                let spacings = groups.iter().filter(|group| group.edge == *edge);
                let spacings = spacings.filter_map(|group| group.spacing_multiplier);
                edges.push(EdgePins {
                    edge: *edge,
                    patterns: vec![regex],
                    spacing: spacings.reduce(f64::max),
                });
            }
        }
    }
    Ok(edges)
}

pub(super) fn groups(plan: Option<&FloorplanPlan>) -> &[openhighway_core::IoPinGroup] {
    plan.map_or(&[], |plan| &plan.io_pin_groups)
}

pub(super) fn spacing_problem(multiplier: Option<f64>) -> Option<String> {
    let multiplier = multiplier?;
    let is_valid = multiplier > 0.0 && multiplier <= 1000.0;
    (!is_valid)
        .then(|| format!("the pin spacing must be above 0 and at most 1000, got {multiplier}"))
}

/// A pattern as a regular expression that is safe in Tcl braces and in `pin_order.cfg`.
///
/// - `data` is the port with all of its bits, `data[3]` one bit, and `data[7:0]` some.
/// - `data_*` and `data[*]` are file name patterns.
/// - Everything else is a regular expression.
#[derive(Debug)]
pub(super) struct Pattern {
    pub(super) regex: String,
    kind: Kind,
}

/// The most specific ones first.
#[derive(Debug, PartialEq)]
enum Kind {
    /// Some bits of a port.
    Bits(String),
    /// A port.
    Port(String),
    /// Many ports, which all begin with a text.
    Many(String),
}

impl Pattern {
    pub(super) fn parse(pattern: &str) -> std::result::Result<Self, String> {
        let given = pattern.trim();
        let invalid = |problem: &str| format!("the pin pattern '{given}' {problem}");
        let text = given.strip_prefix('^').unwrap_or(given);
        let text = text.strip_suffix('$').unwrap_or(text);
        if text.is_empty() {
            return Err(invalid("is empty"));
        }
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || r"_.*?+[]()|\-^,:".contains(c);
        if let Some(c) = text.chars().find(|c| !is_allowed(*c)) {
            let problem = format!("has the character '{c}', which is not supported");
            return Err(invalid(&problem));
        }
        let is_name_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let is_name = |s: &str| !s.is_empty() && s.chars().all(is_name_char);
        if is_name(text) {
            return Ok(Self {
                regex: format!(r"{text}(\[\d+\])?"),
                kind: Kind::Port(text.into()),
            });
        }
        if let Some((name, index)) = text.strip_suffix(']').and_then(|t| t.split_once('['))
            && is_name(name)
            && let Some(bits) = bits(index).map_err(invalid)?
        {
            return Ok(Self {
                regex: format!(r"{name}\[{bits}\]"),
                kind: Kind::Bits(name.into()),
            });
        }
        // What follows the first letters may make the last one of them optional.
        let end = text.find(|c| !is_name_char(c)).unwrap_or(text.len());
        let (start, rest) = text.split_at(end);
        let is_glob = text.chars().all(|c| is_name_char(c) || "*?".contains(c));
        let prefix = match rest.chars().next() {
            _ if text.contains('|') => "",
            Some('*' | '?') if !is_glob => &start[..end.saturating_sub(1)],
            _ => start,
        };
        let kind = Kind::Many(prefix.into());
        // Without a dot or group in front, `*` would only repeat a letter of the name.
        if is_glob {
            let regex = text.replace('*', ".*").replace('?', ".");
            return Ok(Self { regex, kind });
        }
        check_regex(text).map_err(invalid)?;
        let regex = text.into();
        Ok(Self { regex, kind })
    }

    /// Whether it gets the pins that match both. False if there cannot be any.
    fn goes_before(&self, other: &Self, is_earlier: bool) -> bool {
        match (&self.kind, &other.kind) {
            (Kind::Bits(a), Kind::Bits(b)) => is_earlier && a == b,
            (Kind::Bits(a), Kind::Port(b)) => a == b,
            (Kind::Bits(name) | Kind::Port(name), Kind::Many(prefix)) => name.starts_with(prefix),
            (Kind::Many(a), Kind::Many(b)) => {
                is_earlier && (a.starts_with(b.as_str()) || b.starts_with(a.as_str()))
            }
            _ => false,
        }
    }
}

/// Regular expression for what is in the brackets of `data[7:0]`. None if it is something else, such as
/// the letters of `data_[ab]`.
fn bits(index: &str) -> std::result::Result<Option<String>, &'static str> {
    if index == "*" {
        return Ok(Some(r"\d+".into()));
    }
    if let Ok(bit) = index.parse::<u32>() {
        return Ok(Some(bit.to_string()));
    }
    let Some((first, last)) = index.split_once(':') else {
        return Ok(None);
    };
    let (Ok(first), Ok(last)) = (first.parse::<u32>(), last.parse::<u32>()) else {
        return Err("has a range of bits that is not made of numbers");
    };
    let (low, high) = (first.min(last), first.max(last));
    if high - low >= MAX_BITS {
        return Err("has too many bits");
    }
    let bits: Vec<String> = (low..=high).map(|bit| bit.to_string()).collect();
    Ok(Some(format!("({})", bits.join("|"))))
}

/// Finds the mistakes that would only show up in the middle of a run.
fn check_regex(text: &str) -> std::result::Result<(), &'static str> {
    let (mut depth, mut in_class) = (0, false);
    // Whether there is something to repeat.
    let mut repeatable = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if in_class {
            match c {
                '\\' => _ = chars.next().ok_or("ends with a backslash")?,
                ']' => in_class = false,
                _ => {}
            }
            repeatable = true;
            continue;
        }
        match c {
            '\\' => {
                chars.next().ok_or("ends with a backslash")?;
                repeatable = true;
            }
            '[' => in_class = true,
            ']' => return Err("has a bracket that is not opened"),
            '(' => {
                // `(?:` and other special groups.
                if let Some(rest) = chars.as_str().strip_prefix('?') {
                    let rest = rest.strip_prefix(':').ok_or("has an unsupported group")?;
                    chars = rest.chars();
                }
                depth += 1;
                repeatable = false;
            }
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err("has a parenthesis that is not opened");
                }
                repeatable = true;
            }
            '|' => repeatable = false,
            '*' | '+' | '?' => {
                if !repeatable {
                    return Err("has nothing in front of '*', '+' or '?'");
                }
                // `.*?` is fine.
                if let Some(rest) = chars.as_str().strip_prefix('?') {
                    chars = rest.chars();
                }
                repeatable = false;
            }
            '^' => return Err("has '^' within the name"),
            _ => repeatable = true,
        }
    }
    if in_class || depth > 0 {
        return Err("has a bracket that is not closed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_become_regular_expressions() {
        for (pattern, expected) in [
            ("clk", r"clk(\[\d+\])?"),
            (" ^rst_n$ ", r"rst_n(\[\d+\])?"),
            ("data[3]", r"data\[3\]"),
            ("data[1:3]", r"data\[(1|2|3)\]"),
            ("data[3:1]", r"data\[(1|2|3)\]"),
            ("data[*]", r"data\[\d+\]"),
            ("data_*", "data_.*"),
            ("gpio?", "gpio."),
            ("*", ".*"),
            ("data_.*", "data_.*"),
            (r"data\[\d+\]", r"data\[\d+\]"),
            ("(rx|tx)_[a-c]+", "(rx|tx)_[a-c]+"),
            ("(?:rx|tx).*?", "(?:rx|tx).*?"),
        ] {
            assert_eq!(
                Pattern::parse(pattern).unwrap().regex,
                expected,
                "{pattern}"
            );
        }
        for wrong in [
            "",
            "^$",
            "a b",
            "a;b",
            "a{2}",
            "a$b",
            "a\"",
            "a#",
            "@min",
            "(a",
            "a)",
            "[a",
            "a]b",
            "a\\",
            "+a.",
            "(*a)",
            "a.**",
            "(?=a)",
            "data[a:b]",
            "data[0:99999]",
            "x\n#S",
        ] {
            assert!(Pattern::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn special_groups_know_their_letters() {
        let kind = |pattern| Pattern::parse(pattern).unwrap().kind;
        assert_eq!(kind("data[7:0]"), Kind::Bits("data".into()));
        for (pattern, prefix) in [
            ("data_*", "data_"),
            ("data_.*", "data_"),
            ("datas*_.", "data"),
            ("data|clk", ""),
            (r"data\[\d\]", "data"),
            ("*_o", ""),
        ] {
            assert_eq!(kind(pattern), Kind::Many(prefix.into()), "{pattern}");
        }
    }
}

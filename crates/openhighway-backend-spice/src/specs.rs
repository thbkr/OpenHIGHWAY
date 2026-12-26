//! Tells which specifications a corner misses, and which ones nothing can ever measure.

use openhighway_core::{DiagnosticSeverity, PreflightIssue, ProjectManifest};
use openhighway_diagnostics::rename_spec;
use std::collections::BTreeSet;

use crate::config::Limit;
use crate::results::{built_in, field_of, is_built_in};

/// How many characters have to be inserted, deleted or replaced to turn one name into the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let replaced = diagonal + usize::from(x != *y);
            diagonal = row[j + 1];
            row[j + 1] = replaced.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// The name that was probably meant: of a metric that every corner has, or of one of the `measured`
/// quantities. None if there is no similar one.
pub(crate) fn suggestion<'a>(
    name: &str,
    measured: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    let own = built_in().into_iter().flatten().map(|(name, _)| *name);
    let names: Vec<&str> = own.chain(measured).collect();
    let closest = names
        .iter()
        .map(|known| (distance(name, known), *known))
        .filter(|(distance, _)| (1..=name.len() / 3).contains(distance))
        .min_by_key(|(distance, _)| *distance);
    // `gain` is one of the words of `dc_gain_db`.
    let with_word = || {
        let mut names = names.iter().filter(|_| name.len() > 3);
        names.find(|known| known.split('_').any(|word| word == name))
    };
    let known = closest.map(|(_, known)| known);
    let known = known.or_else(|| with_word().copied())?;
    // The usual name, unless its unit is another one.
    match field_of(known) {
        Some((field, 1.0, _)) => Some(field),
        _ => Some(known),
    }
}

/// A number in the way that people write it.
fn plain(value: f64) -> String {
    match value.abs() {
        size if size != 0.0 && !(1e-3..1e5).contains(&size) => format!("{value:e}"),
        _ => value.to_string(),
    }
}

/// `52.1 < 60`, with as many digits as it takes to see that the limit is not met.
fn comparison(measured: f64, limit: &Limit) -> String {
    let mut rounded = (3..17).filter_map(|digits| format!("{measured:.digits$e}").parse().ok());
    let rounded = rounded.find(|value| !limit.is_met(*value));
    let sign = if limit.is_minimum { '<' } else { '>' };
    let measured = plain(rounded.unwrap_or(measured));
    format!("{measured} {sign} {}", plain(limit.value))
}

/// Why a corner fails: the specifications that it does not meet, and measurements without a value.
/// `value_of` looks up a quantity of the corner, and `measured` are the names of all of them.
pub(crate) fn failed_specs<'a>(
    limits: &[Limit],
    failed: &[String],
    value_of: impl Fn(&str) -> Option<f64>,
    measured: impl Iterator<Item = &'a str> + Clone,
) -> Vec<String> {
    let mut reasons = Vec::new();
    for limit in limits {
        let name = &limit.name;
        let reason = match value_of(name) {
            Some(value) if limit.is_met(value) => continue,
            Some(value) => comparison(value, limit),
            None => {
                let is_known = is_built_in(name) || failed.contains(name);
                let meant = suggestion(name, measured.clone()).filter(|_| !is_known);
                let hint = meant.map(|name| format!(" (did you mean {name}?)"));
                format!("not measured{}", hint.unwrap_or_default())
            }
        };
        reasons.push(format!("{name}: {reason}"));
    }
    let is_limited = |name: &String| limits.iter().any(|limit| limit.name == *name);
    let others = failed.iter().filter(|name| !is_limited(name));
    reasons.extend(others.map(|name| format!("{name}: the measurement failed")));
    // A quantity may have the same limit twice.
    let mut seen = BTreeSet::new();
    reasons.retain(|reason| seen.insert(reason.clone()));
    reasons
}

/// Names that the commands and cards of a netlist or schematic may give a value.
fn names_in(text: &str) -> impl Iterator<Item = String> {
    const COMMANDS: [&str; 7] = [
        ".meas", ".measure", "meas", "measure", "print", "let", "echo",
    ];
    text.lines().flat_map(|line| {
        let line = line.to_ascii_lowercase();
        let is_part = |c: char| c.is_ascii_alphanumeric() || "_.".contains(c);
        let words: Vec<&str> = line
            .split(|c| !is_part(c))
            .filter(|word| !word.is_empty())
            .collect();
        let start = words.iter().position(|word| COMMANDS.contains(word));
        let names = &words[start.map_or(words.len(), |start| start + 1)..];
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    })
}

/// Specifications that no measurement has the name of. `declared` are the measurements of the project,
/// and `texts` its netlists and schematics. Without all of them, a name may still be one of theirs.
pub(crate) fn unknown_specs<'a>(
    project: &ProjectManifest,
    limits: &[Limit],
    declared: impl Iterator<Item = &'a str>,
    texts: impl Iterator<Item = &'a str>,
    is_complete: bool,
) -> Vec<PreflightIssue> {
    let mut names: BTreeSet<String> = declared.map(String::from).collect();
    names.extend(texts.flat_map(names_in));
    let measured: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    let unknown = limits.iter().map(|limit| limit.name.as_str());
    let unknown =
        unknown.filter(|name| !is_built_in(name) && !names.contains(*name) && seen.insert(*name));
    let issue = |name: &str| {
        let meant = suggestion(name, measured.iter().copied());
        let hint = match meant {
            Some(meant) => format!("Did you mean '{meant}'?"),
            None => {
                let usual: Vec<&str> = built_in().iter().map(|names| names[0].0).collect();
                format!(
                    "Add a measurement with this name, or use one of these: {}.",
                    usual.join(", ")
                )
            }
        };
        PreflightIssue {
            severity: match is_complete || meant.is_some() {
                true => DiagnosticSeverity::Error,
                false => DiagnosticSeverity::Warning,
            },
            code: "unknown_spec".into(),
            title: format!("Nothing measures '{name}'"),
            detail: format!(
                "The specification '{name}' is neither a built-in metric nor the name of a measurement, so that every corner would fail it. {hint}"
            ),
            quick_fix: meant.and_then(|meant| rename_spec(project, name, meant)),
        }
    };
    unknown.map(issue).collect()
}

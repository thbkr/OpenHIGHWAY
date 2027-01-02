//! Reads tables of numbers: exported waveforms, measurements, or the output of `wrdata`.

use openhighway_core::{CoreError, Result, SignalKind, WaveformDomain, WaveformSignalInfo};
use std::sync::Arc;

use crate::columns::{Column, Columns, Samples, ascending, is_logarithmic, runs};

const UNITS: [(&str, SignalKind); 30] = [
    ("s", SignalKind::Other),
    ("ms", SignalKind::Other),
    ("us", SignalKind::Other),
    ("µs", SignalKind::Other),
    ("ns", SignalKind::Other),
    ("ps", SignalKind::Other),
    ("fs", SignalKind::Other),
    ("Hz", SignalKind::Frequency),
    ("kHz", SignalKind::Frequency),
    ("MHz", SignalKind::Frequency),
    ("GHz", SignalKind::Frequency),
    ("V", SignalKind::Voltage),
    ("mV", SignalKind::Voltage),
    ("uV", SignalKind::Voltage),
    ("µV", SignalKind::Voltage),
    ("A", SignalKind::Current),
    ("mA", SignalKind::Current),
    ("uA", SignalKind::Current),
    ("µA", SignalKind::Current),
    ("nA", SignalKind::Current),
    ("pA", SignalKind::Current),
    ("W", SignalKind::Other),
    ("mW", SignalKind::Other),
    ("uW", SignalKind::Other),
    ("dB", SignalKind::Other),
    ("deg", SignalKind::Other),
    ("rad", SignalKind::Other),
    ("%", SignalKind::Other),
    ("C", SignalKind::Other),
    ("°C", SignalKind::Other),
];

/// What simulators put in front of the name of a node in parentheses.
const FUNCTIONS: [&str; 10] = ["v", "i", "p", "db", "vdb", "vm", "vp", "ph", "mag", "phase"];

/// Splits at a delimiter, but not inside of quotes or parentheses, as in `v(a,b)`.
fn cells(line: &str, delimiter: Delimiter) -> Vec<String> {
    let Delimiter::Char(delimiter) = delimiter else {
        return line.split_whitespace().map(String::from).collect();
    };
    let mut cells = vec![String::new()];
    let (mut quoted, mut depth) = (false, 0usize);
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            _ if c == delimiter && !quoted && depth == 0 => cells.push(String::new()),
            _ => {
                match c {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                cells.last_mut().expect("starts with one").push(c);
            }
        }
    }
    // Lines may end with a delimiter.
    let mut cells: Vec<String> = cells.iter().map(|c| c.trim().to_string()).collect();
    if cells.last().is_some_and(String::is_empty) {
        cells.pop();
    }
    cells
}

#[derive(Clone, Copy)]
enum Delimiter {
    Char(char),
    Space,
}

fn delimiter_of(line: &str) -> Delimiter {
    let found = [',', ';', '\t'].into_iter().find(|c| line.contains(*c));
    found.map_or(Delimiter::Space, Delimiter::Char)
}

/// The numbers of a line. Missing values are NaN. None if it has no number, or some text.
fn numbers(cells: &[String]) -> Option<Vec<f64>> {
    let numbers: Option<Vec<f64>> = cells
        .iter()
        .map(|c| match c.as_str() {
            "" => Some(f64::NAN),
            c => c.parse().ok(),
        })
        .collect();
    numbers.filter(|n| n.first().is_some_and(|x| x.is_finite()))
}

struct Table<'a> {
    header: Option<Vec<String>>,
    delimiter: Delimiter,
    rows: Box<dyn Iterator<Item = &'a str> + 'a>,
}

fn table(text: &str) -> Table<'_> {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines().filter(|l| !l.trim().is_empty()).peekable();
    let mut header = None;
    let mut delimiter = Delimiter::Space;
    // The last line before the numbers has the names. There may be comments above.
    while let Some(line) = lines.peek() {
        delimiter = delimiter_of(line);
        if numbers(&cells(line, delimiter)).is_some() {
            break;
        }
        header = Some(*line);
        lines.next();
    }
    let header = header.map(|line| {
        let line = line.trim_start().trim_start_matches(['#', '%', '*']);
        cells(line.trim(), delimiter_of(line))
    });
    Table {
        header,
        delimiter,
        rows: Box::new(lines),
    }
}

/// Whether the start of a file looks like samples over an ascending axis, unlike the many other
/// tables that end up in CSV files.
pub(crate) fn is_waveform(start: &str) -> bool {
    // The last line may be cut off.
    let complete = start.rsplit_once('\n').map_or(start, |(lines, _)| lines);
    let table = table(complete);
    let delimiter = table.delimiter;
    let rows: Option<Vec<Vec<f64>>> = table
        .rows
        .map(|row| numbers(&cells(row, delimiter)))
        .collect();
    let Some(rows) = rows else { return false };
    let columns = rows.first().map_or(0, Vec::len);
    let named = table.header.is_none_or(|names| names.len() == columns);
    named
        && columns >= 2
        && rows.len() >= 2
        && rows.iter().all(|r| r.len() == columns)
        && rows.windows(2).all(|pair| pair[0][0] < pair[1][0])
}

/// `Vout (mV)` or `Vout [mV]` -> `Vout`, `mV`
fn name_and_unit(name: &str) -> (&str, Option<(&'static str, SignalKind)>) {
    let split = [('(', ')'), ('[', ']')]
        .into_iter()
        .find_map(|(open, close)| {
            let (name, unit) = name.strip_suffix(close)?.rsplit_once(open)?;
            let known = UNITS.iter().find(|(u, _)| *u == unit.trim())?;
            // `i(C)` is the current through C, not something in coulomb.
            let is_function = FUNCTIONS.iter().any(|f| f.eq_ignore_ascii_case(name));
            (!is_function).then_some((name.trim(), *known))
        });
    match split {
        Some((name, unit)) => (name, Some(unit)),
        None => (name, None),
    }
}

fn kind_by_name(name: &str) -> Option<(&'static str, SignalKind)> {
    let name = name.to_ascii_lowercase();
    if name.starts_with("v(") {
        Some(("V", SignalKind::Voltage))
    } else if name.starts_with("i(") {
        Some(("A", SignalKind::Current))
    } else {
        None
    }
}

pub(crate) fn read(bytes: &[u8]) -> Result<Columns> {
    let invalid = |problem: String| {
        CoreError::Config(format!("not a readable CSV file with waveforms: {problem}"))
    };
    let text = String::from_utf8_lossy(bytes);
    let table = table(&text);
    let mut values: Vec<Vec<f64>> = Vec::new();
    for (i, row) in table.rows.enumerate() {
        // The last line may be incomplete while a program is writing it.
        let Some(mut row) = numbers(&cells(row, table.delimiter)) else {
            continue;
        };
        if i == 0 {
            values = vec![vec![]; row.len()];
        }
        row.resize(values.len(), f64::NAN);
        for (column, value) in values.iter_mut().zip(row) {
            column.push(value);
        }
    }
    if values.len() < 2 {
        return Err(invalid(
            "it needs a column of positions and one of values".into(),
        ));
    }
    let header = table.header.unwrap_or_default();
    let column_name = |i: usize| match header.get(i) {
        Some(name) if !name.is_empty() => name.clone(),
        _ => format!("column {}", i + 1),
    };

    let axis = values.remove(0);
    let (axis_name, axis_unit) = match header.first() {
        Some(name) => name_and_unit(name),
        None => ("Time", None),
    };
    let lower = axis_name.to_ascii_lowercase();
    let is_frequency = lower.starts_with("freq")
        || axis_unit.is_some_and(|(_, kind)| kind == SignalKind::Frequency);
    let (x_axis_label, default_unit) = if is_frequency {
        ("Frequency", "Hz")
    } else if lower.contains("time") || lower == "t" {
        ("Time", "s")
    } else {
        (axis_name, "")
    };

    let indices: Vec<f64>;
    let (x, runs) = match runs(&axis) {
        Some(runs) => (&axis, runs),
        None => {
            indices = (0..axis.len()).map(|i| i as f64).collect();
            (&indices, vec![0..axis.len()])
        }
    };
    let mut signals = Vec::new();
    for (r, run) in runs.iter().enumerate() {
        let run_x = Arc::new(ascending(x, x, run));
        for (i, column) in values.iter().enumerate() {
            let full_name = column_name(i + 1);
            let (name, unit) = name_and_unit(&full_name);
            let unit = unit.or_else(|| kind_by_name(name));
            let mut name = name.to_string();
            if runs.len() > 1 {
                name += &format!(" [{}]", r + 1);
            }
            signals.push(Column {
                info: WaveformSignalInfo {
                    id: name.clone(),
                    scope: String::new(),
                    name,
                    bit_width: 1,
                    kind: unit.map_or(SignalKind::Other, |(_, kind)| kind),
                    domain: WaveformDomain::Analog,
                    unit: unit.map(|(unit, _)| unit.into()),
                },
                x: Arc::clone(&run_x),
                y: Samples::Real(Arc::new(ascending(column, x, run))),
            });
        }
    }
    Ok(Columns {
        x_axis_label: x_axis_label.into(),
        x_unit: axis_unit.map_or(default_unit, |(unit, _)| unit).into(),
        x_is_log: is_frequency && is_logarithmic(x),
        signals,
    })
}

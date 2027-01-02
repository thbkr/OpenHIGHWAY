//! Reads raw files of ngspice, both text and binary ones, with any number of plots.

use openhighway_core::{CoreError, Result, SignalKind, WaveformDomain, WaveformSignalInfo};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use crate::columns::{Column, Columns, Part, Samples, ascending, is_logarithmic, runs};
use crate::cosim::{Logic, Names};
use crate::directives::{Directives, Nested};
use crate::steps::{self, labels};
use crate::units::{scale, time_unit};

struct Variable {
    name: String,
    /// `voltage`, `current`, `time`, ...
    quantity: String,
}

enum Values {
    Real(Arc<Vec<f64>>),
    Complex(Arc<Vec<[f64; 2]>>),
}

struct Plot {
    title: String,
    /// Like ngspice calls it: `tran1`, `ac1`, ...
    name: String,
    variables: Vec<Variable>,
    /// By variable.
    values: Vec<Values>,
    points: usize,
}

/// Whether a file starts like a raw file.
pub(crate) fn is_raw(start: &[u8]) -> bool {
    let text = String::from_utf8_lossy(start);
    text.starts_with("Title:") && text.contains("\nPlotname:")
}

/// The netlists next to a file tell more about its nested sweeps.
pub(crate) fn read(bytes: &[u8], directives: &Directives) -> Result<Columns> {
    let plots = Reader { rest: bytes }.plots()?;
    // Plots with the same kind of axis are shown together. If a file has several kinds, the one
    // with the most samples counts.
    let main = plots
        .iter()
        .filter(|p| p.has_axis())
        .max_by_key(|p| p.points)
        .map(|p| p.variables[0].quantity.clone());
    let shown = |p: &&Plot| match &main {
        Some(quantity) => p.has_axis() && p.variables[0].quantity == *quantity,
        None => false,
    };

    let mut columns = Columns {
        x_axis_label: "Point".into(),
        x_unit: String::new(),
        x_is_log: false,
        signals: vec![],
    };
    let mut bounds = [f64::INFINITY, f64::NEG_INFINITY];
    let mut exponent = 0;
    if let Some(first) = plots.iter().find(shown) {
        let axis = &first.variables[0];
        let positions = plots.iter().filter(shown).flat_map(|p| p.axis());
        let end = positions.fold(0.0, |a: f64, x| a.max(x.abs()));
        (columns.x_axis_label, columns.x_unit) = match axis.quantity.as_str() {
            "time" => {
                let unit;
                (unit, exponent) = time_unit(end, -15);
                ("Time".into(), unit.into())
            }
            "frequency" => ("Frequency".into(), "Hz".into()),
            quantity => {
                let unit = kind_and_unit(quantity).1.unwrap_or_default();
                (axis.name.clone(), unit.into())
            }
        };
        columns.x_is_log = axis.quantity == "frequency" && is_logarithmic(&first.axis());
    }
    for plot in plots.iter().filter(shown) {
        let x: Vec<f64> = plot.axis().iter().map(|x| scale(*x, -exponent)).collect();
        bounds = x.iter().fold(bounds, |b, x| [b[0].min(*x), b[1].max(*x)]);
        plot.sweep(&x, directives, &mut columns.signals);
    }
    if bounds[0] >= bounds[1] {
        let start = if bounds[0].is_finite() {
            bounds[0]
        } else {
            0.0
        };
        bounds = [start, start + 1.0];
    }
    // Operating points are the same everywhere.
    for plot in plots.iter().filter(|p| p.points == 1) {
        plot.constants(bounds, &mut columns.signals);
    }
    if columns.signals.is_empty() {
        return Err(invalid("it has no samples"));
    }
    Ok(columns)
}

fn invalid(problem: impl std::fmt::Display) -> CoreError {
    CoreError::Config(format!("not a readable SPICE raw file: {problem}"))
}

fn kind_and_unit(quantity: &str) -> (SignalKind, Option<&'static str>) {
    match quantity {
        "voltage" => (SignalKind::Voltage, Some("V")),
        "current" => (SignalKind::Current, Some("A")),
        "frequency" => (SignalKind::Frequency, Some("Hz")),
        "time" => (SignalKind::Other, Some("s")),
        "voltage-density" => (SignalKind::Voltage, Some("V/√Hz")),
        "current-density" => (SignalKind::Current, Some("A/√Hz")),
        "power" => (SignalKind::Other, Some("W")),
        "charge" => (SignalKind::Other, Some("C")),
        "capacitance" => (SignalKind::Other, Some("F")),
        "impedance" => (SignalKind::Other, Some("Ω")),
        "admittance" => (SignalKind::Other, Some("S")),
        "temperature" | "temp-sweep" => (SignalKind::Other, Some("°C")),
        "phase" => (SignalKind::Other, Some("rad")),
        "decibel" => (SignalKind::Other, Some("dB")),
        _ => (SignalKind::Other, None),
    }
}

impl Plot {
    /// The first variable is the axis of the others, except for operating points and similar
    /// results that consist of a single point.
    fn has_axis(&self) -> bool {
        self.points > 1 && self.variables.len() > 1
    }

    fn axis(&self) -> Vec<f64> {
        match &self.values[0] {
            Values::Real(values) => values.to_vec(),
            Values::Complex(values) => values.iter().map(|v| v[0]).collect(),
        }
    }

    fn info(&self, variable: &Variable, name: String) -> WaveformSignalInfo {
        let (kind, unit) = kind_and_unit(&variable.quantity);
        WaveformSignalInfo {
            id: format!("{}.{name}", self.name),
            scope: self.name.clone(),
            name,
            bit_width: 1,
            kind,
            domain: WaveformDomain::Analog,
            unit: unit.map(String::from),
        }
    }

    /// The samples of a variable that is a digital signal of a co-simulation.
    fn logic(&self, names: &Names, name: &str) -> Option<Vec<Arc<Vec<f64>>>> {
        let bits = match names.logic(name)? {
            Logic::Bit => vec![name.to_string()],
            Logic::Bus(bits) => bits,
        };
        let samples = bits.iter().map(|bit| {
            let i = self.variables.iter().position(|v| v.name == *bit)?;
            match &self.values[i] {
                Values::Real(values) => Some(Arc::clone(values)),
                Values::Complex(_) => None,
            }
        });
        samples.collect()
    }

    /// What the names of the curves of each run end with. If there are several, that is the value of the source that
    /// was stepped from one to the next, or else just their number.
    fn suffixes(&self, x: &[f64], runs: &[Range<usize>], directives: &Directives) -> Vec<String> {
        if runs.len() == 1 {
            return vec![String::new()];
        }
        let nested = Nested {
            title: &self.title,
            axis: &self.variables[0].quantity,
            x,
            runs,
        };
        let variables = self.variables.iter().zip(&self.values).skip(1);
        let variables = variables.filter_map(|(variable, values)| match values {
            Values::Real(values) => Some(steps::Variable {
                name: &variable.name,
                quantity: &variable.quantity,
                unit: kind_and_unit(&variable.quantity).1,
                values,
            }),
            Values::Complex(_) => None,
        });
        // The directive names the source itself. A variable may only follow it.
        let found = directives.labels(&nested);
        match found.or_else(|| labels(&variables.collect::<Vec<_>>(), runs)) {
            Some(labels) => labels.iter().map(|label| format!(" ({label})")).collect(),
            None => (1..=runs.len()).map(|i| format!(" [{i}]")).collect(),
        }
    }

    /// Adds all variables over the first one.
    fn sweep(&self, x: &[f64], directives: &Directives, signals: &mut Vec<Column>) {
        let indices: Vec<f64>;
        let (x, runs) = match runs(x) {
            Some(runs) => (x, runs),
            None => {
                indices = (0..x.len()).map(|i| i as f64).collect();
                (&indices[..], vec![0..x.len()])
            }
        };
        let names = self.variables.iter().map(|v| v.name.as_str()).collect();
        let names = match self.variables[0].quantity.as_str() {
            "time" if runs.len() == 1 => Names::new(&self.title, names),
            _ => None,
        };
        for (run, suffix) in runs.iter().zip(self.suffixes(x, &runs, directives)) {
            let run_x = Arc::new(ascending(x, x, run));
            let column = |variable: &Variable, name: String, unit: Option<&str>, y| {
                let mut info = self.info(variable, name + &suffix);
                if let Some(unit) = unit {
                    info.unit = Some(unit.into());
                    info.kind = SignalKind::Other;
                }
                let x = Arc::clone(&run_x);
                Column { info, x, y }
            };
            for (variable, values) in self.variables.iter().zip(&self.values).skip(1) {
                let name = &variable.name;
                if let Some(bits) = names.as_ref().and_then(|names| self.logic(names, name)) {
                    let info = self.info(variable, name.clone());
                    let bits = bits.iter().map(|volts| Arc::new(ascending(volts, x, run)));
                    let bits: Vec<_> = bits.collect();
                    signals.push(Column {
                        info: WaveformSignalInfo {
                            bit_width: bits.len() as u32,
                            kind: SignalKind::Wire,
                            domain: WaveformDomain::Digital,
                            unit: None,
                            ..info
                        },
                        x: Arc::clone(&run_x),
                        y: Samples::Logic(bits),
                    });
                    continue;
                }
                match values {
                    Values::Real(values) => {
                        let y = Samples::Real(Arc::new(ascending(values, x, run)));
                        signals.push(column(variable, name.clone(), None, y));
                    }
                    Values::Complex(values) => {
                        let y = Arc::new(ascending(values, x, run));
                        let part = |part| Samples::Complex(part, Arc::clone(&y));
                        let (db, phase) = (format!("db({name})"), format!("phase({name})"));
                        signals.extend([
                            column(variable, name.clone(), None, part(Part::Magnitude)),
                            column(variable, db, Some("dB"), part(Part::Decibel)),
                            column(variable, phase, Some("deg"), part(Part::Phase)),
                        ]);
                    }
                }
            }
        }
    }

    /// Adds the values of a single point as lines from one end of the axis to the other.
    fn constants(&self, bounds: [f64; 2], signals: &mut Vec<Column>) {
        let x = Arc::new(bounds.to_vec());
        for (variable, values) in self.variables.iter().zip(&self.values) {
            let value = match values {
                Values::Real(values) => values[0],
                Values::Complex(values) => values[0][0],
            };
            signals.push(Column {
                info: self.info(variable, variable.name.clone()),
                x: Arc::clone(&x),
                y: Samples::Real(Arc::new(vec![value; 2])),
            });
        }
    }
}

/// Short name of an analysis.
fn analysis(plot_name: &str) -> &'static str {
    let name = plot_name.to_ascii_lowercase();
    let known = [
        ("transient", "tran"),
        ("ac analysis", "ac"),
        ("dc transfer", "dc"),
        ("operating point", "op"),
        ("integrated noise", "inoise"),
        ("noise", "noise"),
        ("spectrum", "sp"),
        ("fourier", "sp"),
        ("s-parameter", "sp"),
        ("distortion", "disto"),
        ("transfer function", "tf"),
        ("sensitivity", "sens"),
        ("pole-zero", "pz"),
        ("periodic steady", "pss"),
    ];
    let found = known.iter().find(|(text, _)| name.contains(text));
    found.map_or("plot", |(_, short)| short)
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn line(&mut self) -> Option<&'a [u8]> {
        if self.rest.is_empty() {
            return None;
        }
        let end = self.rest.iter().position(|b| *b == b'\n');
        let (line, rest) = match end {
            Some(end) => (&self.rest[..end], &self.rest[end + 1..]),
            None => (self.rest, &[][..]),
        };
        self.rest = rest;
        Some(line.trim_ascii())
    }

    fn plots(mut self) -> Result<Vec<Plot>> {
        let mut plots = Vec::new();
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        while let Some((plot_name, mut plot)) = self.plot()? {
            let analysis = analysis(&plot_name);
            let count = counts.entry(analysis).or_default();
            *count += 1;
            plot.name = format!("{analysis}{count}");
            plots.push(plot);
        }
        if plots.is_empty() {
            return Err(invalid("it has no plots"));
        }
        Ok(plots)
    }

    /// The next plot with the name of its analysis. None at the end of the file.
    fn plot(&mut self) -> Result<Option<(String, Plot)>> {
        let (mut title, mut name) = (String::new(), String::new());
        let (mut complex, mut count, mut points) = (false, 0usize, 0usize);
        let mut variables: Vec<Variable> = Vec::new();
        let binary = loop {
            let Some(line) = self.line() else {
                // Only blank lines may be left, or a header that was still being written.
                return Ok(None);
            };
            let line = String::from_utf8_lossy(line);
            let Some((key, value)) = line.split_once(':') else {
                if line.is_empty() {
                    continue;
                }
                return Err(invalid(format!("unexpected line '{line:.60}'")));
            };
            let value = value.trim();
            let number = || {
                let number = value.parse::<usize>();
                number.map_err(|_| invalid(format!("'{key}' is not a number")))
            };
            match key.to_ascii_lowercase().as_str() {
                "title" => title = value.into(),
                "plotname" => name = value.into(),
                "flags" => {
                    let flags: Vec<&str> = value.split_whitespace().collect();
                    complex = flags.contains(&"complex");
                    if flags.contains(&"unpadded") {
                        return Err(invalid("unpadded files are not supported"));
                    }
                }
                "no. variables" => count = number()?,
                "no. points" => points = number()?,
                "variables" => {
                    for _ in 0..count {
                        let line = self.line().ok_or_else(|| invalid("it is incomplete"))?;
                        let line = String::from_utf8_lossy(line);
                        let mut words = line.split_whitespace().skip(1);
                        let mut word = || words.next().unwrap_or_default().to_ascii_lowercase();
                        variables.push(Variable {
                            name: word(),
                            quantity: word(),
                        });
                    }
                }
                "values" => break false,
                "binary" => break true,
                _ => {}
            }
        };
        if variables.is_empty() {
            return Err(invalid("a plot has no variables"));
        }
        let parts = if complex { 2 } else { 1 };
        let width = variables.len() * parts;
        let samples = if binary {
            self.binary(width, points)?
        } else {
            self.text(width, points)?
        };
        let points = samples.len() / width;
        let column = |first: usize| samples.iter().skip(first).step_by(width);
        let values = (0..variables.len()).map(|i| {
            if complex {
                let (re, im) = (column(2 * i), column(2 * i + 1));
                Values::Complex(Arc::new(re.zip(im).map(|(re, im)| [*re, *im]).collect()))
            } else {
                Values::Real(Arc::new(column(i).copied().collect()))
            }
        });
        let plot = Plot {
            title,
            name: String::new(),
            values: values.collect(),
            variables,
            points,
        };
        Ok(Some((name, plot)))
    }

    /// Reads complete points only: a simulation may be running, or may have been stopped.
    fn binary(&mut self, width: usize, points: usize) -> Result<Vec<f64>> {
        let size = width * 8;
        let available = self.rest.len() / size;
        // The number of points is filled in at the end of a simulation.
        let points = if points == 0 {
            available
        } else {
            points.min(available)
        };
        let (data, rest) = self.rest.split_at(points * size);
        self.rest = if points == available && rest.len() < size {
            // An incomplete point, unless it is the header of the next plot.
            if rest.trim_ascii_start().starts_with(b"Title:") {
                rest
            } else {
                &[]
            }
        } else {
            rest
        };
        let (values, _) = data.as_chunks::<8>();
        Ok(values.iter().map(|v| f64::from_le_bytes(*v)).collect())
    }

    /// Each point is its index, followed by the values. Real and imaginary parts are separated by a
    /// comma.
    fn text(&mut self, width: usize, points: usize) -> Result<Vec<f64>> {
        // A damaged header must not reserve all memory.
        let mut samples = Vec::with_capacity((width * points).min(self.rest.len()));
        let mut numbers = 0usize;
        while points == 0 || samples.len() < width * points {
            if self.rest.trim_ascii_start().starts_with(b"Title:") {
                break;
            }
            let Some(line) = self.line() else { break };
            let line = std::str::from_utf8(line).map_err(invalid)?;
            let words = line.split(|c: char| c.is_whitespace() || c == ',');
            for word in words.filter(|w| !w.is_empty()) {
                if !numbers.is_multiple_of(width + 1) {
                    let value: f64 = word
                        .parse()
                        .map_err(|_| invalid(format!("'{word:.40}' is not a number")))?;
                    samples.push(value);
                }
                numbers += 1;
            }
        }
        samples.truncate(samples.len() / width * width);
        Ok(samples)
    }
}

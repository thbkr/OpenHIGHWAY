//! Analyses and measurements that are configured in the project instead of written in a netlist.

use openhighway_backend_common::{check, is_identifier, is_name_char};
use openhighway_core::{
    AcSweepType, AnalogAnalysisSpec, AnalogMeasurementSpec, CoreError, ProjectManifest, Result,
};
use std::collections::{BTreeMap, BTreeSet};

use crate::results::INTERNAL_PREFIX;

/// More samples would neither fit into memory nor tell more.
const MAX_POINTS: f64 = 1e8;
/// Printed by the generated runner. Tells that a log belongs to configured analyses.
pub(crate) const SETUP_MARK: &str = "tb_setup";
/// Written by ngspice, and turned into the device table by the script that runs it.
pub(crate) const DEVICE_DUMP: &str = ".devices.txt";
/// The same for the voltages of all nodes.
const NODE_DUMP: &str = ".nodes.txt";
pub(crate) const STOP_ON_ERROR: &str = "if $sim_status\n  quit 1\nend\n";

/// The operating point of all transistors and sources, for the device table. With `altshow`, there
/// is one line per parameter. Otherwise, names are cut off after a few characters. The voltages tell whether
/// the solution makes sense.
pub(crate) fn dump_devices() -> String {
    format!(
        "set altshow\nshow m,n,q,d,v,i > {DEVICE_DUMP}\nunset altshow\nprint allv > {NODE_DUMP}\n"
    )
}

/// Checked analyses. Empty unless the project configures any.
#[derive(Debug, Default)]
pub(crate) struct Setup {
    analyses: Vec<AnalogAnalysisSpec>,
    measurements: Vec<Measurement>,
}

#[derive(Debug)]
struct Measurement {
    /// In lower case, like ngspice prints it.
    name: String,
    /// `op`, `ac`, `tran`, `dc` or `noise`.
    analysis: String,
    rule: Rule,
    unit: Option<String>,
}

/// How a measurement is taken. ngspice has no `.meas` for operating points and noise.
#[derive(Debug, PartialEq)]
enum Rule {
    /// The rest of a `.meas` card.
    Card(String),
    /// An expression with a single value.
    Expression(String),
    /// Value of an expression at a frequency.
    At {
        expression: String,
        frequency: String,
    },
}

fn kind(analysis: &AnalogAnalysisSpec) -> &'static str {
    match analysis {
        AnalogAnalysisSpec::Op { .. } => "op",
        AnalogAnalysisSpec::Ac { .. } => "ac",
        AnalogAnalysisSpec::Tran { .. } => "tran",
        AnalogAnalysisSpec::Dc { .. } => "dc",
        AnalogAnalysisSpec::Noise { .. } => "noise",
    }
}

fn sweep_type(sweep: AcSweepType) -> &'static str {
    match sweep {
        AcSweepType::Dec => "dec",
        AcSweepType::Oct => "oct",
        AcSweepType::Lin => "lin",
    }
}

fn is_node(node: &str) -> bool {
    node.chars().all(|c| is_name_char(c) || c == '.')
}

/// Name of a device, whose first letter tells its type.
fn check_source(name: &str, what: &str, letters: &[char]) -> Result<()> {
    check(name, what, is_node)?;
    let first = name.chars().next().unwrap_or_default();
    if !letters.contains(&first.to_ascii_lowercase()) {
        return Err(CoreError::Config(format!(
            "invalid {what} '{name}': names of voltage sources start with V, those of current sources with I"
        )));
    }
    Ok(())
}

fn check_frequencies(what: &str, points: u32, start_hz: f64, stop_hz: f64) -> Result<()> {
    let is_valid = start_hz.is_finite() && stop_hz.is_finite() && start_hz > 0.0;
    if points == 0 || !is_valid || stop_hz <= start_hz {
        return Err(CoreError::Config(format!(
            "invalid {what} sweep with {points} points from {start_hz} Hz to {stop_hz} Hz: it needs points, and a stop frequency above a positive start frequency"
        )));
    }
    check_count(what, f64::from(points))
}

fn check_count(what: &str, points: f64) -> Result<()> {
    if points > MAX_POINTS {
        return Err(CoreError::Config(format!(
            "the {what} analysis has too many points ({points:e})"
        )));
    }
    Ok(())
}

fn check_sweep(what: &str, start: f64, stop: f64, step: f64) -> Result<f64> {
    let is_finite = [start, stop, step].iter().all(|v| v.is_finite());
    // The sweep would never arrive with a step in the other direction.
    if !is_finite || step == 0.0 || (stop - start) * step < 0.0 {
        return Err(CoreError::Config(format!(
            "invalid {what} from {start} to {stop} with a step of {step}: the step must lead from the start to the stop value"
        )));
    }
    Ok((stop - start) / step + 1.0)
}

fn check_analysis(analysis: &AnalogAnalysisSpec) -> Result<()> {
    match analysis {
        AnalogAnalysisSpec::Op { .. } => Ok(()),
        AnalogAnalysisSpec::Ac {
            points,
            start_hz,
            stop_hz,
            output_node,
            ..
        } => {
            if let Some(node) = output_node {
                check(node, "output node of the AC analysis", is_node)?;
            }
            check_frequencies("AC", *points, *start_hz, *stop_hz)
        }
        AnalogAnalysisSpec::Tran {
            step_ns,
            stop_ns,
            start_ns,
            max_step_ns,
        } => {
            let positive = |time: f64| time.is_finite() && time > 0.0;
            let is_valid = positive(*step_ns)
                && positive(*stop_ns)
                && step_ns <= stop_ns
                && start_ns.is_none_or(|start| start >= 0.0 && start < *stop_ns)
                && max_step_ns.is_none_or(positive);
            if !is_valid {
                return Err(CoreError::Config(format!(
                    "invalid transient analysis with steps of {step_ns} ns until {stop_ns} ns: times must be positive, and it must stop after its start and the first step"
                )));
            }
            check_count("transient", stop_ns / step_ns)
        }
        AnalogAnalysisSpec::Dc {
            source,
            start,
            stop,
            step,
            second_source,
            second_start,
            second_stop,
            second_step,
        } => {
            let check_swept = |name: &str| {
                if name.eq_ignore_ascii_case("temp") {
                    return Ok(());
                }
                check_source(name, "source of the DC sweep", &['v', 'i', 'r'])
            };
            check_swept(source)?;
            let mut points = check_sweep("DC sweep", *start, *stop, *step)?;
            match (second_source, second_start, second_stop, second_step) {
                (None, None, None, None) => {}
                (Some(source), Some(start), Some(stop), Some(step)) => {
                    check_swept(source)?;
                    points *= check_sweep("second DC sweep", *start, *stop, *step)?;
                }
                _ => {
                    return Err(CoreError::Config(
                        "the second source of a DC sweep needs a start, a stop and a step value"
                            .into(),
                    ));
                }
            }
            check_count("DC", points)
        }
        AnalogAnalysisSpec::Noise {
            output_node,
            reference_node,
            input_source,
            points,
            start_hz,
            stop_hz,
            ..
        } => {
            for node in [Some(output_node), reference_node.as_ref()] {
                if let Some(node) = node {
                    check(node, "output node of the noise analysis", is_node)?;
                }
            }
            check_source(
                input_source,
                "input source of the noise analysis",
                &['v', 'i'],
            )?;
            check_frequencies("noise", *points, *start_hz, *stop_hz)
        }
    }
}

/// `find v(out) at=1k` -> `("v(out)", Some("1k"))`
fn found_at(text: &str) -> (&str, Option<&str>) {
    let lower = text.to_ascii_lowercase();
    match lower.rfind(" at") {
        Some(i) if text[i + 3..].trim_start().starts_with('=') => {
            let position = text[i + 3..].trim_start()[1..].trim();
            (text[..i].trim_end(), Some(position))
        }
        _ => (text, None),
    }
}

fn is_number(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c))
}

impl Measurement {
    fn new(spec: &AnalogMeasurementSpec) -> Result<Self> {
        let name = spec.name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err(CoreError::Config(format!(
                "the measurement '{}' has no name; give it one, or remove it",
                spec.expression.trim()
            )));
        }
        check(&name, "name of a measurement", is_identifier)?;
        let invalid = |problem: &str| {
            Err(CoreError::Config(format!(
                "invalid measurement '{name}': {problem}"
            )))
        };
        if name.starts_with(INTERNAL_PREFIX) {
            return invalid(&format!(
                "names starting with '{INTERNAL_PREFIX}' are reserved"
            ));
        }
        let expression = spec.expression.trim();
        // The others would end the command, or are replaced before ngspice evaluates them.
        let unsafe_char = |c: char| c.is_control() || ";`$\\".contains(c);
        if expression.is_empty() {
            return invalid("it has no expression; enter one, or remove the measurement");
        }
        if expression.contains(unsafe_char) {
            return invalid(
                "it needs an expression in one line, without the characters ; ` $ and \\",
            );
        }
        let analysis = spec.analysis.trim().to_ascii_lowercase();
        let rule = match analysis.as_str() {
            "ac" | "tran" | "dc" => Rule::Card(expression.into()),
            "op" | "noise" => match Rule::of_command(expression, analysis == "noise") {
                Ok(rule) => rule,
                Err(problem) => return invalid(&problem),
            },
            _ => {
                return invalid(&format!(
                    "unknown analysis '{analysis}'; it must be op, ac, tran, dc or noise"
                ));
            }
        };
        Ok(Self {
            name,
            analysis,
            rule,
            unit: spec.unit.clone().filter(|unit| !unit.trim().is_empty()),
        })
    }
}

impl Rule {
    /// Understands the simple forms of `.meas`: a plain expression, `find <expression> at=<x>`, and
    /// for spectra also `max <expression>` and `min <expression>`.
    fn of_command(text: &str, is_spectrum: bool) -> std::result::Result<Self, String> {
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        let (expression, position) = match word.to_ascii_lowercase().as_str() {
            "find" => found_at(rest),
            "param" | "param=" => (rest.trim_start_matches('=').trim(), None),
            word if word.starts_with("param=") => (text["param=".len()..].trim(), None),
            "max" | "min" if is_spectrum => {
                let function = format!("vec{}({rest})", word.to_ascii_lowercase());
                return Self::expression(&function).map(Self::Expression);
            }
            "trig" | "targ" | "when" | "avg" | "rms" | "integ" | "pp" | "deriv" | "max" | "min" => {
                return Err(format!(
                    "'{word}' is not possible for this analysis; use an expression such as `find v(out)`"
                ));
            }
            _ => (text, None),
        };
        let expression = Self::expression(expression.trim_matches('\''))?;
        match position.filter(|_| is_spectrum) {
            None => Ok(Self::Expression(expression)),
            Some(frequency) if is_number(frequency) => Ok(Self::At {
                expression,
                frequency: frequency.into(),
            }),
            Some(frequency) => Err(format!("'{frequency}' is not a frequency")),
        }
    }

    /// In commands, some characters have another meaning than in cards.
    fn expression(text: &str) -> std::result::Result<String, String> {
        let special = |c: char| "{}'\"<>|&!".contains(c);
        match text.trim() {
            "" => Err("the expression is missing".into()),
            text if text.contains(special) => Err(format!(
                "'{text}' has characters that are not possible for this analysis: {{ }} ' \" < > | & !"
            )),
            text => Ok(text.into()),
        }
    }
}

impl Setup {
    pub(crate) fn of(project: &ProjectManifest) -> Result<Self> {
        // Without analyses and measurements, everything is up to the netlists.
        let Some(config) = &project.analog_setup else {
            return Ok(Self::default());
        };
        config.analyses.iter().try_for_each(check_analysis)?;
        let measurements = config.measurements.iter().map(Measurement::new);
        let measurements: Vec<Measurement> = measurements.collect::<Result<_>>()?;
        let mut names = BTreeSet::new();
        for Measurement { name, analysis, .. } in &measurements {
            if !names.insert(name) {
                return Err(CoreError::Config(format!(
                    "measurement '{name}' is defined twice"
                )));
            }
            if !config.analyses.iter().any(|a| kind(a) == analysis) {
                return Err(CoreError::Config(format!(
                    "measurement '{name}' belongs to an analysis of type '{analysis}', but none is configured; add one, or remove the measurement"
                )));
            }
        }
        Ok(Self {
            analyses: config.analyses.clone(),
            measurements,
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.analyses.is_empty()
    }

    /// Where the gain is measured, if an AC analysis says so.
    pub(crate) fn output_node(&self) -> Option<String> {
        self.analyses.iter().find_map(|analysis| match analysis {
            AnalogAnalysisSpec::Ac { output_node, .. } => {
                output_node.as_ref().map(|node| node.to_ascii_lowercase())
            }
            _ => None,
        })
    }

    pub(crate) fn has_noise(&self) -> bool {
        self.analyses.iter().any(|a| kind(a) == "noise")
    }

    /// Names of all measurements. They are missing in the log if they fail.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.measurements.iter().map(|m| m.name.as_str())
    }

    pub(crate) fn unit(&self, name: &str) -> Option<&str> {
        let measurement = self.measurements.iter().find(|m| m.name == name)?;
        measurement.unit.as_deref()
    }

    /// Cards and commands that run all analyses, one after the other.
    pub(crate) fn runner(&self) -> String {
        let mut text = String::from("\n* Configured analyses and measurements\n");
        for m in &self.measurements {
            if let Rule::Card(clause) = &m.rule {
                text += &format!(".meas {} {} {clause}\n", m.analysis, m.name);
            }
        }
        text += &format!("\n.control\necho \"{SETUP_MARK} = 1\"\n");
        let mut files = RawFiles::default();
        for analysis in &self.analyses {
            text += &self.run(analysis, &mut files);
        }
        text + "quit 0\n.endc\n"
    }

    /// Commands for the measurements that need them.
    fn commands(&self, analysis: &str, wanted: impl Fn(&Rule) -> bool) -> String {
        let own = self.measurements.iter().filter(|m| m.analysis == analysis);
        let own = own.filter(|m| wanted(&m.rule));
        own.filter_map(|m| m.rule.commands(&m.name)).collect()
    }

    fn run(&self, analysis: &AnalogAnalysisSpec, files: &mut RawFiles) -> String {
        match analysis {
            AnalogAnalysisSpec::Op {
                include_device_table,
            } => {
                let dump = include_device_table.then(dump_devices).unwrap_or_default();
                // Afterwards, because what is measured would be a part of the waveforms.
                let measure = self.commands("op", |_| true);
                format!("op\n{STOP_ON_ERROR}{dump}{}{measure}", files.write("op"))
            }
            AnalogAnalysisSpec::Ac {
                sweep_type: sweep,
                points,
                start_hz,
                stop_hz,
                ..
            } => format!(
                "ac {} {points} {start_hz} {stop_hz}\n{STOP_ON_ERROR}{}",
                sweep_type(*sweep),
                files.write("ac")
            ),
            AnalogAnalysisSpec::Tran {
                step_ns,
                stop_ns,
                start_ns,
                max_step_ns,
            } => {
                let mut command = format!("tran {step_ns}n {stop_ns}n");
                if start_ns.is_some() || max_step_ns.is_some() {
                    command += &format!(" {}n", start_ns.unwrap_or(0.0));
                }
                if let Some(max_step) = max_step_ns {
                    command += &format!(" {max_step}n");
                }
                format!("{command}\n{STOP_ON_ERROR}{}", files.write("tran"))
            }
            AnalogAnalysisSpec::Dc {
                source,
                start,
                stop,
                step,
                second_source,
                second_start,
                second_stop,
                second_step,
            } => {
                let mut command = format!("dc {source} {start} {stop} {step}");
                if let (Some(source), Some(start), Some(stop), Some(step)) =
                    (second_source, second_start, second_stop, second_step)
                {
                    command += &format!(" {source} {start} {stop} {step}");
                }
                format!("{command}\n{STOP_ON_ERROR}{}", files.write("dc"))
            }
            AnalogAnalysisSpec::Noise {
                output_node,
                reference_node,
                input_source,
                sweep_type: sweep,
                points,
                start_hz,
                stop_hz,
            } => {
                let reference = reference_node.as_ref().map(|node| format!(",{node}"));
                let is_total =
                    |rule: &Rule| matches!(rule, Rule::Expression(e) if e.contains("_total"));
                // There are two results. The last one has the totals, the other one the spectra.
                format!(
                    "noise v({output_node}{}) {input_source} {} {points} {start_hz} {stop_hz}\n\
                     {STOP_ON_ERROR}print onoise_total inoise_total\n{}setplot previous\n{}{}",
                    reference.unwrap_or_default(),
                    sweep_type(*sweep),
                    self.commands("noise", is_total),
                    files.write("noise"),
                    self.commands("noise", |rule| !is_total(rule)),
                )
            }
        }
    }
}

impl Rule {
    fn commands(&self, name: &str) -> Option<String> {
        match self {
            Self::Card(_) => None,
            Self::Expression(expression) => {
                Some(format!("let {name} = {expression}\nprint {name}\n"))
            }
            // Between the samples to the left and to the right, like `.meas` does it. The sum picks
            // the only one that is not multiplied by zero.
            Self::At {
                expression,
                frequency,
            } => {
                let pick = |vector: &str, at: &str| {
                    format!("mean(({vector}) * (frequency eq {at})) * length(frequency)")
                };
                Some(format!(
                    "let tb_low = vecmax(frequency * (frequency le {frequency}))\n\
                     let tb_high = 1 / vecmax((frequency ge {frequency}) / frequency)\n\
                     let tb_from = {}\nlet tb_to = {}\n\
                     let {name} = tb_from + (tb_to - tb_from) * ({frequency} - tb_low) / (tb_high - tb_low + (tb_high eq tb_low))\n\
                     print {name}\n",
                    pick(expression, "tb_low"),
                    pick(expression, "tb_high"),
                ))
            }
        }
    }
}

/// Names of the waveform files: `tran.raw`, `tran_2.raw`, ...
#[derive(Default)]
pub(crate) struct RawFiles(BTreeMap<String, usize>);

impl RawFiles {
    /// Commands that save the results of the last analysis.
    pub(crate) fn write(&mut self, kind: &str) -> String {
        // Frequency responses are read back, the rest can be large.
        let format = if kind == "ac" { "ascii" } else { "binary" };
        let count = self.0.entry(kind.into()).or_default();
        *count += 1;
        let file = match *count {
            1 => format!("{kind}.raw"),
            n => format!("{kind}_{n}.raw"),
        };
        format!("set filetype={format}\nwrite {file}\n")
    }
}

//! Names the curves of nested sweeps after the source that was stepped from one to the next.
//!
//! Raw files only say what the innermost sweep was. The other source has to be found among the variables: it keeps
//! its value while the inner one is swept, and has another one every time.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::units::scale;

/// Differences in relation to the largest value that come from the tolerances of the simulator.
const TOLERANCE: f64 = 1e-6;
/// What rounding leaves of the numbers that somebody has typed, such as 1.7999999999999998.
const ROUNDING: f64 = 1e-9;

/// The prefixes of units with their powers of ten, largest first.
const PREFIXES: [(&str, i32); 8] = [
    ("M", 6),
    ("k", 3),
    ("", 0),
    ("m", -3),
    ("u", -6),
    ("n", -9),
    ("p", -12),
    ("f", -15),
];

/// Samples of a variable of a plot.
pub(crate) struct Variable<'a> {
    /// In lower case, such as `v(vdd)`.
    pub(crate) name: &'a str,
    /// `voltage`, `current`, ...
    pub(crate) quantity: &'a str,
    pub(crate) unit: Option<&'static str>,
    pub(crate) values: &'a [f64],
}

/// A variable that is constant in every run, with a value of its own in each.
struct Step<'a> {
    variable: &'a Variable<'a>,
    values: Vec<f64>,
    /// The largest absolute value.
    size: f64,
}

/// What tells the runs of a nested sweep apart, such as `v(vdd)=1.6V` and `v(vdd)=1.8V`. None if no variable does.
pub(crate) fn labels(variables: &[Variable], runs: &[Range<usize>]) -> Option<Vec<String>> {
    let steps = variables.iter().filter_map(|v| Step::of(v, runs));
    let labels = steps.map(|step| (step.rank(variables), step.labels()));
    let labels = labels.filter(|(_, labels)| {
        // They become parts of the ids of signals.
        labels.iter().collect::<BTreeSet<_>>().len() == labels.len()
    });
    // The first one of the best.
    let best = labels.reduce(|best, other| if other.0 > best.0 { other } else { best });
    best.map(|(_, labels)| labels)
}

impl<'a> Step<'a> {
    fn of(variable: &'a Variable<'a>, runs: &[Range<usize>]) -> Option<Self> {
        if runs.len() < 2 || !variable.values.iter().all(|v| v.is_finite()) {
            return None;
        }
        let size = variable.values.iter().fold(0.0, |a: f64, v| a.max(v.abs()));
        let tolerance = size * TOLERANCE;
        let values = runs.iter().map(|run| {
            let run = variable.values.get(run.clone())?;
            let low = run.iter().copied().reduce(f64::min)?;
            let high = run.iter().copied().reduce(f64::max)?;
            // The simulator is least accurate at the start of a sweep.
            (high - low <= tolerance).then(|| run[run.len() - 1])
        });
        let values: Vec<f64> = values.collect::<Option<_>>()?;
        let mut sorted = values.clone();
        sorted.sort_by(f64::total_cmp);
        let is_distinct = sorted.windows(2).all(|w| w[1] - w[0] > 2.0 * tolerance);
        is_distinct.then_some(Self {
            variable,
            values,
            size,
        })
    }

    /// The higher, the more likely this is what was stepped, and not something that follows from it, such as the
    /// output of a voltage divider.
    fn rank(&self, variables: &[Variable]) -> (bool, bool, bool, bool, f64) {
        let is_voltage = self.variable.quantity == "voltage";
        let is_electrical = is_voltage || self.variable.quantity == "current";
        let (first, last) = (self.values[0], self.values[self.values.len() - 1]);
        (
            is_electrical && is_source(self.variable, variables),
            is_electrical,
            self.is_regular(),
            is_voltage,
            // Dividers only make it smaller.
            (last - first).abs(),
        )
    }

    /// Whether the values are like those that somebody has typed: round, and in equal steps.
    fn is_regular(&self) -> bool {
        let (first, last) = (self.values[0], self.values[self.values.len() - 1]);
        let step = (last - first) / (self.values.len() - 1) as f64;
        let mut values = self.values.iter().enumerate();
        values.all(|(i, value)| {
            let is_round = (rounded(*value, 6) - value).abs() <= self.size * ROUNDING;
            let expected = first + step * i as f64;
            is_round && (expected - value).abs() <= self.size * TOLERANCE
        })
    }

    fn labels(&self) -> Vec<String> {
        let Variable { name, unit, .. } = self.variable;
        let notation = Notation {
            has_prefix: true,
            // As exact as the simulator is.
            digits: 6,
        };
        named(
            name,
            &self.values,
            unit.unwrap_or_default(),
            self.size,
            notation,
        )
    }
}

/// How values are written.
pub(crate) struct Notation {
    /// Whether the unit may get a prefix, such as `u`.
    pub(crate) has_prefix: bool,
    pub(crate) digits: usize,
}

/// Values with their name and unit, such as `v(vdd)=1.6V`. All have the same prefix, which goes by the largest absolute
/// value.
pub(crate) fn named(
    name: &str,
    values: &[f64],
    unit: &str,
    size: f64,
    notation: Notation,
) -> Vec<String> {
    let (prefix, exponent) = match size {
        0.1..1e3 => ("", 0),
        _ if !notation.has_prefix => ("", 0),
        size => {
            let fits = |(_, exponent): &&(&str, i32)| size >= scale(1.0, *exponent);
            *PREFIXES
                .iter()
                .find(fits)
                .unwrap_or(&PREFIXES[PREFIXES.len() - 1])
        }
    };
    let labels = values.iter().map(|value| {
        let value = match value.abs() <= size * ROUNDING {
            true => 0.0,
            false => rounded(scale(*value, -exponent), notation.digits),
        };
        format!("{name}={value}{prefix}{unit}")
    });
    labels.collect()
}

fn rounded(value: f64, digits: usize) -> f64 {
    let text = format!("{value:.*e}", digits - 1);
    text.parse().unwrap_or(value)
}

/// Whether a variable is the value of a source, as far as names tell: that of a current source, such as `i(ib)`, one
/// that was saved as `@vdd[dc]`, or the voltage of the node that a voltage source is called after. Raw files have a
/// current for each voltage source, which depends on the circuit.
fn is_source(variable: &Variable, variables: &[Variable]) -> bool {
    let name = inner(variable.name);
    if let Some(parameter) = name.strip_prefix('@') {
        return parameter.starts_with(['v', 'i']) && parameter.ends_with("[dc]");
    }
    if variable.quantity == "current" {
        return name.starts_with('i');
    }
    let mut currents = variables.iter().filter(|v| v.quantity == "current");
    currents.any(|current| {
        let source = inner(current.name);
        source.starts_with('v') && (source == name || source[1..] == *name)
    })
}

/// `vdd` of `v(vdd)`, `i(vdd)` and `vdd#branch`.
fn inner(name: &str) -> &str {
    let inside = name
        .strip_prefix("v(")
        .or_else(|| name.strip_prefix("i("))
        .and_then(|name| name.strip_suffix(')'));
    inside.unwrap_or_else(|| name.strip_suffix("#branch").unwrap_or(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs with three samples each. A variable is given by its name, its quantity, and a function of the number of the
    /// run and of the sample.
    type Given<'a> = (&'a str, &'a str, &'a dyn Fn(f64, f64) -> f64);

    fn found(runs: usize, given: &[Given]) -> Option<Vec<String>> {
        let samples = |values: &dyn Fn(f64, f64) -> f64| -> Vec<f64> {
            let samples = (0..runs * 3).map(|i| values((i / 3) as f64, (i % 3) as f64));
            samples.collect()
        };
        let values: Vec<Vec<f64>> = given.iter().map(|(_, _, f)| samples(f)).collect();
        let variables = given.iter().zip(&values).map(|((name, quantity, _), v)| {
            let unit = match *quantity {
                "voltage" => Some("V"),
                "current" => Some("A"),
                _ => None,
            };
            Variable {
                name,
                quantity,
                unit,
                values: v,
            }
        });
        let variables: Vec<Variable> = variables.collect();
        let runs: Vec<_> = (0..runs).map(|i| i * 3..(i + 1) * 3).collect();
        labels(&variables, &runs)
    }

    fn labels_of(runs: usize, given: &[Given]) -> String {
        found(runs, given).unwrap_or_default().join(", ")
    }

    #[test]
    fn steps_are_constant_and_distinct() {
        let label = |f: &dyn Fn(f64, f64) -> f64| labels_of(3, &[("v(b)", "voltage", f)]);
        assert_eq!(
            label(&|run, _| 1.6 + 0.2 * run),
            "v(b)=1.6V, v(b)=1.8V, v(b)=2V"
        );
        // The simulator is only accurate up to its tolerance.
        assert_eq!(
            label(&|run, i| 1.6 + 0.2 * run + 1e-7 * i),
            "v(b)=1.6V, v(b)=1.8V, v(b)=2V"
        );
        for f in [
            // Follows the inner sweep, or both.
            (&|_, i| i) as &dyn Fn(f64, f64) -> f64,
            &|run, i| run + 1e-4 * i,
            // A supply that nobody steps.
            &|_, _| 1.8,
            &|_, _| 0.0,
            // Not enough to tell all of them apart.
            &|run, _| (run - 1.0).abs(),
            &|run, _| 1.8 + 1e-7 * run,
            &|run, _| 1.8 + 3e-6 * run,
            &|run, _| 1.0 / (run - 1.0),
            &|_, _| f64::NAN,
        ] {
            assert_eq!(found(3, &[("v(b)", "voltage", f)]), None);
        }
        assert_eq!(found(1, &[("v(b)", "voltage", &|_, _| 1.0)]), None);
    }

    #[test]
    fn values_are_easy_to_read() {
        let label = |start: f64, step: f64, unit: &str| {
            labels_of(3, &[("x", unit, &|run, _| start + step * run)])
        };
        assert_eq!(label(-0.1, 0.1, "voltage"), "x=-0.1V, x=0V, x=0.1V");
        assert_eq!(label(0.3, -0.1, "voltage"), "x=0.3V, x=0.2V, x=0.1V");
        // Of 0.1 + 0.2 and the like, nothing may be left.
        assert_eq!(label(-0.2, 0.1, "voltage"), "x=-0.2V, x=-0.1V, x=0V");
        assert_eq!(label(0.0, 0.025, "voltage"), "x=0mV, x=25mV, x=50mV");
        assert_eq!(label(1e-5, 1e-5, "current"), "x=10uA, x=20uA, x=30uA");
        assert_eq!(label(5e-7, 5e-7, "current"), "x=0.5uA, x=1uA, x=1.5uA");
        assert_eq!(
            label(1e-17, 1e-17, "current"),
            "x=0.01fA, x=0.02fA, x=0.03fA"
        );
        assert_eq!(label(1e3, 500.0, "voltage"), "x=1kV, x=1.5kV, x=2kV");
        assert_eq!(label(1.0, 1.0, "notype"), "x=1, x=2, x=3");
    }

    #[test]
    fn sources_come_before_what_depends_on_them() {
        let vdd = |run: f64, _: f64| 1.6 + 0.2 * run;
        let half = |run: f64, _: f64| 0.8 + 0.1 * run;
        let double = |run: f64, _: f64| 3.2 + 0.4 * run;
        let bias = |run: f64, _: f64| 0.5375718 + 0.0043 * run - 2e-4 * run * run;
        let load = |run: f64, _: f64| -1.6e-4 - 2e-5 * run;
        let tail = |run: f64, _: f64| 1e-5 * (run + 1.0);
        let first = |given: &[Given]| labels_of(2, given).split(',').next().unwrap().to_string();

        // Whatever comes first in the file. The name of the source tells its node.
        for (node, source) in [
            ("v(vdd)", "i(vdd)"),
            ("v(dd)", "i(vdd)"),
            ("vdd", "vdd#branch"),
        ] {
            let mut given: Vec<Given> = vec![
                ("v(double)", "voltage", &double),
                ("v(half)", "voltage", &half),
                (source, "current", &load),
                (node, "voltage", &vdd),
            ];
            for _ in 0..given.len() {
                assert_eq!(first(&given), format!("{node}=1.6V"));
                given.rotate_left(1);
            }
        }
        // Without such a name, dividers and bias voltages are less likely.
        let given: [Given; 4] = [
            ("i(v2)", "current", &load),
            ("v(bias)", "voltage", &bias),
            ("v(half)", "voltage", &half),
            ("v(b)", "voltage", &vdd),
        ];
        assert_eq!(first(&given), "v(b)=1.6V");
        // The voltage across a load tells less than the current that was stepped.
        for name in ["i(ib)", "i(@ib[dc])", "@ib[dc]", "i(vmeasure)"] {
            let given: [Given; 2] = [("v(bias)", "voltage", &bias), (name, "current", &tail)];
            assert_eq!(first(&given), format!("{name}=10uA"));
        }
        let given: [Given; 2] = [
            ("v(half)", "voltage", &half),
            ("v(@v2[dc])", "voltage", &vdd),
        ];
        assert_eq!(first(&given), "v(@v2[dc])=1.6V");
        // Something is better than nothing.
        let given: [Given; 2] = [("index", "notype", &vdd), ("v(bias)", "voltage", &bias)];
        assert_eq!(first(&given), "v(bias)=0.537572V");
        assert_eq!(first(&given[..1]), "index=1.6");
    }
}

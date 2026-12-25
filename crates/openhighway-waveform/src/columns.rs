//! Tables of samples, as read from SPICE and CSV files.

use openhighway_core::WaveformSignalInfo;
use std::ops::Range;
use std::sync::Arc;

use crate::cosim;
use crate::trace::{AnalogTrace, Trace};

/// Sweeps of more parameters than this are not told apart by eye. They are shown sample by sample.
const MAX_RUNS: usize = 64;

/// The signals of a file on one common axis.
pub(crate) struct Columns {
    pub(crate) x_axis_label: String,
    pub(crate) x_unit: String,
    pub(crate) x_is_log: bool,
    pub(crate) signals: Vec<Column>,
}

pub(crate) struct Column {
    pub(crate) info: WaveformSignalInfo,
    /// Ascending.
    pub(crate) x: Arc<Vec<f64>>,
    pub(crate) y: Samples,
}

#[derive(Clone)]
pub(crate) enum Samples {
    Real(Arc<Vec<f64>>),
    Complex(Part, Arc<Vec<[f64; 2]>>),
    /// Voltages from 0 to 1 that stand for the bits of a digital signal, the lowest one first.
    Logic(Vec<Arc<Vec<f64>>>),
}

/// What is shown of complex values.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    Magnitude,
    Decibel,
    /// In degrees, continuous.
    Phase,
}

impl Column {
    pub(crate) fn trace(&self) -> Trace {
        let y = match &self.y {
            Samples::Real(values) => values.to_vec(),
            Samples::Complex(part, values) => {
                let magnitudes = values.iter().map(|[re, im]| re.hypot(*im));
                match part {
                    Part::Magnitude => magnitudes.collect(),
                    Part::Decibel => magnitudes.map(|m| 20.0 * m.log10()).collect(),
                    Part::Phase => continuous_phase(values),
                }
            }
            Samples::Logic(bits) => return Trace::Digital(cosim::trace(&self.x, bits)),
        };
        Trace::Analog(AnalogTrace::new(Arc::clone(&self.x), y))
    }
}

/// Phase in degrees without jumps by a full turn.
fn continuous_phase(values: &[[f64; 2]]) -> Vec<f64> {
    let mut turns = 0.0;
    let mut previous: Option<f64> = None;
    let phase = values.iter().map(|[re, im]| {
        let phase = im.atan2(*re).to_degrees();
        if let Some(previous) = previous {
            turns -= ((phase - previous) / 360.0).round();
        }
        previous = Some(phase);
        phase + 360.0 * turns
    });
    phase.collect()
}

/// Splits positions into ascending or descending runs: nested sweeps start over again and again.
/// None if there are too many.
pub(crate) fn runs(x: &[f64]) -> Option<Vec<Range<usize>>> {
    let mut runs = Vec::new();
    let (mut start, mut direction) = (0, 0.0);
    for i in 1..x.len() {
        let step = x[i] - x[i - 1];
        if direction == 0.0 {
            direction = step;
        } else if step * direction < 0.0 {
            runs.push(start..i);
            (start, direction) = (i, 0.0);
            if runs.len() == MAX_RUNS {
                return None;
            }
        }
    }
    runs.push(start..x.len());
    Some(runs)
}

/// The samples of a run in ascending order of their positions.
pub(crate) fn ascending<T: Clone>(values: &[T], x: &[f64], run: &Range<usize>) -> Vec<T> {
    let mut values = values[run.clone()].to_vec();
    if x[run.start] > x[run.end - 1] {
        values.reverse();
    }
    values
}

/// Whether the samples of a frequency sweep are spread evenly on a logarithmic axis.
pub(crate) fn is_logarithmic(x: &[f64]) -> bool {
    let (Some(low), Some(high)) = (x.first(), x.last()) else {
        return false;
    };
    if x.len() < 3 || *low <= 0.0 || high / low < 10.0 {
        return false;
    }
    let (first, last) = (x[1] - low, high - x[x.len() - 2]);
    last > first * 2.0
}

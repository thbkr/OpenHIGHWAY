//! Stability of a feedback loop, from the frequency response of its open loop.

use openhighway_core::BodeStabilityMarkers;

/// Evaluates a response that is given by its samples, in the order of the frequency. The phase may
/// jump by full turns.
///
/// Margins refer to the phase at low frequencies: 0°, or 180° if the signal enters at the inverting
/// input.
pub fn bode_markers(
    frequency_hz: &[f64],
    gain_db: &[f64],
    phase_deg: &[f64],
) -> BodeStabilityMarkers {
    let samples = frequency_hz.iter().zip(gain_db).zip(phase_deg);
    let finite = samples
        .map(|((frequency, gain), phase)| [*frequency, *gain, *phase])
        .filter(|sample| sample.iter().all(|value| value.is_finite()));
    let mut points: Vec<[f64; 3]> = Vec::new();
    for [frequency, gain, mut phase] in finite {
        if let Some([_, _, previous]) = points.last() {
            phase -= 360.0 * ((phase - previous) / 360.0).round();
        }
        points.push([frequency, gain, phase]);
    }
    let Some([_, dc_gain, first_phase]) = points.first().copied() else {
        return BodeStabilityMarkers {
            dc_gain_db: None,
            ugbw_hz: None,
            phase_margin_deg: None,
            gain_margin_db: None,
            phase_crossover_hz: None,
        };
    };
    // Until the first point of the sweep, a dominant pole may already have added up to 90° of lag.
    let dc_phase = 180.0 * ((first_phase + 45.0) / 180.0).round();
    let unity_gain = falling_crossing(&points, |[_, gain, _]| gain);
    let phase_crossover = falling_crossing(&points, |[_, _, phase]| phase - dc_phase + 180.0);
    BodeStabilityMarkers {
        dc_gain_db: Some(dc_gain),
        ugbw_hz: unity_gain.map(|[frequency, _, _]| frequency),
        phase_margin_deg: unity_gain.map(|[_, _, phase]| 180.0 + (phase - dc_phase)),
        gain_margin_db: phase_crossover.map(|[_, gain, _]| -gain),
        phase_crossover_hz: phase_crossover.map(|[frequency, _, _]| frequency),
    }
}

/// Where a quantity first falls below zero, on a line between two samples over a logarithmic
/// frequency.
fn falling_crossing(points: &[[f64; 3]], value: impl Fn([f64; 3]) -> f64) -> Option<[f64; 3]> {
    let mut pairs = points.windows(2).map(|pair| (pair[0], pair[1]));
    let (before, after) = pairs.find(|(a, b)| value(*a) >= 0.0 && value(*b) < 0.0)?;
    let t = value(before) / (value(before) - value(after));
    let between = |i: usize| before[i] + t * (after[i] - before[i]);
    let frequency = if before[0] > 0.0 {
        before[0] * (after[0] / before[0]).powf(t)
    } else {
        between(0)
    };
    Some([frequency, between(1), between(2)])
}

//! Turns ngspice logs and waveforms into `AnalogCornerMetrics`.

use openhighway_backend_common::is_identifier;
use openhighway_core::AnalogCornerMetrics;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::config::{Corner, Limit};

/// Names of internal quantities of the generated testbench.
const INTERNAL_PREFIX: &str = "tb_";

/// Printed when a simulation fails. The exit code is not enough: a `.control` section that ends
/// with `quit` hides the failure.
const FATAL: [&str; 4] = [
    "simulation(s) aborted",
    "Simulation interrupted due to error",
    "there aren't any circuits loaded",
    "no circuit loaded",
];

/// Results of `.meas` cards, and of `meas` and `print` commands.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Measurements {
    /// By lower-case name.
    pub(crate) values: BTreeMap<String, f64>,
    pub(crate) failed: Vec<String>,
    /// The line saying that the simulation itself failed.
    pub(crate) fatal: Option<String>,
}

pub(crate) fn parse_log(log: &str) -> Measurements {
    let mut found = Measurements::default();
    for line in log.lines().map(str::trim) {
        if found.fatal.is_none() && FATAL.iter().any(|text| line.contains(text)) {
            found.fatal = Some(line.into());
        }
        if let Some(name) = failed_measurement(line) {
            if !name.starts_with(INTERNAL_PREFIX) && !found.failed.contains(&name) {
                found.failed.push(name);
            }
        } else if let Some((name, value)) = measurement(line)
            && !name.starts_with(INTERNAL_PREFIX)
        {
            found.failed.retain(|failed| *failed != name);
            found.values.insert(name, value);
        }
    }
    found
}

/// `vm  =  8.09e-01 from=  0.0e+00 to=  1.0e-07` -> `("vm", 0.809)`
fn measurement(line: &str) -> Option<(String, f64)> {
    let (name, rest) = line.split_once('=')?;
    let name = name.trim().to_ascii_lowercase();
    let mut words = rest.split_whitespace();
    let value: f64 = words.next()?.parse().ok()?;
    // Only details such as `from=`, `at=` or `targ=` may follow, otherwise this is some message.
    let details = words.next().is_none_or(|word| word.contains('='));
    (is_identifier(&name) && details && value.is_finite()).then_some((name, value))
}

/// `.meas ac ugbw_hz when vdb(out)=0 fall=1 failed!` -> `ugbw_hz`
fn failed_measurement(line: &str) -> Option<String> {
    let words: Vec<&str> = line.strip_suffix("failed!")?.split_whitespace().collect();
    let command = words.first()?.trim_start_matches('.').to_ascii_lowercase();
    let name = words.get(2)?.to_ascii_lowercase();
    command.starts_with("meas").then_some(name)
}

/// Common names of a quantity that `AnalogCornerMetrics` has a field for, each with the factor
/// that converts it to the unit of the field.
type Names = &'static [(&'static str, f64)];

const GAIN: Names = &[("dc_gain_db", 1.0), ("gain_db", 1.0), ("dc_gain", 1.0)];
const UGBW: Names = &[
    ("ugbw_hz", 1.0),
    ("ugbw", 1.0),
    ("gbw_hz", 1.0),
    ("gbw", 1.0),
    ("ugf_hz", 1.0),
    ("ugf", 1.0),
];
const PHASE_MARGIN: Names = &[
    ("phase_margin_deg", 1.0),
    ("phase_margin", 1.0),
    ("pm", 1.0),
];
const POWER: Names = &[("power_mw", 1.0), ("power_w", 1e3), ("power", 1e3)];

/// Evaluates one corner. `ac_raw` fills in for AC metrics that the testbench does not measure.
pub(crate) fn corner_metrics(
    corner: &Corner,
    measurements: &Measurements,
    ac_raw: Option<&str>,
    output_node: &str,
    limits: &[Limit],
) -> AnalogCornerMetrics {
    let response = ac_raw.and_then(|raw| FrequencyResponse::parse(raw, output_node));
    let crossover = response.as_ref().and_then(FrequencyResponse::unity_gain);

    let mut specs = measurements.values.clone();
    let mut field = |names: Names, computed: Option<f64>| {
        let measured = names
            .iter()
            .find_map(|(name, factor)| Some(specs.remove(*name)? * factor));
        // A failed measurement must not be replaced by a value with another definition.
        let failed = names
            .iter()
            .any(|(name, _)| measurements.failed.iter().any(|f| f == name));
        measured.or(computed.filter(|_| !failed))
    };
    let mut metrics = AnalogCornerMetrics {
        corner_name: corner.name.clone(),
        process: corner.process.to_ascii_uppercase(),
        voltage_v: corner.voltage_v,
        temperature_c: corner.temperature_c,
        dc_gain_db: field(
            GAIN,
            response.as_ref().and_then(FrequencyResponse::dc_gain_db),
        ),
        ugbw_hz: field(UGBW, crossover.map(|(frequency, _)| frequency)),
        phase_margin_deg: field(PHASE_MARGIN, crossover.map(|(_, margin)| margin)),
        gain_margin_db: None,
        power_mw: field(POWER, None),
        integrated_noise_uvrms: None,
        non_sat_mosfets: None,
        passed: false,
        custom_specs: BTreeMap::new(),
    };
    metrics.custom_specs = specs;
    // A specification without a measurement is not known to be met.
    metrics.passed = measurements.failed.is_empty()
        && limits
            .iter()
            .all(|limit| value_of(&metrics, &limit.name).is_some_and(|v| limit.is_met(v)));
    metrics
}

/// Looks up a quantity by any of its names, in the unit that goes with the name.
fn value_of(metrics: &AnalogCornerMetrics, name: &str) -> Option<f64> {
    let fields = [
        (GAIN, metrics.dc_gain_db),
        (UGBW, metrics.ugbw_hz),
        (PHASE_MARGIN, metrics.phase_margin_deg),
        (POWER, metrics.power_mw),
    ];
    for (names, value) in fields {
        if let Some((_, factor)) = names.iter().find(|(n, _)| *n == name) {
            return value.map(|v| v / factor);
        }
    }
    metrics.custom_specs.get(name).copied()
}

/// Voltage of the output over frequency. It equals the gain, because AC testbenches use a source
/// of 1 V.
struct FrequencyResponse {
    /// Frequency in Hz, gain in dB, and phase in degrees without jumps.
    points: Vec<(f64, f64, f64)>,
}

impl FrequencyResponse {
    /// Reads the AC analysis from an ngspice raw file in ASCII format.
    fn parse(raw: &str, output_node: &str) -> Option<Self> {
        let plot = raw
            .split("Plotname:")
            .skip(1)
            .find(|plot| plot.trim_start().starts_with("AC Analysis"))?;
        let (header, values) = plot.split_once("Values:")?;
        let (_, variables) = header.split_once("Variables:\n")?;
        // `6	v(out)	voltage`
        let names: Vec<String> = variables
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .map(str::to_ascii_lowercase)
            .collect();
        let voltage = format!("v({output_node})");
        let output = names.iter().position(|name| *name == voltage)?;

        // Each point is its index, followed by `real,imaginary` of every variable.
        let numbers: Vec<(f64, f64)> = values
            .split_whitespace()
            .filter_map(|word| {
                let (re, im) = word.split_once(',')?;
                Some((re.parse().ok()?, im.parse().ok()?))
            })
            .collect();
        let mut points: Vec<(f64, f64, f64)> = Vec::new();
        for point in numbers.chunks_exact(names.len()) {
            let (re, im) = point[output];
            let mut phase = im.atan2(re).to_degrees();
            if let Some((_, _, previous)) = points.last() {
                phase -= 360.0 * ((phase - previous) / 360.0).round();
            }
            points.push((point[0].0, 20.0 * re.hypot(im).log10(), phase));
        }
        (!points.is_empty()).then_some(Self { points })
    }

    fn dc_gain_db(&self) -> Option<f64> {
        let (_, gain, _) = self.points[0];
        gain.is_finite().then_some(gain)
    }

    /// Frequency at which the gain falls to 1, and the phase margin there.
    fn unity_gain(&self) -> Option<(f64, f64)> {
        // 0°, or 180° if the signal enters at the inverting input. Until the first point of the
        // sweep, a dominant pole may already have added up to 90° of lag.
        let (_, _, first_phase) = self.points[0];
        let dc_phase = 180.0 * ((first_phase + 45.0) / 180.0).round();
        let pair = self
            .points
            .windows(2)
            .find(|pair| pair[0].1 >= 0.0 && pair[1].1 < 0.0)?;
        let ((f1, gain1, phase1), (f2, gain2, phase2)) = (pair[0], pair[1]);
        let t = gain1 / (gain1 - gain2);
        let frequency = f1 * (f2 / f1).powf(t);
        let phase = phase1 + t * (phase2 - phase1);
        let margin = 180.0 + (phase - dc_phase);
        (frequency.is_finite() && margin.is_finite()).then_some((frequency, margin))
    }
}

/// Lowest and highest value of every quantity over all corners.
pub(crate) fn summary(corners: &[AnalogCornerMetrics]) -> Value {
    let mut values: BTreeMap<&str, Vec<(f64, &str)>> = BTreeMap::new();
    for corner in corners {
        let fields = [
            ("dc_gain_db", corner.dc_gain_db),
            ("ugbw_hz", corner.ugbw_hz),
            ("phase_margin_deg", corner.phase_margin_deg),
            ("power_mw", corner.power_mw),
        ];
        let fields = fields.into_iter().filter_map(|(k, v)| Some((k, v?)));
        let custom = corner.custom_specs.iter().map(|(k, v)| (k.as_str(), *v));
        for (name, value) in fields.chain(custom) {
            let entry = values.entry(name).or_default();
            entry.push((value, &corner.corner_name));
        }
    }
    let ranges: BTreeMap<&str, Value> = values
        .into_iter()
        .filter_map(|(name, values)| {
            let min = values.iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
            let max = values.iter().max_by(|a, b| a.0.total_cmp(&b.0))?;
            let range = json!({
                "min": min.0, "min_corner": min.1,
                "max": max.0, "max_corner": max.1,
            });
            Some((name, range))
        })
        .collect();
    let failed: Vec<&str> = corners
        .iter()
        .filter(|c| !c.passed)
        .map(|c| c.corner_name.as_str())
        .collect();
    json!({
        "corners": corners.len(),
        "passed": failed.is_empty(),
        "failed_corners": failed,
        "ranges": ranges,
    })
}

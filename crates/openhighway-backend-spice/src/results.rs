//! Turns ngspice logs and waveforms into `AnalogCornerMetrics`.

use openhighway_core::{AnalogCornerMetrics, BodeStabilityMarkers};
use openhighway_reports::DeviceTable;
use openhighway_reports::ngspice::{failed_measurement, is_fatal, measurement, root_cause};
use openhighway_waveform::bode_markers;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::config::{Corner, Limit};
use crate::setup::SETUP_MARK;
use crate::specs::failed_specs;

/// Names of internal quantities of the generated testbench.
pub(crate) const INTERNAL_PREFIX: &str = "tb_";

/// Results of `.meas` cards, and of `meas` and `print` commands.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Measurements {
    /// By lower-case name.
    pub(crate) values: BTreeMap<String, f64>,
    pub(crate) failed: Vec<String>,
    /// The line saying that the simulation itself failed, with the reason if ngspice tells one.
    pub(crate) fatal: Option<String>,
    /// Whether the analyses that are configured in the project have run.
    pub(crate) is_configured: bool,
}

impl Measurements {
    /// Counts measurements without a value as failed. ngspice does not report all of them.
    pub(crate) fn require<'a>(&mut self, names: impl Iterator<Item = &'a str>) {
        for name in names.filter(|name| !self.values.contains_key(*name)) {
            if !self.failed.iter().any(|failed| failed == name) {
                self.failed.push(name.into());
            }
        }
    }
}

pub(crate) fn parse_log(log: &str) -> Measurements {
    let mut found = Measurements::default();
    let mut reason = None;
    for line in log.lines().map(str::trim) {
        // `doAnalyses: TRAN:  Timestep too small; time = ...`
        reason = line.strip_prefix("doAnalyses:").map(str::trim).or(reason);
        if found.fatal.is_none() && is_fatal(line) {
            found.fatal = Some(match reason {
                Some(reason) => format!("{line} ({reason})"),
                None => root_cause(log).unwrap_or_else(|| line.into()),
            });
        }
        if let Some(name) = failed_measurement(line) {
            if !name.starts_with(INTERNAL_PREFIX) && !found.failed.contains(&name) {
                found.failed.push(name);
            }
        } else if let Some((name, value)) = measurement(line) {
            if name.starts_with(INTERNAL_PREFIX) {
                found.is_configured |= name == SETUP_MARK;
                continue;
            }
            found.failed.retain(|failed| *failed != name);
            found.values.insert(name, value);
        }
    }
    found
}

/// Common names of a quantity that `AnalogCornerMetrics` has a field for, each with the factor
/// that converts it to the unit of the field.
pub(crate) type Names = &'static [(&'static str, f64)];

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
const GAIN_MARGIN: Names = &[
    ("gain_margin_db", 1.0),
    ("gain_margin", 1.0),
    ("gm_db", 1.0),
];
const POWER: Names = &[("power_mw", 1.0), ("power_w", 1e3), ("power", 1e3)];
const NOISE: Names = &[("integrated_noise_uvrms", 1.0), ("noise_uvrms", 1.0)];
pub(crate) const NON_SATURATED: &str = "non_sat_mosfets";
/// Results of ngspice itself, in V. The noise at the output is known better: at the input, it can be
/// a current, and grows without limit where the circuit has no gain.
const NOISE_TOTALS: [&str; 2] = ["onoise_total", "inoise_total"];

/// What the simulation of a corner left, besides its log.
#[derive(Default)]
pub(crate) struct Outputs<'a> {
    /// The AC analysis. It fills in for metrics that the testbench does not measure.
    pub(crate) ac_raw: Option<&'a str>,
    pub(crate) devices: Option<&'a DeviceTable>,
}

/// Evaluates one corner.
pub(crate) fn corner_metrics(
    corner: &Corner,
    measurements: &Measurements,
    outputs: &Outputs,
    output_node: &str,
    limits: &[Limit],
) -> AnalogCornerMetrics {
    let raw = outputs.ac_raw;
    let response = raw.and_then(|raw| frequency_response(raw, output_node));
    let response = response.as_ref();
    let noise = NOISE_TOTALS
        .iter()
        .find_map(|name| measurements.values.get(*name));
    // Netlists that run on their own may not mean everything that their sources deliver.
    let power = outputs
        .devices
        .filter(|_| measurements.is_configured)
        .and_then(|devices| devices.total_power_mw);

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
        dc_gain_db: field(GAIN, response.and_then(|r| r.dc_gain_db)),
        ugbw_hz: field(UGBW, response.and_then(|r| r.ugbw_hz)),
        phase_margin_deg: field(PHASE_MARGIN, response.and_then(|r| r.phase_margin_deg)),
        gain_margin_db: field(GAIN_MARGIN, response.and_then(|r| r.gain_margin_db)),
        power_mw: field(POWER, power),
        integrated_noise_uvrms: field(NOISE, noise.map(|volts| volts * 1e6)),
        non_sat_mosfets: outputs.devices.map(DeviceTable::non_saturated),
        passed: false,
        custom_specs: BTreeMap::new(),
        failed_specs: Vec::new(),
        warnings: outputs
            .devices
            .and_then(DeviceTable::extreme_voltages)
            .into_iter()
            .collect(),
    };
    metrics.custom_specs = specs;
    // A specification without a measurement is not known to be met.
    let value_of = |name: &str| value_of(&metrics, name);
    let measured = metrics.custom_specs.keys().map(String::as_str);
    metrics.failed_specs = failed_specs(limits, &measurements.failed, value_of, measured);
    metrics.passed = metrics.failed_specs.is_empty();
    metrics
}

/// Quantities that have a field of their own, with the unit of the field.
fn fields(metrics: &AnalogCornerMetrics) -> [(Names, Option<f64>, Option<&'static str>); 7] {
    [
        (GAIN, metrics.dc_gain_db, Some("dB")),
        (UGBW, metrics.ugbw_hz, Some("Hz")),
        (PHASE_MARGIN, metrics.phase_margin_deg, Some("deg")),
        (GAIN_MARGIN, metrics.gain_margin_db, Some("dB")),
        (POWER, metrics.power_mw, Some("mW")),
        (NOISE, metrics.integrated_noise_uvrms, Some("µVrms")),
        (
            &[(NON_SATURATED, 1.0)],
            metrics.non_sat_mosfets.map(f64::from),
            None,
        ),
    ]
}

/// All quantities of a corner by the name and in the unit of their field.
pub(crate) fn quantities(metrics: &AnalogCornerMetrics) -> BTreeMap<String, f64> {
    let own = fields(metrics).into_iter();
    let own = own.filter_map(|(names, value, _)| Some((names[0].0.to_string(), value?)));
    let custom = metrics.custom_specs.iter().map(|(k, v)| (k.clone(), *v));
    own.chain(custom).collect()
}

/// All names of the quantities that have a field of their own, the one of the field first.
pub(crate) fn built_in() -> [Names; 7] {
    fields(&AnalogCornerMetrics::default()).map(|(names, ..)| names)
}

/// Whether a quantity has a name that does not have to be declared anywhere.
pub(crate) fn is_built_in(name: &str) -> bool {
    field_of(name).is_some() || NOISE_TOTALS.contains(&name)
}

/// Name and unit of the field for a quantity, and the factor that converts a value to it.
pub(crate) fn field_of(name: &str) -> Option<(&'static str, f64, Option<&'static str>)> {
    let nothing = AnalogCornerMetrics::default();
    fields(&nothing).into_iter().find_map(|(names, _, unit)| {
        let (_, factor) = names.iter().find(|(n, _)| *n == name)?;
        Some((names[0].0, *factor, unit))
    })
}

/// Looks up a quantity by any of its names, in the unit that goes with the name.
fn value_of(metrics: &AnalogCornerMetrics, name: &str) -> Option<f64> {
    for (names, value, _) in fields(metrics) {
        if let Some((_, factor)) = names.iter().find(|(n, _)| *n == name) {
            return value.map(|v| v / factor);
        }
    }
    metrics.custom_specs.get(name).copied()
}

/// The lower-case names of the variables in the AC analysis of an ngspice raw file in ASCII format, and the text
/// with their values.
fn ac_analysis(raw: &str) -> Option<(Vec<String>, &str)> {
    let plot = raw
        .split("Plotname:")
        .skip(1)
        .find(|plot| plot.trim_start().starts_with("AC Analysis"))?;
    let (header, values) = plot.split_once("Values:")?;
    let (_, variables) = header.split_once("Variables:\n")?;
    // `6	v(out)	voltage`
    let names = variables
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .map(str::to_ascii_lowercase)
        .collect();
    Some((names, values))
}

/// Tells that an AC analysis has no output with this name, and which nodes it has. None if it has it, or if there
/// is no such analysis.
pub(crate) fn missing_output(raw: &str, output_node: &str) -> Option<String> {
    let (names, _) = ac_analysis(raw)?;
    let nodes = names.iter();
    let nodes = nodes.filter_map(|name| name.strip_prefix("v(")?.strip_suffix(')'));
    let mut nodes: Vec<&str> = nodes.filter(|node| !node.contains('#')).collect();
    if nodes.contains(&output_node) {
        return None;
    }
    // Those of the testbench first.
    nodes.sort_by_key(|node| (node.matches('.').count(), *node));
    let some = nodes.iter().take(8).copied().collect::<Vec<_>>().join(", ");
    let more = if nodes.len() > 8 { ", ..." } else { "" };
    Some(format!(
        "The AC analysis has no node '{output_node}', so that the gain, the bandwidth and the margins of the output are not known. Choose one of its nodes as the output: {some}{more}"
    ))
}

/// Stability of the output in the AC analysis of an ngspice raw file in ASCII format. Its voltage
/// equals the gain, because AC testbenches use a source of 1 V.
fn frequency_response(raw: &str, output_node: &str) -> Option<BodeStabilityMarkers> {
    let (names, values) = ac_analysis(raw)?;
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
    let (mut frequency, mut gain, mut phase) = (Vec::new(), Vec::new(), Vec::new());
    for point in numbers.chunks_exact(names.len()) {
        let (re, im) = point[output];
        frequency.push(point[0].0);
        gain.push(20.0 * re.hypot(im).log10());
        phase.push(im.atan2(re).to_degrees());
    }
    Some(bode_markers(&frequency, &gain, &phase))
}

/// Lowest and highest value of every quantity over all corners.
pub(crate) fn summary(corners: &[AnalogCornerMetrics]) -> Value {
    let mut values: BTreeMap<String, Vec<(f64, &str)>> = BTreeMap::new();
    for corner in corners {
        for (name, value) in quantities(corner) {
            let entry = values.entry(name).or_default();
            entry.push((value, &corner.corner_name));
        }
    }
    let ranges: BTreeMap<String, Value> = values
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

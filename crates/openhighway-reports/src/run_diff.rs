//! Compares two runs of a project: their metrics, the timing of every corner, the critical paths, the analog corners
//! and the settings. Differences that other seeds of the same design cause as well are marked as noise.

use openhighway_core::{
    AnalogCornerDelta, AnalogCornerMetrics, CoreError, CornerTimingDelta, DeltaVerdict,
    DesignReport, DigitalMetrics, MetricDelta, PathSlackDelta, Result, RunDiffRequest,
    RunDiffResponse, RunRecord, StaCornerSummary, TimingPath,
};
use openhighway_workspace::{load_report_snapshot, load_runs, seedless_fingerprint_of, work_dir};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::SystemTime;

use crate::{PathLimits, latest_with};

mod noise;
mod settings;
#[cfg(test)]
mod tests;

use noise::Noise;

/// Smaller differences are none.
const EPSILON: f64 = 1e-9;
/// How many runs an error lists that may be meant.
const LISTED_RUNS: usize = 10;

/// A number of the digital metrics.
struct Field {
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    higher_is_better: Option<bool>,
    value: fn(&DigitalMetrics) -> Option<f64>,
}

const fn field(
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    higher_is_better: Option<bool>,
    value: fn(&DigitalMetrics) -> Option<f64>,
) -> Field {
    Field {
        key,
        label,
        unit,
        higher_is_better,
        value,
    }
}

const MORE: Option<bool> = Some(true);
const LESS: Option<bool> = Some(false);

const WNS: &str = "wns_ns";
const HOLD_WNS: &str = "hold_wns_ns";
const TNS: &str = "tns_ns";
const DIE_AREA: &str = "die_area_um2";
const WIRELENGTH: &str = "total_wirelength_um";
const POWER: &str = "total_power_mw";

/// Everything that is measured.
const MEASURED: [Field; 12] = [
    field(WNS, "Setup WNS", "ns", MORE, |m| m.wns_ns),
    field(HOLD_WNS, "Hold WNS", "ns", MORE, |m| m.hold_wns_ns),
    field(TNS, "Setup TNS", "ns", MORE, |m| m.tns_ns),
    field("fmax_mhz", "Fmax", "MHz", MORE, |m| m.fmax_mhz),
    field(DIE_AREA, "Die area", "µm²", LESS, |m| m.die_area_um2),
    field("core_area_um2", "Core area", "µm²", LESS, |m| {
        m.core_area_um2
    }),
    field("synth_area_um2", "Synthesis area", "µm²", LESS, |m| {
        m.synth_area_um2
    }),
    field("utilization_pct", "Utilization", "%", None, |m| {
        m.utilization_pct
    }),
    field("instance_count", "Instances", "", None, |m| {
        m.instance_count.map(count)
    }),
    field(
        "sequential_count",
        "Flip-flops and latches",
        "",
        None,
        |m| m.sequential_count.map(count),
    ),
    field(WIRELENGTH, "Wirelength", "µm", LESS, |m| {
        m.total_wirelength_um
    }),
    field(POWER, "Total power", "mW", LESS, |m| m.total_power_mw),
];

/// Every single one of these has to be fixed, so no number of them is noise.
const VIOLATIONS: [Field; 3] = [
    field("drc_violations", "DRC violations", "", LESS, |m| {
        m.drc_violations.map(count)
    }),
    field("lvs_errors", "LVS errors", "", LESS, |m| {
        m.lvs_errors.map(count)
    }),
    field("antenna_violations", "Antenna violations", "", LESS, |m| {
        m.antenna_violations.map(count)
    }),
];

fn count(number: u64) -> f64 {
    number as f64
}

/// Compares two runs. Fails with [`CoreError::NotFound`] if one of them does not exist.
pub fn diff_runs(workspace_root: &Path, request: &RunDiffRequest) -> Result<RunDiffResponse> {
    let project_id = &request.project_id;
    let runs = load_runs(workspace_root, project_id)?;
    let base = find_run(&runs, &request.base_run_id)?;
    let compare = find_run(&runs, &request.compare_run_id)?;
    let mut warnings = mismatches(base, compare);

    let fingerprints = [base, compare].map(|run| run.sources_fingerprint.as_deref());
    let without_seeds = [base, compare].map(seedless_fingerprint_of);
    let is_same = |[base, compare]: [Option<&str>; 2]| base.is_some() && base == compare;
    let same_sources = is_same(fingerprints) || is_same(without_seeds);
    if fingerprints.contains(&None) {
        warnings.push("It is not known whether both runs were made from the same sources, because at least one of them has no fingerprint of them".into());
    }
    let (config_diffs, unknown) = settings::diff(base, compare);
    warnings.extend(unknown);
    if settings::only_seeds_differ(base, compare) {
        if same_sources {
            warnings.push("Both runs have the same sources and settings apart from their seeds, so all their differences are noise, even those outside of its band".into());
        } else if without_seeds.contains(&None) {
            warnings.push("Of all settings, only the seeds are different. Whether the sources are the same is not known, because versions before 1.2.0 did not record it for runs with seeds".into());
        }
    }
    let noise = Noise::of(&runs, base, compare);
    warnings.extend(noise.as_ref().and_then(Noise::warning));

    let reports = reports(workspace_root, &runs, base, compare, &mut warnings)?;
    let (mut corner_timing, mut path_deltas) = (vec![], vec![]);
    if let Some((base, compare)) = &reports {
        if let (Some(a), Some(b)) = (&base.stage, &compare.stage)
            && a != b
        {
            warnings.push(format!(
                "Corners and critical paths are from different stages: {a} and {b}"
            ));
        }
        corner_timing = corners(&base.sta_corners, &compare.sta_corners, noise.as_ref());
        path_deltas = paths(
            &base.critical_paths,
            &compare.critical_paths,
            noise.as_ref(),
        );
        let is_matched = |path: &PathSlackDelta| path.delta_slack_ns.is_some();
        let has_generated_name =
            |path: &PathSlackDelta| is_generated(&path.startpoint) || is_generated(&path.endpoint);
        if !same_sources
            && path_deltas
                .iter()
                .any(|p| is_matched(p) && has_generated_name(p))
        {
            warnings.push("Some critical paths start or end at cells with generated names such as _123_. With other sources or settings, the same name may stand for another cell".into());
        }
    }

    Ok(RunDiffResponse {
        project_id: project_id.clone(),
        base_run_id: base.run_id.clone(),
        base_label: base.label.clone(),
        base_pdk: base.pdk.clone(),
        base_backend_id: base.backend_id.clone(),
        compare_run_id: compare.run_id.clone(),
        compare_label: compare.label.clone(),
        compare_pdk: compare.pdk.clone(),
        compare_backend_id: compare.backend_id.clone(),
        same_sources_fingerprint: same_sources,
        digital_metrics: digital(base, compare, noise.as_ref()),
        corner_timing,
        path_deltas,
        analog_corners: analog(base, compare),
        config_diffs,
        seed_noise: noise.map(Noise::into_estimate),
        warnings,
    })
}

/// The error for a run that does not exist names some that do.
pub(crate) fn find_run<'a>(runs: &'a [RunRecord], run_id: &str) -> Result<&'a RunRecord> {
    let run_id = run_id.trim();
    runs.iter().find(|run| run.run_id == run_id).ok_or_else(|| {
        let last = runs.iter().rev().take(LISTED_RUNS);
        let last: Vec<_> = last
            .map(|run| format!("{} ({})", run.run_id, run.label))
            .collect();
        CoreError::NotFound(match last.is_empty() {
            true => format!("run '{run_id}'. This project has no runs yet"),
            false => format!("run '{run_id}'. The last runs are {}", last.join(", ")),
        })
    })
}

/// Those runs that something is true for, as people call them. Their labels are often the same.
fn which(base: bool, compare: bool) -> Option<&'static str> {
    Some(match (base, compare) {
        (true, true) => "both runs",
        (true, false) => "the base run",
        (false, true) => "the compared run",
        (false, false) => return None,
    })
}

/// Why the runs may not be comparable, besides the PDK and the backend, which the answer names anyway.
fn mismatches(base: &RunRecord, compare: &RunRecord) -> Vec<String> {
    let mut warnings = Vec::new();
    let [from, to] = [base, compare].map(|run| match &run.target_node_id {
        Some(stage) => stage.as_str(),
        None => "the whole flow",
    });
    if from != to {
        warnings.push(format!(
            "The runs have different target stages: {from} and {to}"
        ));
    }
    if let Some(failed) = which(!base.succeeded, !compare.succeeded) {
        warnings.push(format!(
            "The results may be incomplete, because {failed} did not succeed"
        ));
    }
    warnings
}

/// The design reports of both runs, or else a warning if there should be some.
fn reports(
    root: &Path,
    runs: &[RunRecord],
    base: &RunRecord,
    compare: &RunRecord,
    warnings: &mut Vec<String>,
) -> Result<Option<(DesignReport, DesignReport)>> {
    if base.metrics.digital.is_none() && compare.metrics.digital.is_none() {
        return Ok(None);
    }
    let (base, compare) = (
        report_of(root, runs, base)?,
        report_of(root, runs, compare)?,
    );
    if let Some(missing) = which(base.is_none(), compare.is_none()) {
        warnings.push(format!(
            "Corners and critical paths are not compared, because no design report was kept of {missing}"
        ));
    }
    Ok(base.zip(compare))
}

/// The report that was kept of a run. The one of the project counts if the last run has made it.
fn report_of(root: &Path, runs: &[RunRecord], run: &RunRecord) -> Result<Option<DesignReport>> {
    if let Some(report) = load_report_snapshot(root, &run.project_id, &run.run_id)? {
        return Ok(Some(report));
    }
    if runs.last().is_none_or(|last| last.run_id != run.run_id) {
        return Ok(None);
    }
    let latest = latest_with(&root.join(work_dir(&run.project_id)), PathLimits::default())?;
    let is_own = |modified: SystemTime| modified >= SystemTime::from(run.started_at);
    Ok(latest.filter(|l| is_own(l.modified)).map(|l| l.report))
}

/// `_0123_`, also as part of `u_fifo/_0123_`. Yosys and the tools after it number the cells.
fn is_generated(name: &str) -> bool {
    let name = name.rsplit(['/', '.']).next().unwrap_or(name);
    let number = name.strip_prefix('_').and_then(|n| n.strip_suffix('_'));
    number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Removes what subtracting adds to a number, such as 0.30000000000000004. Numbers can have any magnitude.
fn difference(base: f64, compare: f64) -> f64 {
    let delta = compare - base;
    let scale = base.abs().max(compare.abs());
    if delta == 0.0 || !delta.is_finite() || !scale.is_normal() {
        return delta;
    }
    let digits = 12 - scale.log10().ceil() as i32;
    // Powers of ten are exact up to here, unlike their inverse.
    match 10f64.powi(digits.abs()) {
        factor if !(-22..=22).contains(&digits) || !factor.is_finite() => delta,
        factor if digits >= 0 => (delta * factor).round() / factor,
        factor => (delta / factor).round() * factor,
    }
}

fn delta(base: Option<f64>, compare: Option<f64>) -> Option<f64> {
    base.zip(compare)
        .map(|(base, compare)| difference(base, compare))
}

/// None if there is nothing to compare.
fn verdict(
    delta: Option<f64>,
    higher_is_better: Option<bool>,
    band: Option<f64>,
) -> Option<DeltaVerdict> {
    let delta = delta?;
    Some(if delta.abs() <= EPSILON {
        DeltaVerdict::Unchanged
    } else if band.is_some_and(|band| delta.abs() <= band + EPSILON) {
        DeltaVerdict::WithinNoise
    } else {
        match higher_is_better {
            Some(higher) if (delta > 0.0) == higher => DeltaVerdict::Improved,
            Some(_) => DeltaVerdict::Regressed,
            None => DeltaVerdict::Changed,
        }
    })
}

/// None if neither run has the metric.
fn metric(
    (key, label, unit): (&str, &str, &str),
    higher_is_better: Option<bool>,
    [base, compare]: [Option<f64>; 2],
    noise_band: Option<f64>,
) -> Option<MetricDelta> {
    let finite = |value: Option<f64>| value.filter(|v| v.is_finite());
    let (base_value, compare_value) = (finite(base), finite(compare));
    base_value.or(compare_value)?;
    let delta = delta(base_value, compare_value);
    let percent = |(delta, base): (f64, f64)| delta / base.abs() * 100.0;
    let delta_pct = delta
        .zip(base_value)
        .filter(|(_, base)| *base != 0.0)
        .map(percent);
    Some(MetricDelta {
        key: key.into(),
        label: label.into(),
        unit: unit.into(),
        base_value,
        compare_value,
        delta,
        delta_pct: delta_pct.filter(|p| p.is_finite()),
        higher_is_better,
        noise_band,
        // A value that only one of them has.
        verdict: verdict(delta, higher_is_better, noise_band).unwrap_or(DeltaVerdict::Changed),
    })
}

fn digital(base: &RunRecord, compare: &RunRecord, noise: Option<&Noise>) -> Vec<MetricDelta> {
    let value = |run: &RunRecord, field: &Field| run.metrics.digital.as_ref().and_then(field.value);
    let fields = MEASURED.iter().chain(&VIOLATIONS);
    let metrics = fields.filter_map(|field| {
        metric(
            (field.key, field.label, field.unit),
            field.higher_is_better,
            [value(base, field), value(compare, field)],
            noise.and_then(|noise| noise.band(field.key)),
        )
    });
    metrics.collect()
}

fn corners(
    base: &[StaCornerSummary],
    compare: &[StaCornerSummary],
    noise: Option<&Noise>,
) -> Vec<CornerTimingDelta> {
    let band = |key: &str| noise.and_then(|noise| noise.band(key));
    let corners = names(base, compare, |corner| &corner.corner_name);
    let deltas = corners.map(|(name, base, compare)| {
        let both = |value: fn(&StaCornerSummary) -> Option<f64>| {
            let (base, compare) = (base.and_then(value), compare.and_then(value));
            (base, compare, delta(base, compare))
        };
        let setup = both(|c| c.setup_wns_ns);
        let hold = both(|c| c.hold_wns_ns);
        let tns = both(|c| c.setup_tns_ns);
        let power = both(|c| c.total_power_mw);
        let verdict = match (base, compare) {
            (Some(_), Some(_)) => corner_verdict([
                verdict(setup.2, MORE, band(WNS)),
                verdict(hold.2, MORE, band(HOLD_WNS)),
                verdict(tns.2, MORE, band(TNS)),
                verdict(power.2, LESS, band(POWER)),
            ]),
            _ => DeltaVerdict::Changed,
        };
        CornerTimingDelta {
            corner_name: name.into(),
            base_setup_wns_ns: setup.0,
            compare_setup_wns_ns: setup.1,
            delta_setup_wns_ns: setup.2,
            base_hold_wns_ns: hold.0,
            compare_hold_wns_ns: hold.1,
            delta_hold_wns_ns: hold.2,
            base_setup_tns_ns: tns.0,
            compare_setup_tns_ns: tns.1,
            delta_setup_tns_ns: tns.2,
            base_power_mw: power.0,
            compare_power_mw: power.1,
            delta_power_mw: power.2,
            verdict,
        }
    });
    deltas.collect()
}

/// The worst slacks count, and if they are the same, the total negative slack and then the power.
fn corner_verdict([setup, hold, tns, power]: [Option<DeltaVerdict>; 4]) -> DeltaVerdict {
    let slack = match (setup, hold) {
        (Some(a), Some(b)) => Some(match (a, b) {
            (DeltaVerdict::Unchanged, other) | (other, DeltaVerdict::Unchanged) => other,
            (DeltaVerdict::WithinNoise, other) | (other, DeltaVerdict::WithinNoise) => other,
            (a, b) if a == b => a,
            _ => DeltaVerdict::Changed,
        }),
        (setup, hold) => setup.or(hold),
    };
    let verdicts = [slack, tns, power].into_iter().flatten();
    let mut different = verdicts.filter(|v| *v != DeltaVerdict::Unchanged);
    different.next().unwrap_or(DeltaVerdict::Unchanged)
}

/// Everything that two lists have by its name, in the order of the first one.
fn names<'a, T>(
    base: &'a [T],
    compare: &'a [T],
    name: fn(&T) -> &String,
) -> impl Iterator<Item = (&'a str, Option<&'a T>, Option<&'a T>)> {
    let find = move |list: &'a [T], wanted: &str| list.iter().find(|item| name(item) == wanted);
    let mut seen = BTreeSet::new();
    let all = base
        .iter()
        .chain(compare)
        .map(move |item| name(item).as_str());
    all.filter(move |name| seen.insert(*name))
        .map(move |name| (name, find(base, name), find(compare, name)))
}

fn paths(
    base: &[TimingPath],
    compare: &[TimingPath],
    noise: Option<&Noise>,
) -> Vec<PathSlackDelta> {
    let band = |path_type: &str| {
        let key = if path_type == "hold" { HOLD_WNS } else { WNS };
        noise.and_then(|noise| noise.band(key))
    };
    let key = |path: &TimingPath| {
        let TimingPath {
            path_type,
            startpoint,
            endpoint,
            ..
        } = path;
        (path_type.clone(), startpoint.clone(), endpoint.clone())
    };
    let find = |list: &[TimingPath], wanted: &TimingPath| {
        // The worst one is the first.
        list.iter()
            .find(|path| key(path) == key(wanted))
            .map(|path| path.slack_ns)
    };
    let mut seen = BTreeSet::new();
    let all = compare
        .iter()
        .chain(base)
        .filter(|path| seen.insert(key(path)));
    let mut deltas: Vec<PathSlackDelta> = all
        .map(|path| {
            let (base, compare) = (find(base, path), find(compare, path));
            let delta = delta(base, compare);
            PathSlackDelta {
                path_type: path.path_type.clone(),
                startpoint: path.startpoint.clone(),
                endpoint: path.endpoint.clone(),
                corner: path.corner.clone(),
                base_slack_ns: base,
                compare_slack_ns: compare,
                delta_slack_ns: delta,
                status: path_status(base, compare, delta, band(&path.path_type)).into(),
            }
        })
        .collect();
    // What gets worse comes first, the worst of it at the top.
    let order = |status: &str| {
        const ORDER: [&str; 8] = [
            "new_violation",
            "regressed",
            "added",
            "within_noise",
            "unchanged",
            "improved",
            "fixed_violation",
            "removed",
        ];
        ORDER.iter().position(|s| *s == status)
    };
    let amount = |path: &PathSlackDelta| {
        let slack = path.compare_slack_ns.or(path.base_slack_ns);
        path.delta_slack_ns.or(slack).unwrap_or_default()
    };
    deltas.sort_by(|a, b| {
        let by_status = order(&a.status).cmp(&order(&b.status));
        by_status.then(amount(a).partial_cmp(&amount(b)).unwrap_or(Ordering::Equal))
    });
    deltas
}

fn path_status(
    base: Option<f64>,
    compare: Option<f64>,
    delta: Option<f64>,
    band: Option<f64>,
) -> &'static str {
    match (base, compare) {
        (None, _) => "added",
        (_, None) => "removed",
        (Some(base), Some(compare)) if base >= 0.0 && compare < 0.0 => "new_violation",
        (Some(base), Some(compare)) if base < 0.0 && compare >= 0.0 => "fixed_violation",
        _ => match verdict(delta, MORE, band) {
            Some(DeltaVerdict::WithinNoise) => "within_noise",
            Some(DeltaVerdict::Improved) => "improved",
            Some(DeltaVerdict::Regressed) => "regressed",
            _ => "unchanged",
        },
    }
}

fn analog(base: &RunRecord, compare: &RunRecord) -> Vec<AnalogCornerDelta> {
    type Value = fn(&AnalogCornerMetrics) -> Option<f64>;
    const BUILT_IN: [(&str, &str, &str, Option<bool>, Value); 7] = [
        ("dc_gain_db", "DC gain", "dB", MORE, |m| m.dc_gain_db),
        ("ugbw_hz", "Unity-gain bandwidth", "Hz", MORE, |m| m.ugbw_hz),
        ("phase_margin_deg", "Phase margin", "°", MORE, |m| {
            m.phase_margin_deg
        }),
        ("gain_margin_db", "Gain margin", "dB", MORE, |m| {
            m.gain_margin_db
        }),
        ("power_mw", "Power", "mW", LESS, |m| m.power_mw),
        (
            "integrated_noise_uvrms",
            "Integrated noise",
            "µVrms",
            LESS,
            |m| m.integrated_noise_uvrms,
        ),
        (
            "non_sat_mosfets",
            "MOSFETs out of saturation",
            "",
            LESS,
            |m| m.non_sat_mosfets.map(f64::from),
        ),
    ];

    let limits = [settings::limits(base), settings::limits(compare)];
    let (base, compare) = (
        &base.metrics.analog_corners,
        &compare.metrics.analog_corners,
    );
    let corners = names(base, compare, |corner| &corner.corner_name);
    let deltas = corners.map(|(name, base, compare)| {
        let built_in = BUILT_IN
            .iter()
            .filter_map(|(key, label, unit, higher_is_better, value)| {
                let values = [base.and_then(value), compare.and_then(value)];
                metric((key, label, unit), *higher_is_better, values, None)
            });
        let mut metrics: Vec<MetricDelta> = built_in.collect();
        let custom = [base, compare].into_iter().flatten();
        let custom: BTreeSet<&String> = custom.flat_map(|c| c.custom_specs.keys()).collect();
        for key in custom {
            if metrics.iter().any(|metric| metric.key == *key) {
                continue;
            }
            let value = |corner: Option<&AnalogCornerMetrics>| {
                corner.and_then(|c| c.custom_specs.get(key).copied())
            };
            metrics.extend(custom_metric(key, &limits, [value(base), value(compare)]));
        }
        AnalogCornerDelta {
            corner_name: name.into(),
            base_passed: base.map(|c| c.passed),
            compare_passed: compare.map(|c| c.passed),
            metrics,
        }
    });
    deltas.collect()
}

/// A quantity that the project measures itself. Nothing but a limit tells which direction is better.
fn custom_metric(
    key: &str,
    limits: &[settings::Limits; 2],
    values: [Option<f64>; 2],
) -> Option<MetricDelta> {
    let mut directions = limits
        .iter()
        .filter_map(|limits| limits.get(&key.to_ascii_lowercase()));
    let higher_is_better = directions.next().copied();
    let higher_is_better = higher_is_better.filter(|first| directions.all(|next| next == first));
    let metric = metric((key, key, ""), higher_is_better, values, None)?;
    // These may be in seconds or amperes, where a small number is a large difference.
    let scale = values
        .into_iter()
        .flatten()
        .fold(0.0, |max: f64, v| max.max(v.abs()));
    let is_small = metric.delta.is_some_and(|d| d.abs() > EPSILON * scale);
    let verdict = match metric.verdict {
        DeltaVerdict::Unchanged if is_small => {
            let direction = metric.delta.map(f64::signum);
            self::verdict(direction, higher_is_better, None).unwrap_or(DeltaVerdict::Changed)
        }
        verdict => verdict,
    };
    Some(MetricDelta { verdict, ..metric })
}

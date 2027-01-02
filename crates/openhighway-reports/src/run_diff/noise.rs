//! How much the results of a design vary if nothing but the seeds of the tools change.

use openhighway_core::{DigitalMetrics, RunRecord, SeedNoiseEstimate};
use openhighway_workspace::{seedless_fingerprint_of, seeds};
use serde_json::Value;
use std::collections::BTreeMap;

use super::settings::Setup;
use super::{DIE_AREA, Field, MEASURED, POWER, WIRELENGTH, WNS};

/// Fewer runs say nothing about the noise.
const MIN_SAMPLES: usize = 3;
/// With fewer runs, the noise is only known roughly.
const GOOD_SAMPLES: usize = 5;

pub(super) struct Noise {
    estimate: SeedNoiseEstimate,
    /// By the key of the metric.
    bands: BTreeMap<&'static str, f64>,
    /// Whether the samples have the sources and settings of one of the compared runs.
    is_same_design: bool,
}

/// Runs that only differ in their seeds.
struct Group<'a> {
    setup: Setup,
    fingerprint: &'a str,
    samples: Vec<Sample<'a>>,
}

struct Sample<'a> {
    run: &'a RunRecord,
    metrics: &'a DigitalMetrics,
    seeds: BTreeMap<String, Value>,
}

impl Noise {
    /// None if there are too few runs to tell.
    pub(super) fn of(runs: &[RunRecord], base: &RunRecord, compare: &RunRecord) -> Option<Self> {
        let groups = groups(runs);
        let of = |run: &RunRecord| {
            let setup = Setup::of(run);
            let fingerprint = seedless_fingerprint_of(run)?;
            let is_own = |group: &&Group| group.fingerprint == fingerprint && group.setup == setup;
            groups.iter().find(is_own)
        };
        let own = [of(base), of(compare)].into_iter().flatten();
        // The first one counts if both are of the same size.
        if let Some(group) = own.rev().max_by_key(|group| group.samples.len()) {
            return Some(Self::from(group, true));
        }

        let is_comparable = base.backend_id == compare.backend_id && base.pdk == compare.pdk;
        let is_similar = |group: &&Group| {
            let Setup {
                backend_id,
                pdk,
                target_node_id,
                ..
            } = &group.setup;
            (backend_id, pdk) == (&base.backend_id, &base.pdk)
                && [base, compare]
                    .iter()
                    .any(|run| run.target_node_id == *target_node_id)
        };
        // The latest one counts.
        let similar = groups.iter().filter(|_| is_comparable).filter(is_similar);
        let latest =
            similar.max_by_key(|g| (g.samples.len(), g.samples.last().map(|s| s.run.started_at)));
        latest.map(|group| Self::from(group, false))
    }

    fn from(group: &Group, is_same_design: bool) -> Self {
        let bands: BTreeMap<_, _> = MEASURED
            .iter()
            .filter_map(|f| Some((f.key, band(&measured(group, f))?)))
            .collect();
        let band = |key: &str| bands.get(key).copied();
        Self {
            estimate: SeedNoiseEstimate {
                sample_count: group.samples.len(),
                run_ids: group.samples.iter().map(|s| s.run.run_id.clone()).collect(),
                wns_band_ns: band(WNS),
                area_band_um2: band(DIE_AREA),
                wirelength_band_um: band(WIRELENGTH),
                power_band_mw: band(POWER),
                method: Some("student_t_95".into()),
                confidence_pct: Some(95.0),
            },
            bands,
            is_same_design,
        }
    }

    pub(super) fn band(&self, key: &str) -> Option<f64> {
        self.bands.get(key).copied()
    }

    pub(super) fn warnings(&self) -> Vec<String> {
        let count = self.estimate.sample_count;
        let is_other = !self.is_same_design;
        let other = is_other.then(|| {
            format!(
                "The noise was estimated from {count} other runs of this project with the same PDK and backend, because there are not enough runs of the compared designs that only differ in their seeds"
            )
        });
        let few = (count < GOOD_SAMPLES).then(|| {
            format!(
                "Only {count} runs that differ in nothing but their seeds are known, so the 95% interval for the noise is wide and real changes may be within it. Run {GOOD_SAMPLES} or more seeds for a narrower one"
            )
        });
        other.into_iter().chain(few).collect()
    }

    pub(super) fn into_estimate(self) -> SeedNoiseEstimate {
        self.estimate
    }
}

/// All groups that are large enough.
fn groups(runs: &[RunRecord]) -> Vec<Group<'_>> {
    let mut groups: Vec<Group> = Vec::new();
    for run in runs.iter().filter(|run| run.succeeded) {
        let (Some(metrics), Some(config), Some(fingerprint)) = (
            &run.metrics.digital,
            &run.config_snapshot,
            seedless_fingerprint_of(run),
        ) else {
            continue;
        };
        let setup = Setup::of(run);
        let is_own = |group: &&mut Group| group.fingerprint == fingerprint && group.setup == setup;
        let group = match groups.iter_mut().find(is_own) {
            Some(group) => group,
            None => groups.push_mut(Group {
                setup,
                fingerprint,
                samples: vec![],
            }),
        };
        let sample = Sample {
            run,
            metrics,
            seeds: seeds(config),
        };
        // The tools are deterministic, so running the same again says nothing new.
        if !group
            .samples
            .iter()
            .any(|other| is_repeated(other, &sample))
        {
            group.samples.push(sample);
        }
    }
    groups.retain(|group| group.samples.len() >= MIN_SAMPLES);
    groups
}

/// Whether two runs have the same result and may have the same seeds: one that is left out has a default, which the
/// other run may name.
fn is_repeated(a: &Sample, b: &Sample) -> bool {
    let is_same = |field: &Field| (field.value)(a.metrics) == (field.value)(b.metrics);
    let mut seeds = a.seeds.iter();
    seeds.all(|(key, seed)| b.seeds.get(key).is_none_or(|other| other == seed))
        && MEASURED.iter().all(is_same)
}

fn measured(group: &Group, field: &Field) -> Vec<f64> {
    let samples = group.samples.iter();
    let values = samples.filter_map(|sample| (field.value)(sample.metrics));
    values.filter(|value| value.is_finite()).collect()
}

/// How far two runs are apart at most in 95 of 100 cases if they only differ in their seeds: the prediction interval of
/// Student's t-distribution for the difference of two runs, but never less than what the samples differ. None if there
/// are too few of them.
fn band(values: &[f64]) -> Option<f64> {
    if values.len() < MIN_SAMPLES {
        return None;
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let range = super::difference(min, max);
    // Seeds do not change this at all.
    if range == 0.0 {
        return Some(0.0);
    }
    let count = values.len() as f64;
    let mean = values.iter().sum::<f64>() / count;
    let squares: f64 = values.iter().map(|value| (value - mean).powi(2)).sum();
    let deviation = (squares / (count - 1.0)).sqrt();
    let interval = t_975(values.len() - 1) * std::f64::consts::SQRT_2 * deviation;
    Some(range.max(interval))
}

/// The two-sided critical value of Student's t-distribution for 95 %.
fn t_975(degrees_of_freedom: usize) -> f64 {
    const TABLE: [f64; 30] = [
        12.706205, 4.302653, 3.182446, 2.776445, 2.570582, 2.446912, 2.364624, 2.306004, 2.262157,
        2.228139, 2.200985, 2.178813, 2.160369, 2.144787, 2.131450, 2.119905, 2.109816, 2.100922,
        2.093024, 2.085963, 2.079614, 2.073873, 2.068658, 2.063899, 2.059539, 2.055529, 2.051831,
        2.048407, 2.045230, 2.042272,
    ];
    /// That of the normal distribution, which it comes close to.
    const Z: f64 = 1.959964;
    let in_table = degrees_of_freedom.checked_sub(1);
    match in_table.and_then(|index| TABLE.get(index)) {
        Some(value) => *value,
        // The next term of the series avoids a step after the table. It is below 0.08.
        None => Z + (Z.powi(3) + Z) / (4.0 * degrees_of_freedom as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critical_values_are_those_of_the_literature() {
        for (degrees_of_freedom, expected) in [
            (1, 12.706),
            (2, 4.303),
            (3, 3.182),
            (4, 2.776),
            (10, 2.228),
            (29, 2.045),
            (30, 2.042),
            (40, 2.021),
            (120, 1.980),
            (100_000, 1.960),
        ] {
            let value = t_975(degrees_of_freedom);
            assert!(
                (value - expected).abs() < 2e-3,
                "{degrees_of_freedom}: {value}"
            );
        }
        assert!((1..200).all(|df| t_975(df) > t_975(df + 1)));
    }

    #[test]
    fn bands_are_prediction_intervals() {
        let is_about = |values: &[f64], expected: f64| {
            let band = band(values).unwrap();
            assert!((band - expected).abs() < 1e-6, "{values:?}: {band}");
        };
        // The deviation is 0.1, and t is 4.302653.
        is_about(&[-0.1, -0.2, -0.3], 0.608487);
        is_about(&[1.0, 2.0, 3.0, 4.0, 5.0], 2.776445 * 5f64.sqrt());
        // Seeds do not change everything.
        assert_eq!(band(&[2500.0; 3]), Some(0.0));
        assert_eq!(band(&[0.1, 0.2]), None);
        // One run far off among many: the interval alone would be less than what was seen.
        let mut values = vec![0.0; 40];
        values.push(1.0);
        assert_eq!(band(&values), Some(1.0));
    }

    /// Half of the range, which was the band before, called more than half of these pairs a change.
    #[test]
    fn other_seeds_are_rarely_outside() {
        // Always the same numbers between 0 and 1.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut uniform = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut normal = || {
            let (radius, angle) = ((-2.0 * (1.0 - uniform()).ln()).sqrt(), uniform());
            radius * (std::f64::consts::TAU * angle).cos()
        };
        const ROUNDS: usize = 20_000;
        for count in [3, 4, 5, 10] {
            let outside = (0..ROUNDS).filter(|_| {
                let samples: Vec<f64> = (0..count).map(|_| normal()).collect();
                (normal() - normal()).abs() > band(&samples).unwrap()
            });
            let share = outside.count() as f64 / ROUNDS as f64;
            assert!((0.03..0.06).contains(&share), "{count} runs: {share}");
        }
    }
}

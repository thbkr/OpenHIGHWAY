//! How much the results of a design vary if nothing but the seeds of the tools change.

use openhighway_core::{DigitalMetrics, RunRecord, SeedNoiseEstimate};
use openhighway_workspace::{seedless_fingerprint_of, seeds};
use serde_json::Value;
use std::collections::BTreeMap;

use super::settings::Setup;
use super::{DIE_AREA, Field, MEASURED, POWER, WIRELENGTH, WNS};

/// Fewer runs say nothing about the noise.
const MIN_SAMPLES: usize = 3;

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
            .filter_map(|f| Some((f.key, band(group, f)?)))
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
                method: None,
                confidence_pct: None,
            },
            bands,
            is_same_design,
        }
    }

    pub(super) fn band(&self, key: &str) -> Option<f64> {
        self.bands.get(key).copied()
    }

    pub(super) fn warning(&self) -> Option<String> {
        (!self.is_same_design).then(|| {
            format!(
                "The noise was estimated from {} other runs of this project with the same PDK and backend, because there are not enough runs of the compared designs that only differ in their seeds",
                self.estimate.sample_count
            )
        })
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

/// Half of the range of a metric.
fn band(group: &Group, field: &Field) -> Option<f64> {
    let values = group
        .samples
        .iter()
        .filter_map(|s| (field.value)(s.metrics));
    let values: Vec<f64> = values.filter(|v| v.is_finite()).collect();
    if values.len() < MIN_SAMPLES {
        return None;
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some(super::difference(min, max) / 2.0)
}

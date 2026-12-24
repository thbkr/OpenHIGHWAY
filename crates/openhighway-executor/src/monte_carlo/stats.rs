//! Distribution of the quantities that the trials of a Monte Carlo analysis measure.

use openhighway_core::{MonteCarloHistogramBin, MonteCarloSpecStats, MonteCarloTrial};
use std::collections::BTreeMap;

use crate::SpecLimits;

const MIN_BINS: usize = 10;
const MAX_BINS: usize = 16;

impl SpecLimits {
    fn is_met(&self, value: f64) -> bool {
        self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)
    }

    /// Distance to the closest limit, negative if it is violated.
    fn margin(&self, value: f64) -> Option<f64> {
        let margins = [
            self.min.map(|min| value - min),
            self.max.map(|max| max - value),
        ];
        margins.into_iter().flatten().min_by(f64::total_cmp)
    }
}

/// Statistics of every quantity over all trials that succeeded, ordered by name. Quantities with a
/// specification come first.
pub(super) fn statistics(
    trials: &[MonteCarloTrial],
    specs: &BTreeMap<String, SpecLimits>,
    unit: impl Fn(&str) -> Option<String>,
) -> Vec<MonteCarloSpecStats> {
    let mut samples: BTreeMap<&str, Vec<(u32, f64)>> = BTreeMap::new();
    for trial in trials.iter().filter(|trial| trial.succeeded) {
        for (name, value) in &trial.measurements {
            if value.is_finite() {
                samples.entry(name).or_default().push((trial.index, *value));
            }
        }
    }
    let mut stats: Vec<MonteCarloSpecStats> = samples
        .into_iter()
        .map(|(name, samples)| {
            let limits = specs.get(name).copied().unwrap_or_default();
            describe(name, unit(name), &samples, limits)
        })
        .collect();
    stats.sort_by_key(|stats| !specs.contains_key(&stats.name));
    stats
}

/// `samples` are the indices of trials and their values, at least one.
fn describe(
    name: &str,
    unit: Option<String>,
    samples: &[(u32, f64)],
    limits: SpecLimits,
) -> MonteCarloSpecStats {
    let mut sorted: Vec<f64> = samples.iter().map(|(_, value)| *value).collect();
    sorted.sort_by(f64::total_cmp);
    let (min, max) = (sorted[0], sorted[sorted.len() - 1]);
    let count = sorted.len() as f64;
    // Rounding must not make equal values differ.
    let (mean, std_dev) = if min == max {
        (min, 0.0)
    } else {
        let mean = sorted.iter().sum::<f64>() / count;
        let squares = sorted.iter().map(|value| (value - mean).powi(2));
        (mean, (squares.sum::<f64>() / (count - 1.0)).sqrt())
    };
    let passed = sorted.iter().filter(|value| limits.is_met(**value)).count();
    // The one that violates the specification most, or that comes closest to it. Without one, that is
    // furthest from the others.
    let distance = |value: f64| limits.margin(value).unwrap_or(-(value - mean).abs());
    let worst = samples
        .iter()
        .min_by(|(_, a), (_, b)| distance(*a).total_cmp(&distance(*b)));
    MonteCarloSpecStats {
        name: name.into(),
        unit,
        sample_count: sorted.len() as u32,
        mean,
        std_dev,
        min,
        max,
        p05: percentile(&sorted, 0.05),
        median: percentile(&sorted, 0.5),
        p95: percentile(&sorted, 0.95),
        sigma3_low: mean - 3.0 * std_dev,
        sigma3_high: mean + 3.0 * std_dev,
        limit_min: limits.min,
        limit_max: limits.max,
        passed_count: passed as u32,
        yield_pct: 100.0 * passed as f64 / count,
        worst_trial_index: worst.map(|(index, _)| *index),
        bins: histogram(&sorted, limits),
    }
}

/// On the line between the two closest samples.
fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let position = fraction * (sorted.len() - 1) as f64;
    let below = sorted[position.floor() as usize];
    let above = sorted[position.ceil() as usize];
    below + (above - below) * position.fract()
}

fn histogram(sorted: &[f64], limits: SpecLimits) -> Vec<MonteCarloHistogramBin> {
    let (mut low, mut high) = (sorted[0], sorted[sorted.len() - 1]);
    if low == high {
        // Bins without a width cannot be drawn.
        let margin = if low == 0.0 { 1.0 } else { low.abs() * 1e-3 };
        (low, high) = (low - margin, high + margin);
    }
    let count = (sorted.len() as f64).sqrt().ceil() as usize;
    let count = count.clamp(MIN_BINS, MAX_BINS);
    let edge = |i: usize| match i {
        // Exactly, whatever the rounding.
        i if i == count => high,
        i => low + (high - low) * i as f64 / count as f64,
    };
    let mut bins: Vec<MonteCarloHistogramBin> = (0..count)
        .map(|i| MonteCarloHistogramBin {
            low: edge(i),
            high: edge(i + 1),
            count: 0,
            pass_count: 0,
        })
        .collect();
    for value in sorted {
        // The last bin includes its upper end.
        let bin = bins.iter().position(|bin| *value < bin.high);
        let bin = &mut bins[bin.unwrap_or(count - 1)];
        bin.count += 1;
        bin.pass_count += u32::from(limits.is_met(*value));
    }
    bins
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trials(values: &[f64]) -> Vec<MonteCarloTrial> {
        let trial = |(index, value): (u32, &f64)| MonteCarloTrial {
            index,
            seed: 0,
            succeeded: true,
            passed: true,
            error: None,
            measurements: BTreeMap::from([("x".into(), *value)]),
            raw_paths: vec![],
        };
        (1..).zip(values).map(trial).collect()
    }

    fn stats(values: &[f64], min: Option<f64>, max: Option<f64>) -> MonteCarloSpecStats {
        let specs = BTreeMap::from([("x".into(), SpecLimits { min, max })]);
        let mut all = statistics(&trials(values), &specs, |_| Some("V".into()));
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    #[test]
    fn moments_percentiles_and_yield() {
        let s = stats(&[4.0, 1.0, 3.0, 2.0, 5.0], Some(1.5), Some(4.5));
        assert_eq!((s.sample_count, s.mean, s.median), (5, 3.0, 3.0));
        assert!((s.std_dev - 2.5f64.sqrt()).abs() < 1e-12);
        assert!((s.sigma3_high - (3.0 + 3.0 * 2.5f64.sqrt())).abs() < 1e-12);
        assert_eq!((s.min, s.max), (1.0, 5.0));
        assert!((s.p05 - 1.2).abs() < 1e-12 && (s.p95 - 4.8).abs() < 1e-12);
        assert_eq!((s.passed_count, s.yield_pct), (3, 60.0));
        assert_eq!((s.limit_min, s.limit_max), (Some(1.5), Some(4.5)));
        assert_eq!(s.unit.as_deref(), Some("V"));
    }

    #[test]
    fn the_worst_trial_is_the_one_closest_to_or_beyond_a_limit() {
        assert_eq!(
            stats(&[5.0, 2.0, 1.0], Some(3.0), None).worst_trial_index,
            Some(3)
        );
        assert_eq!(
            stats(&[5.0, 9.0, 4.0], Some(3.0), None).worst_trial_index,
            Some(3)
        );
        assert_eq!(
            stats(&[5.0, 9.0, 4.0], None, Some(10.0)).worst_trial_index,
            Some(2)
        );
        // Without a limit, the one that stands out.
        assert_eq!(
            stats(&[5.0, 5.1, 1.0], None, None).worst_trial_index,
            Some(3)
        );
    }

    #[test]
    fn histograms_cover_all_samples() {
        for count in [2, 30, 150, 1000] {
            let values: Vec<f64> = (0..count).map(|i| (f64::from(i) * 0.7).sin()).collect();
            let s = stats(&values, Some(0.0), None);
            assert!((10..=16).contains(&s.bins.len()), "{count}");
            assert_eq!((s.bins[0].low, s.bins.last().unwrap().high), (s.min, s.max));
            assert_eq!(s.bins.iter().map(|b| b.count).sum::<u32>(), s.sample_count);
            assert_eq!(
                s.bins.iter().map(|b| b.pass_count).sum::<u32>(),
                s.passed_count
            );
            for pair in s.bins.windows(2) {
                assert_eq!(pair[0].high, pair[1].low);
            }
        }
    }

    #[test]
    fn equal_values_have_no_deviation() {
        for value in [0.1, 0.0, -3e-9] {
            let s = stats(&[value; 7], None, None);
            assert_eq!((s.std_dev, s.mean, s.sigma3_low), (0.0, value, value));
            assert!(s.bins.iter().all(|bin| bin.low < bin.high));
            assert_eq!(s.bins.iter().map(|b| b.count).sum::<u32>(), 7);
        }
        // A single sample has none either.
        assert_eq!(stats(&[1.0], None, None).std_dev, 0.0);
    }

    #[test]
    fn failed_trials_and_missing_values_do_not_count() {
        let mut trials = trials(&[1.0, 2.0, f64::NAN, 9.0]);
        trials[3].succeeded = false;
        trials[0].measurements.insert("a".into(), 1.0);
        let specs = BTreeMap::from([("x".into(), SpecLimits::default())]);
        let stats = statistics(&trials, &specs, |_| None);
        // What has a specification goes first.
        let counts = stats.iter().map(|s| (s.name.as_str(), s.sample_count));
        assert_eq!(counts.collect::<Vec<_>>(), [("x", 2), ("a", 1)]);
    }
}

//! Default Pareto frontier of a sweep.

use openhighway_core::{RunMetrics, SweepPoint, SweepPointStatus};

/// Values of the objectives, all of them to be maximized. Unknown ones are the worst.
type Objectives = [f64; 3];

/// Marks the points that no other point beats: at least as good in everything, and better in
/// something. Only succeeded points that measured any objective take part.
pub(crate) fn mark_pareto(points: &mut [SweepPoint]) {
    let objectives: Vec<Option<Objectives>> = points
        .iter()
        .map(|point| match (&point.status, &point.metrics) {
            (SweepPointStatus::Succeeded, Some(metrics)) => objectives(metrics),
            _ => None,
        })
        .collect();
    for (point, own) in points.iter_mut().zip(&objectives) {
        point.is_pareto = own.is_some_and(|own| {
            let mut others = objectives.iter().flatten();
            !others.any(|other| dominates(other, &own))
        });
    }
}

fn dominates(a: &Objectives, b: &Objectives) -> bool {
    let mut pairs = a.iter().zip(b);
    pairs.clone().all(|(a, b)| a >= b) && pairs.any(|(a, b)| a > b)
}

fn objectives(metrics: &RunMetrics) -> Option<Objectives> {
    let known = |v: Option<f64>| v.filter(|v| v.is_finite());
    let most = |v: Option<f64>| known(v).unwrap_or(f64::NEG_INFINITY);
    let least = |v: Option<f64>| known(v).map_or(f64::NEG_INFINITY, |v| -v);
    let objectives = if let Some(digital) = &metrics.digital {
        if digital.drc_violations.is_some_and(|n| n > 0) {
            return None;
        }
        [
            most(digital.fmax_mhz),
            least(digital.die_area_um2),
            least(digital.total_power_mw),
        ]
    } else {
        // The worst corner counts. A corner without a result is one that failed to give it.
        let corners = || metrics.analog_corners.iter();
        let gain = corners().map(|c| most(c.dc_gain_db)).reduce(f64::min);
        let power = corners().map(|c| least(c.power_mw)).reduce(f64::min);
        [most(gain), most(power), f64::NEG_INFINITY]
    };
    objectives
        .iter()
        .any(|v| v.is_finite())
        .then_some(objectives)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::{AnalogCornerMetrics, DigitalMetrics};
    use std::collections::BTreeMap;

    fn frontier(metrics: Vec<RunMetrics>) -> Vec<usize> {
        let point = |(index, metrics)| SweepPoint {
            index,
            label: String::new(),
            overrides: BTreeMap::new(),
            status: SweepPointStatus::Succeeded,
            run_id: None,
            metrics: Some(metrics),
            duration_ms: None,
            error: None,
            is_pareto: false,
        };
        let mut points: Vec<_> = metrics.into_iter().enumerate().map(point).collect();
        // Would be the best one.
        points.push(SweepPoint {
            status: SweepPointStatus::Failed,
            ..point((points.len(), digital(1e6, 0.0, Some(0.0), None)))
        });
        mark_pareto(&mut points);
        let marked = points.iter().filter(|p| p.is_pareto);
        marked.map(|p| p.index).collect()
    }

    fn digital(fmax: f64, area: f64, power: Option<f64>, drc: Option<u64>) -> RunMetrics {
        RunMetrics {
            digital: Some(DigitalMetrics {
                fmax_mhz: Some(fmax),
                die_area_um2: Some(area),
                total_power_mw: power,
                drc_violations: drc,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn analog(corners: &[(Option<f64>, f64)]) -> RunMetrics {
        let corner = |(gain, power): &(Option<f64>, f64)| AnalogCornerMetrics {
            dc_gain_db: *gain,
            power_mw: Some(*power),
            ..Default::default()
        };
        RunMetrics {
            analog_corners: corners.iter().map(corner).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn digital_points() {
        let points = vec![
            digital(100.0, 50.0, Some(1.0), Some(0)),
            // Slower, but smaller.
            digital(90.0, 40.0, Some(1.0), None),
            // Worse than the first one.
            digital(100.0, 50.0, Some(1.1), Some(0)),
            digital(200.0, 10.0, Some(0.1), Some(3)),
            // Same as the first one.
            digital(100.0, 50.0, Some(1.0), Some(0)),
            // Unknown power.
            digital(100.0, 50.0, None, Some(0)),
            digital(120.0, 60.0, None, Some(0)),
            RunMetrics::default(),
        ];
        assert_eq!(frontier(points), [0, 1, 4, 6]);
        assert!(frontier(vec![digital(f64::NAN, f64::NAN, None, None)]).is_empty());
    }

    #[test]
    fn analog_points_count_by_their_worst_corner() {
        let points = vec![
            analog(&[(Some(60.0), 1.0), (Some(40.0), 1.2)]),
            analog(&[(Some(50.0), 1.0), (Some(50.0), 1.1)]),
            analog(&[(Some(80.0), 1.0), (None, 1.1)]),
            analog(&[(Some(30.0), 0.5)]),
        ];
        assert_eq!(frontier(points), [1, 3]);
    }
}

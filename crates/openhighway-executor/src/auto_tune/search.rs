//! Decides which settings the auto-tuner tries next. Everything follows from the trials so far, so the
//! same measurements always lead to the same decisions.

use openhighway_core::{AutoTuneObjective, DigitalMetrics};
use std::cmp::Ordering;

/// Added to a longer clock period, since every run of the tools gives a slightly different result.
const CLOCK_MARGIN: f64 = 0.02;
/// How much shorter the clock period gets if the last one was just met.
const TIGHTER: f64 = 0.9;
/// Settings do not matter if so many trials in a row fail.
const MAX_FAILURES: usize = 3;
const ENOUGH_ROOM: &str = ", which leaves enough room for the power grid of such a small design";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Clock,
    Utilization,
    Other,
}

#[derive(Debug, Clone)]
pub(super) struct Knob {
    pub(super) label: String,
    pub(super) unit: String,
    pub(super) role: Role,
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) step: f64,
    /// The value in the project.
    pub(super) start: f64,
    /// For the utilization of a small design: the value that leaves enough room for its power grid.
    pub(super) roomy: Option<f64>,
}

impl Knob {
    /// The multiple of the step that `round` gives, within the limits.
    fn on_grid(&self, value: f64, round: fn(f64) -> f64) -> f64 {
        // Without this, 0.3 / 0.1 would be rounded up to 4 steps.
        let steps = (value / self.step * 1e6).round() / 1e6;
        let value = (round(steps) * self.step * 1e6).round() / 1e6;
        value.clamp(self.min, self.max)
    }

    pub(super) fn is_same(&self, a: f64, b: f64) -> bool {
        (a - b).abs() < self.step * 0.01
    }

    /// Whether the limits allow the value that a small design needs.
    fn has_room(&self) -> bool {
        self.roomy.is_none_or(|roomy| roomy >= self.min)
    }

    fn text(&self, value: f64) -> String {
        let value = (value * 1e6).round() / 1e6;
        match self.unit.as_str() {
            "" => value.to_string(),
            unit => format!("{value} {unit}"),
        }
    }

    /// Like "raise Core Utilization from 40 % to 45 %".
    fn change(&self, from: f64, to: f64) -> String {
        let verb = match (self.role, to > from) {
            (Role::Clock, true) => "relax",
            (Role::Clock, false) => "tighten",
            (_, true) => "raise",
            (_, false) => "lower",
        };
        let (from, to) = (self.text(from), self.text(to));
        format!("{verb} {} from {from} to {to}", self.label)
    }
}

/// A value for every knob.
pub(super) type Point = Vec<f64>;

#[derive(Debug, Clone)]
pub(super) enum Ended {
    Measured(DigitalMetrics),
    /// The node that failed, and whether it is one of the first. None if nothing could run at all.
    Failed(Option<(String, bool)>),
}

#[derive(Debug, Clone)]
struct Trial {
    point: Point,
    ended: Ended,
}

#[derive(Debug, PartialEq)]
pub(super) enum Next {
    Try {
        point: Point,
        rationale: String,
    },
    /// There is nothing better.
    Converged,
    /// No settings could be found that meet the constraints.
    GiveUp,
}

/// What a trial is worth.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Verdict {
    /// Above zero if the constraints are met, where the baseline has 1. Otherwise below zero, and the
    /// further the more they are missed.
    pub(super) score: Option<f64>,
    pub(super) constraints_met: bool,
    /// What the tools did not report although it is needed.
    pub(super) missing: Option<&'static str>,
}

#[derive(Debug)]
pub(super) struct Search {
    pub(super) objective: AutoTuneObjective,
    pub(super) knobs: Vec<Knob>,
    pub(super) needs_timing: bool,
    pub(super) needs_drc: bool,
    /// Whether the flow ends before its last stage, and may never look for DRC violations.
    pub(super) is_partial: bool,
    /// Whether minimum power may come from a slower clock than necessary.
    pub(super) may_slow_down: bool,
    trials: Vec<Trial>,
}

impl Search {
    pub(super) fn new(
        objective: AutoTuneObjective,
        knobs: Vec<Knob>,
        [needs_timing, needs_drc]: [bool; 2],
        is_partial: bool,
        may_slow_down: bool,
    ) -> Self {
        use AutoTuneObjective::{CloseTiming, MaxFmax};
        Self {
            objective,
            knobs,
            // Without it, these would have no meaning.
            needs_timing: needs_timing || [CloseTiming, MaxFmax].contains(&objective),
            needs_drc,
            is_partial,
            may_slow_down,
            trials: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, point: Point, ended: Ended) -> Verdict {
        self.trials.push(Trial { point, ended });
        self.verdict(self.trials.len() - 1)
    }

    fn knob(&self, role: Role) -> Option<usize> {
        self.knobs.iter().position(|knob| knob.role == role)
    }

    fn metrics(&self, index: usize) -> Option<&DigitalMetrics> {
        match &self.trials[index].ended {
            Ended::Measured(metrics) => Some(metrics),
            Ended::Failed(_) => None,
        }
    }

    /// The clock period of a trial, or 1 if it is not known, for ratios.
    fn period(&self, index: usize) -> f64 {
        let clock = self.knob(Role::Clock);
        clock.map_or(1.0, |clock| self.trials[index].point[clock])
    }

    pub(super) fn verdict(&self, index: usize) -> Verdict {
        let Some(metrics) = self.metrics(index) else {
            return Verdict::default();
        };
        let missing = |what| Verdict {
            missing: Some(what),
            ..Verdict::default()
        };
        let period = self.period(index);
        let mut penalty = 0.0;
        if self.needs_timing {
            let Some(setup) = metrics.wns_ns else {
                return missing("setup slack");
            };
            let hold = metrics.hold_wns_ns.unwrap_or(0.0);
            penalty += (-setup).max(0.0) / period + (-hold).max(0.0) / period;
        }
        if self.needs_drc {
            match metrics.drc_violations {
                Some(count) => penalty += (1.0 + count as f64).log10(),
                None if self.is_partial => {}
                None => return missing("number of DRC violations"),
            }
        }
        if penalty > 0.0 {
            return Verdict {
                score: Some(-penalty),
                ..Verdict::default()
            };
        }
        // The first trial with results, which is the baseline unless that failed.
        let first = (0..=index).find(|i| self.metrics(*i).is_some());
        let first = first.unwrap_or(index);
        let ratio = |value: fn(&DigitalMetrics) -> Option<f64>| {
            let value = |index| self.metrics(index).and_then(value).filter(|v| *v > 0.0);
            Some(value(first)? / value(index)?)
        };
        let clock = self.period(first) / period;
        let area = ratio(|metrics| metrics.die_area_um2);
        let power = ratio(|metrics| metrics.total_power_mw);
        let score = match self.objective {
            AutoTuneObjective::CloseTiming => {
                Some(1.0 + metrics.wns_ns.unwrap_or(0.0).max(0.0) / period)
            }
            AutoTuneObjective::MaxFmax => Some(clock),
            AutoTuneObjective::MinArea if area.is_none() => return missing("die area"),
            AutoTuneObjective::MinArea => area,
            AutoTuneObjective::MinPower if power.is_none() => return missing("total power"),
            AutoTuneObjective::MinPower => power,
            AutoTuneObjective::BalancedPpa => match (area, power) {
                (Some(area), Some(power)) => Some((clock * area * power).cbrt()),
                (None, _) => return missing("die area"),
                (_, None) => return missing("total power"),
            },
            AutoTuneObjective::MeetSpecs
            | AutoTuneObjective::MaxGain
            | AutoTuneObjective::MaxBandwidth => None,
        };
        Verdict {
            score,
            constraints_met: true,
            missing: None,
        }
    }

    /// The best trial that meets the constraints.
    pub(super) fn best(&self) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for index in 0..self.trials.len() {
            let verdict = self.verdict(index);
            if let Some(score) = verdict.score.filter(|_| verdict.constraints_met)
                && best.is_none_or(|(_, best)| score > best)
            {
                best = Some((index, score));
            }
        }
        best.map(|(index, _)| index)
    }

    /// What to tell if a trial has failed that had as much space as the limits allow.
    pub(super) fn advice(&self, point: &Point) -> Option<String> {
        let index = self.knob(Role::Utilization)?;
        let knob = &self.knobs[index];
        let roomy = knob.roomy.filter(|_| !knob.has_room())?;
        (point[index] <= knob.min).then(|| {
            format!(
                "The power grid of such a small design needs a {} of about {}, but {} is the lower limit",
                knob.label,
                knob.text(roomy),
                knob.text(knob.min)
            )
        })
    }

    fn is_visited(&self, point: &Point) -> bool {
        let is_same = |trial: &Trial| {
            let values = trial.point.iter().zip(point).zip(&self.knobs);
            values
                .into_iter()
                .all(|((a, b), knob)| knob.is_same(*a, *b))
        };
        self.trials.iter().any(is_same)
    }

    pub(super) fn next(&self) -> Next {
        let Some(last) = self.trials.last() else {
            let mut rationale = String::from("Baseline configuration");
            // The project does not say, so there is no need to see that the default fails.
            if let Some(knob) = self.knobs.iter().find(|k| k.roomy == Some(k.start)) {
                let value = knob.text(knob.start);
                rationale += &format!(" with {} at {value}{ENOUGH_ROOM}", knob.label);
            }
            return Next::Try {
                point: self.knobs.iter().map(|knob| knob.start).collect(),
                rationale,
            };
        };
        // Something else is wrong, such as a missing tool.
        if matches!(last.ended, Ended::Failed(None)) {
            return Next::GiveUp;
        }
        let next = match (self.best(), self.objective) {
            (None, _) => return self.repair().unwrap_or(Next::GiveUp),
            (Some(_), AutoTuneObjective::CloseTiming) => None,
            (Some(best), AutoTuneObjective::MaxFmax) => self.tighten(best),
            (Some(_), AutoTuneObjective::MinArea) => self.shrink(),
            (Some(best), _) => self.explore(best),
        };
        next.unwrap_or(Next::Converged)
    }

    /// Changes one knob of a point. None if that was tried before, or changes nothing.
    fn with(&self, point: &Point, index: usize, value: f64) -> Option<Point> {
        let mut changed = self.within_limits(point);
        changed[index] = value;
        (!self.is_visited(&changed)).then_some(changed)
    }

    /// The baseline may be outside of the limits, but nothing else.
    fn within_limits(&self, point: &Point) -> Point {
        let values = point.iter().zip(&self.knobs);
        values
            .map(|(value, knob)| value.clamp(knob.min, knob.max))
            .collect()
    }

    /// Tries to meet the constraints, starting from the last trial.
    fn repair(&self) -> Option<Next> {
        let index = self.trials.len() - 1;
        let last = &self.trials[index];
        let (clock, utilization) = (self.knob(Role::Clock), self.knob(Role::Utilization));
        // Knobs with their new values, and what for.
        let mut changes: Vec<(usize, f64, &str)> = Vec::new();
        let mut problems = Vec::new();
        let lower = |share: f64| {
            let index = utilization?;
            let (knob, value) = (&self.knobs[index], last.point[index]);
            let target = (value * (1.0 - share)).min(value - knob.step);
            Some((index, knob.on_grid(target, f64::floor), " for more space"))
        };
        // Small steps would fail several times.
        let make_room = || {
            let index = utilization?;
            let (knob, value) = (&self.knobs[index], last.point[index]);
            let roomy = knob.on_grid(knob.roomy?, f64::floor);
            let reason = match knob.has_room() {
                true => ENOUGH_ROOM,
                false => " for more space",
            };
            (roomy < value).then_some((index, roomy, reason))
        };
        let relax = |by: f64, reason: &'static str| {
            let index = clock?;
            let (knob, value) = (&self.knobs[index], last.point[index]);
            Some((index, knob.on_grid(value + by, f64::ceil), reason))
        };
        match &last.ended {
            Ended::Failed(node) => {
                let failures = self.trials.iter().rev();
                let failures = failures.take_while(|trial| matches!(trial.ended, Ended::Failed(_)));
                let (node, is_first) = node.as_ref()?;
                // Synthesis does not depend on the space, nor does it fail because of the clock.
                if *is_first || failures.count() >= MAX_FAILURES {
                    return None;
                }
                problems.push(format!("failed in '{node}'"));
                let space = make_room().or_else(|| lower(0.2));
                changes.extend(space.or_else(|| relax(self.period(index) * 0.2, "")));
            }
            Ended::Measured(metrics) => {
                if self.verdict(index).missing.is_some() {
                    return None;
                }
                let drc = metrics.drc_violations.filter(|_| self.needs_drc);
                if let Some(count) = drc.filter(|count| *count > 0) {
                    let violations = if count == 1 {
                        "violation"
                    } else {
                        "violations"
                    };
                    problems.push(format!("has {count} DRC {violations}"));
                    changes.extend(lower(if count < 100 { 0.1 } else { 0.2 }));
                }
                let missed = |slack: Option<f64>| {
                    let slack = slack.filter(|slack| self.needs_timing && *slack < 0.0);
                    slack.map(|slack| -slack)
                };
                if let Some(missed) = missed(metrics.wns_ns) {
                    problems.push(format!("misses setup timing by {} ns", rounded(missed)));
                    let period = self.period(index);
                    let is_enough =
                        |index: usize| last.point[index] + missed <= self.knobs[index].max;
                    let reason = if clock.is_none_or(is_enough) {
                        " (the missing time and a margin)"
                    } else {
                        " (its upper limit)"
                    };
                    let relaxed = relax(missed + period * CLOCK_MARGIN, reason);
                    match relaxed.filter(|(knob, value, _)| *value > last.point[*knob]) {
                        Some(change) => changes.push(change),
                        // Shorter detours are all that is left.
                        None if changes.is_empty() => changes.extend(lower(0.1)),
                        None => {}
                    }
                }
                if let Some(missed) = missed(metrics.hold_wns_ns) {
                    problems.push(format!("misses hold timing by {} ns", rounded(missed)));
                    // A longer period does not help, but buffers need space.
                    if changes.iter().all(|(knob, ..)| Some(*knob) != utilization) {
                        changes.extend(lower(0.1));
                    }
                }
            }
        }
        let mut point = self.within_limits(&last.point);
        for (knob, value, _) in &changes {
            point[*knob] = *value;
        }
        // Results may be as bad as those of a trial before. Go on in the same direction then.
        while self.is_visited(&point) {
            let further = changes.iter().find_map(|(index, value, _)| {
                let knob = &self.knobs[*index];
                let step = match value.total_cmp(&last.point[*index]) {
                    Ordering::Less => -knob.step,
                    Ordering::Equal => 0.0,
                    Ordering::Greater => knob.step,
                };
                let value = knob.on_grid(point[*index] + step, f64::round);
                (!knob.is_same(value, point[*index])).then_some((*index, value))
            });
            let Some((index, value)) = further else {
                return self.vary_others();
            };
            point[index] = value;
        }
        let is_changed = |index: &usize| {
            let knob = &self.knobs[*index];
            !knob.is_same(last.point[*index], point[*index])
        };
        let describe = |index: usize| {
            let reason = changes.iter().find(|(knob, ..)| *knob == index);
            let reason = reason.map_or(" to stay within its limits", |(.., reason)| reason);
            self.knobs[index].change(last.point[index], point[index]) + reason
        };
        let changed = (0..self.knobs.len()).filter(is_changed);
        let changes: Vec<String> = changed.map(describe).collect();
        Some(Next::Try {
            point,
            rationale: format!(
                "Trial {} {}: {}",
                index + 1,
                problems.join(" and "),
                changes.join(", ")
            ),
        })
    }

    /// If neither the clock nor the space can be changed any further, the other knobs may still help the
    /// trial that came closest.
    fn vary_others(&self) -> Option<Next> {
        let scores = (0..self.trials.len()).filter_map(|i| Some((i, self.verdict(i).score?)));
        let closest = scores.reduce(|best, next| if next.1 > best.1 { next } else { best });
        self.neighbour(closest?.0, |role| role == Role::Other)
    }

    /// Looks for the shortest clock period between the shortest one that is met and the longest one
    /// below that is not.
    fn tighten(&self, best: usize) -> Option<Next> {
        let clock = self.knob(Role::Clock)?;
        let knob = &self.knobs[clock];
        let (base, met) = (&self.trials[best].point, self.period(best));
        let missed = (0..self.trials.len()).filter(|i| self.period(*i) < met);
        let missed = missed.max_by(|a, b| self.period(*a).total_cmp(&self.period(*b)));
        let is_between = |value: f64| {
            let above = missed.is_none_or(|index| value > self.period(index) + knob.step * 0.01);
            above && value < met - knob.step * 0.01
        };
        let path = |index: usize| Some(self.period(index) - self.metrics(index)?.wns_ns?);
        let trial = best + 1;
        let mut options: Vec<(f64, String)> = Vec::new();
        match missed {
            None => {
                let tighter = knob.on_grid((met * TIGHTER).min(met - knob.step), f64::round);
                // Tools do not try harder than necessary, so this often says little.
                let path = path(best).map(|path| (path, knob.on_grid(path, f64::ceil)));
                if let Some((path, target)) = path.filter(|(_, target)| *target < tighter) {
                    let text = format!(
                        "Trial {trial} is clean, and its longest path takes only {}",
                        knob.text(rounded(path))
                    );
                    options.push((target, text));
                }
                options.push((tighter, format!("Trial {trial} is clean")));
                let next = knob.on_grid(met - knob.step, f64::floor);
                options.push((next, format!("Trial {trial} is clean")));
            }
            Some(missed) => {
                let period = self.period(missed);
                let (other, period_text) = (missed + 1, knob.text(period));
                if let Some(path) = path(missed).filter(|path| *path > period) {
                    let text = format!(
                        "Trial {other} did not reach {period_text}, but its longest path took {}",
                        knob.text(rounded(path))
                    );
                    options.push((knob.on_grid(path * 1.005, f64::ceil), text));
                }
                let text = format!(
                    "{} is clean and {period_text} is not, so try halfway",
                    knob.text(met)
                );
                let middle = (met + period) / 2.0;
                options.push((knob.on_grid(middle, f64::round), text.clone()));
                options.push((knob.on_grid(middle, f64::floor), text));
            }
        }
        options.into_iter().find_map(|(value, reason)| {
            let point = self
                .with(base, clock, value)
                .filter(|_| is_between(value))?;
            let change = knob.change(met, value);
            Some(Next::Try {
                point,
                rationale: format!("{reason}: {change}"),
            })
        })
    }

    /// Looks for the highest utilization between the highest one that works and the lowest one above that
    /// does not.
    fn shrink(&self) -> Option<Next> {
        let index = self.knob(Role::Utilization)?;
        let knob = &self.knobs[index];
        let value = |trial: &usize| self.trials[*trial].point[index];
        let order = |a: &usize, b: &usize| value(a).total_cmp(&value(b));
        let trials = || 0..self.trials.len();
        let is_clean = |trial: &usize| self.verdict(*trial).constraints_met;
        let densest = trials().filter(is_clean).max_by(order)?;
        // Without a smaller die, there is no point in going on. Of equal ones, the first is the best.
        if self.best()? != densest {
            return None;
        }
        let works = value(&densest);
        let fails = trials().filter(|trial| !is_clean(trial) && value(trial) > works);
        let (target, reason) = match fails.min_by(order) {
            None => {
                let target = (works * 1.2).max(works + knob.step);
                let reason = format!("Trial {} is clean", densest + 1);
                (knob.on_grid(target, f64::round), reason)
            }
            Some(fails) => {
                let limit = value(&fails);
                let reason = format!(
                    "{} is clean and {} is not, so try halfway",
                    knob.text(works),
                    knob.text(limit)
                );
                let target = knob.on_grid((works + limit) / 2.0, f64::floor);
                let target = match target > works + knob.step * 0.01 {
                    true => target,
                    false => knob.on_grid(works + knob.step, f64::floor),
                };
                if target >= limit - knob.step * 0.01 {
                    return None;
                }
                (target, reason)
            }
        };
        let point = self.with(&self.trials[densest].point, index, target)?;
        let change = knob.change(works, target);
        Some(Next::Try {
            point,
            rationale: format!("{reason}: {change} for a smaller die"),
        })
    }

    /// Changes one knob at a time around the best trial.
    fn explore(&self, best: usize) -> Option<Next> {
        self.neighbour(best, |_| true)
    }

    /// The next point around a trial, first far away and then closer.
    fn neighbour(&self, center: usize, is_used: fn(Role) -> bool) -> Option<Next> {
        let point = &self.trials[center].point;
        let mut moves: Vec<(usize, f64)> = Vec::new();
        for (index, knob) in self.knobs.iter().enumerate() {
            let directions: &[f64] = match (knob.role, self.objective) {
                (role, _) if !is_used(role) => &[],
                // The clock is only as slow as it has to be, unless somebody chose this knob.
                (Role::Clock, AutoTuneObjective::MinPower) if !self.may_slow_down => &[],
                (Role::Clock, AutoTuneObjective::MinPower) => &[1.0],
                (Role::Clock, _) => &[-1.0, 1.0],
                _ => &[1.0, -1.0],
            };
            moves.extend(directions.iter().map(|direction| (index, *direction)));
        }
        // What made this trial the best one may help again.
        if let Some(last) = self.last_move(center) {
            moves.sort_by_key(|(index, direction)| (*index, *direction > 0.0) != last);
        }
        let first_distance = |index: usize| {
            let knob = &self.knobs[index];
            let distance = match knob.role {
                Role::Clock | Role::Utilization => point[index] * 0.1,
                Role::Other => (knob.max - knob.min) / 8.0,
            };
            distance.max(knob.step)
        };
        let mut shrink = 1.0;
        loop {
            let mut is_closest = true;
            for (index, direction) in &moves {
                let knob = &self.knobs[*index];
                let distance = first_distance(*index) / shrink;
                is_closest &= distance <= knob.step;
                let target = point[*index] + direction * distance.max(knob.step);
                let value = knob.on_grid(target, f64::round);
                if (value - point[*index]) * direction < knob.step * 0.01 {
                    continue;
                }
                let Some(next) = self.with(point, *index, value) else {
                    continue;
                };
                if self.is_hopeless(&next, *index) {
                    continue;
                }
                let change = knob.change(point[*index], value);
                let rationale = match self.verdict(center).constraints_met {
                    true => format!("Trial {} is the best so far: {change}", center + 1),
                    false => format!("Trial {} came closest: {change}", center + 1),
                };
                return Some(Next::Try {
                    point: next,
                    rationale,
                });
            }
            if is_closest {
                return None;
            }
            shrink *= 2.0;
        }
    }

    /// The knob that was changed when a trial became the best one, and whether it was raised.
    fn last_move(&self, trial: usize) -> Option<(usize, bool)> {
        let before = (0..trial).filter(|i| self.verdict(*i).constraints_met);
        let score = |i: &usize| self.verdict(*i).score.unwrap_or(0.0);
        let before = before.max_by(|a, b| score(a).total_cmp(&score(b)))?;
        let (from, to) = (&self.trials[before].point, &self.trials[trial].point);
        let is_changed = |index: &usize| !self.knobs[*index].is_same(from[*index], to[*index]);
        let mut changed = (0..self.knobs.len()).filter(is_changed);
        let index = changed.next()?;
        changed
            .next()
            .is_none()
            .then_some((index, to[index] > from[index]))
    }

    /// Whether a trial that only differs in this knob shows that a point cannot work: a clock that is
    /// even faster, or cells that are even closer together.
    fn is_hopeless(&self, point: &Point, index: usize) -> bool {
        let role = self.knobs[index].role;
        let shows = |(i, trial): (usize, &Trial)| {
            let others = trial.point.iter().zip(point).zip(&self.knobs).enumerate();
            let mut others = others.filter(|(other, _)| *other != index);
            let is_beyond = match role {
                Role::Clock => {
                    let slack = self.metrics(i).and_then(|metrics| metrics.wns_ns);
                    point[index] <= trial.point[index] && slack.is_some_and(|slack| slack < 0.0)
                }
                Role::Utilization => point[index] >= trial.point[index],
                Role::Other => false,
            };
            is_beyond
                && !self.verdict(i).constraints_met
                && others.all(|(_, ((a, b), knob))| knob.is_same(*a, *b))
        };
        self.trials.iter().enumerate().any(shows)
    }
}

/// Three digits are enough to read.
fn rounded(value: f64) -> f64 {
    (value * 1e3).round() / 1e3
}

//! Values of one signal, and their reduction to what a viewport can show.

use openhighway_core::{AnalogBucket, DigitalTransition, EdgeDirection, WaveformSeries};
use std::ops::Range;
use std::sync::Arc;
use wellen::{Signal, SignalValueRef};

/// The visible range, divided into buckets of equal width on the screen.
pub(crate) struct Viewport {
    low: f64,
    high: f64,
    buckets: usize,
    log: bool,
}

impl Viewport {
    /// Buckets of a logarithmic axis grow with the frequency, like the pixels that show them.
    pub(crate) fn new([low, high]: [f64; 2], buckets: usize, log: bool) -> Self {
        Self {
            low,
            high,
            buckets,
            log: log && low > 0.0,
        }
    }

    fn position(&self, x: f64) -> f64 {
        if self.log { x.ln() } else { x }
    }

    fn bucket(&self, x: f64) -> usize {
        let (low, high) = (self.position(self.low), self.position(self.high));
        let bucket = (self.position(x) - low) / (high - low) * self.buckets as f64;
        (bucket as usize).min(self.buckets - 1)
    }

    /// Where a bucket ends and the next one starts.
    fn end(&self, bucket: usize) -> f64 {
        if bucket + 1 >= self.buckets {
            return f64::INFINITY;
        }
        let (low, high) = (self.position(self.low), self.position(self.high));
        let end = low + (high - low) * ((bucket + 1) as f64 / self.buckets as f64);
        if self.log { end.exp() } else { end }
    }

    /// Splits ascending positions, of which `range` is visible, into non-empty buckets.
    fn split(
        &self,
        range: Range<usize>,
        x: impl Fn(usize) -> f64,
        mut visit: impl FnMut(usize, Range<usize>),
    ) {
        let mut start = range.start;
        while start < range.end {
            // Rounding may place a position right at the end of a bucket into that bucket.
            let mut bucket = self.bucket(x(start));
            while self.end(bucket) <= x(start) {
                bucket += 1;
            }
            let end = self.end(bucket);
            let next = first(start + 1..range.end, |i| x(i) >= end);
            visit(bucket, start..next);
            start = next;
        }
    }
}

/// First index in the range for which the condition holds, given that it holds for all after it.
fn first(range: Range<usize>, holds: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (range.start, range.end);
    // Most buckets have few items. Look close by before halving the rest.
    let mut step = 1;
    while low < high {
        let probe = (low + step - 1).min(high - 1);
        if holds(probe) {
            high = probe;
            break;
        }
        low = probe + 1;
        step *= 2;
    }
    while low < high {
        let middle = low + (high - low) / 2;
        if holds(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// The values of a signal, digital or analog.
pub(crate) enum Trace {
    Digital(DigitalTrace),
    Analog(AnalogTrace),
}

impl Trace {
    /// The exact value at a position as text, however far the view is zoomed out.
    pub(crate) fn value_at(&self, x: f64) -> Option<String> {
        match self {
            Self::Digital(trace) => trace.value_at(x),
            Self::Analog(trace) => trace.value_at(x).map(|value| value.to_string()),
        }
    }
}

/// Changes of a digital signal.
pub(crate) enum DigitalTrace {
    Recorded(Recorded),
    /// Positions and new values.
    Values(Vec<(f64, String)>),
}

/// A signal of a VCD or FST file.
pub(crate) struct Recorded {
    signal: Signal,
    /// Positions that the signal refers to.
    times: Arc<Vec<f64>>,
    /// Real changes among the recorded ones, unless all are.
    changes: Option<Vec<u32>>,
}

impl Recorded {
    pub(crate) fn new(signal: Signal, times: Arc<Vec<f64>>) -> Self {
        let indices = signal.time_indices();
        let value = |i: usize| signal.data().get_value_at(i);
        // Simulators also record zero-delay glitches and unchanged values. Neither can be seen.
        let mut changes: Vec<u32> = Vec::new();
        for i in 0..indices.len() {
            if indices.get(i + 1) == Some(&indices[i]) {
                continue;
            }
            let same = |last: &u32| !value(i).is_event() && value(*last as usize) == value(i);
            if !changes.last().is_some_and(same) {
                changes.push(i as u32);
            }
        }
        let changes = (changes.len() < indices.len()).then_some(changes);
        Self {
            signal,
            times,
            changes,
        }
    }

    fn len(&self) -> usize {
        match &self.changes {
            Some(changes) => changes.len(),
            None => self.signal.time_indices().len(),
        }
    }

    fn recorded(&self, i: usize) -> usize {
        self.changes.as_ref().map_or(i, |c| c[i] as usize)
    }

    fn x(&self, i: usize) -> f64 {
        self.times[self.signal.time_indices()[self.recorded(i)] as usize]
    }

    fn value(&self, i: usize) -> String {
        match self.signal.data().get_value_at(self.recorded(i)) {
            SignalValueRef::BitVec(bits) => bits.bit_string().to_ascii_lowercase(),
            SignalValueRef::String(text) => text.into(),
            SignalValueRef::Real(value) => value.to_string(),
            SignalValueRef::Event => "1".into(),
        }
    }

    /// A signal of the type `real` as samples. Its value stays the same between changes.
    pub(crate) fn steps(&self) -> (Vec<f64>, Vec<f64>) {
        let real = |i| match self.signal.data().get_value_at(self.recorded(i)) {
            SignalValueRef::Real(value) => value,
            _ => f64::NAN,
        };
        let (mut x, mut y) = (Vec::new(), Vec::new());
        for i in 0..self.len() {
            if let Some(before) = y.last().copied() {
                x.push(self.x(i));
                y.push(before);
            }
            x.push(self.x(i));
            y.push(real(i));
        }
        if let (Some(end), Some(last)) = (self.times.last(), y.last().copied()) {
            x.push(*end);
            y.push(last);
        }
        (x, y)
    }
}

impl DigitalTrace {
    /// Values that follow each other at ascending positions.
    pub(crate) fn from_values(mut values: Vec<(f64, String)>) -> Self {
        // Only the last one of several at the same position can be seen.
        values.reverse();
        values.dedup_by(|a, b| a.0 == b.0);
        values.reverse();
        values.dedup_by(|a, b| a.1 == b.1);
        Self::Values(values)
    }

    fn len(&self) -> usize {
        match self {
            Self::Recorded(signal) => signal.len(),
            Self::Values(values) => values.len(),
        }
    }

    fn x(&self, i: usize) -> f64 {
        match self {
            Self::Recorded(signal) => signal.x(i),
            Self::Values(values) => values[i].0,
        }
    }

    fn value(&self, i: usize) -> String {
        match self {
            Self::Recorded(signal) => signal.value(i),
            Self::Values(values) => values[i].1.clone(),
        }
    }

    /// The closest transition before or after a position, which does not count itself.
    pub(crate) fn edge(&self, from: f64, direction: EdgeDirection) -> Option<(f64, String)> {
        let i = match direction {
            EdgeDirection::Prev => first(0..self.len(), |i| self.x(i) >= from).checked_sub(1)?,
            EdgeDirection::Next => first(0..self.len(), |i| self.x(i) > from),
        };
        (i < self.len()).then(|| (self.x(i), self.value(i)))
    }

    /// The value that is active at a position: that of the last transition up to there. None before the
    /// first one.
    pub(crate) fn value_at(&self, x: f64) -> Option<String> {
        if !x.is_finite() {
            return None;
        }
        let next = first(0..self.len(), |i| self.x(i) > x);
        Some(self.value(next.checked_sub(1)?))
    }

    pub(crate) fn query(&self, view: &Viewport, signal_id: &str, bit_width: u32) -> WaveformSeries {
        let start = first(0..self.len(), |i| self.x(i) >= view.low);
        let end = first(start..self.len(), |i| self.x(i) > view.high);
        let mut transitions: Vec<DigitalTransition> = Vec::new();
        // A bucket with several changes, and the value it ends with.
        let mut busy: Option<(usize, String)> = None;
        // A busy stretch extends to the next transition. This one ends it if none follows at once.
        // It takes the place of the empty bucket, so there is still one transition per bucket.
        let settle = |busy: Option<(usize, String)>, next: usize, all: &mut Vec<_>| {
            if let Some((bucket, value)) = busy
                && bucket + 1 < next
            {
                all.push(DigitalTransition {
                    x: view.end(bucket),
                    value,
                    is_multi: false,
                });
            }
        };
        view.split(
            start..end,
            |i| self.x(i),
            |bucket, range| {
                settle(busy.take(), bucket, &mut transitions);
                let value = self.value(range.end - 1);
                let is_multi = range.len() > 1;
                if is_multi {
                    busy = Some((bucket, value.clone()));
                }
                transitions.push(DigitalTransition {
                    x: self.x(range.start),
                    value,
                    is_multi,
                });
            },
        );
        settle(busy, view.buckets, &mut transitions);
        WaveformSeries::Digital {
            signal_id: signal_id.into(),
            bit_width,
            initial_value: start.checked_sub(1).map(|before| self.value(before)),
            transitions,
        }
    }
}

/// Samples that one entry of [`AnalogTrace::blocks`] covers.
const BLOCK: usize = 256;

/// Samples of an analog signal, in ascending order.
pub(crate) struct AnalogTrace {
    x: Arc<Vec<f64>>,
    y: Vec<f64>,
    /// Minimum and maximum of each block, so that zoomed out views do not visit every sample.
    blocks: Vec<(f64, f64)>,
}

fn extremes(values: impl Iterator<Item = (f64, f64)>) -> (f64, f64) {
    values.fold((f64::INFINITY, f64::NEG_INFINITY), |a, b| {
        (a.0.min(b.0), a.1.max(b.1))
    })
}

impl AnalogTrace {
    pub(crate) fn new(mut x: Arc<Vec<f64>>, mut y: Vec<f64>) -> Self {
        // Neither JSON nor a canvas can represent the others.
        if y.iter().any(|v| !v.is_finite()) {
            let kept = x.iter().zip(&y).filter(|(_, y)| y.is_finite());
            let (kept_x, kept_y): (Vec<f64>, Vec<f64>) = kept.map(|(x, y)| (*x, *y)).unzip();
            (x, y) = (Arc::new(kept_x), kept_y);
        }
        let blocks = y
            .chunks(BLOCK)
            .map(|c| extremes(c.iter().map(|v| (*v, *v))));
        Self {
            blocks: blocks.collect(),
            x,
            y,
        }
    }

    fn extremes(&self, range: Range<usize>) -> (f64, f64) {
        let samples = |r: Range<usize>| extremes(self.y[r].iter().map(|v| (*v, *v)));
        let (from, to) = (range.start.div_ceil(BLOCK), range.end / BLOCK);
        if from >= to {
            return samples(range);
        }
        let parts = [
            samples(range.start..from * BLOCK),
            extremes(self.blocks[from..to].iter().copied()),
            samples(to * BLOCK..range.end),
        ];
        extremes(parts.into_iter())
    }

    /// The closest sample before or after a position that differs from the one before it.
    pub(crate) fn edge(&self, from: f64, direction: EdgeDirection) -> Option<(f64, String)> {
        let count = self.y.len();
        let mut changes = |i: &usize| *i > 0 && self.y[*i] != self.y[*i - 1];
        let i = match direction {
            EdgeDirection::Prev => {
                let end = first(0..count, |i| self.x[i] >= from);
                (0..end).rev().find(&mut changes)
            }
            EdgeDirection::Next => {
                let start = first(0..count, |i| self.x[i] > from);
                (start..count).find(&mut changes)
            }
        }?;
        Some((self.x[i], self.y[i].to_string()))
    }

    pub(crate) fn x(&self) -> &[f64] {
        &self.x
    }

    pub(crate) fn y(&self) -> &[f64] {
        &self.y
    }

    /// Value at a position, on the line between two samples. None outside of them. Where a signal jumps, it has
    /// two samples at one position, of which the later one counts, like the transitions of digital signals.
    pub(crate) fn value_at(&self, x: f64) -> Option<f64> {
        if !x.is_finite() {
            return None;
        }
        let next = first(0..self.x.len(), |i| self.x[i] > x);
        let last = next.checked_sub(1)?;
        let value = match self.x[last] == x {
            true => self.y[last],
            false if next < self.x.len() => self.between(next, x),
            false => return None,
        };
        // The difference of two huge samples may be too large for a number.
        value.is_finite().then_some(value)
    }

    /// Value on the line between sample `i - 1` and sample `i`.
    fn between(&self, i: usize, x: f64) -> f64 {
        let (x0, x1) = (self.x[i - 1], self.x[i]);
        let (y0, y1) = (self.y[i - 1], self.y[i]);
        y0 + (y1 - y0) * ((x - x0) / (x1 - x0))
    }

    pub(crate) fn query(
        &self,
        view: &Viewport,
        signal_id: &str,
        unit: Option<String>,
    ) -> WaveformSeries {
        let count = self.y.len();
        let start = first(0..count, |i| self.x[i] >= view.low);
        let end = first(start..count, |i| self.x[i] > view.high);
        let point = |x: f64, y: f64| AnalogBucket {
            x,
            min: y,
            max: y,
            first: y,
            last: y,
        };
        let mut buckets: Vec<AnalogBucket> = Vec::new();
        view.split(
            start..end,
            |i| self.x[i],
            |_, range| {
                let (min, max) = self.extremes(range.clone());
                buckets.push(AnalogBucket {
                    x: self.x[range.start],
                    min,
                    max,
                    first: self.y[range.start],
                    last: self.y[range.end - 1],
                });
            },
        );
        // Lines continue to the edges of the view, also if it shows no sample at all.
        if start > 0 && start < count && self.x[start] > view.low {
            let edge = point(view.low, self.between(start, view.low));
            match buckets.first_mut() {
                // Joined with the first bucket if that is needed to stay within the limit.
                Some(b) if view.bucket(b.x) == 0 => {
                    b.x = edge.x;
                    b.first = edge.first;
                    b.min = b.min.min(edge.min);
                    b.max = b.max.max(edge.max);
                }
                _ => buckets.insert(0, edge),
            }
        }
        if end > 0 && end < count && self.x[end - 1] < view.high {
            let edge = point(view.high, self.between(end, view.high));
            match buckets.last_mut() {
                Some(b) if buckets_full(view, b.x) => {
                    b.last = edge.last;
                    b.min = b.min.min(edge.min);
                    b.max = b.max.max(edge.max);
                }
                _ => buckets.push(edge),
            }
        }
        let (low, high) = extremes(buckets.iter().map(|b| (b.min, b.max)));
        WaveformSeries::Analog {
            signal_id: signal_id.into(),
            unit,
            y_bounds: if low <= high { [low, high] } else { [0.0, 0.0] },
            buckets,
        }
    }
}

/// Whether the bucket at `x` is the last one, so that nothing may follow it.
fn buckets_full(view: &Viewport, x: f64) -> bool {
    view.bucket(x) == view.buckets - 1
}

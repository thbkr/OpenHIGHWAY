//! Reads VCD and FST files with `wellen`.

use openhighway_core::{CoreError, Result, SignalKind, WaveformDomain, WaveformSignalInfo};
use std::io::{BufRead, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use wellen::{Hierarchy, LoadOptions, SignalRef, SignalSource, Var, VarType, viewers};

use crate::trace::DigitalTrace;
use crate::units::{scale, time_unit};

pub(crate) struct DigitalFile {
    hierarchy: Hierarchy,
    source: SignalSource,
    /// Every moment at which something changes.
    times: Arc<Vec<f64>>,
    pub(crate) x_unit: String,
    pub(crate) signals: Vec<(WaveformSignalInfo, SignalRef)>,
}

/// `wellen` relies on files being valid in some places. A damaged one must not end the program.
fn guarded<T>(work: impl FnOnce() -> std::result::Result<T, wellen::WellenError>) -> Result<T> {
    let problem = match catch_unwind(AssertUnwindSafe(work)) {
        Ok(Ok(value)) => return Ok(value),
        Ok(Err(e)) => e.to_string().replace('\n', " "),
        Err(_) => "it is damaged or incomplete".into(),
    };
    Err(CoreError::Config(format!(
        "the waveform cannot be read: {problem}"
    )))
}

impl DigitalFile {
    /// The input is read completely, except for the values of signals in FST files.
    // Not from a memory-mapped file: a simulator replacing the file would crash this process.
    pub(crate) fn read(input: impl BufRead + Seek + Send + Sync + 'static) -> Result<Self> {
        let options = LoadOptions {
            multi_thread: false,
            remove_scopes_with_empty_name: true,
        };
        let (hierarchy, body) = guarded(|| {
            let header = viewers::read_header(input, &options)?;
            let body = viewers::read_body(header.body, &header.hierarchy, None)?;
            Ok((header.hierarchy, body))
        })?;

        let ticks = &body.time_table;
        let timescale = hierarchy
            .timescale()
            .and_then(|t| Some((t.factor, i32::from(t.unit.to_exponent()?))));
        let (x_unit, factor, exponent) = match timescale {
            Some((factor, tick)) => {
                let end = ticks.last().copied().unwrap_or_default() as f64;
                let seconds = scale(end * f64::from(factor), tick);
                let (unit, exponent) = time_unit(seconds, tick);
                (unit, factor, tick - exponent)
            }
            None => ("ticks", 1, 0),
        };
        let times = ticks
            .iter()
            .map(|t| scale(*t as f64 * f64::from(factor), exponent));
        Ok(Self {
            times: Arc::new(times.collect()),
            x_unit: x_unit.into(),
            signals: signals(&hierarchy),
            hierarchy,
            source: body.source,
        })
    }

    pub(crate) fn x_bounds(&self) -> [f64; 2] {
        let start = self.times.first().copied().unwrap_or_default();
        [start, self.times.last().copied().unwrap_or(start)]
    }

    pub(crate) fn trace(&mut self, signal: SignalRef) -> Result<DigitalTrace> {
        let loaded = guarded(|| Ok(self.source.load_signals(&[signal], &self.hierarchy, false)))?;
        let signal = loaded.into_iter().next();
        let signal = signal.ok_or_else(|| CoreError::Runtime("the signal has no data".into()))?;
        Ok(DigitalTrace::new(signal, Arc::clone(&self.times)))
    }
}

fn signals(hierarchy: &Hierarchy) -> Vec<(WaveformSignalInfo, SignalRef)> {
    let vars = hierarchy.all_vars().map(|var| {
        let var = &hierarchy[var];
        let mut name = var.name(hierarchy).to_string();
        let full_name = var.full_name(hierarchy);
        let scope = full_name.strip_suffix(name.as_str()).unwrap_or_default();
        let scope = scope.trim_end_matches('.').to_string();
        let bit_width = var.length(hierarchy).unwrap_or(1).max(1);
        // `count [7:0]` is just `count`, but `flag [3]` is one of several with the same name.
        if let Some(index) = var.index()
            && bit_width == 1
        {
            name += &format!("[{}]", index.msb());
        }
        let is_real = var.is_real(hierarchy);
        let info = WaveformSignalInfo {
            id: if scope.is_empty() {
                name.clone()
            } else {
                format!("{scope}.{name}")
            },
            scope,
            name,
            bit_width,
            kind: kind(var, is_real),
            domain: if is_real {
                WaveformDomain::Analog
            } else {
                WaveformDomain::Digital
            },
            unit: None,
        };
        (info, var.signal_ref())
    });
    vars.collect()
}

fn kind(var: &Var, is_real: bool) -> SignalKind {
    use VarType::*;
    match var.var_type() {
        // Constants, which are of no interest among signals.
        Parameter | RealParameter => SignalKind::Other,
        _ if is_real => SignalKind::Real,
        Reg | TriReg | Logic | Bit | BitVector => SignalKind::Reg,
        Integer | Int | ShortInt | LongInt | Byte | Time => SignalKind::Integer,
        Wire | Tri | TriAnd | TriOr | Tri0 | Tri1 | WAnd | WOr | Supply0 | Supply1 | Port
        | StdLogic | StdLogicVector | StdULogic | StdULogicVector | Boolean => SignalKind::Wire,
        _ => SignalKind::Other,
    }
}

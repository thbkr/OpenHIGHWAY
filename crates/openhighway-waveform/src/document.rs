//! An opened waveform file.

use openhighway_core::{
    CoreError, DEMO_WAVEFORM_ID, Result, WaveformDomain, WaveformEdgeRequest, WaveformEdgeResponse,
    WaveformFormat, WaveformInfo, WaveformQueryRequest, WaveformQueryResponse, WaveformSignalInfo,
};
use openhighway_workspace::Workspace;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, Cursor};
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use wellen::SignalRef;

use crate::columns::{Column, Columns};
use crate::digital::DigitalFile;
use crate::directives::Directives;
use crate::trace::{AnalogTrace, DigitalTrace, Trace, Viewport};
use crate::{csv, demo, spice};

const MIN_BUCKETS: u32 = 64;
const MAX_BUCKETS: u32 = 4096;
/// Far more than fit on a screen.
const MAX_QUERY_SIGNALS: usize = 1024;
/// More than a viewer has. Each of them is looked up in every signal.
const MAX_QUERY_CURSORS: usize = 16;

enum Source {
    Recorded(SignalRef),
    Column(Column),
}

/// Fails unless something is visible between two positions.
pub(crate) fn require_range([low, high]: [f64; 2]) -> Result<()> {
    if low.is_finite() && high.is_finite() && low < high {
        return Ok(());
    }
    Err(CoreError::Config(format!(
        "[{low}, {high}] is not a range of positions"
    )))
}

pub(crate) fn bucket_count(requested: u32) -> usize {
    requested.clamp(MIN_BUCKETS, MAX_BUCKETS) as usize
}

/// A trace that is known to be an analog one.
pub(crate) struct AnalogSamples(Arc<Trace>);

impl Deref for AnalogSamples {
    type Target = AnalogTrace;

    fn deref(&self) -> &AnalogTrace {
        match &*self.0 {
            Trace::Analog(trace) => trace,
            Trace::Digital(_) => unreachable!("checked by `Document::samples`"),
        }
    }
}

pub(crate) struct Document {
    info: WaveformInfo,
    /// In the order of `info.signals`.
    sources: Vec<Source>,
    index: HashMap<String, usize>,
    digital: Option<Mutex<DigitalFile>>,
    /// Signals that were looked at.
    traces: Mutex<HashMap<usize, Arc<Trace>>>,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn format_of(path: &Path) -> Option<WaveformFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "vcd" => WaveformFormat::Vcd,
        "fst" => WaveformFormat::Fst,
        "raw" => WaveformFormat::SpiceRaw,
        "csv" => WaveformFormat::Csv,
        _ => return None,
    })
}

impl Document {
    pub(crate) fn open(
        workspace: &Workspace,
        id: &str,
        path: &Path,
        format: WaveformFormat,
    ) -> Result<Self> {
        match format {
            WaveformFormat::Vcd => {
                let file = BufReader::with_capacity(1 << 20, std::fs::File::open(path)?);
                Self::digital(id, format, DigitalFile::read(file)?, vec![])
            }
            WaveformFormat::Fst => {
                // Signals are read when they are needed, at which time the file may be another.
                let file = Cursor::new(std::fs::read(path)?);
                Self::digital(id, format, DigitalFile::read(file)?, vec![])
            }
            WaveformFormat::SpiceRaw => {
                let directives = Directives::new(workspace, id);
                Self::analog(id, format, spice::read(&std::fs::read(path)?, &directives)?)
            }
            WaveformFormat::Csv => Self::analog(id, format, csv::read(&std::fs::read(path)?)?),
        }
    }

    pub(crate) fn demo() -> Self {
        let file = DigitalFile::read(Cursor::new(demo::digital().into_bytes()));
        file.and_then(|f| Self::digital(DEMO_WAVEFORM_ID, WaveformFormat::Vcd, f, demo::analog()))
            .expect("the built-in waveform is valid")
    }

    fn digital(
        id: &str,
        format: WaveformFormat,
        mut file: DigitalFile,
        columns: Vec<Column>,
    ) -> Result<Self> {
        let info = WaveformInfo {
            document_id: id.into(),
            format,
            x_axis_label: "Time".into(),
            x_unit: file.x_unit.clone(),
            x_is_log: false,
            x_bounds: file.x_bounds(),
            signals: vec![],
        };
        let recorded = std::mem::take(&mut file.signals);
        let recorded = recorded
            .into_iter()
            .map(|(info, signal)| (info, Source::Recorded(signal)));
        let columns = columns
            .into_iter()
            .map(|c| (c.info.clone(), Source::Column(c)));
        Ok(Self::new(info, recorded.chain(columns), Some(file)))
    }

    fn analog(id: &str, format: WaveformFormat, columns: Columns) -> Result<Self> {
        let ends = columns
            .signals
            .iter()
            .flat_map(|c| [c.x.first(), c.x.last()]);
        let bounds = ends.flatten().fold(None, |bounds: Option<[f64; 2]>, x| {
            let [low, high] = bounds.unwrap_or([*x, *x]);
            Some([low.min(*x), high.max(*x)])
        });
        let info = WaveformInfo {
            document_id: id.into(),
            format,
            x_axis_label: columns.x_axis_label,
            x_unit: columns.x_unit,
            x_is_log: columns.x_is_log,
            x_bounds: bounds.unwrap_or_default(),
            signals: vec![],
        };
        let sources = columns
            .signals
            .into_iter()
            .map(|c| (c.info.clone(), Source::Column(c)));
        Ok(Self::new(info, sources, None))
    }

    fn new(
        mut info: WaveformInfo,
        signals: impl Iterator<Item = (WaveformSignalInfo, Source)>,
        digital: Option<DigitalFile>,
    ) -> Self {
        // An empty range cannot be displayed.
        if info.x_bounds[0] >= info.x_bounds[1] {
            info.x_bounds[1] = info.x_bounds[0] + 1.0;
        }
        let (mut sources, mut index) = (Vec::new(), HashMap::new());
        for (mut signal, source) in signals {
            // Files may have several signals of the same name.
            let id = signal.id.clone();
            let mut number = 1;
            while index.contains_key(&signal.id) {
                number += 1;
                signal.id = format!("{id}#{number}");
            }
            index.insert(signal.id.clone(), sources.len());
            info.signals.push(signal);
            sources.push(source);
        }
        Self {
            info,
            sources,
            index,
            digital: digital.map(Mutex::new),
            traces: Mutex::default(),
        }
    }

    pub(crate) fn info(&self) -> &WaveformInfo {
        &self.info
    }

    fn trace(&self, i: usize) -> Result<Arc<Trace>> {
        if let Some(trace) = lock(&self.traces).get(&i) {
            return Ok(Arc::clone(trace));
        }
        let trace = match &self.sources[i] {
            Source::Column(column) => column.trace(),
            Source::Recorded(signal) => {
                let file = self.digital.as_ref().expect("signals come from a file");
                let changes = lock(file).trace(*signal)?;
                match self.info.signals[i].domain {
                    WaveformDomain::Digital => Trace::Digital(DigitalTrace::Recorded(changes)),
                    WaveformDomain::Analog => {
                        let (x, y) = changes.steps();
                        Trace::Analog(AnalogTrace::new(Arc::new(x), y))
                    }
                }
            }
        };
        let trace = Arc::new(trace);
        lock(&self.traces).insert(i, Arc::clone(&trace));
        Ok(trace)
    }

    fn position(&self, signal_id: &str) -> Result<usize> {
        let position = self.index.get(signal_id).copied();
        position.ok_or_else(|| {
            let document_id = &self.info.document_id;
            CoreError::NotFound(format!("signal '{signal_id}' in '{document_id}'"))
        })
    }

    pub(crate) fn has_signal(&self, signal_id: &str) -> bool {
        self.index.contains_key(signal_id)
    }

    pub(crate) fn signal(&self, signal_id: &str) -> Result<&WaveformSignalInfo> {
        Ok(&self.info.signals[self.position(signal_id)?])
    }

    /// The samples of an analog signal.
    pub(crate) fn samples(&self, signal_id: &str) -> Result<AnalogSamples> {
        let trace = self.trace(self.position(signal_id)?)?;
        match &*trace {
            Trace::Analog(_) => Ok(AnalogSamples(trace)),
            Trace::Digital(_) => Err(CoreError::Config(format!(
                "'{signal_id}' in '{}' is a digital signal",
                self.info.document_id
            ))),
        }
    }

    pub(crate) fn edge(&self, req: &WaveformEdgeRequest) -> Result<WaveformEdgeResponse> {
        if !req.from_x.is_finite() {
            return Err(CoreError::Config(format!(
                "{} is not a position",
                req.from_x
            )));
        }
        let edge = match &*self.trace(self.position(&req.signal_id)?)? {
            Trace::Digital(trace) => trace.edge(req.from_x, req.direction),
            Trace::Analog(trace) => trace.edge(req.from_x, req.direction),
        };
        let (x, value) = edge.unzip();
        Ok(WaveformEdgeResponse {
            found: x.is_some(),
            x,
            value,
        })
    }

    pub(crate) fn query(&self, req: &WaveformQueryRequest) -> Result<WaveformQueryResponse> {
        require_range(req.x_range)?;
        if req.signal_ids.len() > MAX_QUERY_SIGNALS {
            return Err(CoreError::Config(format!(
                "at most {MAX_QUERY_SIGNALS} signals can be queried at once"
            )));
        }
        if req.cursor_x.len() > MAX_QUERY_CURSORS {
            return Err(CoreError::Config(format!(
                "at most {MAX_QUERY_CURSORS} cursors can be queried at once"
            )));
        }
        let buckets = bucket_count(req.max_buckets);
        let view = Viewport::new(req.x_range, buckets, self.info.x_is_log);
        let mut requested = HashSet::new();
        let ids = req.signal_ids.iter().filter(|id| requested.insert(*id));
        let mut cursor_values = BTreeMap::new();
        let series = ids.map(|id| {
            let i = self.position(id)?;
            let info = &self.info.signals[i];
            let trace = self.trace(i)?;
            if !req.cursor_x.is_empty() {
                let values = req.cursor_x.iter().map(|x| trace.value_at(*x));
                cursor_values.insert(id.clone(), values.collect());
            }
            Ok(match &*trace {
                Trace::Digital(trace) => trace.query(&view, id, info.bit_width),
                Trace::Analog(trace) => trace.query(&view, id, info.unit.clone()),
            })
        });
        let series = series.collect::<Result<_>>()?;
        Ok(WaveformQueryResponse {
            document_id: self.info.document_id.clone(),
            x_range: req.x_range,
            series,
            cursor_values,
        })
    }
}

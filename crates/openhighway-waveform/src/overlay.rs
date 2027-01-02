//! Curves of several files in one diagram, such as the same signal in all corners.

use openhighway_core::{
    BodeStabilityMarkers, CoreError, OverlayTraceSeries, Result, WaveformDomain,
    WaveformOverlayRequest, WaveformOverlayResponse, WaveformSeries,
};
use std::sync::Arc;

use crate::bode::bode_markers;
use crate::document::{Document, bucket_count, require_range};
use crate::store::WaveformStore;
use crate::trace::Viewport;

/// Far more than can be told apart, but enough for the trials of a Monte Carlo analysis.
const MAX_SOURCES: usize = 256;
/// Cursors after these are ignored.
const MAX_CURSORS: usize = 16;

/// The smallest range that contains all of the given ones.
fn union(ranges: impl Iterator<Item = [f64; 2]>) -> Option<[f64; 2]> {
    ranges.reduce(|a, b| [a[0].min(b[0]), a[1].max(b[1])])
}

/// `ac1.db(v(out))` -> `ac1.phase(v(out))`
fn phase_signal(signal_id: &str) -> Option<String> {
    let (scope, name) = signal_id.split_once('.')?;
    let expression = name.strip_prefix("db(")?;
    Some(format!("{scope}.phase({expression}"))
}

fn stability(document: &Document, signal_id: &str) -> Result<Option<BodeStabilityMarkers>> {
    let Some(phase_id) = phase_signal(signal_id).filter(|id| document.has_signal(id)) else {
        return Ok(None);
    };
    if document.info().x_unit != "Hz" {
        return Ok(None);
    }
    let (gain, phase) = (document.samples(signal_id)?, document.samples(&phase_id)?);
    // The gain has no samples where the voltage is zero.
    let phase_at = |x: &f64| phase.value_at(*x).unwrap_or(f64::NAN);
    let phase: Vec<f64> = gain.x().iter().map(phase_at).collect();
    Ok(Some(bode_markers(gain.x(), gain.y(), &phase)))
}

pub(crate) fn overlay(
    store: &WaveformStore,
    req: &WaveformOverlayRequest,
) -> Result<WaveformOverlayResponse> {
    if req.sources.is_empty() {
        return Err(CoreError::Config("there are no curves to show".into()));
    }
    if req.sources.len() > MAX_SOURCES {
        return Err(CoreError::Config(format!(
            "at most {MAX_SOURCES} curves can be shown at once"
        )));
    }
    if let Some(range) = req.x_range {
        require_range(range)?;
    }
    let mut documents: Vec<Arc<Document>> = Vec::new();
    let mut domains: Vec<[f64; 2]> = Vec::new();
    for source in &req.sources {
        let document = store.open(&source.path)?;
        if document.signal(&source.signal_id)?.domain != WaveformDomain::Analog {
            return Err(CoreError::Config(format!(
                "'{}' in '{}' is a digital signal; only analog ones can be shown together",
                source.signal_id, source.path
            )));
        }
        if let Some(first) = documents.first() {
            let (first, info) = (first.info(), document.info());
            if (&first.x_unit, first.x_is_log) != (&info.x_unit, info.x_is_log) {
                let axis = |info: &openhighway_core::WaveformInfo| {
                    let scale = if info.x_is_log { ", logarithmic" } else { "" };
                    format!("{} [{}{scale}]", info.x_axis_label, info.x_unit)
                };
                return Err(CoreError::Config(format!(
                    "'{}' and '{}' have different axes: {} and {}",
                    first.document_id,
                    info.document_id,
                    axis(first),
                    axis(info)
                )));
            }
        }
        let samples = document.samples(&source.signal_id)?;
        let ends = samples.x().first().zip(samples.x().last());
        domains.extend(ends.map(|(low, high)| [*low, *high]));
        documents.push(document);
    }

    let axis = documents[0].info();
    let mut x_bounds = union(domains.into_iter()).unwrap_or(axis.x_bounds);
    // An empty range cannot be displayed.
    if x_bounds[0] >= x_bounds[1] {
        x_bounds[1] = x_bounds[0] + 1.0;
    }
    let x_range = req.x_range.unwrap_or(x_bounds);
    let view = Viewport::new(x_range, bucket_count(req.max_buckets), axis.x_is_log);
    let cursors = &req.cursor_x[..req.cursor_x.len().min(MAX_CURSORS)];
    let mut traces = Vec::new();
    for (source, document) in req.sources.iter().zip(&documents) {
        let unit = document.signal(&source.signal_id)?.unit.clone();
        let trace = document.samples(&source.signal_id)?;
        let series = trace.query(&view, &source.signal_id, unit);
        let WaveformSeries::Analog {
            unit,
            y_bounds,
            buckets,
            ..
        } = series
        else {
            unreachable!("analog traces have analog series");
        };
        traces.push(OverlayTraceSeries {
            label: source.label.clone(),
            path: source.path.clone(),
            signal_id: source.signal_id.clone(),
            unit,
            y_bounds,
            buckets,
            bode_markers: stability(document, &source.signal_id)?,
            // From the samples themselves, so that they do not depend on what is visible.
            cursor_values: cursors.iter().map(|x| trace.value_at(*x)).collect(),
        });
    }
    let visible = traces.iter().filter(|trace| !trace.buckets.is_empty());
    Ok(WaveformOverlayResponse {
        x_axis_label: axis.x_axis_label.clone(),
        x_unit: axis.x_unit.clone(),
        x_is_log: axis.x_is_log,
        x_bounds,
        x_range,
        y_bounds: union(visible.map(|trace| trace.y_bounds)).unwrap_or_default(),
        traces,
    })
}

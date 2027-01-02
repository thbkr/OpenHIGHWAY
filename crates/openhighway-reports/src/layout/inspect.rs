use openhighway_core::{
    CoreError, LayoutInspectRequest, LayoutInspectResponse, Pick3dRequest, Pick3dResponse, Result,
};
use openhighway_viz_core::{InspectQuery, LayoutDocument, LayoutStore, PlacedDesign, inspect};
use openhighway_workspace::{stage_checkpoints, work_dir};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use super::artifacts::latest_def;
use crate::latest;

/// More would not fit on the screen.
const MAX_HITS: usize = 20;
/// Larger ones would list the whole layout.
const MAX_RADIUS_UM: f64 = 1000.0;

/// Tells what is at a place of a layout: pins, then instances, then other cells, then shapes. Names
/// and nets are known if there is a DEF of the same layout, and slacks if one of the latest critical
/// paths of the project goes through a cell. Blocking when a layout is opened for the first time.
pub fn inspect_layout_point(
    workspace_root: &Path,
    layouts: &LayoutStore,
    request: &LayoutInspectRequest,
) -> Result<LayoutInspectResponse> {
    let id = &request.document_id;
    let numbers = [request.x_um, request.y_um, request.radius_um.unwrap_or(0.0)];
    let is_valid = numbers.iter().all(|v| v.is_finite());
    if !is_valid || !(0.0..=MAX_RADIUS_UM).contains(&numbers[2]) {
        return Err(CoreError::Config(format!(
            "the position must be finite, and the radius between 0 and {MAX_RADIUS_UM} um"
        )));
    }
    let document = layouts.open(id).map_err(|e| match e {
        // To those who ask about a document, it does not matter why there is none.
        CoreError::Config(_) => CoreError::NotFound(format!("layout '{id}'")),
        e => e,
    })?;
    let project = request.project_id.as_deref();
    let project = project.or_else(|| project_of(&document.id));
    let design = design_of(workspace_root, layouts, &document, project)?;
    let query = InspectQuery {
        at_um: [request.x_um, request.y_um],
        radius_um: request.radius_um,
        visible_layers: &request.visible_layers,
    };
    let mut hits = inspect(&document, design.as_deref(), query);
    hits.truncate(MAX_HITS);
    let slacks = match project {
        Some(project) if design.is_some() => worst_slacks(workspace_root, project),
        _ => HashMap::new(),
    };
    for hit in &mut hits {
        if ["pin", "instance", "macro"].contains(&hit.kind.as_str()) {
            hit.worst_slack_ns = slacks.get(&hit.name).copied();
        }
    }
    Ok(LayoutInspectResponse {
        document_id: id.clone(),
        x_um: request.x_um,
        y_um: request.y_um,
        hits,
    })
}

/// Tells what is drawn at a pixel of the three-dimensional view. Names and nets are known if there is a DEF
/// of the same layout. Blocking when a layout is opened for the first time.
pub fn pick_layout_3d(
    workspace_root: &Path,
    layouts: &LayoutStore,
    request: &Pick3dRequest,
) -> Result<Pick3dResponse> {
    let document = layouts.open(&request.viewport.document_id)?;
    let project = request.project_id.as_deref();
    let project = project.or_else(|| project_of(&document.id));
    // Without a DEF, what was hit is still known.
    let design = design_of(workspace_root, layouts, &document, project).unwrap_or_default();
    document.pick_3d(request, design.as_deref())
}

/// Results of a flow are in the directory of their project.
fn project_of(document_id: &str) -> Option<&str> {
    document_id
        .strip_prefix(".openhighway-work/")?
        .split('/')
        .next()
}

/// The DEF of a layout. None if there is no DEF, or only of another design.
fn design_of(
    root: &Path,
    layouts: &LayoutStore,
    document: &LayoutDocument,
    project: Option<&str>,
) -> Result<Option<Arc<PlacedDesign>>> {
    if document.is_def() {
        return layouts.design(&document.id).map(Some);
    }
    let mut candidates = Vec::new();
    // `chip.gds.gz` belongs to `chip.def`.
    let layout = document.id.strip_suffix(".gz").unwrap_or(&document.id);
    if let Some((path, _)) = layout.rsplit_once('.') {
        candidates.push(format!("{path}.def"));
    }
    if let Some(project) = project {
        // The same stage first, and that of the latest one for copies of a layout.
        let stages = stage_checkpoints(root, project)?;
        let mut stages = stages.into_iter();
        let same = stages.find(|stage| stage.gds_path.as_deref() == Some(&document.id));
        candidates.extend(same.and_then(|stage| stage.def_path));
        candidates.extend(latest_def(root, project)?);
    }
    for candidate in candidates {
        match layouts.design(&candidate) {
            Ok(design) if design.name == document.top_cell => return Ok(Some(design)),
            // The shapes are still worth showing without names.
            Ok(_) | Err(_) => {}
        }
    }
    Ok(None)
}

/// Slack of the worst critical path through each cell, or from or to a port.
fn worst_slacks(root: &Path, project: &str) -> HashMap<String, f64> {
    let found = latest(&root.join(work_dir(project))).ok().flatten();
    let mut slacks: HashMap<String, f64> = HashMap::new();
    for path in found.iter().flat_map(|found| &found.paths) {
        let timing = &path.timing;
        let ends = [&timing.startpoint, &timing.endpoint];
        for name in ends.into_iter().chain(&path.cells) {
            let worst = slacks.entry(name.clone()).or_insert(timing.slack_ns);
            *worst = worst.min(timing.slack_ns);
        }
    }
    slacks
}

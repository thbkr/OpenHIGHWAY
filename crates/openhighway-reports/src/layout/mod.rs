//! Shows on a layout what the reports of a flow say about it, and tells what is at a place of it.

mod artifacts;
mod inspect;
mod voltages;

use openhighway_core::{
    DiagnosticSeverity, LayoutHeatmap, LayoutSignoffOverlays, OverlayKind, Result,
    SignoffOverlayMarker,
};
use openhighway_viz_core::{LayoutStore, PlacedDesign};
use openhighway_workspace::{dynamic_power_time, load_dynamic_power, work_dir};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{CriticalPath, drc, latest, modified, read};
use artifacts::Artifacts;
pub(crate) use artifacts::files;
pub use inspect::{inspect_layout_point, pick_layout_3d};
pub use voltages::ir_drop_heatmap;

/// Two areas are the same if their sides are this close.
const SAME_UM: f64 = 0.01;

/// Markers and heatmaps for the latest layout of a project. Empty if there is none yet. What cannot be
/// read is left out, with a warning. Blocking: the layout of a large design takes several seconds.
pub fn layout_overlays(
    workspace_root: &Path,
    project_id: &str,
    layouts: &LayoutStore,
) -> Result<LayoutSignoffOverlays> {
    let work = workspace_root.join(work_dir(project_id));
    let latest = latest(&work)?;
    let backend = latest
        .as_ref()
        .map(|found| found.report.backend_id.as_str());
    let artifacts = Artifacts::find(workspace_root, project_id, backend)?;
    let mut overlays = Overlays {
        root: workspace_root,
        design: None,
        markers: vec![],
        warnings: vec![],
    };
    if let Some(def) = &artifacts.def {
        match layouts.design(def) {
            Ok(design) => overlays.design = Some(design),
            Err(e) => overlays.warn(format!("{def} cannot be read: {e}")),
        }
    }
    for (tool, report) in &artifacts.drc {
        overlays.add_drc(*tool, report);
    }
    if let Some(report) = &artifacts.antennas {
        overlays.add_antennas(report);
    }
    overlays.add_paths(latest.as_ref().map_or(&[], |found| &found.paths));

    let mut heatmaps = Vec::new();
    if let Some(design) = &overlays.design {
        heatmaps.extend(design.density());
        heatmaps.extend(design.congestion());
    }
    let supplies = latest.as_ref().map_or(&[][..], |f| &f.report.ir_drop);
    let (maps, warnings) =
        voltages::heatmaps(&artifacts.voltages, supplies, overlays.design.as_deref());
    heatmaps.extend(maps);
    overlays.warnings.extend(warnings);
    heatmaps.extend(overlays.dynamic_ir_drop(project_id, artifacts.def.as_deref()));
    Ok(LayoutSignoffOverlays {
        project_id: project_id.into(),
        markers: overlays.markers,
        heatmaps,
        warnings: overlays.warnings,
    })
}

/// The program that wrote a list of violations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrcTool {
    Router,
    Magic,
    KLayout,
}

struct Overlays<'a> {
    root: &'a Path,
    design: Option<Arc<PlacedDesign>>,
    markers: Vec<SignoffOverlayMarker>,
    warnings: Vec<String>,
}

impl Overlays<'_> {
    fn warn(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    /// The map of the last analysis with switching activity, unless the design has another layout by now.
    fn dynamic_ir_drop(&mut self, project_id: &str, def: Option<&str>) -> Option<LayoutHeatmap> {
        let result = load_dynamic_power(self.root, project_id).ok()??;
        let map = result.heatmap?;
        let is_same = |die: [f64; 4]| {
            let sides = die.into_iter().zip(map.bounds_um);
            sides.into_iter().all(|(a, b)| (a - b).abs() < SAME_UM)
        };
        if self.design.as_ref().is_some_and(|d| !is_same(d.die_um)) {
            self.warn(
                "The dynamic IR drop is that of an earlier layout, so it is not shown. Run the dynamic power analysis again".into(),
            );
            return None;
        }
        let made = def.and_then(|def| modified(&self.root.join(def)));
        if made > dynamic_power_time(self.root, project_id) {
            self.warn(
                "The layout was made again after the analysis of its dynamic IR drop. Run the dynamic power analysis again".into(),
            );
        }
        Some(map)
    }

    /// As in all responses: relative to the workspace, with `/`.
    fn shown(&self, file: &Path) -> String {
        let inside = file.strip_prefix(self.root).unwrap_or(file);
        let parts = inside.iter().map(|part| part.to_string_lossy());
        parts.collect::<Vec<_>>().join("/")
    }

    fn read(&mut self, file: &Path) -> Option<String> {
        let text = read(file);
        if text.is_none() {
            let shown = self.shown(file);
            self.warn(format!("{shown} cannot be read"));
        }
        text
    }

    fn add_drc(&mut self, tool: DrcTool, file: &PathBuf) {
        let Some(report) = self.read(file) else {
            return;
        };
        let violations = match tool {
            DrcTool::Router => drc::route(&report),
            DrcTool::Magic => drc::magic(&report),
            DrcTool::KLayout => drc::klayout(&report),
        };
        let shown = self.shown(file);
        let found = violations.found.len();
        if violations.total > found as u64 {
            self.warn(format!(
                "Only {found} of the {} violations in {shown} are shown",
                violations.total
            ));
        }
        let markers = violations.found.into_iter().map(|v| SignoffOverlayMarker {
            id: v.id,
            kind: OverlayKind::DrcViolation,
            severity: DiagnosticSeverity::Error,
            label: v.label,
            rule: Some(v.rule),
            bounds_um: v.bounds_um,
            details: v.details,
            waypoints_um: vec![],
            source_file: Some(shown.clone()),
            source_line: Some(v.line),
        });
        self.markers.extend(markers);
    }

    /// The report has no positions. They are those of the cells whose gates are at risk.
    fn add_antennas(&mut self, file: &Path) {
        let Some(report) = self.read(file) else {
            return;
        };
        let shown = self.shown(file);
        let violations = drc::antennas(&report);
        let total = violations.len();
        let mut found = 0;
        for (number, violation) in (1..).zip(violations.iter().take(drc::MAX_DRC_MARKERS)) {
            let pin = violation.pin.replace('\\', "");
            let Some(bounds_um) = self.design.as_ref().and_then(|d| place(d, &pin)) else {
                continue;
            };
            found += 1;
            let (net, layer) = (violation.net.replace('\\', ""), &violation.layer);
            self.markers.push(SignoffOverlayMarker {
                id: format!("antenna-{number}"),
                kind: OverlayKind::AntennaViolation,
                severity: DiagnosticSeverity::Error,
                label: format!("Antenna on {layer}: {net} at {pin}"),
                rule: Some(format!("{layer} {}", violation.rule.to_lowercase())),
                bounds_um,
                details: Some(format!(
                    "{} ratio {:.2} of net {net}, at most {:.2} allowed",
                    violation.rule, violation.ratio, violation.limit
                )),
                waypoints_um: vec![],
                source_file: Some(shown.clone()),
                source_line: Some(violation.line),
            });
        }
        if found < total {
            self.warn(format!(
                "Only {found} of the {total} antenna violations in {shown} can be shown"
            ));
        }
    }

    /// Lines along the critical paths, from cell to cell.
    fn add_paths(&mut self, paths: &[CriticalPath]) {
        let Some(design) = self.design.clone() else {
            return;
        };
        let mut missing = 0;
        for path in paths {
            let timing = &path.timing;
            // Ports are only known as the ends. The same cell may come several times in a row.
            let ends = [&timing.startpoint, &timing.endpoint];
            let mut names = vec![ends[0]];
            names.extend(&path.cells);
            names.push(ends[1]);
            names.dedup();
            let places = names.iter().filter_map(|name| place(&design, name));
            let places: Vec<[f64; 4]> = places.collect();
            let mut waypoints: Vec<[f64; 2]> = places.iter().map(middle).collect();
            waypoints.dedup();
            let Some(bounds_um) = places.into_iter().reduce(enclosing) else {
                missing += 1;
                continue;
            };
            let slack = timing.slack_ns;
            let kind = &timing.path_type;
            let mut details = vec![format!("{} to {}", timing.startpoint, timing.endpoint)];
            details.extend(timing.clock_group.as_ref().map(|c| format!("clock {c}")));
            details.extend(timing.corner.as_ref().map(|c| format!("corner {c}")));
            let levels = timing.logic_levels;
            details.extend(levels.map(|n| format!("{n} logic levels")));
            self.markers.push(SignoffOverlayMarker {
                id: format!("timing-{kind}-{}", timing.rank),
                kind: OverlayKind::TimingPath,
                severity: match slack < 0.0 {
                    true => DiagnosticSeverity::Error,
                    false => DiagnosticSeverity::Info,
                },
                label: format!("Critical {kind} path {} (slack {slack:.3} ns)", timing.rank),
                rule: Some(kind.clone()),
                bounds_um,
                details: Some(details.join(", ")),
                waypoints_um: waypoints,
                source_file: Some(self.shown(&path.file)),
                source_line: Some(path.line),
            });
        }
        if missing > 0 {
            self.warn(format!(
                "{missing} critical paths are not shown: none of their cells is in the layout"
            ));
        }
    }
}

/// Box of an instance, of the instance of a pin such as `u1/A`, or of a port.
fn place(design: &PlacedDesign, name: &str) -> Option<[f64; 4]> {
    let instance = |name: &str| design.instance(name).map(|i| i.bounds_um);
    instance(name)
        .or_else(|| design.pin(name).map(|pin| pin.bounds_um))
        .or_else(|| instance(name.rsplit_once('/')?.0))
}

fn middle(b: &[f64; 4]) -> [f64; 2] {
    [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0].map(|um| (um * 1e6).round() / 1e6)
}

fn enclosing(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

#[cfg(test)]
mod tests;

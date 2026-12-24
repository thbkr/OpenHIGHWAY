//! What the flow backends have in common: reading project settings, and turning results of the
//! tools into markers and layouts for the viewer.

use openhighway_core::{
    CoreError, LogSeverity, OverlayKind, OverlayMarker, ProjectManifest, Result, RunMetrics,
};
use openhighway_executor::ExecContext;

mod power;
mod settings;

pub use openhighway_viz_core::{
    Area, DieSize, EdgePins, MacroPower, Orientation, PlacedMacro, edge_pins, macro_references,
    other_pins, placed_macros, powered_macros,
};
pub use openhighway_workspace::{is_plain_path, is_systemverilog, is_verilog_header};
pub use power::{FIND_INSTANCES, GridStyle, MACRO_GRID, macro_grids};
pub use settings::{Settings, check, is_identifier, is_name_char, work_dir};

/// Makes slang read all files as one, like the other tools do. Otherwise, macros of a listed header
/// are unknown to the files after it, and a package in it is defined again where it is included.
pub const SLANG_SINGLE_UNIT: &str = "--single-unit";

/// `RunMetrics::extra` key holding the `OverlayMarker` list.
pub const OVERLAY_MARKERS_KEY: &str = "overlay_markers";
/// `RunMetrics::extra` key holding the `document_id` of the final layout.
pub const LAYOUT_DOCUMENT_KEY: &str = "layout_document";
/// Broken routing can produce a million violations. The metrics still have the full count.
pub const MAX_DRC_MARKERS: usize = 2000;

/// Only a missing file counts as absent. Taking a failed connection for one would make `prepare`
/// keep the results of an outdated configuration.
pub async fn read_if_exists(ctx: &ExecContext, path: &str) -> Result<Option<String>> {
    match ctx.runtime.read_text_file(path).await {
        Ok(text) => Ok(Some(text)),
        Err(CoreError::NotFound(_)) => Ok(None),
        Err(CoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Directories of the headers among the source files.
pub fn include_dirs(sources: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for file in sources.iter().filter(|file| is_verilog_header(file)) {
        let dir = file.rsplit_once('/').map_or(".", |(dir, _)| dir);
        if !dirs.iter().any(|known| known == dir) {
            dirs.push(dir.into());
        }
    }
    dirs
}

/// Files of the macros that the tools read.
pub fn macro_files(project: &ProjectManifest) -> Vec<String> {
    let files = project.macros.iter().flat_map(|reference| {
        let library = reference.lib_path.as_ref();
        [&reference.lef_path, &reference.gds_path]
            .into_iter()
            .chain(library)
    });
    files.filter(|file| !file.is_empty()).cloned().collect()
}

/// Brings the final layout and its markers to the local workspace, where the viewer opens them.
pub async fn publish_layout(ctx: &ExecContext, gds: &str, metrics: &mut RunMetrics) -> Result<()> {
    let markers = metrics.extra.get(OVERLAY_MARKERS_KEY);
    let markers = markers.map_or("[]".into(), |m| m.to_string());
    // Next to the layout: cleaning the results removes both.
    let markers_path = format!("{gds}.markers.json");
    ctx.runtime.write_text_file(&markers_path, &markers).await?;
    ctx.fetch_artifact(&markers_path).await?;
    ctx.fetch_artifact(gds).await?;
    ctx.log(LogSeverity::Info, format!("Layout ready: {gds}"))
        .await;
    metrics.extra.insert(LAYOUT_DOCUMENT_KEY.into(), gds.into());
    Ok(())
}

/// Parses TritonRoute (OpenROAD detailed routing) violations. Returns capped markers and the total violation count.
pub fn drc_markers(report: &str) -> (Vec<OverlayMarker>, u64) {
    let mut markers = Vec::new();
    let mut total = 0u64;
    let (mut rule, mut sources) = ("", "");
    for line in report.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("violation type:") {
            (rule, sources) = (value.trim(), "");
        } else if let Some(value) = line.strip_prefix("srcs:") {
            sources = value.trim();
        } else if let Some(value) = line.strip_prefix("bbox =") {
            total += 1;
            if markers.len() == MAX_DRC_MARKERS {
                continue;
            }
            let (coords, layer) = value.split_once(" on Layer ").unwrap_or((value, "?"));
            if let [x1, y1, x2, y2] = numbers(coords)[..] {
                markers.push(OverlayMarker {
                    id: format!("drc-{total}"),
                    kind: OverlayKind::DrcViolation,
                    label: format!("{rule} ({})", layer.trim()),
                    bounds_um: [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)],
                    details: Some(sources.replace('\\', "")).filter(|s| !s.is_empty()),
                });
            }
        }
    }
    (markers, total)
}

/// All numbers in a text, whatever separates them.
pub fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c)))
        .filter_map(|t| t.parse().ok())
        .collect()
}

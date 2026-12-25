//! What the flow backends have in common: reading project settings, and turning results of the
//! tools into markers and layouts for the viewer.

use openhighway_core::{CoreError, LogSeverity, ProjectManifest, Result, RunMetrics};
use openhighway_executor::ExecContext;

mod instances;
mod power;
mod settings;

pub use instances::{INSTANCE_COUNTS_KEY, InstanceCounts, log_instance_counts};
pub use openhighway_viz_core::{
    Area, Chip, DieSize, EdgePins, MacroPower, Orientation, PlacedMacro, edge_pins,
    macro_references, other_pins, padring_problem, placed_macros, powered_macros,
};
pub use openhighway_workspace::{is_circuit, is_plain_path, is_systemverilog, is_verilog_header};
pub use power::{FIND_INSTANCES, GridStyle, MACRO_GRID, macro_grids};
pub use settings::{Settings, check, is_identifier, is_name_char, work_dir};

/// Makes slang read all files as one, like the other tools do. Otherwise, macros of a listed header
/// are unknown to the files after it, and a package in it is defined again where it is included.
pub const SLANG_SINGLE_UNIT: &str = "--single-unit";

/// `RunMetrics::extra` key holding the `OverlayMarker` list.
pub const OVERLAY_MARKERS_KEY: &str = "overlay_markers";
/// `RunMetrics::extra` key holding the `document_id` of the final layout.
pub const LAYOUT_DOCUMENT_KEY: &str = "layout_document";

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

/// The project as flows for digital designs see it: without the netlists and schematics that a mixed-signal
/// project has among its sources.
pub fn without_circuits(project: &ProjectManifest) -> ProjectManifest {
    let mut project = project.clone();
    project.source_files.retain(|file| !is_circuit(file));
    project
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

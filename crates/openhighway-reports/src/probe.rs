//! Finds the cells of a netlist in the layout and in the sources.

use openhighway_rtl::{RtlIndex, RtlLocation};
use openhighway_viz_core::{LayoutStore, PlacedDesign};
use openhighway_workspace::{OUTPUTS_DIR, Workspace};
use std::path::Path;
use std::sync::Arc;

use crate::layout::place;
use crate::netlist::{design_of_config, sources_of_config};

/// Where the sources are not known, this much of the workspace is searched.
const MAX_FILES: usize = 1_000;
const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) struct Probe {
    /// The layout, as a path in the workspace.
    pub(crate) layout: Option<String>,
    design: Option<Arc<PlacedDesign>>,
    rtl: RtlIndex,
    top: String,
}

impl Probe {
    /// `work` is the directory of the last run, and `layout` a path in the workspace. Whatever cannot be read is
    /// left out, with a warning if it is the layout.
    pub(crate) fn new(
        root: &Path,
        work: &Path,
        layout: Option<String>,
        layouts: &LayoutStore,
        warnings: &mut Vec<String>,
    ) -> Self {
        let layout = layout.filter(|file| root.join(file).is_file());
        // Only a DEF has the names of the cells.
        let is_def = |file: &&String| file.to_ascii_lowercase().ends_with(".def");
        let design = layout.as_ref().filter(is_def).and_then(|def| {
            let design = layouts.design(def);
            let problem = design.as_ref().err();
            warnings.extend(problem.map(|e| format!("{def} cannot be read: {e}")));
            design.ok()
        });
        let top = design.as_ref().map(|design| design.name.clone());
        let top = top.filter(|name| !name.is_empty());
        Self {
            layout,
            design,
            rtl: RtlIndex::new(&sources(root, work)),
            top: top.or_else(|| design_of_config(work)).unwrap_or_default(),
        }
    }

    /// Where an instance or a port of the chip is.
    pub(crate) fn bounds_um(&self, name: &str) -> Option<[f64; 4]> {
        let design = self.design.as_ref()?;
        place(design, name).or_else(|| place(design, &name.replace('\\', "")))
    }

    pub(crate) fn is_macro(&self, instance: &str) -> bool {
        let instance = instance.replace('\\', "");
        let placed = self.design.as_ref().and_then(|d| d.instance(&instance));
        placed.is_some_and(|placed| placed.is_macro)
    }

    /// The line that a cell comes from: that of the register or signal it is named after, or else of the net
    /// that it drives, or else of its submodule. None for a nameless gate of the top module.
    pub(crate) fn rtl(&self, instance: &str, net: Option<&str>) -> Option<RtlLocation> {
        self.rtl_below(&self.top, instance, net)
    }

    /// Like [`Self::rtl`], for names that begin in another module.
    pub(crate) fn rtl_below(
        &self,
        top: &str,
        instance: &str,
        net: Option<&str>,
    ) -> Option<RtlLocation> {
        let net = || self.rtl.declaration(top, net?);
        let own = self.rtl.declaration(top, instance);
        own.or_else(net)
            .or_else(|| self.rtl.enclosing(top, instance))
    }
}

/// The RTL that the last run was made of, or else everything in the workspace.
fn sources(root: &Path, work: &Path) -> Vec<(String, String)> {
    let Ok(workspace) = Workspace::open(root) else {
        return vec![];
    };
    let read = |path: String| Some((path.clone(), workspace.read_lossy(&path).ok()?));
    let used: Vec<_> = sources_of_config(work)
        .into_iter()
        .filter_map(read)
        .collect();
    if !used.is_empty() {
        return used;
    }
    let mut left = MAX_BYTES;
    let entries = workspace.tree("").unwrap_or_default().into_iter();
    let found = entries.filter(|entry| {
        let extension = Path::new(&entry.path).extension();
        // Copies of netlists are no sources.
        let is_output = entry.path.starts_with(&format!("{OUTPUTS_DIR}/"));
        let is_rtl = !entry.is_dir && extension.is_some_and(|e| e == "v" || e == "sv");
        is_rtl && !is_output
    });
    let fitting = found.take(MAX_FILES).take_while(|entry| {
        let size = std::fs::metadata(root.join(&entry.path)).map_or(0, |m| m.len());
        left = left.saturating_sub(size);
        left > 0
    });
    fitting.filter_map(|entry| read(entry.path)).collect()
}

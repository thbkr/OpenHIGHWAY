//! Places for macros that only have an `origin_um` in the macro library, and none in the floorplan.

use openhighway_core::{DiagnosticSeverity, MacroInstancePlacement, ProjectManifest};
use openhighway_workspace::{Workspace, is_verilog, is_verilog_header, map_setting};

use crate::macro_checks::{MacroProblem, design};
use crate::macro_pins::listed;

/// Additional settings of the backends that place macros.
const LIBRELANE_PLACES: (&str, [&str; 2]) = ("extra_json", ["MACROS", "MACRO_PLACEMENT_CFG"]);
const ORFS_PLACES: (&str, [&str; 2]) =
    ("extra_mk_vars", ["MACRO_PLACEMENT_TCL", "MACRO_PLACEMENT"]);

/// Adds the origins of macros to the floorplan, as long as nothing else says where they are. An origin does
/// not name an instance, so the RTL has to have exactly one of the macro. Returns what could not be used.
/// Reads the sources, but only if there is such a macro.
pub fn place_origins(workspace: &Workspace, project: &mut ProjectManifest) -> Vec<MacroProblem> {
    let is_flow = ["orfs", "librelane"].contains(&project.backend_id.as_str());
    let plan = project.floorplan.as_ref();
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let open = project.macros.iter().filter_map(|reference| {
        let origin = reference.origin_um?;
        let is_placed = placements.iter().any(|p| p.macro_name == reference.name);
        (!is_placed).then(|| (reference.clone(), origin))
    });
    let open: Vec<_> = open.collect();
    if !is_flow || open.is_empty() || has_own_places(project) {
        return vec![];
    }
    let files = project.source_files.iter();
    let files = files.filter(|path| is_verilog(path) || is_verilog_header(path));
    let texts = files.map(|path| Some((path.clone(), workspace.read_lossy(path).ok()?)));
    let sources: Option<Vec<(String, String)>> = texts.collect();
    let design = sources.and_then(|sources| design(project, &sources));

    let (mut placed, mut problems) = (Vec::new(), Vec::new());
    for (reference, (x_um, y_um)) in open {
        let name = &reference.name;
        let instances = design.iter().flat_map(|design| &design.instances.instances);
        let own = instances.filter(|instance| instance.module_name == *name);
        let own: Vec<&str> = own
            .map(|instance| instance.instance_name.as_str())
            .collect();
        let reason = match own[..] {
            [instance] => {
                let given = reference.orientation.as_deref().map(str::trim);
                placed.push(MacroInstancePlacement {
                    instance_name: instance.into(),
                    macro_name: name.clone(),
                    x_um,
                    y_um,
                    orientation: given.filter(|o| !o.is_empty()).unwrap_or("N").into(),
                    halo_um: None,
                    locked: true,
                });
                continue;
            }
            [] if design.is_none() => "the sources cannot be read here".to_string(),
            [] => "the RTL has no instance of it".to_string(),
            _ => format!("the RTL has several instances of it ({})", listed(&own)),
        };
        problems.push(MacroProblem {
            severity: DiagnosticSeverity::Warning,
            code: "macro_origin_ignored",
            instance: None,
            message: format!(
                "The macro '{name}' has the origin ({x_um}, {y_um}) um, which is not used, because {reason}. Place its instances in the floorplan editor"
            ),
        });
    }
    if !placed.is_empty() {
        let plan = project.floorplan.get_or_insert_default();
        plan.macro_placements.extend(placed);
    }
    problems
}

fn has_own_places(project: &ProjectManifest) -> bool {
    let (setting, names) = match project.backend_id.as_str() {
        "librelane" => LIBRELANE_PLACES,
        _ => ORFS_PLACES,
    };
    let settings = map_setting(project, setting).unwrap_or_default();
    names.iter().any(|name| settings.contains_key(*name))
}

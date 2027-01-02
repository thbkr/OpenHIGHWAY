use openhighway_core::{PreflightRequest, ProjectManifest};
use openhighway_workspace::Workspace;
use serde_json::json;

use crate::{place_origins, preflight};

/// A directory with files that goes away with it.
struct Files(std::path::PathBuf);

impl Files {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let name = format!("openhighway-v083-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self(dir)
    }

    fn workspace(&self) -> Workspace {
        Workspace::open(&self.0).unwrap()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const TOP: &str = "module top (input clk, output q);
  sub u_sub (.clk(clk), .q(q));
endmodule
module sub (input clk, output q);
  bias u_bias (.en(clk), .out(q));
  ram u_ram0 (.clk(clk));
  ram u_ram1 (.clk(clk));
endmodule
";

fn macro_project(backend: &str, macros: &[(&str, Option<[f64; 2]>)]) -> ProjectManifest {
    let macros = macros.iter().map(|(name, origin)| {
        json!({
            "name": name, "lef_path": format!("ip/{name}.lef"), "gds_path": format!("ip/{name}.gds"),
            "lib_path": null, "origin_um": origin, "orientation": null,
        })
    });
    serde_json::from_value(json!({
        "id": "p", "name": "p", "domain": "digital", "top_module": "top", "source_files": ["top.v"],
        "pdk": "gf180mcuD", "backend_id": backend, "target": {"kind": "local"}, "config": {},
        "macros": macros.collect::<Vec<_>>(),
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap()
}

#[test]
fn origins_of_macros_are_places_without_a_floorplan() {
    let files = Files::new("origins", &[("top.v", TOP)]);
    let workspace = files.workspace();
    let origin = Some([20.0, 30.5]);
    let places = |project: &ProjectManifest| -> Vec<(String, f64, f64, String)> {
        let plan = project.floorplan.iter();
        let places = plan.flat_map(|plan| plan.macro_placements.clone());
        places
            .map(|p| (p.instance_name, p.x_um, p.y_um, p.orientation))
            .collect()
    };
    for backend in ["orfs", "librelane"] {
        let mut project = macro_project(backend, &[("bias", origin)]);
        project.macros[0].orientation = Some("FS".into());
        assert_eq!(place_origins(&workspace, &mut project), []);
        let expected = ("u_sub.u_bias".to_string(), 20.0, 30.5, "FS".to_string());
        assert_eq!(places(&project), [expected]);
        // The floorplan counts if it has the macro.
        let plan = project.floorplan.as_mut().unwrap();
        plan.macro_placements[0].x_um = 100.0;
        assert_eq!(place_origins(&workspace, &mut project), []);
        assert_eq!(places(&project)[0].1, 100.0);

        // Two instances cannot be at the same place, and an instance that is not there at none.
        let mut project =
            macro_project(backend, &[("ram", origin), ("rom", origin), ("bias", None)]);
        let problems = place_origins(&workspace, &mut project);
        assert!(project.floorplan.is_none());
        let codes: Vec<&str> = problems.iter().map(|p| p.code).collect();
        assert_eq!(codes, ["macro_origin_ignored"; 2]);
        let several = "'ram' has the origin (20, 30.5) um, which is not used, because the RTL has several \
                       instances of it (u_sub.u_ram0, u_sub.u_ram1)";
        assert!(problems[0].message.contains(several), "{problems:?}");
        assert!(problems[1].message.contains("no instance of it"));
    }

    // The preflight sees the same as a run.
    let issues = |project: ProjectManifest| -> Vec<String> {
        let report = preflight(&workspace, &PreflightRequest { project }).unwrap();
        report.issues.into_iter().map(|issue| issue.code).collect()
    };
    let unplaced = "unplaced_macro".to_string();
    let codes = issues(macro_project("librelane", &[("bias", None)]));
    assert!(codes.contains(&unplaced), "{codes:?}");
    let codes = issues(macro_project("librelane", &[("bias", origin)]));
    assert!(!codes.contains(&unplaced), "{codes:?}");
    let codes = issues(macro_project("orfs", &[("ram", origin)]));
    assert!(codes.contains(&"macro_origin_ignored".to_string()));
}

#[test]
fn origins_do_not_replace_what_users_have_set() {
    let files = Files::new("own-places", &[("top.v", TOP)]);
    let workspace = files.workspace();
    let origin = Some([20.0, 30.5]);
    for (backend, key, value) in [
        (
            "orfs",
            "extra_mk_vars",
            json!({"MACRO_PLACEMENT_TCL": "place.tcl"}),
        ),
        (
            "librelane",
            "extra_json",
            json!({"MACRO_PLACEMENT_CFG": "place.cfg"}),
        ),
    ] {
        let mut project = macro_project(backend, &[("bias", origin)]);
        project.config.insert(key.into(), value);
        assert_eq!(place_origins(&workspace, &mut project), []);
        assert!(project.floorplan.is_none());
    }
    // Sources that are only on the execution target.
    let mut project = macro_project("orfs", &[("bias", origin)]);
    project.source_files.push("remote.v".into());
    let problems = place_origins(&workspace, &mut project);
    assert!(problems[0].message.contains("cannot be read here"));
}

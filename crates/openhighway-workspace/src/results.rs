//! Finds files that a flow left in the work directory of a project.

use openhighway_core::{LecTargetStage, ProjectManifest};
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::paths::{portable as portable_path, result_path, work_dir};
use crate::python_json::parse_python_json;

/// Where LibreLane puts the results of a project.
pub const LIBRELANE_RUN: &str = "runs/openhighway";

/// Results of ORFS whose power can be analyzed, with what belongs to them.
const ORFS_DESIGNS: [&str; 9] = [
    "6_final.odb",
    "6_final.v",
    "6_final.sdc",
    "6_final.spef",
    "5_route.odb",
    "5_route.sdc",
    "1_synth.odb",
    "1_synth.v",
    "1_synth.sdc",
];
/// The same as stages of LibreLane.
const LIBRELANE_DESIGNS: [&str; 3] = ["synth", "route", "signoff"];

/// Where the netlist of a stage may be, relative to the workspace. `*` stands for any part of a name. Only the
/// results of the backend and the PDK of the project count, unless the backend makes no netlists itself.
pub fn netlist_patterns(project: &ProjectManifest, stage: LecTargetStage) -> Vec<String> {
    let (work, top) = (work_dir(&project.id), project.top_module.trim());
    let pdk = match project.backend_id.as_str() {
        "orfs" => project.pdk.trim(),
        _ => "*",
    };
    let orfs = format!("{work}/results/{pdk}/{top}/*");
    let librelane = format!("{work}/{LIBRELANE_RUN}");
    let (orfs, librelane) = match stage {
        LecTargetStage::PostSynth => (
            vec![format!("{orfs}/1_synth.v"), format!("{orfs}/1_2_yosys.v")],
            format!("{librelane}/*-yosys-synthesis*/{top}.nl.v"),
        ),
        LecTargetStage::PostPnr => (
            vec![format!("{orfs}/6_final.v")],
            format!("{librelane}/final/nl/{top}.nl.v"),
        ),
    };
    match project.backend_id.as_str() {
        "orfs" => orfs,
        "librelane" => vec![librelane],
        _ => orfs.into_iter().chain([librelane]).collect(),
    }
}

/// The netlist that the latest run of a project left in a stage, relative to the workspace.
pub fn stage_netlist(
    workspace_root: &Path,
    project: &ProjectManifest,
    stage: LecTargetStage,
) -> Option<String> {
    newest_file(workspace_root, &netlist_patterns(project, stage))
}

/// The results that an analysis of dynamic power chooses from, relative to the workspace. Some may be missing.
/// Only those of the active backend and PDK count.
pub(crate) fn power_inputs(workspace_root: &Path, project: &ProjectManifest) -> Vec<String> {
    let work = work_dir(&project.id);
    match project.backend_id.as_str() {
        "orfs" => {
            let (pdk, top) = (project.pdk.trim(), project.top_module.trim());
            let results = ORFS_DESIGNS.iter();
            results
                .map(|file| format!("{work}/results/{pdk}/{top}/base/{file}"))
                .collect()
        }
        "librelane" => librelane_designs(workspace_root, &work),
        _ => vec![],
    }
}

/// The states of the stages with a netlist or a routed layout, and what these name.
fn librelane_designs(workspace_root: &Path, work: &str) -> Vec<String> {
    let run = format!("{work}/{LIBRELANE_RUN}");
    let read = |path: &str| {
        let text = std::fs::read_to_string(workspace_root.join(path)).ok()?;
        parse_python_json(&text).ok()
    };
    let progress = read(&format!("{work}/stages.json")).unwrap_or_default();
    let settings = read(&format!("{run}/resolved.json")).unwrap_or_default();
    let corner = settings["DEFAULT_CORNER"].as_str().unwrap_or_default();
    let states = matching_files(workspace_root, &format!("{run}/*-*/state_out.json"));
    let number_of = |state: &str| -> Option<u64> {
        let step = state.strip_prefix(&run)?.trim_start_matches('/');
        step.split_once('-')?.0.parse().ok()
    };
    let mut files = Vec::new();
    for stage in progress["stages"].as_array().into_iter().flatten() {
        let is_wanted = |id: &str| LIBRELANE_DESIGNS.contains(&id);
        if !stage["node_id"].as_str().is_some_and(is_wanted) {
            continue;
        }
        let last = stage["last_step"].as_u64();
        let mut own = states.iter().filter(|state| number_of(state) == last);
        let Some(path) = own.next() else { continue };
        let state = read(path).unwrap_or_default();
        let views = ["odb", "nl", "sdc"].map(|view| &state[view]);
        // One for each corner of the wires, by a pattern for the names of the corners.
        let parasitics = state["spef"].as_object().into_iter().flatten();
        let parasitics = parasitics.filter(|(pattern, _)| is_match(corner, pattern));
        let views = views.into_iter().chain(parasitics.map(|(_, path)| path));
        files.push(path.clone());
        files.extend(
            views
                .filter_map(Value::as_str)
                .map(|p| result_path(p).into()),
        );
    }
    files
}

/// The newest file that matches one of the patterns. All paths are relative to the workspace.
pub fn newest_file(workspace_root: &Path, patterns: &[String]) -> Option<String> {
    let files = patterns
        .iter()
        .flat_map(|p| matching_files(workspace_root, p));
    let files = files.filter_map(|file| {
        // Interrupted tools leave empty files.
        let metadata = workspace_root.join(&file).metadata().ok()?;
        let has_content = metadata.len() > 0;
        Some((metadata.modified().ok()?, file)).filter(|_| has_content)
    });
    Some(files.max()?.1)
}

/// All files that match a pattern, sorted. All paths are relative to the workspace.
pub fn matching_files(workspace_root: &Path, pattern: &str) -> Vec<String> {
    let mut found = vec![workspace_root.to_path_buf()];
    for part in pattern.split('/') {
        if !part.contains('*') {
            found.iter_mut().for_each(|path| path.push(part));
            continue;
        }
        let entries = found.iter().filter_map(|dir| dir.read_dir().ok());
        let entries = entries.flat_map(|entries| entries.flatten());
        let entries = entries.filter(|e| is_match(&e.file_name().to_string_lossy(), part));
        found = entries.map(|entry| entry.path()).collect::<Vec<PathBuf>>();
    }
    let files = found.iter().filter(|path| path.is_file());
    let files = files.filter_map(|path| path.strip_prefix(workspace_root).ok());
    let mut files: Vec<String> = files.map(portable_path).collect();
    files.sort();
    files
}

fn is_match(name: &str, pattern: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return name == pattern;
    };
    let Some(name) = name.strip_prefix(start) else {
        return false;
    };
    // Each part at its first occurrence, and the last one at the end.
    let ends = name.char_indices().map(|(i, _)| i).chain([name.len()]);
    ends.into_iter().any(|i| is_match(&name[i..], rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn names_match_patterns() {
        for (name, pattern) in [
            ("a.v", "a.v"),
            ("base", "*"),
            ("06-yosys-synthesis", "*-yosys-synthesis*"),
            ("06-yosys-synthesis-1", "*-yosys-synthesis*"),
            ("a-b-b", "a*-b"),
        ] {
            assert!(is_match(name, pattern), "{name} {pattern}");
        }
        for (name, pattern) in [("a.v", "b.v"), ("a-b-c", "a*-b"), ("yosys", "*-yosys*")] {
            assert!(!is_match(name, pattern), "{name} {pattern}");
        }
    }

    #[test]
    fn the_newest_netlist_counts() {
        let root = tempfile_dir("results");
        let write = |path: &str, age: u64, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let time = std::time::SystemTime::now() - Duration::from_secs(age);
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
        };
        let project = |backend_id: &str, pdk: &str| -> ProjectManifest {
            let project = json!({
                "id": "p", "name": "p", "domain": "digital", "pdk": pdk,
                "backend_id": backend_id, "top_module": "top", "source_files": [],
                "target": {"kind": "local"}, "config": {}, "macros": [],
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            });
            serde_json::from_value(project).unwrap()
        };
        let any = project("spice", "sky130A");
        let find = |stage| stage_netlist(&root, &any, stage);
        assert_eq!(find(LecTargetStage::PostSynth), None);
        let orfs = ".openhighway-work/p/results/sky130hd/top/base/1_2_yosys.v";
        let librelane = ".openhighway-work/p/runs/openhighway/06-yosys-synthesis/top.nl.v";
        write(orfs, 100, "module");
        write(librelane, 200, "module");
        write(
            ".openhighway-work/p/results/sky130hd/other/base/1_2_yosys.v",
            0,
            "module",
        );
        write(
            ".openhighway-work/p/results/nangate45/top/base/1_2_yosys.v",
            0,
            "",
        );
        assert_eq!(find(LecTargetStage::PostSynth).as_deref(), Some(orfs));
        write(librelane, 50, "module");
        assert_eq!(find(LecTargetStage::PostSynth).as_deref(), Some(librelane));
        assert_eq!(find(LecTargetStage::PostPnr), None);

        // Those of other backends and PDKs are not about the project as it is.
        for (backend_id, pdk, expected) in [
            ("orfs", "sky130hd", Some(orfs)),
            ("orfs", "nangate45", None),
            ("librelane", "sky130A", Some(librelane)),
        ] {
            let project = project(backend_id, pdk);
            let found = stage_netlist(&root, &project, LecTargetStage::PostSynth);
            assert_eq!(found.as_deref(), expected, "{backend_id} {pdk}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn tempfile_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openhighway-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}

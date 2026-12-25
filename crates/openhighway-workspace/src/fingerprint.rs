//! Recognizes whether the inputs of a run have changed since.

use openhighway_core::{ProjectManifest, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

use crate::files::Workspace;

/// Changes whenever the same inputs get another fingerprint.
const VERSION: &str = "openhighway-inputs-1";

/// SHA-256 of everything that decides the results of a flow: the top module, the PDK, the backend, the
/// configuration, macros, floorplan and analyses, and the content of all files that these name. The name
/// of the project, its execution target and its testbenches make no difference.
///
/// Files that cannot be read count as missing. Blocking: macros may be large.
pub fn sources_fingerprint(workspace_root: &Path, project: &ProjectManifest) -> Result<String> {
    let workspace = Workspace::open(workspace_root)?;
    let mut settings = json!({
        "backend_id": project.backend_id,
        "pdk": project.pdk,
        "top_module": project.top_module,
        "source_files": project.source_files,
        "config": project.config,
        "macros": project.macros,
        "floorplan": project.floorplan,
        "analog_setup": project.analog_setup,
    });
    // Whether they are sorted anyway depends on a feature of `serde_json` that the desktop app enables.
    settings.sort_all_objects();

    let mut hasher = Sha256::new();
    add(&mut hasher, VERSION.as_bytes());
    add(&mut hasher, settings.to_string().as_bytes());
    for file in input_files(project) {
        // Other settings are not files, so there is no need to tell them from missing ones.
        if let Some(digest) = file_digest(&workspace, file) {
            add(&mut hasher, file.as_bytes());
            add(&mut hasher, &digest);
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// With its length, so that no two lists of parts look the same.
fn add(hasher: &mut Sha256, part: &[u8]) {
    hasher.update((part.len() as u64).to_le_bytes());
    hasher.update(part);
}

/// Sources, files of macros, and every setting that may be the path of a file.
fn input_files(project: &ProjectManifest) -> Vec<&str> {
    let mut files: Vec<&str> = project.source_files.iter().map(String::as_str).collect();
    for reference in &project.macros {
        files.extend([reference.lef_path.as_str(), &reference.gds_path]);
        files.extend(reference.lib_path.as_deref());
    }
    for value in project.config.values() {
        match value {
            Value::String(text) => files.push(text),
            Value::Array(items) => files.extend(items.iter().filter_map(Value::as_str)),
            _ => {}
        }
    }
    files.retain(|file| !file.trim().is_empty());
    files
}

fn file_digest(workspace: &Workspace, path: &str) -> Option<Vec<u8>> {
    let mut file = workspace.open_file(path).ok()?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).ok()?;
    Some(hasher.finalize().to_vec())
}

//! Recognizes whether the inputs of a run have changed since.

use openhighway_core::{ExecutionTargetConfig, ProjectManifest, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::files::Workspace;
use crate::paths::{include_dirs, is_circuit, is_verilog, is_verilog_header};

/// Another one would make the results of all earlier runs look outdated.
const VERSION: &str = "openhighway-inputs-1";

/// Only the names of included files are looked for in there.
const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Asks for the fingerprint of a project as it is now.
#[derive(Debug, Clone, Deserialize)]
pub struct FingerprintRequest {
    /// As a run would get it, with changes that are not saved yet.
    pub project: ProjectManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FingerprintResponse {
    /// Domain-scoped fingerprint for the active backend (`RunRecord.sources_fingerprint`).
    pub sources_fingerprint: String,
    /// Analog DRC/LVS fingerprint (`AnalogVerifyResult.sources_fingerprint`, `#112`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analog_verify_fingerprint: Option<String>,
    /// Mixed-signal Co-Simulation fingerprint (`MixedSignalCosimResult.sources_fingerprint`, `#113`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cosim_fingerprint: Option<String>,
}

/// Answers a [`FingerprintRequest`].
pub fn fingerprint_now(
    workspace_root: &Path,
    request: &FingerprintRequest,
) -> Result<FingerprintResponse> {
    Ok(FingerprintResponse {
        sources_fingerprint: sources_fingerprint(workspace_root, &request.project)?,
        analog_verify_fingerprint: None,
        cosim_fingerprint: None,
    })
}

/// SHA-256 of everything that decides the results of a flow: the top module, the PDK, the backend, the
/// configuration, macros, floorplan and analyses, and the content of all files that these name or that
/// the sources include. The name of the project, its execution target and its testbenches make no
/// difference. Only local tools can read sources outside of the workspace.
///
/// Files that cannot be read count as missing. Blocking: macros may be large.
pub fn sources_fingerprint(workspace_root: &Path, project: &ProjectManifest) -> Result<String> {
    let workspace = Workspace::open(workspace_root)?;
    let mut settings = json!({
        "backend_id": project.backend_id,
        "pdk": project.pdk,
        "top_module": project.top_module,
        "source_files": project.source_files,
        "config": project.config.iter().map(|(key, value)| (key, plain(value))).collect::<Value>(),
        "macros": project.macros,
        "floorplan": project.floorplan,
        "analog_setup": project.analog_setup,
    });
    // Whether they are sorted anyway depends on a feature of `serde_json` that the desktop app enables.
    settings.sort_all_objects();

    let mut hasher = Sha256::new();
    add(&mut hasher, VERSION.as_bytes());
    add(&mut hasher, settings.to_string().as_bytes());
    let files = Files {
        workspace: &workspace,
        // Paths of other targets are not on this computer.
        is_local: matches!(project.target, ExecutionTargetConfig::Local { .. }),
    };
    let mut inputs: Vec<String> = sources_and_macros(project).map(String::from).collect();
    inputs.extend(files.included(&project.source_files));
    let inputs = inputs.iter().map(|path| (path.as_str(), files.open(path)));
    let settings = settings_with_files(project).map(|path| (path, workspace.open_file(path).ok()));
    for (path, file) in inputs.chain(settings) {
        // Other settings are not files, so there is no need to tell them from missing ones.
        if let Some(digest) = file.and_then(digest) {
            add(&mut hasher, path.as_bytes());
            add(&mut hasher, &digest);
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// The UI writes `10` for the `10.0` of a project file.
fn plain(value: &Value) -> Value {
    match value.as_f64() {
        // Larger ones are not exact.
        Some(number) if number.fract() == 0.0 && number.abs() < 1e15 => json!(number as i64),
        _ => value.clone(),
    }
}

/// With its length, so that no two lists of parts look the same.
fn add(hasher: &mut Sha256, part: &[u8]) {
    hasher.update((part.len() as u64).to_le_bytes());
    hasher.update(part);
}

fn sources_and_macros(project: &ProjectManifest) -> impl Iterator<Item = &str> {
    let macros = project.macros.iter().flat_map(|reference| {
        let files = [&reference.lef_path, &reference.gds_path];
        files.into_iter().chain(&reference.lib_path)
    });
    let files = project.source_files.iter().chain(macros);
    files.map(String::as_str).filter(|file| !file.is_empty())
}

/// Every setting that may be the path of a file in the workspace.
fn settings_with_files(project: &ProjectManifest) -> impl Iterator<Item = &str> {
    let values = project.config.values().flat_map(|value| match value {
        Value::Array(items) => items.as_slice(),
        value => std::slice::from_ref(value),
    });
    values.filter_map(Value::as_str)
}

struct Files<'a> {
    workspace: &'a Workspace,
    /// Whether tools may read files outside of the workspace, which projects refer to unless their sources
    /// are copied.
    is_local: bool,
}

impl Files<'_> {
    fn open(&self, path: &str) -> Option<File> {
        if let Ok(file) = self.workspace.open_file(path) {
            return Some(file);
        }
        // Opening a pipe could block forever.
        let is_file = || std::fs::metadata(path).is_ok_and(|m| m.is_file());
        let is_outside = self.is_local && Path::new(path).is_absolute() && is_file();
        is_outside.then(|| File::open(path).ok()).flatten()
    }

    fn text(&self, path: &str) -> Option<String> {
        let mut bytes = Vec::new();
        let file = self.open(path)?;
        file.take(MAX_TEXT_BYTES).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Files that the sources read, although the project does not list them. The tools find headers next to
    /// a source as well.
    fn included(&self, sources: &[String]) -> Vec<String> {
        let mut dirs = include_dirs(sources);
        // Tools start there, so that names may be relative to it.
        dirs.push(".".into());
        let mut found: Vec<String> = Vec::new();
        let mut known: HashSet<String> = sources.iter().cloned().collect();
        let mut pending: VecDeque<String> = sources.iter().cloned().collect();
        while let Some(file) = pending.pop_front() {
            if !(is_verilog(&file) || is_verilog_header(&file) || is_circuit(&file)) {
                continue;
            }
            let text = self.text(&file).unwrap_or_default();
            let own = file.rsplit_once('/').map_or(".", |(dir, _)| dir);
            for name in included_names(&text) {
                let candidates = std::iter::once(own).chain(dirs.iter().map(String::as_str));
                let mut paths = candidates.filter_map(|dir| resolve(dir, name));
                if let Some(path) = paths.find(|path| self.open(path).is_some())
                    && known.insert(path.clone())
                {
                    found.push(path.clone());
                    pending.push_back(path);
                }
            }
        }
        found
    }
}

/// The path of a file named in a directory. None if `..` leads out of the workspace.
fn resolve(dir: &str, name: &str) -> Option<String> {
    if name.starts_with('/') {
        return Some(name.into());
    }
    let root = if dir.starts_with('/') { "/" } else { "" };
    let mut parts: Vec<&str> = Vec::new();
    for part in dir.split('/').chain(name.split('/')) {
        match part {
            "" | "." => {}
            ".." => _ = parts.pop()?,
            part => parts.push(part),
        }
    }
    Some(format!("{root}{}", parts.join("/")))
}

/// The names of files in `` `include "defs.vh" ``, `$readmemh("rom.hex", rom)` and `.include "device.spice"`.
fn included_names(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    for line in text.lines() {
        for word in ["`include", "$readmemh", "$readmemb"] {
            let calls = line.split(word).skip(1);
            names.extend(calls.filter_map(|rest| rest.split('"').nth(1)));
        }
        if let Some((card, rest)) = line.trim_start().split_once(char::is_whitespace)
            && [".include", ".inc", ".lib"].contains(&card.to_ascii_lowercase().as_str())
        {
            let rest = rest.trim_start();
            names.extend(match rest.chars().next() {
                Some(quote @ ('"' | '\'')) => rest.split(quote).nth(1),
                _ => rest.split_whitespace().next(),
            });
        }
    }
    names.retain(|name| !name.is_empty());
    names
}

fn digest(mut file: File) -> Option<Vec<u8>> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).ok()?;
    Some(hasher.finalize().to_vec())
}

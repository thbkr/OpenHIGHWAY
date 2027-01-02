//! Creates projects from RTL sources.

use openhighway_core::{
    CreateProjectRequest, MacroReference, OpenedProject, Result, RtlScanReport,
};
use openhighway_workspace::{ProjectStore, is_legacy};
use std::collections::HashSet;

use crate::classify::File;
use crate::lexer::without_comments;
use crate::macro_checks::behavioral_models;
use crate::scan::scan_files;

/// Like [`scan_files`], but without old versions of modules among the design files, since no tool
/// compiles two modules of the same name. Models of memories are only for simulation.
fn scan_current(
    files: &[(String, String)],
    top_module: Option<&str>,
    macros: &[MacroReference],
) -> RtlScanReport {
    let mut report = scan_files(files, top_module);
    let codes = files.iter().map(|(_, text)| without_comments(text));
    let codes: Vec<String> = codes.collect();
    let mut current: HashSet<&str> = HashSet::new();
    let mut old: Vec<File> = Vec::new();
    let mut models: Vec<&String> = Vec::new();
    for ((path, _), code) in files.iter().zip(&codes) {
        if !report.rtl_files.contains(path) {
            continue;
        }
        let file = File::new(path, code);
        let found = behavioral_models(macros, std::slice::from_ref(&file)).len();
        if found > 0 && found == file.source.modules.len() {
            models.push(path);
            continue;
        }
        match is_legacy(path) {
            true => old.push(file),
            false => current.extend(file.source.modules.iter().map(|m| m.name)),
        }
    }
    old.retain(|file| {
        let modules = &file.source.modules;
        !modules.is_empty() && modules.iter().all(|m| current.contains(m.name))
    });
    report.rtl_files.retain(|path| !models.contains(&path));
    report.sim_helper_files.extend(models.into_iter().cloned());
    let is_replaced = |path: &String| old.iter().any(|file| file.path == path);
    report.rtl_files.retain(|path| !is_replaced(path));
    report.package_files.retain(|path| !is_replaced(path));
    report
}

/// Creates a project in a directory of its own, and opens it. The sources that the user has
/// chosen are sorted into design, simulation and constraints, and tell the top module and its
/// clock if the request does not.
pub fn create_project(
    store: &ProjectStore,
    request: &CreateProjectRequest,
) -> Result<OpenedProject> {
    store.create_project(request, &scan_current)
}

//! Sorts the files of a workspace.

use openhighway_core::{CoreError, Result, RtlScanReport, RtlScanRequest};
use openhighway_workspace::{Workspace, is_verilog_header};
use std::collections::{HashMap, HashSet};

use crate::classify::{File, Kind, classify, dependencies, sort_by_dependency};
use crate::lexer::without_comments;
use crate::structure::Structure;
use crate::top;

pub(crate) fn is_rtl(path: &str) -> bool {
    let extension = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'));
    let extension = extension.map(|(_, extension)| extension.to_ascii_lowercase());
    extension.is_some_and(|e| ["v", "sv", "vh", "svh"].contains(&e.as_str()))
}

/// Finds the design files, testbenches and the top module below some paths, or in the whole
/// workspace if there are none. A directory without RTL gives an empty report: nothing outside of the
/// paths is looked at.
pub fn scan(workspace: &Workspace, request: &RtlScanRequest) -> Result<RtlScanReport> {
    let given = request.paths.iter().map(|p| p.trim());
    let mut given: Vec<&str> = given.filter(|p| !p.is_empty()).collect();
    if given.is_empty() {
        given.push("");
    }
    let mut seen = HashSet::new();
    let mut paths: Vec<String> = Vec::new();
    for path in given {
        let found: Vec<String> = match workspace.is_dir(path)? {
            true => {
                let entries = workspace.tree(path)?.into_iter();
                entries.filter(|e| !e.is_dir).map(|e| e.path).collect()
            }
            false => vec![workspace.relative_path(path)?],
        };
        paths.extend(
            found
                .into_iter()
                .filter(|p| is_rtl(p) && seen.insert(p.clone())),
        );
    }

    let mut texts = Vec::new();
    for path in &paths {
        texts.push(read(workspace, path)?);
    }
    Ok(report(&paths, &texts, None))
}

/// Code of a file without comments. Empty if it is too large to be written by hand, or
/// disappears in the meantime.
pub(crate) fn read(workspace: &Workspace, path: &str) -> Result<String> {
    match workspace.read_lossy(path) {
        Ok(text) => Ok(without_comments(&text)),
        Err(CoreError::Config(_) | CoreError::NotFound(_) | CoreError::Io(_)) => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// Like [`scan`], for files that are given by path and text. `top_module` is what the user calls
/// the top module, if they did.
pub fn scan_files(files: &[(String, String)], top_module: Option<&str>) -> RtlScanReport {
    let paths: Vec<String> = files.iter().map(|(path, _)| path.clone()).collect();
    let texts = files.iter().map(|(_, text)| without_comments(text));
    report(&paths, &texts.collect::<Vec<_>>(), top_module)
}

/// `texts` are without comments.
fn report(paths: &[String], texts: &[String], top_module: Option<&str>) -> RtlScanReport {
    let files: Vec<File> = paths
        .iter()
        .zip(texts)
        .map(|(p, t)| File::new(p, t))
        .collect();
    let dependencies = dependencies(&files);
    let kinds = classify(&files, &dependencies);

    let of_kind = |kind: Kind| (0..files.len()).filter(move |i| kinds[*i] == kind);
    let names = |indices: &[usize]| indices.iter().map(|i| files[*i].path.to_string()).collect();
    let (packages, others): (Vec<usize>, Vec<usize>) =
        of_kind.clone()(Kind::Rtl).partition(|i| files[*i].is_package_or_header());
    // Headers first: their macros may be used by packages that do not include them.
    let mut headers_first = packages;
    headers_first.sort_by_key(|i| !is_verilog_header(files[*i].path));
    let packages = sort_by_dependency(&headers_first, &dependencies);

    let design: Vec<&File> = packages.iter().chain(&others).map(|i| &files[*i]).collect();
    let mut detected_modules: Vec<String> = Vec::new();
    for module in design.iter().flat_map(|f| &f.source.modules) {
        if !module.is_other && !detected_modules.iter().any(|m| m == module.name) {
            detected_modules.push(module.name.into());
        }
    }
    let named = top_module.and_then(|name| top::find_module(&design, name));
    let found = named.or_else(|| top::find_top(&design));
    let detected_clocks = found.map(|top| top::clock_ports(top, &design));
    let detected_clocks = detected_clocks.unwrap_or_default();
    RtlScanReport {
        rtl_files: design.iter().map(|f| f.path.to_string()).collect(),
        package_files: names(&packages),
        testbench_files: names(&of_kind.clone()(Kind::Testbench).collect::<Vec<_>>()),
        sim_helper_files: names(&of_kind(Kind::Helper).collect::<Vec<_>>()),
        suggested_top_module: found.map(|top| top.module.name.into()),
        suggested_clock_port: detected_clocks.first().cloned(),
        detected_clocks,
        top_parameters: found
            .map(|top| top::parameters(top.module))
            .unwrap_or_default(),
        estimated_io_pins: found.map(|top| top::io_pins(top, &design, &HashMap::new())),
        detected_modules,
        top_ports: found
            .map(|top| top::ports(top, &design))
            .unwrap_or_default(),
        macro_instances: found
            .map(|top| {
                Structure::new(&design)
                    .instances(top, &[], &HashMap::new())
                    .instances
            })
            .unwrap_or_default(),
    }
}

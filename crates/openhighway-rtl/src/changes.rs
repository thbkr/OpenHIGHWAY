use openhighway_workspace::{Workspace, is_verilog_header};
use std::collections::BTreeSet;
use std::time::SystemTime;

/// The first of the source files, or of the headers next to them, that was changed after a result
/// was made of them, or that is gone.
pub fn changed_since(
    workspace: &Workspace,
    sources: &[String],
    time: SystemTime,
) -> Option<String> {
    let is_newer = |path: &str| {
        let details = workspace.locate(path).ok().and_then(|p| p.metadata().ok());
        let modified = details.and_then(|details| details.modified().ok());
        modified.is_none_or(|modified| modified > time)
    };
    if let Some(source) = sources.iter().find(|source| is_newer(source)) {
        return Some(source.clone());
    }
    let dirs = sources
        .iter()
        .map(|s| s.rsplit_once('/').map_or("", |s| s.0));
    dirs.collect::<BTreeSet<&str>>()
        .into_iter()
        .find_map(|dir| {
            let path = workspace.locate(if dir.is_empty() { "." } else { dir });
            let entries = path.ok()?.read_dir().ok()?.flatten();
            let names = entries.map(|entry| entry.file_name().to_string_lossy().into_owned());
            let headers = names.filter(|name| is_verilog_header(name));
            let paths = headers.map(|name| match dir {
                "" => name,
                dir => format!("{dir}/{name}"),
            });
            paths.filter(|path| is_newer(path)).min()
        })
}

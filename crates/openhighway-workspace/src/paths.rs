//! Names and locations shared by everything that deals with project files.

use std::path::Path;

/// Where all run directories are, relative to the workspace root.
pub(crate) const WORK_ROOT: &str = ".openhighway-work";

/// Run directory of a project, relative to the workspace root.
pub fn work_dir(project_id: &str) -> String {
    format!("{WORK_ROOT}/{}", project_slug(project_id))
}

/// Where a file in the run directory of a project is, relative to the workspace. Tools write the paths that they
/// see, which are those of a container or of a server, and the workspace may be somewhere else by now. Other
/// paths stay as they are.
pub fn result_path(path: &str) -> &str {
    let start = path.find(&format!("/{WORK_ROOT}/"));
    start.map_or(path, |start| &path[start + 1..])
}

/// The id of a project as a part of file names. Different for every project.
pub fn project_slug(project_id: &str) -> String {
    let mut slug: String = project_id
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' => c,
            _ => '_',
        })
        .collect();
    if slug.is_empty() || slug != project_id {
        // Keep ids apart that only differ in replaced characters (FNV-1a, stable across builds).
        let hash = project_id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        slug = format!("{slug}-{hash:016x}");
    }
    slug
}

/// Rejects characters that are special to make, Tcl, the shell, or file name patterns. Make
/// cannot quote spaces in lists.
pub fn is_plain_path(s: &str) -> bool {
    !s.starts_with('-')
        && !s
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "$#%:;\\'\"`*?[](){}|&<>!=".contains(c))
}

/// Whether the name of a file ends with one of the extensions, which are in lower case.
pub(crate) fn has_extension(path: &str, extensions: &[&str]) -> bool {
    let extension = path.rsplit('/').next().and_then(|n| n.rsplit_once('.'));
    extension.is_some_and(|(_, e)| extensions.contains(&e.to_ascii_lowercase().as_str()))
}

/// Files that are compiled, as opposed to headers.
pub fn is_verilog(path: &str) -> bool {
    has_extension(path, &["v", "sv", "vl", "verilog"])
}

/// Files that others include.
pub fn is_verilog_header(path: &str) -> bool {
    has_extension(path, &["vh", "svh", "h", "inc"])
}

/// Lists of source files and options for simulators. Synthesis would read one as code.
pub fn is_filelist(path: &str) -> bool {
    has_extension(path, &["f"])
}

/// Where the tools look for headers: in the directories of all headers among some files, and in those
/// around them that are named like `include`, because `` `include "bus/defs.vh" `` starts there.
pub fn include_dirs(files: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for file in files.iter().filter(|file| is_verilog_header(file)) {
        let own = file.rsplit_once('/').map_or(".", |(dir, _)| dir);
        let around = own.rmatch_indices('/').map(|(end, _)| &own[..end]);
        let around = around.filter(|dir| {
            let name = dir.rsplit('/').next().unwrap_or(dir).to_ascii_lowercase();
            ["include", "includes", "inc"].contains(&name.as_str())
        });
        for dir in std::iter::once(own).chain(around) {
            if !dirs.iter().any(|known| known == dir) {
                dirs.push(dir.into());
            }
        }
    }
    dirs
}

/// Files that are named as SystemVerilog, including headers.
pub fn is_systemverilog(path: &str) -> bool {
    has_extension(path, &["sv", "svh"])
}

/// Netlists, and schematics with their symbols.
pub fn is_circuit(path: &str) -> bool {
    let netlists = ["spice", "spi", "sp", "cir", "ckt", "cdl", "net"];
    has_extension(path, &netlists) || has_extension(path, &["sch", "sym"])
}

/// The path of a file that another one in a directory includes. None if `..` leads out of the workspace.
pub fn included_path(dir: &str, name: &str) -> Option<String> {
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

/// Whether a path is named like something that is not used any more: one of the words in the names
/// of its directories or of the file, such as `legacy/tb.sv` or `tb_top_old2.sv`.
pub fn is_legacy(path: &str) -> bool {
    let words = path.split(|c: char| !c.is_ascii_alphanumeric());
    let mut words = words.map(|word| {
        let word = word.trim_end_matches(|c: char| c.is_ascii_digit());
        word.to_ascii_lowercase()
    });
    words.any(|word| {
        let word = word.strip_suffix('s').unwrap_or(&word);
        ["legacy", "old", "stub", "deprecated", "bak"].contains(&word)
    })
}

/// Path with `/` on every platform, as used in all responses. The workspace itself is `""`.
pub fn portable(path: &Path) -> String {
    let parts: Vec<_> = path
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    parts.join("/")
}

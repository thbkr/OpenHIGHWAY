//! Tells design files from those that are only for simulation.

use openhighway_workspace::is_verilog_header;
use std::collections::HashMap;

use crate::preprocess::View;
use crate::source::{Source, parse};

pub(crate) struct File<'a> {
    /// Relative to the workspace.
    pub(crate) path: &'a str,
    pub(crate) source: Source<'a>,
}

impl<'a> File<'a> {
    /// `code` is without comments.
    pub(crate) fn new(path: &'a str, code: &'a str) -> Self {
        Self::with_view(path, code, View::Synthesis)
    }

    pub(crate) fn with_view(path: &'a str, code: &'a str, view: View) -> Self {
        let source = parse(code, view);
        Self { path, source }
    }

    /// Whether other files need it to be read before them.
    pub(crate) fn is_package_or_header(&self) -> bool {
        is_verilog_header(self.path)
            || stem(self.path).ends_with("_pkg")
            || !self.source.packages.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Design, including packages and headers.
    Rtl,
    Testbench,
    /// Assertions, scoreboards, and other things that only testbenches need.
    Helper,
}

/// Name of a file without its extension, in lower case.
pub(crate) fn stem(path: &str) -> String {
    let name = file_name(path);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    stem.to_ascii_lowercase()
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// For each file, those that it needs.
pub(crate) fn dependencies(files: &[File]) -> Vec<Vec<usize>> {
    let mut modules: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut packages: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut names: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, file) in files.iter().enumerate() {
        for module in &file.source.modules {
            modules.entry(module.name).or_default().push(i);
        }
        for (package, _) in &file.source.packages {
            packages.entry(package).or_default().push(i);
        }
        names.entry(file_name(file.path)).or_default().push(i);
    }
    let dependencies = files.iter().enumerate().map(|(i, file)| {
        let source = &file.source;
        let uses = source.modules.iter().flat_map(|m| &m.uses);
        // A checker is bound to the design, which does not need it.
        let uses = uses.filter(|name| !source.binds.contains(*name));
        let mut needed: Vec<usize> = uses
            .filter_map(|name| modules.get(name))
            .flatten()
            .copied()
            .collect();
        let used = source
            .references
            .iter()
            .filter_map(|name| packages.get(name));
        needed.extend(used.flatten());
        for include in &source.includes {
            let candidates = names.get(file_name(include)).into_iter().flatten();
            needed.extend(candidates.filter(|c| is_included(files[**c].path, include)));
        }
        needed.retain(|n| *n != i);
        needed.sort_unstable();
        needed.dedup();
        needed
    });
    dependencies.collect()
}

/// Whether an `include` may mean a file. Which directories are searched is not known here.
pub(crate) fn is_included(path: &str, include: &str) -> bool {
    let mut include = include;
    while let Some(rest) = include
        .strip_prefix("./")
        .or_else(|| include.strip_prefix("../"))
    {
        include = rest;
    }
    let before = path.strip_suffix(include);
    before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
}

/// What a file looks like on its own.
fn first_guess(file: &File) -> Kind {
    let name = stem(file.path);
    let is_named_testbench = name == "tb"
        || name.starts_with("tb_")
        || name.ends_with("_tb")
        || name.contains("testbench");
    let mut modules = file.source.modules.iter();
    if is_named_testbench || modules.any(|m| m.ports.is_empty() && m.controls_simulation) {
        return Kind::Testbench;
    }
    let is_named_helper = name.contains("assertion") || name.contains("scoreboard");
    // Design files may have assertions of their own. Checkers have nothing but inputs.
    let mut modules = file.source.modules.iter();
    let is_checker = file.source.has_concurrent_assertions && !modules.any(|m| m.has_outputs());
    if is_named_helper || is_checker || file.source.is_simulation_only {
        return Kind::Helper;
    }
    Kind::Rtl
}

/// Whether files of this kind are only for simulation unless the design needs them.
fn is_in_testbench_directory(path: &str) -> bool {
    let directory = path.rsplit('/').nth(1).unwrap_or_default();
    ["tb", "testbench", "bench", "dv", "verif", "sim"]
        .contains(&directory.to_ascii_lowercase().as_str())
}

pub(crate) fn classify(files: &[File], dependencies: &[Vec<usize>]) -> Vec<Kind> {
    let mut kinds: Vec<Kind> = files.iter().map(first_guess).collect();
    let mut users: Vec<Vec<usize>> = vec![vec![]; files.len()];
    for (user, needed) in dependencies.iter().enumerate() {
        for file in needed {
            users[*file].push(user);
        }
    }
    let has_user = |kinds: &[Kind], file: usize, is_design: bool| {
        users[file]
            .iter()
            .any(|user| (kinds[*user] == Kind::Rtl) == is_design)
    };

    // Whatever the design cannot do without belongs to it. Processors have scoreboards, too.
    loop {
        let needed: Vec<usize> = (0..files.len())
            .filter(|i| kinds[*i] == Kind::Helper && has_user(&kinds, *i, true))
            .collect();
        if needed.is_empty() {
            break;
        }
        needed.into_iter().for_each(|i| kinds[i] = Kind::Rtl);
    }
    // Packages, headers and interfaces of the testbench look like those of the design.
    loop {
        let unneeded: Vec<usize> = (0..files.len())
            .filter(|i| {
                let file = &files[*i];
                let has_modules = file.source.modules.iter().any(|m| !m.is_other);
                let is_shared = !has_modules && has_user(&kinds, *i, false);
                kinds[*i] == Kind::Rtl
                    && !has_user(&kinds, *i, true)
                    && (is_shared || is_in_testbench_directory(file.path))
            })
            .collect();
        if unneeded.is_empty() {
            break;
        }
        unneeded.into_iter().for_each(|i| kinds[i] = Kind::Helper);
    }
    kinds
}

/// Puts files behind those that they need. Otherwise, the order stays as it is.
pub(crate) fn sort_by_dependency(files: &[usize], dependencies: &[Vec<usize>]) -> Vec<usize> {
    fn visit(
        file: usize,
        dependencies: &[Vec<usize>],
        pending: &mut Vec<usize>,
        sorted: &mut Vec<usize>,
    ) {
        let Some(at) = pending.iter().position(|p| *p == file) else {
            return;
        };
        pending.remove(at);
        for needed in &dependencies[file] {
            visit(*needed, dependencies, pending, sorted);
        }
        sorted.push(file);
    }
    let mut pending = files.to_vec();
    let mut sorted = Vec::new();
    while let Some(first) = pending.first() {
        visit(*first, dependencies, &mut pending, &mut sorted);
    }
    sorted
}

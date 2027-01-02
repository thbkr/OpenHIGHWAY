//! Limits for all edges and loads of a design that its constraints set themselves. The tools compare with the smaller
//! one of these and the limit in the Liberty file of a cell, and do not tell which one it was.

use openhighway_core::ProjectManifest;
use openhighway_workspace::{Workspace, map_setting};
use serde_json::Value;
use std::cell::Cell;

use super::tcl::{Commands, Interpreter};
use super::{Keys, included, own_file, variables};

/// A `set_max_transition` or `set_max_capacitance` in the constraints of a project.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnLimit {
    /// The file, relative to the workspace.
    pub path: String,
    /// None if another file sets it that this one includes.
    pub line: Option<u32>,
    /// In the units of the constraints, which are nanoseconds and picofarads for most libraries. None if it depends on
    /// something that only the tools know.
    pub value: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnLimits {
    pub transitions: Vec<OwnLimit>,
    pub capacitances: Vec<OwnLimit>,
}

impl OwnLimits {
    /// Reads the files of the project that the flow uses instead of its own constraints. Without such files, or if
    /// they cannot be read, there are no limits.
    pub fn of(workspace: &Workspace, project: &ProjectManifest) -> Self {
        let Ok(keys) = Keys::of(project) else {
            return Self::default();
        };
        let mut paths = vec![own_file(project, &keys)];
        if project.backend_id == "librelane" {
            // The last checks may use others.
            let extra = map_setting(project, keys.extra).unwrap_or_default();
            let signoff = extra.get("SIGNOFF_SDC_FILE").and_then(Value::as_str);
            paths.extend(signoff.map(String::from));
        }
        Self::read(workspace, project, &keys, &paths)
    }

    /// Like [`Self::of`], for a file that takes the place of all constraints of the project, as that of an ECO does.
    pub fn of_file(workspace: &Workspace, project: &ProjectManifest, path: &str) -> Self {
        match Keys::of(project) {
            Ok(keys) => Self::read(workspace, project, &keys, &[path.into()]),
            Err(_) => Self::default(),
        }
    }

    fn read(
        workspace: &Workspace,
        project: &ProjectManifest,
        keys: &Keys,
        paths: &[String],
    ) -> Self {
        let mut limits = Self::default();
        let paths = paths.iter().filter_map(|path| {
            // LibreLane marks paths from the directory of the design.
            let path = path.trim().trim_start_matches("dir::");
            workspace.relative_path(path).ok().filter(|p| !p.is_empty())
        });
        let mut paths: Vec<String> = paths.collect();
        paths.dedup();
        for path in paths {
            let Ok(text) = workspace.read_lossy(&path) else {
                continue;
            };
            let mut reader = Reader {
                workspace,
                path: &path,
                has_included: Cell::new(false),
                limits: &mut limits,
            };
            let mut interpreter = Interpreter::new(&mut reader);
            for (name, value) in variables(project, keys, project.top_module.trim()) {
                interpreter.set(&format!("env({name})"), value);
            }
            interpreter.run(&text.replace("\r\n", "\n"), 1);
        }
        limits
    }
}

struct Reader<'a> {
    workspace: &'a Workspace,
    path: &'a str,
    /// The numbers of lines may belong to another file then.
    has_included: Cell<bool>,
    limits: &'a mut OwnLimits,
}

impl Commands for Reader<'_> {
    fn call(&mut self, line: u32, name: &str, arguments: &[String]) -> Option<String> {
        let limits = match name {
            "set_max_transition" => &mut self.limits.transitions,
            "set_max_capacitance" => &mut self.limits.capacitances,
            // Whatever else there is does not matter here.
            _ => return None,
        };
        let mut words = arguments.iter().filter(|word| !word.starts_with('-'));
        limits.push(OwnLimit {
            path: self.path.into(),
            line: Some(line).filter(|_| !self.has_included.get()),
            value: words.next().and_then(|word| word.trim().parse().ok()),
        });
        Some(String::new())
    }

    fn read(&mut self, path: &str) -> Option<String> {
        self.has_included.set(true);
        included(self.workspace, Some(self.path), path)
    }

    fn skipped(&mut self, _line: u32, _name: &str, _script: &str) {}
}

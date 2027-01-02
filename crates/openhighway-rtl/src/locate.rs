//! Finds the lines of the sources that the instances and nets of a netlist come from.
//!
//! Tools keep the names of registers, signals and instances, but they add something to them:
//! `u_fifo/rp[0]$_DFFE_PN0P_` is the register `rp` in the module of `u_fifo`. Gates in between have
//! names without a meaning, such as `_343_` or `place140`.

use std::collections::{HashMap, HashSet};

use crate::classify::File;
use crate::code::{Item, items};
use crate::lexer::{Lines, without_comments};

/// A place in the sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtlLocation {
    /// As it was given.
    pub file: String,
    /// Counted from 1.
    pub line: u32,
}

/// What the sources of a design declare, and where.
#[derive(Debug, Default)]
pub struct RtlIndex {
    files: Vec<String>,
    modules: HashMap<String, Module>,
}

#[derive(Debug, Default)]
struct Module {
    file: usize,
    line: u32,
    /// Lines of ports and signals.
    signals: HashMap<String, u32>,
    /// What is instantiated, and in which line, by the name of the instance.
    instances: HashMap<String, (String, u32)>,
    /// Names of blocks, which are part of the names of what is inside.
    labels: HashSet<String>,
}

impl RtlIndex {
    /// Files are given by path and text. What cannot be understood is left out.
    pub fn new(files: &[(String, String)]) -> Self {
        let mut index = Self::default();
        for (path, text) in files {
            let code = without_comments(text);
            let lines = Lines::new(&code);
            let parsed = File::new(path, &code);
            for module in &parsed.source.modules {
                let Some(line) = lines.of(module.name) else {
                    continue;
                };
                let mut found = Module {
                    file: index.files.len(),
                    line,
                    ..Module::default()
                };
                let ports = module.ports.iter();
                let ports = ports.filter_map(|p| Some((p.name.to_string(), lines.of(p.name)?)));
                found.signals.extend(ports);
                found.add(&items(&module.body), &lines);
                // The first one counts if several files have a module of the same name.
                index.modules.entry(module.name.into()).or_insert(found);
            }
            index.files.push(path.clone());
        }
        index
    }

    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    /// Where the definition of a module begins.
    pub fn module(&self, name: &str) -> Option<RtlLocation> {
        let module = self.modules.get(name)?;
        Some(self.location(module, module.line))
    }

    /// The declaration of a register, signal or port, or the line of an instance. The name is that of a
    /// net or of a cell in the netlist, below the module `top`. None for names that the tools made up.
    pub fn declaration(&self, top: &str, name: &str) -> Option<RtlLocation> {
        let parts = parts(name);
        let (module, rest) = self.walk(top, &parts);
        if let Some(module) = module {
            return match rest {
                // All parts are instances.
                [] => {
                    let (last, above) = parts.split_last()?;
                    let (parent, _) = self.walk(top, above);
                    parent.and_then(|parent| self.in_module(parent, last))
                }
                // `req.addr` is a member of a structure.
                [first, ..] => self.in_module(module, first),
            };
        }
        // The hierarchy is not that of the sources. A name is still good if only one module has it.
        let last = parts.last()?;
        let mut found = self
            .modules
            .values()
            .filter_map(|m| self.in_module(m, last));
        found.next().filter(|_| found.next().is_none())
    }

    /// The definition of the submodule that a cell is in, or the instance if the sources do not have
    /// the module. None for cells of the top module.
    pub fn enclosing(&self, top: &str, name: &str) -> Option<RtlLocation> {
        let parts = parts(name);
        let (_, above) = parts.split_last()?;
        let mut module = self.modules.get(top)?;
        let mut location = None;
        for part in above {
            match module.instances.get(base(part)) {
                Some((inner, line)) => match self.modules.get(inner) {
                    Some(inner) => {
                        location = Some(self.location(inner, inner.line));
                        module = inner;
                    }
                    None => return Some(self.location(module, *line)),
                },
                None if module.is_label(part) => {}
                None => break,
            }
        }
        location
    }

    /// Follows the instances as far as the names go. Gives the last module, and the names that are
    /// left. No module if one of the names is not in the sources.
    fn walk<'p>(&self, top: &str, parts: &'p [String]) -> (Option<&Module>, &'p [String]) {
        let Some(mut module) = self.modules.get(top) else {
            return (None, parts);
        };
        for (i, part) in parts.iter().enumerate() {
            if let Some((inner, _)) = module.instances.get(base(part)) {
                match self.modules.get(inner) {
                    Some(inner) => module = inner,
                    // What is inside of a macro is not known, but the macro is.
                    None => return (Some(module), &parts[i..]),
                }
            } else if !module.is_label(part) {
                let is_last = i + 1 == parts.len();
                let is_known = is_last || module.signal(part).is_some();
                return (is_known.then_some(module), &parts[i..]);
            }
        }
        (Some(module), &[])
    }

    fn in_module(&self, module: &Module, part: &str) -> Option<RtlLocation> {
        let instance = || module.instances.get(base(part)).map(|(_, line)| *line);
        let line = module.signal(part).or_else(instance)?;
        Some(self.location(module, line))
    }

    fn location(&self, module: &Module, line: u32) -> RtlLocation {
        let file = self.files[module.file].clone();
        RtlLocation { file, line }
    }
}

impl Module {
    fn add(&mut self, items: &[Item], lines: &Lines) {
        for item in items {
            match item {
                Item::Declaration(declaration) => {
                    if let Some(line) = lines.of(declaration.name) {
                        // `output q; reg q;` declares it twice.
                        self.signals.entry(declaration.name.into()).or_insert(line);
                    }
                }
                Item::Instance(instance) => {
                    if let Some(line) = lines.of(instance.name) {
                        let value = (instance.module.to_string(), line);
                        self.instances.entry(instance.name.into()).or_insert(value);
                    }
                }
                Item::If { then, other, .. } => {
                    self.add(then, lines);
                    self.add(other, lines);
                }
                Item::For { body, .. } => self.add(body, lines),
                Item::Block { label, items } => {
                    self.labels.extend(label.map(String::from));
                    self.add(items, lines);
                }
                Item::Assign(_) | Item::Process(_) | Item::Macro(_) => {}
            }
        }
    }

    /// The line of a signal, or of the register that synthesis names after it: `sum_reg[3]`.
    fn signal(&self, part: &str) -> Option<u32> {
        let name = base(part);
        let register = || self.signals.get(name.strip_suffix("_reg")?);
        self.signals.get(name).or_else(register).copied()
    }

    /// Blocks without a name are called `genblk1`.
    fn is_label(&self, part: &str) -> bool {
        let name = base(part);
        self.labels.contains(name) || name.starts_with("genblk")
    }
}

/// The names of a path such as `u_core/gen[0].u_fifo/rp[0]`. Flattened designs have dots in the names.
fn parts(name: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut depth = 0usize;
    for c in name.chars() {
        match c {
            '\\' => continue,
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '/' | '.' if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut().expect("never empty").push(c);
    }
    parts.retain(|part| !part.is_empty());
    parts
}

/// Without the index, and without what Yosys adds: `rp[0]$_DFFE_PN0P_` is `rp`. Empty for names that
/// begin with `$`.
fn base(part: &str) -> &str {
    part.split(['[', '$']).next().unwrap_or_default().trim()
}

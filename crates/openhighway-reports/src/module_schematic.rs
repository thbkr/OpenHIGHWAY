//! Shows which cells a module consists of after synthesis, and how they are connected.

mod graph;
mod verilog;

use openhighway_core::{
    CoreError, GateSymbolKind, ModuleSchematicNode, ModuleSchematicRequest,
    ModuleSchematicResponse, Result,
};
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::work_dir;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::layout::{files, latest_def};
use crate::netlist::ORFS_NETLISTS;
use crate::probe::Probe;
use crate::{directories, gate_symbol, librelane, modified, name, read, shown, yosys};
use graph::{Graph, NodeKind};
use verilog::{Cell, Contents, Module, modules};

const DEFAULT_NODES: usize = 80;
const MIN_NODES: usize = 10;
const MAX_NODES: usize = 250;
/// Names of modules that an error message has.
const MAX_NAMES: usize = 20;

/// The cells of a module of the latest netlist after synthesis. If these are too many, the response has those around
/// `focus_instance`, or else those close to the ports of the module. Empty and with a warning if there is no netlist
/// yet. Fails with [`CoreError::NotFound`] if the netlist has no such module. Blocking: netlists may be large.
pub fn module_schematic(
    workspace_root: &Path,
    layouts: &LayoutStore,
    request: &ModuleSchematicRequest,
) -> Result<ModuleSchematicResponse> {
    let given = |text: &Option<String>| {
        let text = text.as_deref().map(str::trim);
        let text = text.filter(|text| !text.is_empty());
        text.map(|text| text.replace('\\', ""))
    };
    let (wanted, focus) = (given(&request.module_name), given(&request.focus_instance));
    let max_nodes = request.max_nodes.unwrap_or(DEFAULT_NODES);
    let max_nodes = max_nodes.clamp(MIN_NODES, MAX_NODES);
    let work = workspace_root.join(work_dir(&request.project_id));
    let mut response = ModuleSchematicResponse {
        project_id: request.project_id.clone(),
        module_name: wanted.clone().unwrap_or_default(),
        ..ModuleSchematicResponse::default()
    };
    let Some(netlist) = Netlist::find(&work)? else {
        let warning = "There is no netlist yet. Run the flow at least to synthesis";
        response.warnings.push(warning.into());
        return Ok(response);
    };
    let file = shown(workspace_root, &netlist.path);
    response.netlist_path = Some(file.clone());
    let text = read(&netlist.path).unwrap_or_default();
    let design = Design::new(&text, netlist.design.as_deref());
    let Some(top) = design.top else {
        let warning = format!("{file} has no modules");
        response.warnings.push(warning);
        return Ok(response);
    };

    // Names below the top module, as in a layout: `u_fifo/_075_`.
    let (index, mut prefix) = match &wanted {
        Some(wanted) => {
            let index = design.find(wanted);
            let index = index.ok_or_else(|| design.unknown(wanted, &file))?;
            (index, design.path_to(top, index))
        }
        None => (top, Some(String::new())),
    };
    let mut index = index;
    let mut focus = focus;
    // A cell of a critical path may be in a submodule.
    if wanted.is_none()
        && let Some(path) = &focus
        && let Some((inner, parent, cell)) = design.follow(top, path)
    {
        (index, prefix, focus) = (inner, Some(parent), Some(cell));
    }
    let module = &design.modules[index];
    response.module_name = design.names[index].clone();
    let contents = design.contents(index);
    let graph = Graph::new(contents, |kind| design.ports_of(kind));
    response.total_cells = contents.cells.len();

    let layout = latest_def(workspace_root, &request.project_id)?;
    let warnings = &mut response.warnings;
    let probe = Probe::new(workspace_root, &work, layout, layouts, warnings);
    let focus = focus.and_then(|name| {
        let found = graph.find(&name);
        if found.is_none() {
            warnings.push(format!(
                "{} has no instance {name}, so its ports and the cells next to them are shown",
                response.module_name
            ));
        }
        found
    });
    let chosen = graph.choose(max_nodes, focus);
    response.truncated = chosen.len() < graph.nodes.len();
    let source_name = module.source_name;
    let describe = Describe {
        root: workspace_root,
        design: &design,
        probe: &probe,
        module: source_name.unwrap_or_else(|| yosys::split_name(module.name).0),
        prefix: prefix.as_deref(),
    };
    let nodes = chosen
        .iter()
        .map(|index| describe.node(&graph, &contents.cells, *index));
    response.nodes = nodes.collect();
    response.edges = graph.edges(&chosen);
    response.layout_document = probe.layout;
    Ok(response)
}

/// A netlist that synthesis left.
struct Netlist {
    path: PathBuf,
    /// What the backend calls the design.
    design: Option<String>,
}

impl Netlist {
    /// The latest one, whichever backend it is from.
    fn find(work: &Path) -> Result<Option<Self>> {
        let mut found: Vec<(SystemTime, Self)> = Vec::new();
        for platform in directories(&work.join("results"))? {
            for design in directories(&platform)? {
                for variant in directories(&design)? {
                    let paths = ORFS_NETLISTS.iter().map(|name| variant.join(name));
                    let mut paths = paths.filter_map(|path| Some((modified(&path)?, path)));
                    found.extend(paths.next().map(|(time, path)| {
                        let design = Some(name(&design));
                        (time, Self { path, design })
                    }));
                }
            }
        }
        let steps = librelane::steps(&work.join(librelane::RUN_DIR))?;
        // Steps may be repeated. The last one that has a netlist counts.
        let synthesis = steps.iter().rev();
        let synthesis = synthesis.filter(|step| step.name.starts_with("yosys-synthesis"));
        for step in synthesis {
            let files = files(&step.dir)?.into_iter();
            let netlist = files
                .filter_map(|path| {
                    let design = name(&path).strip_suffix(".nl.v")?.to_string();
                    let design = Some(design);
                    Some((modified(&path)?, Self { path, design }))
                })
                .next();
            if netlist.is_some() {
                found.extend(netlist);
                break;
            }
        }
        let latest = found.into_iter().max_by_key(|(time, _)| *time);
        Ok(latest.map(|(_, netlist)| netlist))
    }
}

/// The modules of a netlist.
struct Design<'a> {
    modules: Vec<Module<'a>>,
    /// Those that were needed so far.
    contents: Vec<OnceCell<Contents<'a>>>,
    /// As in the source code, see [`yosys::source_names`].
    names: Vec<String>,
    by_name: HashMap<&'a str, usize>,
    top: Option<usize>,
}

impl<'a> Design<'a> {
    /// `name` is what the top module is probably called.
    fn new(text: &'a str, name: Option<&str>) -> Self {
        let modules = modules(text);
        let raw: Vec<&str> = modules.iter().map(|module| module.name).collect();
        let by_name = raw.iter().enumerate().map(|(i, name)| (*name, i));
        let mut design = Self {
            names: yosys::source_names(&raw),
            by_name: by_name.collect(),
            contents: modules.iter().map(|_| OnceCell::new()).collect(),
            modules,
            top: None,
        };
        let marked = || design.modules.iter().position(|module| module.is_top);
        let named = || design.by_name.get(name?).copied();
        design.top = marked().or_else(named).or_else(|| design.root());
        design
    }

    fn contents(&self, index: usize) -> &Contents<'a> {
        self.contents[index].get_or_init(|| self.modules[index].contents())
    }

    /// The last module that is in none of the others.
    fn root(&self) -> Option<usize> {
        let cells = (0..self.modules.len()).flat_map(|index| &self.contents(index).cells);
        let used: HashSet<&str> = cells.map(|cell| cell.kind).collect();
        let is_root = |module: &Module| !used.contains(module.name);
        let root = self.modules.iter().rposition(is_root);
        root.or(self.modules.len().checked_sub(1))
    }

    /// A module by its name in the netlist or in the source code.
    fn find(&self, name: &str) -> Option<usize> {
        let raw = |m: &Module| m.name.replace('\\', "") == name;
        let raw = self.modules.iter().position(raw);
        let shown = || self.names.iter().position(|shown| shown == name);
        // The name of a module that exists in several variants is good for none of them.
        let base = || {
            let is_same = |module: &Module| yosys::split_name(module.name).0 == name;
            let mut found = (0..self.modules.len()).filter(|i| is_same(&self.modules[*i]));
            found.next().filter(|_| found.next().is_none())
        };
        raw.or_else(shown).or_else(base)
    }

    fn unknown(&self, name: &str, file: &str) -> CoreError {
        let mut names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        let more = names.len().saturating_sub(MAX_NAMES);
        names.truncate(MAX_NAMES);
        let more = match more {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        CoreError::NotFound(format!(
            "module {name} in {file}, which has {}{more}",
            names.join(", ")
        ))
    }

    /// Ports of a cell, if it is a module.
    fn ports_of(&self, kind: &str) -> Option<&[(&'a str, verilog::Direction)]> {
        let index = *self.by_name.get(kind)?;
        Some(&self.contents(index).ports)
    }

    /// Instances of modules inside of a module.
    fn children(&self, index: usize) -> impl Iterator<Item = (&'a str, usize)> {
        let cells = self.contents(index).cells.iter();
        cells.filter_map(|cell| Some((cell.name, *self.by_name.get(cell.kind)?)))
    }

    /// Where the first instance of a module is, such as `u_core/u_fifo/`. None if it is not used.
    fn path_to(&self, top: usize, module: usize) -> Option<String> {
        let mut seen = HashSet::from([top]);
        let mut pending = VecDeque::from([(top, String::new())]);
        while let Some((index, path)) = pending.pop_front() {
            if index == module {
                return Some(path);
            }
            for (name, child) in self.children(index) {
                if seen.insert(child) {
                    pending.push_back((child, format!("{path}{name}/")));
                }
            }
        }
        None
    }

    /// The module that `u_core/u_fifo/_075_` is in, the path to it, and the name of the cell there. None if it is not
    /// in a submodule.
    fn follow(&self, top: usize, path: &str) -> Option<(usize, String, String)> {
        let (mut index, mut rest) = (top, path);
        'level: while rest.contains('/') {
            for (name, child) in self.children(index) {
                let inside = rest.strip_prefix(name).and_then(|r| r.strip_prefix('/'));
                if let Some(inside) = inside.filter(|inside| !inside.is_empty()) {
                    (index, rest) = (child, inside);
                    continue 'level;
                }
            }
            break;
        }
        let parent = path.strip_suffix(rest)?;
        (index != top).then(|| (index, parent.into(), rest.into()))
    }
}

/// Everything that tells more about a cell than the netlist.
struct Describe<'a> {
    root: &'a Path,
    design: &'a Design<'a>,
    probe: &'a Probe,
    /// Name of the module in the source code.
    module: &'a str,
    /// Where the module is in the layout. None if it is not there.
    prefix: Option<&'a str>,
}

impl Describe<'_> {
    fn node(&self, graph: &Graph, cells: &[Cell], index: usize) -> ModuleSchematicNode {
        let node = &graph.nodes[index];
        let placed = self.prefix.map(|prefix| format!("{prefix}{}", node.name));
        // The ports of a submodule are only wires in the layout.
        let placed = placed.filter(|_| node.cell.is_some() || self.prefix == Some(""));
        let bounds_um = placed.as_ref().and_then(|name| self.probe.bounds_um(name));
        let net = graph.driven_net(index);
        let known = self.probe.rtl_below(self.module, &node.name, net);
        let (mut file, mut line) = match known {
            Some(source) => (Some(source.file), Some(source.line)),
            None => (None, None),
        };
        if file.is_none() {
            let of_cell = node.cell.and_then(|cell| cells[cell].source);
            let of_net = || net.and_then(|net| graph.sources.get(net).copied());
            let source = of_cell.or_else(of_net).and_then(|s| self.source(s));
            (file, line) = source.unzip();
        }
        let is_module = |kind: &str| self.design.by_name.contains_key(kind);
        let (cell_type, symbol) = match node.kind {
            NodeKind::Input => ("in".into(), GateSymbolKind::PortIn),
            NodeKind::Output => ("out".into(), GateSymbolKind::PortOut),
            NodeKind::Cell(kind) if is_module(kind) => {
                let index = self.design.by_name[kind];
                (self.design.names[index].clone(), GateSymbolKind::Macro)
            }
            NodeKind::Cell(kind) => {
                let is_macro = || {
                    placed
                        .as_ref()
                        .is_some_and(|name| self.probe.is_macro(name))
                };
                let symbol = match gate_symbol(kind) {
                    GateSymbolKind::Combo if is_macro() => GateSymbolKind::Macro,
                    symbol => symbol,
                };
                (kind.to_string(), symbol)
            }
        };
        ModuleSchematicNode {
            id: node.id.clone(),
            instance_name: node.name.clone(),
            cell_type,
            symbol,
            ports: node.pins.iter().map(|pin| pin.name.to_string()).collect(),
            layout_bounds_um: bounds_um,
            rtl_file: file,
            rtl_line: line,
        }
    }

    /// `rtl/fifo.v:9.5-12.8` as Yosys writes it. Several places have a `|` between them. Only files of the
    /// workspace count.
    fn source(&self, text: &str) -> Option<(String, u32)> {
        text.split('|').find_map(|place| {
            let (file, position) = place.rsplit_once(':')?;
            let line = position.split(['.', '-']).next()?.parse().ok()?;
            let is_inside = Path::new(file)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)));
            let is_known = is_inside && self.root.join(file).is_file();
            is_known.then(|| (file.to_string(), line))
        })
    }
}

#[cfg(test)]
mod tests;

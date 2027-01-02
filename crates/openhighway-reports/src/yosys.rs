//! Parsers for the output of the Yosys command `stat`, whose layout has changed several times.

use openhighway_core::ModuleAreaEntry;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

const DESIGN_SECTION: &str = "design hierarchy";

#[derive(Debug, Default)]
struct Module {
    name: String,
    usage: Usage,
    /// Whether that has everything inside of submodules, too.
    inclusive: bool,
    /// Kinds of cells. Some are modules of the design.
    parts: Vec<Part>,
    /// Whether instances of modules are among the cells.
    submodules_are_cells: bool,
}

/// All cells of one kind that are inside of something.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub name: String,
    pub count: u64,
    pub area_um2: Option<f64>,
}

/// What a whole design consists of.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DesignCells {
    pub top_module: String,
    pub count: u64,
    /// Flip-flops and latches. None if the report does not name the cells.
    pub sequential_count: Option<u64>,
    pub area_um2: Option<f64>,
    /// By kind, the most frequent ones first.
    pub cells: Vec<Part>,
}

/// Contents of a report.
#[derive(Debug, Default)]
pub struct Statistics {
    modules: Vec<Module>,
    /// Name and area of the top module, if the report tells.
    top: Option<(String, Option<f64>)>,
}

#[derive(Debug, Default, Clone, Copy)]
struct Usage {
    cells: u64,
    sequential_cells: u64,
    area: Option<f64>,
    sequential_area: Option<f64>,
}

impl Usage {
    fn add(&mut self, other: Usage, times: u64) {
        let add = |a: Option<f64>, b: Option<f64>| match b {
            Some(b) => Some(a.unwrap_or(0.0) + b * times as f64),
            None => a,
        };
        self.cells += other.cells * times;
        self.sequential_cells += other.sequential_cells * times;
        self.area = add(self.area, other.area);
        self.sequential_area = add(self.sequential_area, other.sequential_area);
    }
}

/// Usage of a module and everything inside of it. `known` has the results so far.
fn inclusive_usage(modules: &[Module], index: usize, known: &mut HashMap<usize, Usage>) -> Usage {
    if let Some(usage) = known.get(&index) {
        return *usage;
    }
    let module = &modules[index];
    let mut usage = module.usage;
    // Ends the recursion should a damaged report have a module inside of itself.
    known.insert(index, usage);
    if !module.inclusive {
        for Part { name, count, .. } in &module.parts {
            let Some(part) = modules.iter().position(|m| m.name == *name) else {
                continue;
            };
            if module.submodules_are_cells {
                usage.cells = usage.cells.saturating_sub(*count);
            }
            usage.add(inclusive_usage(modules, part, known), *count);
        }
        known.insert(index, usage);
    }
    usage
}

/// Reads the text that `stat` prints.
pub fn parse(report: &str) -> Statistics {
    let mut modules: Vec<Module> = Vec::new();
    let mut top = None;
    let mut in_design = false;
    let mut in_submodules = false;
    // Whether every other column is an area.
    let mut has_areas = false;
    for line in report.lines() {
        let line = line.trim();
        let section = line
            .strip_prefix("=== ")
            .and_then(|l| l.strip_suffix(" ==="));
        if let Some(name) = section {
            in_design = name == DESIGN_SECTION;
            (in_submodules, has_areas) = (false, false);
            // The report may be repeated, for example before and after mapping. The last one counts.
            modules.retain(|m| in_design || m.name != name);
            if !in_design {
                modules.push(Module {
                    name: name.into(),
                    ..Module::default()
                });
            }
            continue;
        }
        if let Some(text) = line.strip_prefix("Chip area for ") {
            let area = text.rsplit(' ').next().and_then(|a| a.parse::<f64>().ok());
            if let Some(text) = text.strip_prefix("top module") {
                let name = text.rsplit_once(':').map_or("", |(name, _)| name);
                top = Some((clean(name).to_string(), area));
            } else if let Some(module) = modules.last_mut().filter(|_| !in_design) {
                module.usage.area = area;
            }
            continue;
        }
        let Some(module) = modules.last_mut().filter(|_| !in_design) else {
            continue;
        };
        if let Some(text) = line.strip_prefix("of which used for sequential elements:") {
            module.usage.sequential_area =
                text.split_whitespace().next().and_then(|a| a.parse().ok());
            continue;
        }
        if line.contains("including submodules") {
            module.inclusive = true;
        }
        has_areas |= line.contains("-Area ") || line.contains("-Local Area");
        // `Number of cells:   239`
        if let Some(count) = line.strip_prefix("Number of cells:") {
            module.usage.cells = count.trim().parse().unwrap_or(0);
            module.submodules_are_cells = true;
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let is_number = |w: &&str| *w == "-" || w.parse::<f64>().is_ok();
        let numbers = words.iter().take_while(|w| is_number(w)).count();
        match (numbers, &words[numbers..]) {
            // `239 2.71E+03 239 2.71E+03 cells`: columns come in pairs of count and area, though
            // the area is missing without a library.
            (1.., ["cells"]) => {
                module.usage.cells = words[0].parse().unwrap_or(0);
                // Those before were wires, ports, and memories.
                module.parts.clear();
            }
            (1.., ["submodules"]) => in_submodules = true,
            (1.., [name]) => {
                let count = words[0].parse::<u64>().unwrap_or(0);
                if !in_submodules && is_sequential(name) {
                    module.usage.sequential_cells += count;
                }
                let area = words.get(1).filter(|_| has_areas && numbers > 1);
                module.parts.push(Part {
                    name: name.to_string(),
                    count,
                    area_um2: area.and_then(|area| area.parse().ok()),
                });
            }
            // `sky130_fd_sc_hd__dfrtp_1   16`
            (0, [name, count]) if !module.inclusive => {
                let count = count.parse::<u64>().unwrap_or(0);
                if is_sequential(name) {
                    module.usage.sequential_cells += count;
                }
                module.parts.push(Part {
                    name: name.to_string(),
                    count,
                    area_um2: None,
                });
            }
            _ => {}
        }
    }

    Statistics { modules, top }
}

/// Reads what `stat -json` prints.
pub fn parse_json(report: &Value) -> Statistics {
    // With `-hierarchy`, numbers are objects of texts.
    let number = |value: Option<&Value>, key: &str| match value? {
        Value::Object(columns) => columns.get(key)?.as_str()?.parse::<f64>().ok(),
        value => value.as_f64(),
    };
    let count = |value: Option<&Value>| number(value, "local_count").map(|n| n as u64);
    let modules = report.get("modules").and_then(Value::as_object);
    let modules = modules.into_iter().flatten().map(|(name, module)| {
        let mut parts = Vec::new();
        for key in ["num_cells_by_type", "num_submodules_by_type"] {
            let kinds = module.get(key).and_then(Value::as_object);
            for (name, value) in kinds.into_iter().flatten() {
                parts.push(Part {
                    name: name.clone(),
                    count: count(Some(value)).unwrap_or(0),
                    area_um2: value
                        .get("local_area")
                        .and_then(|area| area.as_str()?.parse().ok())
                        .filter(|area| *area > 0.0),
                });
            }
        }
        let is_flip_flop = |part: &&Part| is_sequential(&part.name);
        let sequential = parts.iter().filter(is_flip_flop).map(|part| part.count);
        let area = number(module.get("area"), "local_area");
        Module {
            name: clean(name).into(),
            usage: Usage {
                cells: count(module.get("num_cells")).unwrap_or(0),
                sequential_cells: sequential.sum(),
                area,
                sequential_area: number(module.get("sequential_area"), "local_area"),
            },
            inclusive: false,
            parts,
            submodules_are_cells: module.get("num_submodules").is_none(),
        }
    });
    Statistics {
        modules: modules.collect(),
        top: None,
    }
}

/// Without the backslash of names, and the quotation marks around them.
fn clean(name: &str) -> &str {
    name.trim().trim_matches('\'').trim_start_matches('\\')
}

impl Statistics {
    /// Position of the module that the others are in. `hint` is what it is probably called.
    fn top(&self, hint: Option<&str>) -> Option<usize> {
        let find = |name: &str| self.modules.iter().position(|m| clean(&m.name) == name);
        let named = self.top.as_ref().and_then(|(name, _)| find(name));
        named.or_else(|| find(hint?)).or_else(|| {
            let parts = self.modules.iter().flat_map(|m| &m.parts);
            let used: HashSet<&str> = parts.map(|part| part.name.as_str()).collect();
            let is_unused = |module: &Module| !used.contains(module.name.as_str());
            self.modules.iter().rposition(is_unused)
        })
    }

    /// The cells inside of the top module and everything below it. None for an empty report.
    pub fn design(&self, hint: Option<&str>) -> Option<DesignCells> {
        let top = self.top(hint)?;
        let usage = inclusive_usage(&self.modules, top, &mut HashMap::new());
        let mut cells: Vec<Part> = Vec::new();
        self.add_cells(top, 1, 0, &mut cells);
        cells.sort_by(|a, b| b.count.cmp(&a.count).then(a.name.cmp(&b.name)));
        let unknown = cells.is_empty() && usage.cells > 0;
        let area = self.top.as_ref().and_then(|(_, area)| *area);
        Some(DesignCells {
            top_module: display_names(&self.modules)[top].clone(),
            count: usage.cells,
            sequential_count: (!unknown).then_some(usage.sequential_cells),
            area_um2: area.or(usage.area).filter(|area| *area > 0.0),
            cells,
        })
    }

    /// Adds the cells of a module that exists several times.
    fn add_cells(&self, module: usize, times: u64, depth: usize, cells: &mut Vec<Part>) {
        /// No design is that deep. Protects against damaged reports.
        const MAX_DEPTH: usize = 64;
        if depth > MAX_DEPTH {
            return;
        }
        let module = &self.modules[module];
        for part in module.parts.iter().filter(|part| part.count > 0) {
            if let Some(inner) = self.modules.iter().position(|m| m.name == part.name) {
                if !module.inclusive {
                    self.add_cells(inner, times.saturating_mul(part.count), depth + 1, cells);
                }
                continue;
            }
            let count = part.count.saturating_mul(times);
            let area = part.area_um2.map(|area| area * times as f64);
            match cells.iter_mut().find(|cell| cell.name == part.name) {
                Some(cell) => {
                    cell.count = cell.count.saturating_add(count);
                    cell.area_um2 = cell.area_um2.zip(area).map(|(a, b)| a + b);
                }
                None => cells.push(Part {
                    name: part.name.clone(),
                    count,
                    area_um2: area,
                }),
            }
        }
    }

    /// Modules with the cells and the area of everything inside them, the largest first. Yosys may
    /// only count what is directly in a module, which is summed up then. Flattened designs have
    /// only one.
    pub fn hierarchy_area(&self) -> Vec<ModuleAreaEntry> {
        let modules = &self.modules;
        let top_area = self.top.as_ref().and_then(|(_, area)| *area);
        let mut known = HashMap::new();
        let usages = (0..modules.len()).map(|i| inclusive_usage(modules, i, &mut known));
        let usages: Vec<Usage> = usages.collect();
        let names = display_names(modules);
        let mut modules: Vec<(String, Usage)> = names.into_iter().zip(usages).collect();

        let largest = modules.iter().filter_map(|(_, m)| m.area).reduce(f64::max);
        let total = top_area.or(largest).filter(|a| *a > 0.0);
        modules.sort_by(|(_, a), (_, b)| {
            let area = b.area.partial_cmp(&a.area).unwrap_or(Ordering::Equal);
            area.then(b.cells.cmp(&a.cells))
        });
        let entries = modules.into_iter().map(|(module_name, module)| {
            // The names of the cells are unknown, but there are some.
            let unknown = module.sequential_cells == 0 && module.sequential_area > Some(0.0);
            ModuleAreaEntry {
                module_name,
                instance_count: module.cells,
                sequential_count: (!unknown).then_some(module.sequential_cells),
                area_um2: module.area,
                area_pct: total
                    .zip(module.area)
                    .map(|(total, area)| (area / total * 1e4).round() / 1e2),
            }
        });
        entries.collect()
    }
}

/// Modules of a report that `stat` has printed, see [`Statistics::hierarchy_area`].
pub fn hierarchy_area(report: &str) -> Vec<ModuleAreaEntry> {
    parse(report).hierarchy_area()
}

/// Names of modules as in the source code. Where a module exists in several variants, the variant is kept in
/// parentheses.
fn display_names(modules: &[Module]) -> Vec<String> {
    let names: Vec<&str> = modules.iter().map(|m| m.name.as_str()).collect();
    source_names(&names)
}

/// Like [`display_names`], for names only.
pub(crate) fn source_names(modules: &[&str]) -> Vec<String> {
    let names: Vec<_> = modules.iter().map(|name| split_name(name)).collect();
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for (base, _) in &names {
        *uses.entry(base).or_default() += 1;
    }
    let shown = names.iter().map(|(base, variant)| {
        if uses[base] > 1 && !variant.is_empty() {
            format!("{base} ({variant})")
        } else {
            base.to_string()
        }
    });
    shown.collect()
}

/// The name of a module in the source code, and what front ends add to it, which are the parameters or the
/// instance: `$paramod\fifo\DEPTH=s32'00…`, `$paramod$0123abcd\fifo`, or `fifo$top.u_fifo`.
pub(crate) fn split_name(name: &str) -> (&str, &str) {
    let name = name.trim_start_matches('\\');
    match name.strip_prefix("$paramod") {
        Some(rest) => match rest.split_once('\\') {
            Some(("", rest)) => rest.split_once('\\').unwrap_or((rest, "")),
            Some((hash, base)) => (base, hash.trim_start_matches('$')),
            None => (name, ""),
        },
        None => match name.split_once('$') {
            Some((base, variant)) if !base.is_empty() => (base, variant),
            _ => (name, ""),
        },
    }
}

/// Name of a cell without that of its library, in lower case: `sky130_fd_sc_hd__dfrtp_1`,
/// `gf180mcu_fd_sc_mcu7t5v0__dffq_1`, `sg13g2_dfrbp_1`
fn name_in_library(cell: &str) -> String {
    let name = match cell.rsplit_once("__") {
        Some((_, name)) => name,
        None => cell.strip_prefix("sg13g2_").unwrap_or(cell),
    };
    name.to_ascii_lowercase()
}

/// What a cell is for, by its name: `sequential`, `buffer`, `macro`, `other`, or `combinational`.
pub fn category(cell: &str) -> &'static str {
    if is_sequential(cell) {
        return "sequential";
    }
    let name = name_in_library(cell);
    if let Some(internal) = name.strip_prefix('$') {
        // `$_AND_`. Those with a single `$` are mostly notes for Yosys itself.
        return match internal {
            "_not_" | "_buf_" => "buffer",
            internal if internal.starts_with('_') => "combinational",
            _ => "other",
        };
    }
    let begins = |parts: &[&str]| parts.iter().any(|part| name.starts_with(part));
    // Constants, and cells without a function.
    const OTHER: [&str; 11] = [
        "tie",
        "conb",
        "logic0",
        "logic1",
        "fill",
        "decap",
        "tap",
        "antenna",
        "diode",
        "endcap",
        "macro_sparecell",
    ];
    if begins(&OTHER) {
        "other"
    } else if ["ram", "rom", "macro", "rm_ihpsg13"]
        .iter()
        .any(|part| cell.to_ascii_lowercase().contains(part))
    {
        "macro"
    } else if begins(&["dly", "hb1"]) || name.contains("buf") || name.contains("inv") {
        "buffer"
    } else {
        "combinational"
    }
}

/// Whether a cell is a flip-flop or a latch, by its name in one of the supported libraries, or in
/// the internal one of Yosys.
pub fn is_sequential(cell: &str) -> bool {
    let name = name_in_library(cell);
    if let Some(internal) = name.strip_prefix('$') {
        let internal = internal.trim_start_matches('_');
        return internal.contains("dff") || internal.contains("latch") || internal == "ff";
    }
    // Scan and enable flip-flops have letters in front.
    let base = name.trim_start_matches(['s', 'e']);
    let is_flip_flop = base.starts_with("df") && !base.starts_with("dfill");
    // Not `dlygate` and `dlymetal`, which are delays, nor `dlclkp`, which gates a clock.
    let latches = ["dlh", "dll", "dlr", "dlx", "dhl", "lat"];
    is_flip_flop || latches.iter().any(|latch| base.starts_with(latch))
}

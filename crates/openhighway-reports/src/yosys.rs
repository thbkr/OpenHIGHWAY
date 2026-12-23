//! Parser for the output of the Yosys command `stat`, whose layout has changed several times.

use openhighway_core::ModuleAreaEntry;
use std::cmp::Ordering;
use std::collections::HashMap;

const DESIGN_SECTION: &str = "design hierarchy";

#[derive(Debug, Default)]
struct Module {
    name: String,
    cells: u64,
    sequential_cells: u64,
    area: Option<f64>,
    sequential_area: Option<f64>,
}

/// Modules with the cells and the area of everything inside them, the largest first. (Before
/// version 0.50, Yosys only counts what is directly in a module.) Flattened designs have only one.
pub fn hierarchy_area(report: &str) -> Vec<ModuleAreaEntry> {
    let mut modules: Vec<Module> = Vec::new();
    let mut top_area = None;
    let mut in_design = false;
    // Whether the first two of four columns include submodules.
    let mut inclusive = false;
    let mut in_submodules = false;
    for line in report.lines() {
        let line = line.trim();
        let section = line
            .strip_prefix("=== ")
            .and_then(|l| l.strip_suffix(" ==="));
        if let Some(name) = section {
            in_design = name == DESIGN_SECTION;
            (inclusive, in_submodules) = (false, false);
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
            if text.starts_with("top module") {
                top_area = area;
            } else if let Some(module) = modules.last_mut().filter(|_| !in_design) {
                module.area = area;
            }
            continue;
        }
        let Some(module) = modules.last_mut().filter(|_| !in_design) else {
            continue;
        };
        if let Some(text) = line.strip_prefix("of which used for sequential elements:") {
            module.sequential_area = text.split_whitespace().next().and_then(|a| a.parse().ok());
            continue;
        }
        if line.contains("including submodules") {
            inclusive = true;
        }
        // `Number of cells:   239`
        if let Some(count) = line.strip_prefix("Number of cells:") {
            module.cells = count.trim().parse().unwrap_or(0);
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let is_number = |w: &&str| *w == "-" || w.parse::<f64>().is_ok();
        let numbers = words.iter().take_while(|w| is_number(w)).count();
        match (numbers, &words[numbers..]) {
            // `239 2.71E+03 239 2.71E+03 cells`: columns come in pairs of count and area, though
            // the area is missing without a library.
            (1.., ["cells"]) => module.cells = words[0].parse().unwrap_or(0),
            (1.., ["submodules"]) => in_submodules = true,
            (1.., [name]) if !in_submodules && is_sequential(name) => {
                module.sequential_cells += words[0].parse::<u64>().unwrap_or(0);
            }
            // `sky130_fd_sc_hd__dfrtp_1   16`
            (0, [name, count]) if !inclusive && is_sequential(name) => {
                module.sequential_cells += count.parse::<u64>().unwrap_or(0);
            }
            _ => {}
        }
    }

    let largest = modules.iter().filter_map(|m| m.area).reduce(f64::max);
    let total = top_area.or(largest).filter(|a| *a > 0.0);
    modules.sort_by(|a, b| {
        let area = b.area.partial_cmp(&a.area).unwrap_or(Ordering::Equal);
        area.then(b.cells.cmp(&a.cells))
    });
    let names = display_names(&modules);
    let entries = modules.iter().zip(names).map(|(module, module_name)| {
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

/// Names as in the source code. Front ends add the parameters or the instance to them:
/// `$paramod\fifo\DEPTH=s32'00…`, `$paramod$0123abcd\fifo`, or `fifo$top.u_fifo`. Where a module
/// exists in several variants, that is kept in parentheses.
fn display_names(modules: &[Module]) -> Vec<String> {
    let split = |name: &str| -> (String, String) {
        let name = name.trim_start_matches('\\');
        let (base, variant) = match name.strip_prefix("$paramod") {
            Some(rest) => match rest.split_once('\\') {
                Some(("", rest)) => rest.split_once('\\').unwrap_or((rest, "")),
                Some((hash, base)) => (base, hash.trim_start_matches('$')),
                None => (name, ""),
            },
            None => match name.split_once('$') {
                Some((base, variant)) if !base.is_empty() => (base, variant),
                _ => (name, ""),
            },
        };
        (base.into(), variant.into())
    };
    let names: Vec<_> = modules.iter().map(|m| split(&m.name)).collect();
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for (base, _) in &names {
        *uses.entry(base).or_default() += 1;
    }
    let shown = names.iter().map(|(base, variant)| {
        if uses[base.as_str()] > 1 && !variant.is_empty() {
            format!("{base} ({variant})")
        } else {
            base.clone()
        }
    });
    shown.collect()
}

/// Whether a cell is a flip-flop or a latch, by its name in one of the supported libraries, or in
/// the internal one of Yosys.
fn is_sequential(cell: &str) -> bool {
    // `sky130_fd_sc_hd__dfrtp_1`, `gf180mcu_fd_sc_mcu7t5v0__dffq_1`, `sg13g2_dfrbp_1`
    let name = match cell.rsplit_once("__") {
        Some((_, name)) => name,
        None => cell.strip_prefix("sg13g2_").unwrap_or(cell),
    };
    let name = name.to_ascii_lowercase();
    if let Some(internal) = name.strip_prefix('$') {
        let internal = internal.trim_start_matches('_');
        return internal.contains("dff") || internal.contains("latch") || internal == "ff";
    }
    // Scan and enable flip-flops have a letter in front.
    let base = name.strip_prefix(['s', 'e']).unwrap_or(&name);
    let is_flip_flop = base.starts_with("df") && !base.starts_with("dfill");
    // Not `dlygate` and `dlymetal`, which are delays, nor `dlclkp`, which gates a clock.
    let latches = ["dlh", "dll", "dlr", "dlx", "dhl", "lat"];
    is_flip_flop || latches.iter().any(|latch| base.starts_with(latch))
}

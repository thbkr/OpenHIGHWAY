//! Chooses files for simulators and linters: which ones, and in which order.

use crate::classify::{File, dependencies, sort_by_dependency};
use crate::lexer::without_comments;
use crate::preprocess::View;
use openhighway_workspace::is_verilog_header;

/// Files to compile with the netlist of the module `design`, in the given order: `kept` ones such
/// as the testbench, packages, headers, and whatever these need, such as interfaces. The design and
/// what only the design needs are not among them. Files come with their content.
///
/// None if the testbench does not use the module, so that the netlist would not be simulated.
pub fn gate_level_sources(
    files: &[(String, String)],
    kept: &[String],
    design: &str,
) -> Option<Vec<String>> {
    let texts: Vec<(&str, String)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), without_comments(text)))
        .collect();
    let files: Vec<File> = texts
        .iter()
        .map(|(path, text)| File::with_view(path, text, View::Simulation))
        .collect();
    let dependencies = dependencies(&files);
    let is_kept = |i: usize| kept.iter().any(|path| path == files[i].path);
    let has_design = |i: usize| files[i].source.modules.iter().any(|m| m.name == design);

    let mut needed: Vec<bool> = (0..files.len()).map(is_kept).collect();
    let mut pending: Vec<usize> = (0..files.len()).filter(|i| needed[*i]).collect();
    let mut uses_design = false;
    while let Some(file) = pending.pop() {
        let modules = &files[file].source.modules;
        uses_design |= modules.iter().any(|m| m.uses.contains(design));
        for next in &dependencies[file] {
            if !needed[*next] && !has_design(*next) {
                needed[*next] = true;
                pending.push(*next);
            }
        }
    }
    let chosen = files.iter().enumerate();
    let chosen =
        chosen.filter(|(i, file)| needed[*i] || (file.is_package_or_header() && !has_design(*i)));
    uses_design.then(|| chosen.map(|(_, file)| file.path.to_string()).collect())
}

/// The files that the module `design` is made of, in the given order: its own, those with whatever it needs,
/// and headers that no file includes, since their macros are for all that follow. Testbenches and what only
/// they need are not among them. Files come with their content. None if no file has the module.
pub fn design_sources(files: &[(String, String)], design: &str) -> Option<Vec<String>> {
    let texts: Vec<(&str, String)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), without_comments(text)))
        .collect();
    let files: Vec<File> = texts
        .iter()
        .map(|(path, text)| File::new(path, text))
        .collect();
    let dependencies = dependencies(&files);
    let has_design = |i: &usize| files[*i].source.modules.iter().any(|m| m.name == design);
    let mut pending: Vec<usize> = (0..files.len()).filter(has_design).collect();
    if pending.is_empty() {
        return None;
    }
    let is_included = |i: usize| dependencies.iter().any(|needed| needed.contains(&i));
    pending
        .extend((0..files.len()).filter(|i| is_verilog_header(files[*i].path) && !is_included(*i)));
    let mut needed = vec![false; files.len()];
    while let Some(file) = pending.pop() {
        if !std::mem::replace(&mut needed[file], true) {
            pending.extend(&dependencies[file]);
        }
    }
    let chosen = files.iter().zip(needed).filter(|(_, needed)| *needed);
    Some(chosen.map(|(file, _)| file.path.to_string()).collect())
}

/// Files with their content in an order that tools accept: headers and packages first, those that
/// others need before them. Everything else stays as it is.
pub fn packages_first(files: &[(String, String)]) -> Vec<String> {
    let texts: Vec<(&str, String)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), without_comments(text)))
        .collect();
    let files: Vec<File> = texts
        .iter()
        .map(|(path, text)| File::new(path, text))
        .collect();
    let (first, rest): (Vec<usize>, Vec<usize>) =
        (0..files.len()).partition(|i| files[*i].is_package_or_header());
    let mut dependencies = dependencies(&files);
    // Not those that are found in between.
    for needed in &mut dependencies {
        needed.retain(|file| first.contains(file));
    }
    let sorted = sort_by_dependency(&first, &dependencies).into_iter();
    sorted
        .chain(rest)
        .map(|i| files[i].path.to_string())
        .collect()
}

/// Whether a file has a module of this name.
pub fn defines_module(text: &str, name: &str) -> bool {
    let code = without_comments(text);
    let source = File::new("", &code).source;
    source.modules.iter().any(|module| module.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_come_first() {
        let files = [
            ("b.sv", "module b; a u(); import q::*; endmodule"),
            ("q.sv", "package q; import p::*; endpackage"),
            ("a.sv", "module a; endmodule"),
            ("p.sv", "package p; endpackage"),
        ];
        let files = files.map(|(path, text)| (path.to_string(), text.to_string()));
        assert_eq!(packages_first(&files), ["p.sv", "q.sv", "b.sv", "a.sv"]);
        assert!(defines_module(&files[0].1, "b"));
        assert!(!defines_module(
            "// module b; endmodule\nmodule c; endmodule",
            "b"
        ));
    }

    #[test]
    fn keeps_what_the_testbench_needs() {
        let files = [
            ("rtl/p_pkg.sv", "package p; endpackage"),
            ("rtl/defs.svh", "`define A 1"),
            ("rtl/bus.sv", "interface bus_if; logic a; endinterface"),
            ("rtl/alu.sv", "module alu; endmodule"),
            ("rtl/top.sv", "module top(input a); alu u(); endmodule"),
            ("tb/clock.sv", "module clock; endmodule"),
            (
                "tb/wrap.sv",
                "module wrap; clock c(); top dut(.a(1)); endmodule",
            ),
            ("tb/check.sv", "module check(input a); endmodule"),
            (
                "tb/tb.sv",
                "module tb; bus_if bus(); wrap w(); /* alu x(); */ endmodule",
            ),
        ];
        let files = files.map(|(path, text)| (path.to_string(), text.to_string()));
        let kept = ["tb/check.sv", "tb/tb.sv"].map(String::from);
        let sources = gate_level_sources(&files, &kept, "top").unwrap();
        assert_eq!(
            sources,
            [
                "rtl/p_pkg.sv",
                "rtl/defs.svh",
                "rtl/bus.sv",
                "tb/clock.sv",
                "tb/wrap.sv",
                "tb/check.sv",
                "tb/tb.sv"
            ]
        );
        // Only the netlist of a part of the design is simulated.
        let sources = gate_level_sources(&files, &kept, "alu").unwrap();
        assert!(sources.contains(&"rtl/top.sv".into()) && !sources.contains(&"rtl/alu.sv".into()));
        // The testbench is for something else.
        assert_eq!(gate_level_sources(&files, &kept, "check"), None);
    }
}

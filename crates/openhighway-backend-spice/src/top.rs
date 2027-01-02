//! Finds the circuit to simulate. In a mixed-signal project, `top_module` is that of the RTL, which no
//! netlist has.

use openhighway_core::{CoreError, DesignDomain, ProjectManifest, Result};
use openhighway_executor::spice::{analog_top, statements, subcircuits, top_cell};
use std::collections::BTreeSet;

use crate::netlist::Contents;
use crate::post_layout::Source;
use crate::setup::Setup;

const MAX_NAMED: usize = 8;

/// The circuit to simulate.
#[derive(Debug, PartialEq)]
pub(crate) struct Top {
    pub(crate) name: String,
    /// Tells that it was found in the netlists, because nothing has the configured name.
    pub(crate) note: Option<String>,
}

/// Name of a schematic or symbol without its directory and extension.
pub(crate) fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// Some names in quotes, for messages.
fn list<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.collect();
    let some = names.iter().take(MAX_NAMED);
    let some: Vec<String> = some.map(|name| format!("'{name}'")).collect();
    let more = match names.len() > MAX_NAMED {
        true => ", ...",
        false => "",
    };
    some.join(", ") + more
}

/// Why the name of the circuit is of no use.
fn reason(configured: &str, what: &str, extension: &str) -> String {
    match configured {
        "" => "no top cell is set".into(),
        name => format!("{what} '{name}{extension}'"),
    }
}

/// What to do if the circuit is not clear.
fn advice(project: &ProjectManifest, candidates: &str) -> String {
    match (top_cell(project), project.domain) {
        (None, DesignDomain::MixedSignal) => format!(
            "Set the analog top cell (`analog_setup.top_cell`) to one of {candidates}. The top module of the RTL can stay as it is"
        ),
        (None, _) => format!("Set the top cell to one of {candidates}"),
        (Some(_), _) => format!("Set the analog top cell to one of {candidates}"),
    }
}

/// Whether the netlists only have a circuit, for which a testbench has to be generated.
pub(crate) fn is_bare(contents: &Contents, setup: &Setup) -> bool {
    !contents.has_control
        && match setup.is_empty() {
            true => contents.analyses.is_empty(),
            false => !contents.has_devices,
        }
}

/// Subcircuits that no netlist has an instance of. Those of the sources go before those of the files that
/// they include, which often are libraries. `sources` is how many of the files are sources.
fn unused(files: &[Source], sources: usize) -> Vec<String> {
    let used: BTreeSet<String> = files
        .iter()
        .flat_map(|file| statements(&file.text))
        .filter_map(|statement| statement.instance_of())
        .collect();
    let names = |files: &[Source]| {
        let mut seen = BTreeSet::new();
        let all = files.iter().flat_map(|file| subcircuits(&file.text));
        let mut names: Vec<String> = all.map(|subcircuit| subcircuit.name).collect();
        names.retain(|name| {
            let name = name.to_ascii_lowercase();
            !used.contains(&name) && seen.insert(name)
        });
        names
    };
    let (sources, included) = files.split_at(sources.min(files.len()));
    let own = names(sources);
    match own.is_empty() {
        true => names(included),
        false => own,
    }
}

/// Finds the circuit in netlists and the files that they include. The first `sources` of the `files` are
/// the netlists themselves. `schematic` is the one that one of them was exported from.
pub(crate) fn find(
    project: &ProjectManifest,
    files: &[Source],
    sources: usize,
    schematic: Option<&str>,
    setup: &Setup,
) -> Result<Top> {
    let mut contents = Contents::default();
    files.iter().for_each(|file| contents.scan(&file.text));
    let is_defined = |name: &str| {
        let name = name.to_ascii_lowercase();
        contents.subcircuits.contains_key(&name)
    };
    let configured = analog_top(project);
    let plain = |name: &str| Top {
        name: name.into(),
        note: None,
    };
    if is_defined(configured) || !is_bare(&contents, setup) {
        return Ok(plain(configured));
    }
    if let Some(name) = schematic.map(stem).filter(|name| is_defined(name)) {
        return Ok(plain(name));
    }
    let candidates = unused(files, sources);
    match &candidates[..] {
        // The testbench tells what is missing.
        [] => Ok(plain(configured)),
        // Somebody who names a circuit does not mean another one.
        [only] if top_cell(project).is_none() => Ok(Top {
            name: only.clone(),
            note: Some(format!(
                "Simulating '{only}', the only subcircuit that no other one uses, because {}.",
                reason(configured, "no netlist has a subcircuit", "")
            )),
        }),
        _ => {
            let names = list(candidates.iter().map(String::as_str));
            Err(CoreError::Config(format!(
                "the circuit to simulate is not clear, because {}. {}",
                reason(configured, "no netlist has a subcircuit", ""),
                advice(project, &names)
            )))
        }
    }
}

/// The schematic to export. Others are cells used by it, which Xschem finds itself. `files` has the texts
/// of all sources that could be read.
pub(crate) fn schematic<'a>(
    project: &'a ProjectManifest,
    files: &[Source],
) -> Result<Option<&'a String>> {
    let sources = project.source_files.iter();
    let schematics: Vec<&String> = sources.filter(|path| path.ends_with(".sch")).collect();
    let configured = analog_top(project);
    if let [] | [_] = schematics[..] {
        return Ok(schematics.first().copied());
    }
    if let Some(own) = schematics.iter().find(|path| stem(path) == configured) {
        return Ok(Some(own));
    }
    let (drawn, netlists): (Vec<&Source>, Vec<&Source>) =
        files.iter().partition(|file| file.path.ends_with(".sch"));
    let mut definitions = netlists.iter().flat_map(|file| subcircuits(&file.text));
    if definitions.any(|cell| cell.name.eq_ignore_ascii_case(configured)) {
        return Ok(None);
    }
    // The one that none of the others has an instance of: `C {cells/ota.sym} 100 0 0 0 {name=x1}`
    let instances = drawn.iter().flat_map(|file| {
        let lines = file.text.lines();
        lines.filter_map(|line| Some(stem(line.trim().strip_prefix("C {")?.split_once('}')?.0)))
    });
    let used: BTreeSet<&str> = instances.collect();
    let mut unused = schematics.iter().filter(|path| !used.contains(stem(path)));
    match (unused.next(), unused.next()) {
        (Some(only), None) if top_cell(project).is_none() && drawn.len() == schematics.len() => {
            Ok(Some(only))
        }
        _ => {
            let names = list(schematics.iter().map(|path| stem(path)));
            Err(CoreError::Config(format!(
                "the circuit to simulate is not clear, because {}. {}",
                reason(
                    configured,
                    "there are several schematics, but none is named",
                    ".sch"
                ),
                advice(project, &names)
            )))
        }
    }
}

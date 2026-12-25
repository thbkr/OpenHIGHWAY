//! Simulates a circuit with the parasitics of its layout: the extracted netlist takes the place of its
//! schematic, and the testbench stays the same.

use openhighway_backend_common::{check, is_plain_path, read_if_exists};
use openhighway_core::{AnalogSimView, CoreError, LogSeverity, ProjectManifest, Result};
use openhighway_executor::ExecContext;
use openhighway_executor::spice::{
    PortMatch, Subcircuit, included_file, resolve_include, statements, subcircuit_header,
    subcircuits,
};
use openhighway_workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet};

use crate::netlist::{Contents, path_from, unquoted};

/// The extracted netlist in the form that the testbench needs, in the run directory.
pub(crate) const EXTRACTED: &str = "post_layout.spice";
const MAX_FILES: usize = 1000;

/// A netlist of the design. Its path is relative to the workspace.
#[derive(Debug, Clone)]
pub(crate) struct Source {
    pub(crate) path: String,
    pub(crate) text: String,
}

/// The extracted netlist of a project, if it is to be simulated instead of the schematic.
pub(crate) fn extracted_netlist(project: &ProjectManifest) -> Result<Option<String>> {
    let setup = project.analog_setup.as_ref();
    let Some(setup) = setup.filter(|s| s.sim_view == AnalogSimView::PostLayoutPex) else {
        return Ok(None);
    };
    let path = setup.pex_netlist_path.as_deref().unwrap_or_default().trim();
    if path.is_empty() {
        return Err(CoreError::Config(
            "the post-layout view has no netlist: extract the parasitics of the layout first, or simulate the schematic".into(),
        ));
    }
    let is_inside = |path: &str| {
        let mut parts = path.split('/');
        !path.starts_with('/') && !parts.any(|part| part == "..")
    };
    check(path, "path of the post-layout netlist", |path| {
        is_plain_path(path) && is_inside(path)
    })?;
    Ok(Some(path.into()))
}

/// Fails if there is no such file in the workspace.
pub(crate) fn check_file(workspace: &Workspace, path: &str) -> Result<()> {
    let start = workspace.read_start(path, 1);
    if start.is_ok_and(|bytes| !bytes.is_empty()) {
        return Ok(());
    }
    Err(CoreError::Config(format!(
        "the post-layout netlist '{path}' is not in the workspace: extract the parasitics of the layout again, or simulate the schematic"
    )))
}

/// The extracted circuit.
#[derive(Debug)]
struct Circuit {
    cell: Subcircuit,
    /// What is outside of subcircuits, such as parameters.
    globals: String,
    /// Subcircuits that it uses. They are moved into it, because the schematic may have others with
    /// the same names.
    inner: String,
    body: String,
}

impl Circuit {
    /// It has the name of the top cell, unless that is the one of the testbench.
    fn of(netlist: &str, path: &str, top: &str) -> Result<Self> {
        let mut found = subcircuits(netlist);
        let is_top = |s: &Subcircuit| s.name.eq_ignore_ascii_case(top);
        let index = found.iter().position(is_top).or_else(|| {
            let is_used = |name: &str| {
                let mut uses = found.iter().flat_map(|s| &s.uses);
                uses.any(|used| used.eq_ignore_ascii_case(name))
            };
            let mut unused = found.iter().enumerate().filter(|(_, s)| !is_used(&s.name));
            match (unused.next(), unused.next()) {
                (Some((index, _)), None) => Some(index),
                _ => None,
            }
        });
        let Some(index) = index else {
            return Err(CoreError::Config(format!(
                "the post-layout netlist '{path}' has no subcircuit '{top}'"
            )));
        };
        let cell = found.remove(index);
        let lines: Vec<&str> = netlist.lines().collect();
        let text = |range: std::ops::Range<usize>| -> String {
            let lines = lines[range].iter();
            lines.map(|line| format!("{line}\n")).collect()
        };
        let mut globals = String::new();
        for (number, line) in lines.iter().enumerate() {
            let is_inside = |s: &Subcircuit| s.lines.contains(&number);
            if !is_inside(&cell) && !found.iter().any(is_inside) {
                globals += &format!("{line}\n");
            }
        }
        Ok(Self {
            globals,
            inner: found.into_iter().map(|s| text(s.lines)).collect(),
            body: text(cell.header.end..cell.lines.end),
            cell,
        })
    }

    /// The netlist with the ports in the order of the schematic, which testbenches rely on.
    fn netlist(&self, schematic: Option<&Subcircuit>, path: &str) -> Result<String> {
        let mut ports = self.cell.ports.clone();
        let mut parameters = &self.cell.parameters;
        if let Some(schematic) = schematic {
            let matching = PortMatch::of(&schematic.ports, &ports);
            if !matching.is_complete() {
                let list = |what: &str, ports: &[String]| match ports {
                    [] => String::new(),
                    ports => format!("; only in the {what}: {}", ports.join(", ")),
                };
                return Err(CoreError::Config(format!(
                    "the post-layout netlist '{path}' has other ports than the schematic of '{}', so that the testbench cannot use it{}{}. Correct the labels in the layout, and extract it again",
                    self.cell.name,
                    list("schematic", &matching.missing),
                    list("layout", &matching.extra)
                )));
            }
            ports = matching.ordered;
            if parameters.is_empty() {
                parameters = &schematic.parameters;
            }
        }
        let header = subcircuit_header(&self.cell.name, &ports, parameters);
        Ok(format!(
            "* From {path}\n{}{header}\n{}{}",
            self.globals, self.inner, self.body
        ))
    }
}

/// A file that a netlist loads, and the line of the statement.
struct Reference {
    line: usize,
    /// As it is in the statement.
    file: String,
    /// Relative to the workspace.
    path: String,
    /// The section of a library.
    section: Option<String>,
}

/// Files that a netlist loads. Those with an absolute path or a variable are not of the workspace.
fn references(source: &Source) -> Vec<Reference> {
    let mut found = Vec::new();
    for statement in statements(&source.text) {
        let words: Vec<&str> = statement.text.split_whitespace().collect();
        let (file, section) = match (included_file(&statement.text), &words[..]) {
            (Some(file), _) => (file, None),
            (None, [card, file, section]) if card.eq_ignore_ascii_case(".lib") => {
                (unquoted(file), Some(section.to_string()))
            }
            _ => continue,
        };
        let path = resolve_include(&source.path, file);
        if !path.starts_with(['/', '~', '.']) && !path.contains('$') {
            found.push(Reference {
                line: statement.lines.start,
                file: file.into(),
                path,
                section,
            });
        }
    }
    found
}

/// Netlists of the design with everything of the workspace that they include.
struct Design {
    files: Vec<Source>,
    references: Vec<Vec<Reference>>,
}

/// Netlists with everything of the workspace that they include.
pub(crate) async fn with_included(ctx: &ExecContext, sources: &[Source]) -> Result<Vec<Source>> {
    Ok(Design::read(ctx, sources.to_vec()).await?.files)
}

impl Design {
    async fn read(ctx: &ExecContext, sources: Vec<Source>) -> Result<Self> {
        let mut known: BTreeSet<String> = sources.iter().map(|s| s.path.clone()).collect();
        let mut design = Self {
            files: sources,
            references: Vec::new(),
        };
        while let Some(source) = design.files.get(design.references.len()) {
            let mut references = references(source);
            let mut missing = BTreeSet::new();
            let mut new = Vec::new();
            for reference in &references {
                let path = &reference.path;
                if design.files.len() + new.len() >= MAX_FILES || !known.insert(path.clone()) {
                    continue;
                }
                match read_if_exists(ctx, path).await {
                    Ok(Some(text)) => new.push(Source {
                        path: path.clone(),
                        text,
                    }),
                    Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                    // ngspice looks in other places as well, or tells what is missing.
                    _ => {
                        known.remove(path);
                        missing.insert(path.clone());
                    }
                }
            }
            references.retain(|reference| !missing.contains(&reference.path));
            design.references.push(references);
            design.files.extend(new);
        }
        Ok(design)
    }

    /// Where the netlists define a subcircuit: the index of the file, and the definition.
    fn definitions(&self, name: &str) -> Vec<(usize, Subcircuit)> {
        let mut found = Vec::new();
        for (index, file) in self.files.iter().enumerate() {
            let own = subcircuits(&file.text).into_iter();
            let own = own.filter(|s| s.name.eq_ignore_ascii_case(name));
            found.extend(own.map(|subcircuit| (index, subcircuit)));
        }
        found
    }

    fn uses(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        self.files.iter().any(|file| {
            let mut instances = statements(&file.text).into_iter();
            instances.any(|statement| statement.instance_of().as_ref() == Some(&name))
        })
    }

    /// New versions of the files without some definitions, and those that include them, by index.
    /// They are for the directory `dir`, in which they get the names of the second value.
    fn without(
        &self,
        definitions: &[(usize, Subcircuit)],
        dir: &str,
    ) -> BTreeMap<usize, (String, String)> {
        let index_of = |path: &str| self.files.iter().position(|file| file.path == path);
        let mut changed: BTreeSet<usize> = definitions.iter().map(|(index, _)| *index).collect();
        loop {
            let includes_changed = |index: &usize| {
                let mut references = self.references[*index].iter();
                references.any(|r| index_of(&r.path).is_some_and(|i| changed.contains(&i)))
            };
            let more: Vec<usize> = (0..self.files.len())
                .filter(|index| !changed.contains(index))
                .filter(includes_changed)
                .collect();
            if more.is_empty() {
                break;
            }
            changed.extend(more);
        }
        let name = |index: usize| {
            let path = &self.files[index].path;
            match path_from(dir, path) {
                // The exported schematic, which is written again for every run.
                own if !own.contains('/') => own,
                _ => format!(
                    "without_{index}_{}",
                    path.rsplit('/').next().unwrap_or(path)
                ),
            }
        };
        let mut versions = BTreeMap::new();
        for &index in &changed {
            let file = &self.files[index];
            let mut lines: Vec<String> = file.text.lines().map(String::from).collect();
            for reference in &self.references[index] {
                let target = match index_of(&reference.path) {
                    Some(target) if changed.contains(&target) => name(target),
                    _ => path_from(dir, &reference.path),
                };
                let line = &mut lines[reference.line];
                *line = match &reference.section {
                    Some(section) => format!(".lib \"{target}\" {section}"),
                    None => format!(".include \"{target}\""),
                };
                if target != reference.file {
                    *line = format!("* {}\n{line}", reference.file);
                }
            }
            for (_, definition) in definitions.iter().filter(|(i, _)| *i == index) {
                for line in &mut lines[definition.lines.clone()] {
                    line.clear();
                }
                lines[definition.lines.start] = format!(
                    "* The subcircuit '{}' is replaced by {EXTRACTED}",
                    definition.name
                );
            }
            versions.insert(index, (name(index), lines.join("\n") + "\n"));
        }
        versions
    }
}

/// Writes what is needed to simulate an extracted netlist in place of the circuit with the same name in
/// the sources. Returns the files that the testbench has to include, relative to `dir`.
pub(crate) async fn replace_circuit(
    ctx: &ExecContext,
    dir: &str,
    extracted: &str,
    sources: Vec<Source>,
    contents: &mut Contents,
) -> Result<Vec<String>> {
    let top = &ctx.project.top_module;
    let netlist = read_if_exists(ctx, extracted).await?;
    let netlist =
        netlist.ok_or_else(|| CoreError::NotFound(format!("post-layout netlist '{extracted}'")))?;
    let circuit = Circuit::of(&netlist, extracted, top)?;
    let name = &circuit.cell.name;
    let count = sources.len();
    let design = Design::read(ctx, sources).await?;
    let definitions = design.definitions(name);
    // A bare circuit gets a testbench that uses it.
    let is_bare = name.eq_ignore_ascii_case(top) && !contents.has_devices;
    if !is_bare && !design.uses(name) {
        return Err(CoreError::Config(format!(
            "the testbench does not use the subcircuit '{name}' of the post-layout netlist '{extracted}'"
        )));
    }
    let schematic = definitions.first().map(|(_, definition)| definition);
    let text = circuit.netlist(schematic, extracted)?;
    contents.scan(&text);
    let path = format!("{dir}/{EXTRACTED}");
    ctx.runtime.write_text_file(&path, &text).await?;
    let versions = design.without(&definitions, dir);
    for (file, text) in versions.values() {
        let path = format!("{dir}/{file}");
        ctx.runtime.write_text_file(&path, text).await?;
    }
    let text = format!("Simulating '{name}' with the parasitics of its layout from {extracted}");
    ctx.log(LogSeverity::Info, text).await;
    // Of several definitions, ngspice uses the first one. So this also wins against those that are in
    // files outside of the workspace.
    let mut files = vec![EXTRACTED.to_string()];
    files.extend((0..count).map(|index| match versions.get(&index) {
        Some((file, _)) => file.clone(),
        None => path_from(dir, &design.files[index].path),
    }));
    Ok(files)
}

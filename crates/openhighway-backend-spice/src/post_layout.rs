//! Simulates a circuit with the parasitics of its layout: the extracted netlist takes the place of its
//! schematic, and the testbench stays the same.

use openhighway_backend_common::read_if_exists;
use openhighway_core::{CoreError, LogSeverity, Result};
use openhighway_diagnostics::is_pdk_file;
use openhighway_executor::ExecContext;
use openhighway_executor::post_layout::Circuit;
use openhighway_executor::spice::{
    Subcircuit, included_file, resolve_include, statements, subcircuits,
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

/// Whether a path does not lead to a file of the workspace.
fn is_outside(path: &str) -> bool {
    path.starts_with(['/', '~', '.']) || path.contains('$')
}

/// Files that a netlist loads. Those with an absolute path or a variable are not of the workspace.
fn references(source: &Source) -> Vec<Reference> {
    let mut references = all_references(source);
    references.retain(|reference| !is_outside(&reference.path));
    references
}

fn all_references(source: &Source) -> Vec<Reference> {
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
        found.push(Reference {
            line: statement.lines.start,
            file: file.into(),
            path: resolve_include(&source.path, file),
            section,
        });
    }
    found
}

/// Sources of a project that are in the workspace, before anything runs.
pub(crate) struct Readable {
    /// The sources, followed by the netlists that they include.
    pub(crate) files: Vec<Source>,
    /// How many of them are sources.
    pub(crate) sources: usize,
    /// Whether these are all files that matter. Those of a PDK do not.
    pub(crate) is_complete: bool,
    /// Files that a netlist loads from the workspace, which does not have them.
    pub(crate) missing: Vec<Missing>,
}

/// A file that does not exist.
pub(crate) struct Missing {
    /// The netlist that loads it, and the number of the line.
    pub(crate) from: String,
    pub(crate) line: usize,
    /// As it is in the netlist.
    pub(crate) file: String,
    /// Where it should be, relative to the workspace.
    pub(crate) path: String,
}

impl Readable {
    pub(crate) fn of(workspace: &Workspace, sources: &[&String]) -> Self {
        let read = |path: &str| {
            let text = workspace.read_lossy(path).ok()?;
            let path = path.into();
            Some(Source { path, text })
        };
        let mut files: Vec<Source> = sources.iter().filter_map(|path| read(path)).collect();
        let mut readable = Self {
            sources: files.len(),
            is_complete: files.len() == sources.len(),
            files: vec![],
            missing: vec![],
        };
        let mut known: BTreeSet<String> = files.iter().map(|s| s.path.clone()).collect();
        let mut index = 0;
        while let Some(source) = files.get(index) {
            index += 1;
            // What Xschem exports is in another directory, where other paths count.
            let (from, is_drawn) = (source.path.clone(), source.path.ends_with(".sch"));
            for Reference {
                line, file, path, ..
            } in all_references(source)
            {
                if is_pdk_file(&path) || !known.insert(path.clone()) {
                    continue;
                }
                let is_known = files.len() < MAX_FILES && !is_outside(&path);
                if let Some(file) = read(&path).filter(|_| is_known) {
                    files.push(file);
                    continue;
                }
                readable.is_complete = false;
                let is_missing = || matches!(workspace.locate(&path), Err(CoreError::NotFound(_)));
                if is_known && !is_drawn && is_missing() {
                    readable.missing.push(Missing {
                        from: from.clone(),
                        line: line + 1,
                        file,
                        path,
                    });
                }
            }
        }
        readable.files = files;
        readable
    }

    /// What all netlists contain, without schematics.
    pub(crate) fn contents(&self) -> Contents {
        let mut contents = Contents::default();
        let netlists = self
            .files
            .iter()
            .filter(|file| !file.path.ends_with(".sch"));
        netlists.for_each(|file| contents.scan(&file.text));
        contents
    }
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
/// the sources, usually `top`. Returns the files that the testbench has to include, relative to `dir`.
pub(crate) async fn replace_circuit(
    ctx: &ExecContext,
    dir: &str,
    (extracted, top): (&str, &str),
    sources: Vec<Source>,
    contents: &mut Contents,
) -> Result<Vec<String>> {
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

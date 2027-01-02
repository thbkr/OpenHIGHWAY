//! Finds the netlist of a schematic that a layout is compared to.

use openhighway_core::{CoreError, ExecutionTargetConfig, ProjectManifest, Result};
use openhighway_runtime::build_runtime;
use openhighway_workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use super::Layout;
use crate::live_log::LiveLog;
use crate::lvs::{WRITABLE_DIR, is_noise};
use crate::run::blocking;
use crate::schematic::{FIND_XSCHEMRC, drawings, missing_symbols};
use crate::script::{self, IMAGES, Progress, Script, TOOL_MISSING};
use crate::spice::{included_file, resolve_include, statements, subcircuit_header, subcircuits};

/// Xschem itself needs less than a second.
const TIMEOUT: Duration = Duration::from_secs(2 * 60);
const MAX_BYTES: u64 = 64 << 20;
const MAX_NAMED: usize = 10;

/// Exports a schematic with its top cell as a subcircuit, and without what is only for simulations.
/// Arguments: the directory for the netlist, the schematic, and those of `find_xschemrc`. Magic
/// scales the sizes of devices like Xschem does for simulations, so that is not changed.
const EXPORT: &str = r#"
has xschem || exit 93
dir=$(writable_dir "$1") || exit 1
schematic=$2; shift 2
find_xschemrc "$@"
name=$(basename "$schematic" .sch).spice
say "netlist:$dir/$name"
XSCHEM_DIR=$(cd "$dir" && pwd); export XSCHEM_DIR
rm -f -- "${XSCHEM_DIR:?}/${name:?}"
# Symbols are searched in the current directory.
cd "$(dirname "$schematic")" || exit 1
set -- --no_x --spice --quit --no_readline --command 'set netlist_dir $env(XSCHEM_DIR); set spiceprefix 1; set lvs_netlist 0; set top_is_subckt 1; set lvs_ignore 1; xschem netlist' "./$(basename "$schematic")"
if [ -n "$rcfile" ]; then set -- --rcfile "$rcfile" "$@"; fi
xschem "$@" 2>&1 </dev/null
[ -s "$XSCHEM_DIR/$name" ]
"#;

/// The subcircuit of a schematic with everything that it uses.
#[derive(Debug, PartialEq)]
pub(super) struct Reference {
    pub(super) ports: Vec<String>,
    pub(super) parameters: Vec<String>,
    pub(super) netlist: String,
    /// What it uses but does not define: devices and cells of the PDK.
    pub(super) library_cells: Vec<String>,
    /// Something is wrong with the schematic.
    pub(super) warnings: Vec<String>,
}

fn has_extension(path: &str, extensions: &[&str]) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|e| extensions.iter().any(|other| e.eq_ignore_ascii_case(other)))
}

fn is_netlist(path: &str) -> bool {
    has_extension(path, &["spice", "sp", "cir", "ckt", "cdl", "net"])
}

fn is_schematic(path: &str) -> bool {
    has_extension(path, &["sch"])
}

/// Files that may have the netlist of a cell, the best ones first.
fn candidates(
    project: &ProjectManifest,
    workspace: &Workspace,
    cell: &str,
    given: Option<&str>,
) -> Result<Vec<String>> {
    if let Some(given) = given.map(str::trim).filter(|path| !path.is_empty()) {
        let path = workspace.relative_path(given)?;
        if !is_netlist(&path) && !is_schematic(&path) {
            return Err(CoreError::Config(format!(
                "'{path}' is neither a schematic of Xschem (.sch) nor a netlist (.spice, .sp, .cir)"
            )));
        }
        workspace.read_start(&path, 1)?;
        return Ok(vec![path]);
    }
    let sources = project.source_files.iter();
    let sources = sources.filter_map(|path| workspace.relative_path(path).ok());
    let (schematics, others): (Vec<_>, Vec<_>) = sources.partition(|path| is_schematic(path));
    let own = format!("{cell}.sch");
    let is_own = |path: &String| path.rsplit('/').next() == Some(&own);
    let mut found: Vec<String> = schematics.iter().filter(|p| is_own(p)).cloned().collect();
    if found.is_empty() {
        // The project may only have a testbench, which uses the circuit next to it.
        let next_to = schematics.iter().map(|path| resolve_include(path, &own));
        found.extend(next_to.filter(|path| workspace.read_start(path, 1).is_ok()));
    }
    found.extend(others.into_iter().filter(|path| is_netlist(path)));
    found.extend(schematics);
    let mut seen = BTreeSet::new();
    found.retain(|path| seen.insert(path.clone()));
    Ok(found)
}

/// Definitions in netlists and the files that they include.
#[derive(Default)]
struct Definitions {
    /// By name in lower case: the ports, the text, and what it uses.
    subcircuits: BTreeMap<String, Definition>,
    /// `.param` and `.global` statements outside of subcircuits.
    globals: Vec<String>,
}

struct Definition {
    name: String,
    ports: Vec<String>,
    parameters: Vec<String>,
    text: String,
    uses: Vec<String>,
}

impl Definitions {
    fn read(&mut self, workspace: &Workspace, path: &str) {
        let mut waiting = VecDeque::from([path.to_string()]);
        let mut seen = BTreeSet::new();
        while let Some(path) = waiting.pop_front() {
            if !seen.insert(path.clone()) {
                continue;
            }
            // Others belong to the PDK.
            let Ok(bytes) = workspace.read_start(&path, MAX_BYTES) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            waiting.extend(self.add(&text).iter().map(|file| {
                let next_to = resolve_include(&path, file);
                match workspace.read_start(&next_to, 1) {
                    Ok(_) => next_to,
                    Err(_) => file.clone(),
                }
            }));
        }
    }

    /// Adds the contents of a netlist. Returns the files that it includes.
    fn add(&mut self, netlist: &str) -> Vec<String> {
        let mut text = netlist.to_string();
        if netlist.lines().any(|line| line.starts_with("**.subckt")) {
            // Xschem comments out the top cell.
            let lines = netlist.lines().map(|line| match line.strip_prefix("**") {
                Some(card) if card.starts_with(".subckt") || card.starts_with(".ends") => card,
                _ => line,
            });
            text = lines.collect::<Vec<_>>().join("\n");
        }
        let lines: Vec<&str> = text.lines().collect();
        let found = subcircuits(&text);
        let mut includes = Vec::new();
        for statement in statements(&text) {
            let line = statement.lines.start;
            if found.iter().any(|s| s.lines.contains(&line)) {
                continue;
            }
            if let Some(file) = included_file(&statement.text) {
                includes.push(file.to_string());
            }
            let card = statement.text.split_whitespace().next().unwrap_or_default();
            if [".param", ".global"]
                .iter()
                .any(|c| card.eq_ignore_ascii_case(c))
            {
                self.globals.push(statement.text);
            }
        }
        for subcircuit in found {
            let key = subcircuit.name.to_ascii_lowercase();
            // Like in simulators, the first one counts.
            self.subcircuits.entry(key).or_insert_with(|| {
                let body = subcircuit.header.end..subcircuit.lines.end;
                let header =
                    subcircuit_header(&subcircuit.name, &subcircuit.ports, &subcircuit.parameters);
                Definition {
                    text: format!("{header}\n{}\n", lines[body].join("\n")),
                    name: subcircuit.name,
                    ports: subcircuit.ports,
                    parameters: subcircuit.parameters,
                    uses: subcircuit.uses,
                }
            });
        }
        includes
    }

    /// A cell and all that it uses.
    fn reference(&self, cell: &str) -> Option<Reference> {
        let top = self.subcircuits.get(&cell.to_ascii_lowercase())?;
        let mut netlist =
            String::from("* Generated by OpenHIGHWAY: what the layout is compared to\n");
        for global in &self.globals {
            netlist += &format!("{global}\n");
        }
        let mut library_cells = Vec::new();
        let mut waiting = VecDeque::from([cell.to_ascii_lowercase()]);
        let mut seen: BTreeSet<String> = waiting.iter().cloned().collect();
        while let Some(name) = waiting.pop_front() {
            let Some(definition) = self.subcircuits.get(&name) else {
                library_cells.push(name);
                continue;
            };
            netlist += &definition.text;
            let new = definition
                .uses
                .iter()
                .filter(|name| seen.insert(name.to_string()));
            waiting.extend(new.cloned());
        }
        Some(Reference {
            ports: top.ports.clone(),
            parameters: top.parameters.clone(),
            netlist,
            library_cells,
            warnings: vec![],
        })
    }

    fn names(&self) -> String {
        let mut names: Vec<&str> = self.subcircuits.values().map(|d| d.name.as_str()).collect();
        let more = names.len().saturating_sub(MAX_NAMED);
        names.truncate(MAX_NAMED);
        let mut text = names.join(", ");
        if more > 0 {
            text += &format!(" and {more} more");
        }
        text
    }
}

impl Reference {
    /// Looks for the circuit of the layout in the given file, or else in the sources of the project.
    /// Schematics are exported with Xschem.
    pub(super) async fn find(
        layout: &Layout,
        project: &ProjectManifest,
        given: Option<&str>,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<Self> {
        let root = layout.workspace_root.clone();
        let (own_project, cell) = (project.clone(), layout.cell.clone());
        let given = given.map(String::from);
        let files = blocking(move || {
            let workspace = Workspace::open(&root)?;
            candidates(&own_project, &workspace, &cell, given.as_deref())
        })
        .await?;
        if files.is_empty() {
            return Err(CoreError::Config(format!(
                "the project has no schematic or netlist of '{}'. Add it to the sources, or choose it",
                layout.cell
            )));
        }
        let mut names = Vec::new();
        let mut problem = None;
        for file in &files {
            let (path, warnings) = match is_schematic(file) {
                false => (file.clone(), vec![]),
                true => match export(layout, project, file, cancel, log).await {
                    Ok(exported) => exported,
                    Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                    // Another file may have it.
                    Err(e) => {
                        problem.get_or_insert(e);
                        continue;
                    }
                },
            };
            let (root, cell) = (layout.workspace_root.clone(), layout.cell.clone());
            let (found, others) = blocking(move || {
                let mut definitions = Definitions::default();
                definitions.read(&Workspace::open(&root)?, &path);
                Ok((definitions.reference(&cell), definitions.names()))
            })
            .await?;
            if let Some(found) = found {
                return Ok(Self { warnings, ..found });
            }
            names.push(match others.as_str() {
                "" => format!("'{file}' has none"),
                others => format!("'{file}' has {others}"),
            });
        }
        Err(problem.unwrap_or_else(|| {
            CoreError::Config(format!(
                "there is no subcircuit '{}' to compare the layout to: {}",
                layout.cell,
                names.join("; ")
            ))
        }))
    }
}

/// Exports a schematic. Returns the path of the netlist, and warnings.
async fn export(
    layout: &Layout,
    project: &ProjectManifest,
    schematic: &str,
    cancel: &CancellationToken,
    log: &mut LiveLog,
) -> Result<(String, Vec<String>)> {
    let (root, own_project, path) = (
        layout.workspace_root.clone(),
        project.clone(),
        schematic.to_string(),
    );
    let files = blocking(move || {
        let workspace = Workspace::open(&root)?;
        let text = workspace.read_lossy(&path)?;
        let drawings = drawings(&workspace, &root, &own_project, &path, text)?;
        Ok(drawings.into_keys().collect::<Vec<_>>())
    })
    .await?;
    let step = format!("Exporting the netlist of {schematic} with Xschem...");
    log.add(vec![(openhighway_core::LogSeverity::Info, step)])
        .await;
    let mut problem = None;
    for target in script::targets(&layout.target) {
        let runtime = build_runtime(&target, layout.workspace_root.clone(), IMAGES);
        let arguments = [&layout.dir, schematic, &layout.pdk_root];
        let arguments = arguments.into_iter().map(String::from);
        let script = Script {
            code: &format!("{WRITABLE_DIR}{FIND_XSCHEMRC}{EXPORT}"),
            args: arguments.chain(layout.pdks.iter().cloned()).collect(),
            env: BTreeMap::new(),
            timeout: TIMEOUT,
        };
        let progress = Progress {
            log: &mut *log,
            is_noise,
        };
        let run = async {
            runtime.sync_inputs(&files).await?;
            let tool_root = script::tool_root(&target);
            script
                .run_with_progress(&*runtime, tool_root, cancel, progress)
                .await
        };
        let lacking = match run.await {
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(e) => e,
            Ok(finished) => match (finished.exit_code, finished.value("netlist")) {
                (0, Some(netlist)) => {
                    if matches!(target, ExecutionTargetConfig::SshRemote { .. }) {
                        let local = layout.workspace_root.join(netlist);
                        runtime.fetch_artifact_to_local(netlist, &local).await?;
                    }
                    let missing: Vec<&str> =
                        missing_symbols(&finished.output).into_iter().collect();
                    let warnings = (!missing.is_empty()).then(|| {
                        format!(
                            "Symbols of '{schematic}' that were not found, so that their devices are missing: {}.",
                            missing.join(", ")
                        )
                    });
                    return Ok((netlist.into(), warnings.into_iter().collect()));
                }
                (TOOL_MISSING, _) => CoreError::Runtime(format!(
                    "Xschem was not found, which exports the netlist of '{schematic}'. Install it, use the Docker image hpretl/iic-osic-tools, or choose a netlist (.spice) instead"
                )),
                (code, _) => {
                    return Err(CoreError::Runtime(format!(
                        "Xschem could not export '{schematic}' (exit code {code}): {}",
                        finished.last_line()
                    )));
                }
            },
        };
        problem.get_or_insert(lacking);
    }
    Err(problem.unwrap_or(CoreError::Cancelled))
}

/// Writes a file of a job, which may be read on another machine.
pub(super) async fn save(root: &Path, path: &str, text: String) -> Result<()> {
    let (root, path) = (root.to_path_buf(), path.to_string());
    let write = move || Workspace::open(&root)?.write(&path, &text, true);
    blocking(write).await.map(|_| ())
}

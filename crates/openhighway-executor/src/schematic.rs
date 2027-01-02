//! Draws a schematic of Xschem as SVG, and tells where its devices and nets are. Drawings are kept until the
//! schematic or a symbol changes.

mod probes;

use openhighway_core::{
    CoreError, ExecutionTargetConfig, ProjectManifest, Result, SchematicPreviewRequest,
    SchematicPreviewResponse, SchematicProbeTarget,
};
use openhighway_runtime::{ExecutionRuntime, build_runtime};
use openhighway_workspace::{Workspace, work_dir};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use tokio_util::sync::CancellationToken;

use crate::manager::new_id;
use crate::pdk::pdk_names;
use crate::run::blocking;
use crate::script::{self, Finished, IMAGES, Script, TOOL_MISSING};
use crate::svg::{Drawing, sanitize};

/// Starting a container takes most of the time. Xschem itself needs less than a second.
const TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// Below the run directory of a project.
const CACHE: &str = "schematic-cache";
/// A part of the names in the cache. To be changed when the same schematic gives another drawing.
const CACHE_VERSION: &str = "openhighway schematic 2";
const MAX_CACHED: usize = 50;
/// What comes after a drawing in the cache. A file has both, so that one never belongs to another version of
/// the other.
const PROBES: [&str; 2] = ["\n<!-- probes ", " -->\n"];
const MAX_SVG_BYTES: u64 = 32 << 20;
/// Drawings and symbols that are looked at. A directory with more is not one of a design.
const MAX_FILES: usize = 1000;
const MAX_NAMED: usize = 5;

/// Shell function that finds the settings of Xschem for a PDK, which the PDK is a part of. Arguments:
/// the configured location of PDKs, which may be empty, and the names that the PDK can have.
pub(crate) const FIND_XSCHEMRC: &str = r#"
find_xschemrc() {
  configured=$1; shift; names=$*
  if [ -n "$configured" ]; then
    set -- "$configured"
  else
    set -- "$PDK_ROOT" "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk /usr/share/pdk
  fi
  rcfile=
  for pdk in $names; do for root in "$@"; do
    if [ -n "$root" ] && [ -f "$root/$pdk/libs.tech/xschem/xschemrc" ]; then
      PDK=$pdk; PDK_ROOT=$(cd "$root" && pwd); export PDK PDK_ROOT
      rcfile=$PDK_ROOT/$pdk/libs.tech/xschem/xschemrc
      say pdk
      return
    fi
  done; done
}
"#;

/// Arguments: path of the drawing, the schematic, and those of `find_xschemrc`.
///
/// `--svg --plotfile` would write the drawing before the view fits it, which shows nothing. The
/// command gets the path from the environment, so that no character of it is special. What is where in the
/// drawing is told after it is written, and is no reason to fail.
const DRAW: &str = r#"
has xschem || exit 93
svg=$1; schematic=$2; shift 2
mkdir -p "$(dirname "$svg")" || exit 1
SCHEMATIC_SVG=$(cd "$(dirname "$svg")" && pwd)/$(basename "$svg"); export SCHEMATIC_SVG
find_xschemrc "$@"
# Symbols are searched in the current directory.
cd "$(dirname "$schematic")" || exit 1
set -- --no_x --quit --no_readline --command 'xschem zoom_full; xschem print svg $env(SCHEMATIC_SVG); catch {eval $env(SCHEMATIC_REPORT)}' "./$(basename "$schematic")"
if [ -n "$rcfile" ]; then set -- --rcfile "$rcfile" "$@"; fi
xschem "$@" 2>&1 </dev/null
"#;
/// Argument: the file.
const REMOVE: &str = r#"rm -f "$1""#;

const HOW_TO_INSTALL: &str = "Xschem was not found. Install it so that it is on PATH, or run the project with the Docker image hpretl/iic-osic-tools, which has it";

/// A checked request.
pub(crate) struct Preview {
    target: ExecutionTargetConfig,
    workspace_root: PathBuf,
    /// Relative to the workspace.
    schematic: String,
    text: String,
    /// The schematic, and everything that can be a part of the drawing.
    files: Vec<String>,
    /// Names of the PDK, the best one first. Empty if there is none.
    pdk: Vec<String>,
    pdk_root: String,
    /// Directory of the cache, relative to the workspace.
    directory: String,
    key: String,
    force_refresh: bool,
    started: Instant,
}

fn is_drawing(path: &str) -> bool {
    path.ends_with(".sch") || path.ends_with(".sym")
}

/// Symbols of a drawing: `C {lib/inverter.sym} 100 200 0 0 {name=x1}`
fn references(drawing: &str) -> impl Iterator<Item = &str> {
    drawing.lines().filter_map(|line| {
        let (name, _) = line.strip_prefix("C {")?.split_once('}')?;
        is_drawing(name).then_some(name)
    })
}

/// A schematic with its text, and everything that can be a part of its drawing: what is next to it, in
/// the project, or used by one of the others.
pub(crate) fn drawings(
    workspace: &Workspace,
    workspace_root: &Path,
    project: &ProjectManifest,
    schematic: &str,
    text: String,
) -> Result<BTreeMap<String, String>> {
    let mut waiting: BTreeSet<String> = project
        .source_files
        .iter()
        .filter(|path| is_drawing(path))
        .filter_map(|path| workspace.relative_path(path).ok())
        .collect();
    let (directory, _) = schematic.rsplit_once('/').unwrap_or_default();
    let siblings = std::fs::read_dir(workspace_root.join(directory))?;
    let in_directory = |name: &str| match directory {
        "" => name.to_string(),
        directory => format!("{directory}/{name}"),
    };
    for entry in siblings.take(10 * MAX_FILES).flatten() {
        if let Some(name) = entry.file_name().to_str().filter(|name| is_drawing(name)) {
            waiting.insert(in_directory(name));
        }
    }
    waiting.extend(references(&text).map(in_directory));
    waiting.remove(schematic);
    let mut texts = BTreeMap::from([(schematic.to_string(), text)]);
    while let Some(path) = waiting.pop_first() {
        if texts.len() == MAX_FILES {
            break;
        }
        // Those that are missing come from a library.
        if let Ok(path) = workspace.relative_path(&path)
            && let Ok(text) = workspace.read_lossy(&path)
        {
            let used = references(&text).map(in_directory);
            waiting.extend(used.filter(|path| !texts.contains_key(path)));
            texts.insert(path, text);
        }
    }
    Ok(texts)
}

/// Names of symbols that Xschem did not find.
pub(crate) fn missing_symbols(output: &str) -> BTreeSet<&str> {
    let missing = output
        .lines()
        .filter_map(|line| line.split_once("Symbol not found:"));
    missing.map(|(_, name)| name.trim()).collect()
}

impl Preview {
    /// Reads the files, so it blocks.
    pub(crate) fn new(request: SchematicPreviewRequest, workspace_root: PathBuf) -> Result<Self> {
        let started = Instant::now();
        let project = request.project;
        let workspace = Workspace::open(&workspace_root)?;
        let schematic = workspace.relative_path(request.schematic_path.trim())?;
        if !schematic.ends_with(".sch") {
            return Err(CoreError::Config(format!(
                "'{schematic}' is not a schematic of Xschem (.sch)"
            )));
        }
        let text = workspace.read_lossy(&schematic).map_err(|e| match e {
            // Links can lead out of the workspace.
            CoreError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                CoreError::Config(format!("'{schematic}' cannot be read: {e}"))
            }
            e => e,
        })?;

        let own_text = text.clone();
        let texts = drawings(&workspace, &workspace_root, &project, &schematic, text)?;
        let pdk_root = project.config.get("pdk_root").and_then(|v| v.as_str());
        let mut preview = Self {
            target: project.target,
            workspace_root,
            schematic,
            text: own_text,
            files: texts.keys().cloned().collect(),
            pdk: pdk_names(&project.pdk),
            pdk_root: pdk_root.unwrap_or_default().trim().into(),
            directory: format!("{}/{CACHE}", work_dir(&project.id)),
            key: String::new(),
            force_refresh: request.force_refresh,
            started,
        };
        preview.key = preview.hash(&texts);
        Ok(preview)
    }

    /// Changes with everything in the workspace that the drawing depends on.
    fn hash(&self, texts: &BTreeMap<String, String>) -> String {
        let mut hasher = Sha256::new();
        // With the lengths, so that nothing can move from one to the next.
        let mut add = |text: &str| {
            hasher.update((text.len() as u64).to_le_bytes());
            hasher.update(text);
        };
        for text in [
            CACHE_VERSION,
            &self.pdk.join(" "),
            &self.pdk_root,
            &self.schematic,
        ] {
            add(text);
        }
        for (path, text) in texts {
            add(path);
            add(text);
        }
        let digest = hasher.finalize();
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn response(
        &self,
        svg: String,
        probes: Vec<SchematicProbeTarget>,
        cache_hit: bool,
        warnings: Vec<String>,
    ) -> SchematicPreviewResponse {
        SchematicPreviewResponse {
            schematic_path: self.schematic.clone(),
            svg,
            cache_hit,
            duration_ms: self.started.elapsed().as_millis() as u64,
            warnings,
            probes,
        }
    }

    fn cache_file(&self) -> PathBuf {
        let directory = self.workspace_root.join(&self.directory);
        directory.join(format!("{}.svg", self.key))
    }

    /// Dropping the future stops Xschem.
    pub(crate) async fn run(self, cancel: &CancellationToken) -> Result<SchematicPreviewResponse> {
        if !self.force_refresh {
            let path = self.cache_file();
            // Others can write to the workspace as well.
            let cached = blocking(move || Ok(read_cached(&path)?)).await;
            if let Ok(Some((drawing, probes))) = cached {
                return Ok(self.response(drawing.svg, probes, true, vec![]));
            }
        }
        let mut problem = None;
        for target in script::targets(&self.target) {
            match self.draw(&target, cancel).await {
                Ok(Some((drawing, finished))) => {
                    let warnings = self.warnings(&drawing, &finished);
                    let reported = finished.values("instance");
                    let probes = probes::probes(&self.text, finished.value("view"), reported);
                    if warnings.is_empty() {
                        self.save(&drawing.svg, &probes).await;
                    }
                    return Ok(self.response(drawing.svg, probes, false, warnings));
                }
                Ok(None) => {}
                Err(e @ CoreError::Cancelled) => return Err(e),
                Err(e) => problem = problem.or(Some(e)),
            }
        }
        Err(problem.unwrap_or_else(|| CoreError::Runtime(HOW_TO_INSTALL.into())))
    }

    /// None if there is no Xschem.
    async fn draw(
        &self,
        target: &ExecutionTargetConfig,
        cancel: &CancellationToken,
    ) -> Result<Option<(Drawing, Finished)>> {
        let output = Output::new(self)?;
        let arguments = [&output.relative, &self.schematic, &self.pdk_root];
        let runtime = build_runtime(target, self.workspace_root.clone(), IMAGES);
        let tool_root = script::tool_root(target);
        runtime.sync_inputs(&self.files).await?;
        let report = format!(
            "SCHEMATIC_REPORT='{}'; export SCHEMATIC_REPORT",
            probes::REPORT
        );
        let script = Script {
            code: &format!("{FIND_XSCHEMRC}{report}{DRAW}"),
            args: arguments.into_iter().chain(&self.pdk).cloned().collect(),
            env: BTreeMap::new(),
            timeout: TIMEOUT,
        };
        let finished = script.run(&*runtime, tool_root, cancel).await?;
        if finished.exit_code == TOOL_MISSING {
            return Ok(None);
        }
        if matches!(target, ExecutionTargetConfig::SshRemote { .. }) {
            output.fetch(&*runtime, tool_root, cancel).await;
        }
        let path = output.path.clone();
        let Some(drawing) = blocking(move || Ok(read_drawing(&path)?)).await? else {
            return Err(CoreError::Runtime(format!(
                "Xschem could not draw '{}' (exit code {}): {}",
                self.schematic,
                finished.exit_code,
                finished.last_line()
            )));
        };
        Ok(Some((drawing, finished)))
    }

    fn warnings(&self, drawing: &Drawing, finished: &Finished) -> Vec<String> {
        let mut warnings = Vec::new();
        let missing = missing_symbols(&finished.output);
        if !missing.is_empty() {
            let mut names: Vec<&str> = missing.iter().copied().take(MAX_NAMED).collect();
            let more = format!("{} more", missing.len() - names.len());
            if missing.len() > MAX_NAMED {
                names.push(&more);
            }
            let mut text = format!("Symbols that were not found: {}.", names.join(", "));
            if finished.value("pdk").is_none() {
                let wanted = match self.pdk.first() {
                    None => "the project has no PDK".into(),
                    Some(pdk) => format!("the PDK {pdk} was not found"),
                };
                text += &format!(
                    " Those of a PDK are missing because {wanted}. Set 'PDK Location' in the project settings."
                );
            }
            warnings.push(text);
        }
        if drawing.shapes == 0 {
            warnings.push("The schematic is empty, or it is not a file of Xschem.".into());
        }
        warnings
    }

    /// Without a cache, everything still works.
    async fn save(&self, svg: &str, probes: &[SchematicProbeTarget]) {
        let [start, end] = PROBES;
        // Comments must not contain `--`, which JSON can write in another way.
        let probes = serde_json::to_string(probes).unwrap_or_default();
        let probes = probes.replace("--", r"-\u002d");
        let (path, text) = (self.cache_file(), format!("{svg}{start}{probes}{end}"));
        let _ = blocking(move || Ok(replace(&path, &text)?)).await;
    }
}

fn replace(path: &Path, svg: &str) -> std::io::Result<()> {
    let temporary = path.with_extension(new_id("tmp"));
    let written = std::fs::write(&temporary, svg);
    let written = written.and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
        return written;
    }
    let entries = std::fs::read_dir(path.parent().unwrap_or(path))?;
    let mut others: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let is_drawing = path.extension().is_some_and(|e| e == "svg");
            let modified = path.metadata().ok()?.modified().ok()?;
            is_drawing.then_some((modified, path))
        })
        .collect();
    others.sort();
    for (_, path) in &others[..others.len().saturating_sub(MAX_CACHED)] {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// A drawing of the cache. None if there is none.
fn read_cached(path: &Path) -> std::io::Result<Option<(Drawing, Vec<SchematicProbeTarget>)>> {
    let Some(text) = read_text(path)? else {
        return Ok(None);
    };
    let [start, end] = PROBES;
    let probes = text.rsplit_once(start).and_then(|(_, probes)| {
        let probes = probes.strip_suffix(end)?;
        serde_json::from_str(probes).ok()
    });
    Ok(sanitize(&text).zip(probes))
}

/// None if there is no drawing in it.
fn read_drawing(path: &Path) -> std::io::Result<Option<Drawing>> {
    Ok(read_text(path)?.and_then(|text| sanitize(&text)))
}

/// None if there is no such file.
fn read_text(path: &Path) -> std::io::Result<Option<String>> {
    let size = match path.metadata() {
        Ok(metadata) => metadata.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if size > MAX_SVG_BYTES {
        return Err(std::io::Error::other(format!(
            "the drawing is too large ({} MiB)",
            size >> 20
        )));
    }
    Ok(Some(
        String::from_utf8_lossy(&std::fs::read(path)?).into_owned(),
    ))
}

/// Where Xschem writes to.
struct Output {
    /// Relative to the workspace.
    relative: String,
    path: PathBuf,
}

impl Output {
    fn new(preview: &Preview) -> Result<Self> {
        // Containers would create it for another user.
        std::fs::create_dir_all(preview.workspace_root.join(&preview.directory))?;
        // Not `.svg`, which are those of the cache.
        let relative = format!("{}/{}.xschem", preview.directory, new_id("drawing"));
        Ok(Self {
            path: preview.workspace_root.join(&relative),
            relative,
        })
    }

    /// Moves it here from a server. If that fails, there is nothing to read.
    async fn fetch(
        &self,
        runtime: &dyn ExecutionRuntime,
        tool_root: &str,
        cancel: &CancellationToken,
    ) {
        let fetched = runtime.fetch_artifact_to_local(&self.relative, &self.path);
        if fetched.await.is_err() {
            return;
        }
        let remove = Script {
            code: REMOVE,
            args: vec![self.relative.clone()],
            env: BTreeMap::new(),
            timeout: Duration::from_secs(60),
        };
        let _ = remove.run(runtime, tool_root, cancel).await;
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

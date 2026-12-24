//! Finds the exact pins, parameters, modules and clocks of a design with the compiler `slang`: the one
//! that came with OpenHIGHWAY, another one on this computer, or one on the execution target. Without any, the sources are only read like
//! [`scan_files`] does. What a compiler found is kept until the design changes.

use openhighway_core::{
    CoreError, DeepScanRequest, DeepScanResponse, ExecutionTargetConfig, LogLine, ProjectManifest,
    Result, RtlScanReport,
};
use openhighway_rtl::{defines_module, scan_files};
use openhighway_runtime::{
    ExecRequest, ExecutionRuntime, LocalRuntime, build_runtime, find_program,
};
use openhighway_workspace::{Workspace, is_plain_path, is_verilog, is_verilog_header, work_dir};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::ast::{self, Design};
use crate::manager::new_id;
use crate::run::blocking;
use crate::script::{self, IMAGES, Script, TOOL_MISSING};

const TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Below the run directory of a project.
const CACHE: &str = "rtl-scan-cache";
/// A part of the names in the cache. To be changed when the same sources give another report.
const CACHE_VERSION: &str = "openhighway deep scan 1";
const MAX_CACHED: usize = 50;
/// Others were not written by hand, and contain nothing that matters here.
const MAX_INCLUDE_BYTES: u64 = 16 << 20;

/// Arguments: those of `slang`. `SCAN_DIR` is where it writes to.
const SCAN: &str = r#"
has slang || exit 93
mkdir -p "$SCAN_DIR" || exit 1
slang "$@" 2>&1
"#;
/// Argument: the file.
const REMOVE: &str = r#"rm -f "$1""#;

const HOW_TO_ENABLE: &str = "Pins, parameters, modules and clocks are estimated from the text of the sources. For an exact Deep Scan, install slang (https://github.com/MikePopoloski/slang) so that it is on PATH or next to OpenHIGHWAY, or run the project with the Docker image hpretl/iic-osic-tools, which has it";

/// A checked request.
pub(crate) struct DeepScan {
    target: ExecutionTargetConfig,
    workspace_root: PathBuf,
    /// Those of the project, in its order.
    files: Vec<String>,
    /// Content of the files, as far as they are on this computer.
    texts: Vec<(String, String)>,
    /// Files that are not in the project, but included by others.
    included: Vec<String>,
    include_dirs: Vec<String>,
    top: Option<String>,
    /// `NAME` or `NAME=VALUE`
    defines: Vec<String>,
    parameters: Vec<(String, String)>,
    /// What [`scan_files`] finds.
    estimate: RtlScanReport,
    /// Directory of the cache, relative to the workspace.
    directory: String,
    /// Name in the cache. None if some files are not here, whose changes would not be noticed.
    key: Option<String>,
    force_refresh: bool,
    started: Instant,
}

/// What came out of running a compiler.
enum Outcome {
    Done {
        design: Design,
        errors: Option<String>,
    },
    /// The compiler works, but does not understand the design.
    Rejected(String),
    /// There is none, or it does not work.
    Unusable(Option<String>),
}

impl DeepScan {
    /// Reads the files, so it blocks.
    pub(crate) fn new(request: DeepScanRequest, workspace_root: PathBuf) -> Result<Self> {
        let started = Instant::now();
        let project = request.project;
        let mut files: Vec<String> = Vec::new();
        let sources = project.source_files.iter();
        for file in sources.filter(|f| is_verilog(f) || is_verilog_header(f)) {
            if !is_plain_path(file) {
                return Err(CoreError::Config(format!(
                    "'{file}' cannot be used: the tools do not support spaces and special characters in paths"
                )));
            }
            if !files.contains(file) {
                files.push(file.clone());
            }
        }
        if !files.iter().any(|f| is_verilog(f)) {
            return Err(CoreError::Config(
                "there are no Verilog or SystemVerilog files to scan".into(),
            ));
        }
        let is_remote = matches!(project.target, ExecutionTargetConfig::SshRemote { .. });
        let mut texts = Vec::new();
        for file in &files {
            match std::fs::read(workspace_root.join(file)) {
                Ok(bytes) => {
                    texts.push((file.clone(), String::from_utf8_lossy(&bytes).into_owned()));
                }
                // It may be on the server only.
                Err(_) if is_remote => {}
                Err(_) => return Err(CoreError::NotFound(format!("source file '{file}'"))),
            }
        }
        let defines = words(&project, &["verilog_defines", "VERILOG_DEFINES"])?;
        let defines: Vec<String> = defines
            .iter()
            .map(|word| word.strip_prefix("-D").unwrap_or(word).to_string())
            .collect();
        let parameters = words(&project, &["verilog_top_params"])?;
        let parameters = parameters.iter().map(|word| {
            let pair = word.split_once('=');
            let pair = pair.map(|(name, value)| (name.to_string(), value.to_string()));
            pair.ok_or_else(|| {
                CoreError::Config(format!(
                    "'verilog_top_params' must be NAME=VALUE separated by spaces, got '{word}'"
                ))
            })
        });
        let parameters: Vec<(String, String)> = parameters.collect::<Result<_>>()?;

        let named = Some(project.top_module.trim()).filter(|top| !top.is_empty());
        if let Some(top) = named
            && !is_name(top)
        {
            return Err(CoreError::Config(format!("invalid top module '{top}'")));
        }
        let estimate = scan_files(&texts, named);
        let top = named.map(String::from);
        let include_dirs = include_dirs(&files, &texts);
        let includes = included_files(&workspace_root, &files, &texts, &include_dirs);
        let is_complete = texts.len() == files.len();
        let mut scan = Self {
            target: project.target,
            directory: format!("{}/{CACHE}", work_dir(&project.id)),
            workspace_root,
            files,
            top: top.or_else(|| estimate.suggested_top_module.clone()),
            included: includes.iter().map(|(path, _)| path.clone()).collect(),
            include_dirs,
            defines,
            parameters,
            estimate,
            key: None,
            force_refresh: request.force_refresh,
            started,
            texts,
        };
        scan.key = is_complete.then(|| scan.hash(&includes));
        Ok(scan)
    }

    /// Changes with everything that the result depends on.
    fn hash(&self, includes: &[(String, String)]) -> String {
        let mut hasher = Sha256::new();
        // With the lengths, so that nothing can move from one to the next.
        let mut add = |text: &str| {
            hasher.update((text.len() as u64).to_le_bytes());
            hasher.update(text);
        };
        add(CACHE_VERSION);
        for files in [&self.texts[..], includes] {
            add(&files.len().to_string());
            for (path, text) in files {
                add(path);
                add(text);
            }
        }
        add(self.top.as_deref().unwrap_or_default());
        add(&self.defines.join(" "));
        for (name, value) in &self.parameters {
            add(name);
            add(value);
        }
        let digest = hasher.finalize();
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// `native` are the compilers on this computer, see [`native_slang`]. The first one that works is
    /// used.
    pub(crate) async fn run(
        self,
        native: Vec<PathBuf>,
        cancel: &CancellationToken,
    ) -> Result<DeepScanResponse> {
        let started = self.started;
        let finish = |response| DeepScanResponse {
            duration_ms: started.elapsed().as_millis() as u64,
            ..response
        };
        if let Some(cached) = self.cached() {
            return Ok(finish(cached));
        }
        let mut problems: Vec<String> = Vec::new();
        let mut found = None;
        for program in native.iter().filter(|_| self.key.is_some()) {
            match self.run_native(program, cancel).await? {
                Outcome::Unusable(problem) => problems.extend(problem),
                outcome => {
                    found = Some(("slang_native", outcome));
                    break;
                }
            }
        }
        // Programs of this computer were looked for already.
        let is_local = matches!(self.target, ExecutionTargetConfig::Local { .. });
        if found.is_none() && !is_local {
            for target in script::targets(&self.target) {
                match self.run_on(&target, cancel).await? {
                    Outcome::Unusable(problem) => problems.extend(problem),
                    outcome => {
                        found = Some(("slang_docker", outcome));
                        break;
                    }
                }
            }
        }
        let response = match found {
            Some((engine, Outcome::Done { design, errors })) => {
                let is_clean = errors.is_none();
                let response = self.exact(engine, design, errors);
                if is_clean {
                    self.save(&response);
                }
                response
            }
            Some((_, Outcome::Rejected(message))) => self.estimated(vec![format!(
                "slang could not compile the design, so that pins, parameters, modules and clocks are only estimated from the text of the sources: {message}"
            )]),
            _ => {
                let mut warnings = vec![format!("slang was not found. {HOW_TO_ENABLE}.")];
                problems.dedup();
                warnings.extend(problems);
                self.estimated(warnings)
            }
        };
        Ok(finish(response))
    }

    fn cache_file(&self) -> Option<PathBuf> {
        let name = format!("{}.json", self.key.as_ref()?);
        Some(self.workspace_root.join(&self.directory).join(name))
    }

    fn cached(&self) -> Option<DeepScanResponse> {
        let path = self.cache_file().filter(|_| !self.force_refresh)?;
        // A damaged one is replaced.
        let response: DeepScanResponse = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        Some(DeepScanResponse {
            cache_hit: true,
            ..response
        })
    }

    /// Without a cache, everything still works.
    fn save(&self, response: &DeepScanResponse) {
        let (Some(path), Ok(json)) = (self.cache_file(), serde_json::to_vec(response)) else {
            return;
        };
        let temporary = path.with_extension(new_id("tmp"));
        let written = std::fs::write(&temporary, json);
        if written
            .and_then(|()| std::fs::rename(&temporary, &path))
            .is_err()
        {
            let _ = std::fs::remove_file(&temporary);
            return;
        }
        let entries = path.parent().and_then(|dir| std::fs::read_dir(dir).ok());
        let mut others: Vec<(SystemTime, PathBuf)> = entries
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let is_report = path.extension().is_some_and(|e| e == "json");
                let modified = path.metadata().ok()?.modified().ok()?;
                is_report.then_some((modified, path))
            })
            .collect();
        others.sort();
        for (_, path) in &others[..others.len().saturating_sub(MAX_CACHED)] {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Options and files for the compiler, which writes to `output`.
    fn arguments(&self, output: &str) -> Vec<String> {
        let fixed = [
            "--quiet",
            // Macros without Verilog, such as memories.
            "--ignore-unknown-modules",
            "--allow-toplevel-iface-ports",
            "--ast-json-detailed-types",
            "--ast-json",
            output,
        ];
        let mut arguments: Vec<String> = fixed.map(String::from).into();
        let is_set = |name: &str| {
            self.defines
                .iter()
                .any(|d| d.split('=').next() == Some(name))
        };
        if !is_set("SYNTHESIS") {
            arguments.push("-DSYNTHESIS".into());
        }
        arguments.extend(self.defines.iter().map(|define| format!("-D{define}")));
        arguments.extend(self.include_dirs.iter().map(|dir| format!("-I{dir}")));
        // As synthesis does it: headers of the project are for all files.
        if self.files.iter().any(|file| is_verilog_header(file)) {
            arguments.push("--single-unit".into());
        }
        if let Some(top) = &self.top {
            arguments.extend(["--top".into(), top.clone()]);
        }
        for (name, value) in &self.parameters {
            arguments.extend(["-G".into(), format!("{name}={value}")]);
        }
        let is_header = |file: &&String| is_verilog_header(file);
        let (headers, sources): (Vec<_>, Vec<_>) = self.files.iter().partition(is_header);
        arguments.extend(headers.into_iter().chain(sources).cloned());
        arguments
    }

    async fn run_native(&self, program: &Path, cancel: &CancellationToken) -> Result<Outcome> {
        let output = Output::new(self)?;
        let runtime = LocalRuntime::new(self.workspace_root.clone());
        let request = ExecRequest {
            program: program.to_string_lossy().into_owned(),
            args: self.arguments(&output.relative),
            cwd: ".".into(),
            env: BTreeMap::new(),
            node_id: None,
            plain_output: true,
            cancel: cancel.clone(),
        };
        let (tx, mut rx) = mpsc::channel::<LogLine>(256);
        let collect = async {
            let mut lines = Vec::new();
            while let Some(line) = rx.recv().await {
                lines.push(line.text);
            }
            lines.join("\n")
        };
        let run = async { tokio::join!(runtime.exec(request, tx), collect) };
        let problem = |message: &str| {
            Outcome::Unusable(Some(format!("'{}' failed: {message}", program.display())))
        };
        match tokio::time::timeout(TIMEOUT, run).await {
            Err(_) => Ok(problem("it took too long")),
            Ok((Err(e @ CoreError::Cancelled), _)) => Err(e),
            Ok((Err(e), _)) => Ok(problem(&e.to_string())),
            Ok((Ok(exit), messages)) => match output.read(exit.exit_code, &messages).await? {
                Some(outcome) => Ok(outcome),
                // Such as a version that does not know the options.
                None => Ok(problem(&first_error(&messages))),
            },
        }
    }

    async fn run_on(
        &self,
        target: &ExecutionTargetConfig,
        cancel: &CancellationToken,
    ) -> Result<Outcome> {
        let output = Output::new(self)?;
        let runtime = build_runtime(target, self.workspace_root.clone(), IMAGES);
        let tool_root = script::tool_root(target);
        let run = async {
            let files: Vec<String> = self.files.iter().chain(&self.included).cloned().collect();
            runtime.sync_inputs(&files).await?;
            let script = Script {
                code: SCAN,
                args: self.arguments(&output.relative),
                env: [("SCAN_DIR".into(), self.directory.clone())].into(),
                timeout: TIMEOUT,
            };
            let finished = script.run(&*runtime, tool_root, cancel).await?;
            if finished.exit_code != TOOL_MISSING
                && matches!(target, ExecutionTargetConfig::SshRemote { .. })
            {
                output.fetch(&*runtime, tool_root, cancel).await;
            }
            Ok(finished)
        };
        match run.await {
            Err(e @ CoreError::Cancelled) => Err(e),
            Err(e) => Ok(Outcome::Unusable(Some(e.to_string()))),
            Ok(finished) if finished.exit_code == TOOL_MISSING => Ok(Outcome::Unusable(None)),
            Ok(finished) => {
                let outcome = output.read(finished.exit_code, &finished.output).await?;
                let message = first_error(&finished.output);
                let problem = format!("slang on the execution target failed: {message}");
                Ok(outcome.unwrap_or(Outcome::Unusable(Some(problem))))
            }
        }
    }

    /// The report with what the compiler knows better.
    fn exact(&self, engine: &str, design: Design, errors: Option<String>) -> DeepScanResponse {
        let mut warnings = Vec::new();
        if let Some(errors) = errors {
            warnings.push(format!(
                "slang found errors in the design, so that the result may be incomplete: {errors}"
            ));
        }
        let mut report = self.estimate.clone();
        // Those of testbenches do not count.
        let simulation: HashSet<&String> = report
            .testbench_files
            .iter()
            .chain(&report.sim_helper_files)
            .collect();
        let simulation = self
            .texts
            .iter()
            .filter(|(path, _)| simulation.contains(path));
        let simulation: Vec<&String> = simulation.map(|(_, text)| text).collect();
        let is_design = |name: &String| !simulation.iter().any(|text| defines_module(text, name));
        // In the order of the sources, as far as it is known.
        let mut modules = report.detected_modules.clone();
        modules.retain(|name| design.modules.contains(name));
        let others = design.modules.into_iter().filter(is_design);
        let others: Vec<String> = others.filter(|name| !modules.contains(name)).collect();
        modules.extend(others);
        report.detected_modules = modules;

        let mut parameters = design.parameters;
        for parameter in &mut parameters {
            // The compiler tells no value if there is a mistake.
            if ["", "<unset>"].contains(&parameter.default_value.as_str()) {
                let mut written = self.estimate.top_parameters.iter();
                let written = written.find(|p| p.name == parameter.name);
                parameter.default_value =
                    written.map(|p| p.default_value.clone()).unwrap_or_default();
            }
        }
        report.top_parameters = parameters;
        report.suggested_top_module = Some(design.top);
        report.suggested_clock_port = design.clocks.first().cloned();
        report.detected_clocks = design.clocks;
        match design.pins {
            Some(pins) => report.estimated_io_pins = Some(pins),
            None => warnings.push(
                "The width of some ports is unknown, so that the number of pins is an estimate"
                    .into(),
            ),
        }
        if !design.interfaces.is_empty() {
            warnings.push(format!(
                "Ports that are interfaces are not counted as pins: {}",
                design.interfaces.join(", ")
            ));
        }
        DeepScanResponse {
            engine: engine.into(),
            cache_hit: false,
            duration_ms: 0,
            report,
            warnings,
        }
    }

    fn estimated(self, warnings: Vec<String>) -> DeepScanResponse {
        DeepScanResponse {
            engine: "rust_fallback".into(),
            cache_hit: false,
            duration_ms: 0,
            report: self.estimate,
            warnings,
        }
    }
}

/// The file that the compiler writes. Removed when this is dropped, since it may be large.
struct Output {
    /// Relative to the workspace.
    relative: String,
    path: PathBuf,
    top: Option<String>,
}

impl Output {
    fn new(scan: &DeepScan) -> Result<Self> {
        // Containers would create it for another user.
        std::fs::create_dir_all(scan.workspace_root.join(&scan.directory))?;
        let relative = format!("{}/{}.ast", scan.directory, new_id("scan"));
        Ok(Self {
            path: scan.workspace_root.join(&relative),
            relative,
            top: scan.top.clone(),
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

    /// None if the compiler did not get as far as to write it.
    async fn read(&self, exit_code: i32, messages: &str) -> Result<Option<Outcome>> {
        let (path, top) = (self.path.clone(), self.top.clone());
        let errors = (exit_code != 0).then(|| first_error(messages));
        blocking(move || {
            let Ok(file) = std::fs::File::open(&path) else {
                return Ok(None);
            };
            Ok(match ast::read(file, top.as_deref()) {
                Ok(Some(design)) => Some(Outcome::Done { design, errors }),
                Ok(None) => {
                    let error = errors.unwrap_or_else(|| "there is no top module".into());
                    Some(Outcome::Rejected(error))
                }
                Err(e) => Some(Outcome::Unusable(Some(format!(
                    "the output of slang could not be read: {e}"
                )))),
            })
        })
        .await
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Where release packages have their files, relative to the directory of the program. Builds of
/// developers have no compiler there.
const BUNDLE_DIRS: [&str; 5] = [
    // Archives, and the installer for Windows.
    "",
    "resources",
    // Applications of macOS.
    "../Resources",
    // `.deb` and AppImage.
    "../lib/OpenHIGHWAY",
    "../share/openhighway",
];

/// All `slang` on this computer, the best one first: that of the release package, whose version is
/// known to work, then those below the tool location of the target and on `PATH`.
pub(crate) fn native_slang(target: &ExecutionTargetConfig) -> Vec<PathBuf> {
    let program = std::env::current_exe().ok();
    slang_for(program.as_deref(), script::tool_root(target))
}

/// `program` is the running one, and `tool_root` may be empty.
pub(crate) fn slang_for(program: Option<&Path>, tool_root: &str) -> Vec<PathBuf> {
    let bundled = program.and_then(Path::parent).into_iter();
    let bundled = bundled.flat_map(|dir| BUNDLE_DIRS.map(|path| dir.join(path)));
    let root = Some(tool_root).filter(|root| !root.is_empty());
    let root = root.map(PathBuf::from).into_iter();
    let root = root.flat_map(|root| [root.join("bin"), root]);
    let name = format!("slang{}", std::env::consts::EXE_SUFFIX);
    let files = bundled.chain(root).map(|dir| dir.join(&name));
    let files = files.filter(|file| file.is_file());
    let mut found: Vec<PathBuf> = files.chain(find_program("slang", &[])).collect();
    found.dedup();
    found
}

/// The most telling line: `rtl/top.sv:3:5: error: use of undeclared identifier 'x'`
fn first_error(messages: &str) -> String {
    let mut lines = messages.lines().map(str::trim).filter(|l| !l.is_empty());
    let error = lines.clone().find(|line| line.contains("error:"));
    let line = error.or_else(|| lines.next());
    line.unwrap_or("no output").into()
}

fn is_name(text: &str) -> bool {
    let is_start = |c: char| c.is_ascii_alphabetic() || c == '_';
    text.starts_with(is_start)
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_$".contains(c))
}

/// Settings of the form `NAME` or `NAME=VALUE`, separated by spaces, or in a list.
fn words(project: &ProjectManifest, keys: &[&str]) -> Result<Vec<String>> {
    let mut words: Vec<String> = Vec::new();
    for key in keys {
        let texts: Vec<&str> = match project.config.get(*key) {
            Some(Value::String(text)) => vec![text],
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        for word in texts.iter().flat_map(|text| text.split_whitespace()) {
            let define = word.strip_prefix("-D").unwrap_or(word);
            let (name, value) = define.split_once('=').unwrap_or((define, "1"));
            let is_value = |c: char| c.is_ascii_alphanumeric() || "_'.+-".contains(c);
            if !is_name(name) || value.is_empty() || !value.chars().all(is_value) {
                return Err(CoreError::Config(format!(
                    "'{key}' must be NAME=VALUE separated by spaces, got '{word}'"
                )));
            }
            words.push(word.into());
        }
    }
    Ok(words)
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/')
        .map_or(".", |(directory, _)| directory)
}

/// The names in `` `include "name" ``.
fn include_names(text: &str) -> impl Iterator<Item = &str> {
    text.split("`include").skip(1).filter_map(|rest| {
        let (name, _) = rest.trim_start().strip_prefix('"')?.split_once('"')?;
        Some(name)
    })
}

/// Where the compiler looks for headers: next to all files, first of all to headers, and where
/// names such as `common_cells/registers.svh` begin.
fn include_dirs(files: &[String], texts: &[(String, String)]) -> Vec<String> {
    let (headers, sources): (Vec<_>, Vec<_>) = files.iter().partition(|f| is_verilog_header(f));
    let mut dirs: Vec<String> = Vec::new();
    let mut add = |dir: &str| {
        if !dirs.iter().any(|known| known == dir) {
            dirs.push(dir.into());
        }
    };
    for file in headers.iter().chain(&sources) {
        add(directory(file));
    }
    let names: HashSet<&str> = texts.iter().flat_map(|(_, t)| include_names(t)).collect();
    // In the order of the headers.
    for header in headers {
        for name in names.iter().filter(|name| name.contains('/')) {
            match header.strip_suffix(name) {
                Some("") => add("."),
                Some(root) => root.strip_suffix('/').into_iter().for_each(&mut add),
                None => {}
            }
        }
    }
    dirs
}

/// Files of the workspace that `` `include `` names and that are not in the project, with their
/// content. Changes of them matter as well, and servers need them.
fn included_files(
    root: &Path,
    files: &[String],
    texts: &[(String, String)],
    dirs: &[String],
) -> Vec<(String, String)> {
    let Ok(workspace) = Workspace::open(root) else {
        return vec![];
    };
    let mut known: HashSet<String> = files.iter().cloned().collect();
    let mut found: Vec<(String, String)> = Vec::new();
    let names_in = |path: &str, text: &str| -> Vec<(String, String)> {
        let own = directory(path);
        let names = include_names(text);
        names.map(|name| (own.into(), name.into())).collect()
    };
    let mut pending: VecDeque<(String, String)> = texts
        .iter()
        .flat_map(|(path, text)| names_in(path, text))
        .collect();
    while let Some((own, name)) = pending.pop_front() {
        let candidates = std::iter::once(&own).chain(dirs);
        let file = candidates.filter_map(|dir| {
            let path = workspace.relative_path(&format!("{dir}/{name}")).ok()?;
            let metadata = root.join(&path).metadata().ok()?;
            let is_usable = metadata.is_file() && metadata.len() <= MAX_INCLUDE_BYTES;
            (is_usable && is_plain_path(&path)).then_some(path)
        });
        let Some(path) = file.into_iter().next() else {
            continue;
        };
        if !known.insert(path.clone()) {
            continue;
        }
        if let Ok(text) = workspace.read_lossy(&path) {
            pending.extend(names_in(&path, &text));
            found.push((path, text));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundled_compiler_comes_first() {
        let root = format!("openhighway-bundle-{}", std::process::id());
        let root = std::env::temp_dir().join(root);
        let slang = format!("slang{}", std::env::consts::EXE_SUFFIX);
        let program = root.join("bin").join("openhighway-server");
        let tools = root.join("tools");
        let tool_root = tools.to_string_lossy().into_owned();
        // Others may be on the PATH of this computer.
        let found = || {
            let mut found = slang_for(Some(&program), &tool_root);
            found.retain(|path| path.starts_with(&root));
            found
        };
        let put = |dir: PathBuf| {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(&slang), "").unwrap();
            dir.join(&slang)
        };
        // As in a build of a developer.
        std::fs::create_dir_all(root.join("bin")).unwrap();
        assert!(found().is_empty());
        assert_eq!(slang_for(None, ""), slang_for(Some(&program), ""));

        let bin = root.join("bin");
        let mut expected = vec![put(tools.join("bin")), put(tools)];
        assert_eq!(found(), expected);
        // Whatever is added comes before the others.
        for dir in [
            "../share/openhighway",
            "../lib/OpenHIGHWAY",
            "../Resources",
            "resources",
            "",
        ] {
            expected.insert(0, put(bin.join(dir)));
            assert_eq!(found(), expected, "{dir}");
        }
        // Only files count.
        std::fs::remove_file(&expected[0]).unwrap();
        std::fs::create_dir(&expected[0]).unwrap();
        assert_eq!(found(), expected[1..]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

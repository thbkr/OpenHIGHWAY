//! Formal equivalence check: proves with EQY or Yosys that a netlist does the same as the RTL.

use openhighway_core::{
    CoreError, ExecutionTargetConfig, LecMismatch, LecRequest, LecResult, LecTargetStage,
    LogSeverity, ProjectManifest, Result,
};
use openhighway_rtl::lexer::is_identifier;
use openhighway_rtl::macro_pins::given_parameters;
use openhighway_rtl::{ChipPorts, defines_module, module_ports, refuse_filelists};
use openhighway_runtime::{DockerImageFamily, ExecutionRuntime, build_runtime, replace_file};
use openhighway_workspace::{
    LIBRELANE_RUN, Workspace, is_plain_path, netlist_patterns, proof_fingerprint, stage_netlist,
    work_dir,
};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use crate::RtlOptions;
use crate::live_log::LiveLog;
use crate::lvs::{MAGIC, WRITABLE_DIR, black_boxes};
use crate::macro_stubs::{MacroModule, macro_modules};
use crate::odb;
use crate::pdk;
use crate::results::newest_on_target;
use crate::run::blocking;
use crate::script::{self, Finished, IMAGES, Progress, Script, TOOL_MISSING};

mod saved;

pub(crate) use saved::{SavedLec, saved_lec};

/// Proofs of large designs take long.
const TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
/// For the comparison with one kind of arithmetic. It takes seconds if the netlist has that kind, and may
/// never end otherwise, since multipliers are hard to prove.
const ARITHMETIC_TIMEOUT: Duration = Duration::from_secs(3 * 60);

const FIND_TOOLS: &str = include_str!("tools.sh");
const COMPARE: &str = include_str!("lec.sh");
const NOT_WRITABLE: i32 = 94;
const NO_CELLS: i32 = 95;
const RTL_PROBLEM: i32 = 96;
const NETLIST_PROBLEM: i32 = 97;
const PROOF_PROBLEM: i32 = 98;

/// A checked request.
pub(crate) struct Lec {
    request: LecRequest,
    workspace_root: PathBuf,
    /// The netlist that someone chose, or the one that the flow has made if that is known already.
    netlist: Option<String>,
    /// Whether someone chose it. Such a result is no proof about what the flow has made, so it is kept apart.
    is_custom: bool,
    rtl: RtlOptions,
    /// Commands of Yosys that read the RTL.
    read: String,
}

/// How the tools learn the ports of the macros of a project.
#[derive(Debug, Default)]
struct MacroViews {
    names: Vec<String>,
    /// Liberty files, or empty modules, of the macros that the RTL has no module for.
    files: Vec<String>,
    /// The other macros, with such a file if there is one.
    defined: Vec<(String, Option<String>)>,
}

/// Name of a stage in files and messages.
fn stage_name(stage: LecTargetStage) -> &'static str {
    match stage {
        LecTargetStage::PostSynth => "post_synth",
        LecTargetStage::PostPnr => "post_pnr",
    }
}

fn no_netlist(stage: LecTargetStage, top: &str) -> CoreError {
    CoreError::Config(match stage {
        LecTargetStage::PostSynth => {
            format!("there is no synthesized netlist of '{top}' yet. Run Synthesis first")
        }
        LecTargetStage::PostPnr => format!(
            "there is no netlist of '{top}' after place and route yet. Run the flow to its last step (Finish or Signoff) first"
        ),
    })
}

/// Kinds of arithmetic that the synthesis may use, the most likely one first. The script tells what the
/// words mean. ORFS has other adders than Yosys, and LibreLane also other multipliers.
fn kinds_of_arithmetic(backend_id: &str) -> &'static str {
    match backend_id {
        "orfs" => "prefix booth_prefix plain booth",
        "librelane" => "booth_tree plain tree booth",
        _ => "plain tree booth booth_tree prefix",
    }
}

/// The empty module that the packager writes next to a LEF file.
fn packaged_stub(lef: &str) -> Option<String> {
    let stub = format!("{}.bb.v", lef.trim().strip_suffix(".lef")?);
    is_plain_path(&stub).then_some(stub)
}

/// Which ports of a chip with a padring are inputs, and which are outputs: `clk_PAD=input q_PAD[0]=output`. Its Verilog
/// declares all of them as `inout`, which tells nothing. Pads whose signals can go both ways are left out, and so is
/// everything if there is no padring. Blocking.
fn pad_directions(project: &ProjectManifest, rtl: &RtlOptions, workspace_root: &Path) -> String {
    let read = |file: &String| {
        let bytes = std::fs::read(workspace_root.join(file)).ok()?;
        Some((file.clone(), String::from_utf8_lossy(&bytes).into_owned()))
    };
    // Those that are on a server only are missing. The roles of the pads are known anyway.
    let sources: Vec<(String, String)> = rtl.files.iter().filter_map(read).collect();
    let core = module_ports(&sources, project.top_module.trim());
    let Some(chip) = ChipPorts::of(project, &core) else {
        return String::new();
    };
    let ports = chip.ports.iter().filter(|port| port.direction != "inout");
    let words = ports.map(|port| format!("{}={}", port.name(), port.direction));
    words.collect::<Vec<_>>().join(" ")
}

/// Where the synthesis that has made a netlist may tell how it has coded the states of state machines, the best
/// place first: a file that `fsm_recode -encfile` of Yosys wrote, which has the name of the netlist, or what Yosys
/// said during the synthesis. `*` stands for any part of a name.
fn synthesis_logs(netlist: &str) -> Vec<String> {
    let mut files: Vec<String> = vec![];
    let named = netlist.strip_suffix(".nl.v");
    let named = named.or_else(|| netlist.strip_suffix(".v"));
    files.extend(named.map(|name| format!("{name}.fsm")));
    if let Some((work, _)) = netlist.split_once(&format!("/{LIBRELANE_RUN}/")) {
        files.push(format!(
            "{work}/{LIBRELANE_RUN}/*-yosys-synthesis*/yosys-synthesis.log"
        ));
    } else if let Some((work, file)) = netlist.split_once("/results/")
        && let Some((run, _)) = file.rsplit_once('/')
    {
        files.push(format!("{work}/logs/{run}/1_2_yosys.txt"));
    }
    files
}

/// Commands that read the RTL as the synthesis does.
fn read_commands(rtl: &RtlOptions, top: &str) -> Result<String> {
    // Would end the command, or begin another one.
    let is_word = |c: char| !c.is_whitespace() && !c.is_control() && !"\"';#\\".contains(c);
    // `8'hFF` is a value.
    let check = |word: &str| match !word.is_empty() && word.replace('\'', "").chars().all(is_word) {
        true => Ok(()),
        false => Err(CoreError::Config(format!(
            "'{word}' cannot be passed to Yosys because of its characters"
        ))),
    };
    let includes = rtl.include_dirs.iter().map(|dir| format!("-I{dir}"));
    let defines = rtl.defines.iter().map(|define| format!("-D{define}"));
    let options: Vec<String> = defines.chain(includes).collect();
    let parameters = rtl.parameters.iter();
    let words = options.iter().chain(&rtl.files);
    let words = words.chain(rtl.slang.iter().flatten());
    let words = words.chain(parameters.clone().flat_map(|(name, value)| [name, value]));
    words.into_iter().try_for_each(|word| check(word))?;
    if rtl.files.is_empty() {
        return Err(CoreError::Config(
            "at least one Verilog source file is required".into(),
        ));
    }

    let options = options.join(" ");
    let mut commands: Vec<String> = match &rtl.slang {
        Some(arguments) => {
            let parameters = parameters.map(|(name, value)| format!("-G {name}={value}"));
            let arguments = arguments.iter().cloned().chain(parameters);
            let files = rtl.files.join(" ");
            // Slang reports each cell that it does not know, and stops after 20 of them by default. The script
            // needs the names of all.
            vec![format!(
                "read_slang --error-limit 0 --top {top} {options} {} {files}",
                arguments.collect::<Vec<_>>().join(" ")
            )]
        }
        None => {
            let files = rtl.files.iter();
            let read = files.map(|file| format!("read_verilog -defer -sv {options} {file}"));
            let set = parameters.map(|(name, value)| format!("chparam -set {name} {value} {top}"));
            read.chain(set).collect()
        }
    };
    if rtl.drops_initial_values {
        commands.push("setattr -unset init".into());
    }
    Ok(commands.join("\n"))
}

/// Where the tools and the cells of the PDK may be, the most likely place first. That is the image of
/// the flow, whose family is the first of `images` if the project does not name one: only the same
/// version of Yosys gives the states of all state machines the same codes as the synthesis.
fn targets(
    target: &ExecutionTargetConfig,
    images: &'static [DockerImageFamily],
) -> Vec<(ExecutionTargetConfig, &'static [DockerImageFamily])> {
    let mut targets = vec![(target.clone(), images)];
    if let ExecutionTargetConfig::Docker { image, mounts } = target {
        let own = match image.trim() {
            "" | "auto" => images.first().copied(),
            image => Some(DockerImageFamily::of(image)),
        };
        let others = [IMAGES, &[DockerImageFamily::Orfs]].into_iter();
        targets.extend(others.filter(|i| i.first().copied() != own).map(|images| {
            let (image, mounts) = ("auto".into(), mounts.clone());
            (ExecutionTargetConfig::Docker { image, mounts }, images)
        }));
    }
    targets
}

impl Lec {
    /// `rtl` is how the backend of the project reads the sources.
    pub(crate) fn new(
        request: LecRequest,
        rtl: RtlOptions,
        workspace_root: PathBuf,
    ) -> Result<Self> {
        let top = request.project.top_module.trim();
        if !is_identifier(top) {
            return Err(CoreError::Config(format!("invalid top module '{top}'")));
        }
        let workspace = Workspace::open(&workspace_root)?;
        // The settings of the backend may name other files than the project.
        let files = request.project.source_files.iter().chain(&rtl.files);
        let files: Vec<String> = files.cloned().collect();
        refuse_filelists(&workspace, &request.project, &files)?;
        let read = read_commands(&rtl, rtl.top_module.as_deref().unwrap_or(top))?;
        let is_remote = is_remote(&request.project.target);
        let given = request.netlist_path.as_deref().map(str::trim);
        let given = given.filter(|path| !path.is_empty());
        let is_custom = given.is_some();
        let netlist = match given {
            Some(path) => {
                let path = workspace.relative_path(path)?;
                if !is_plain_path(&path) || !path.to_ascii_lowercase().ends_with(".v") {
                    return Err(CoreError::Config(format!(
                        "'{path}' cannot be used: it must end with .v, and have no spaces and special characters"
                    )));
                }
                // It may be on the server only.
                if !is_remote {
                    let file = workspace.locate(&path).ok().filter(|file| file.is_file());
                    let file = file.ok_or_else(|| {
                        CoreError::Config(format!("there is no netlist '{path}' in the workspace"))
                    })?;
                    std::fs::File::open(file).map_err(|e| {
                        CoreError::Config(format!("the netlist '{path}' cannot be read: {e}"))
                    })?;
                }
                Some(path)
            }
            // The comparison is refused at once, even if no tools are installed.
            None if !is_remote => {
                let found = stage_netlist(&workspace_root, &request.project, request.target_stage);
                Some(found.ok_or_else(|| no_netlist(request.target_stage, top))?)
            }
            None => None,
        };
        Ok(Self {
            netlist,
            is_custom,
            rtl,
            read,
            request,
            workspace_root,
        })
    }

    /// The design, whose name the directories of the flow have.
    fn design(&self) -> &str {
        self.request.project.top_module.trim()
    }

    fn top(&self) -> &str {
        self.rtl.top_module.as_deref().unwrap_or(self.design())
    }

    /// Path of the report, relative to the workspace.
    fn report(&self) -> String {
        saved::file(&self.request.project.id, self.subject(), "rpt")
    }

    /// The stage whose netlist is compared, if it is the one of the flow.
    fn subject(&self) -> Option<LecTargetStage> {
        (!self.is_custom).then_some(self.request.target_stage)
    }

    /// Compares them. Mismatches are the result. Fails if the tools cannot do that.
    pub(crate) async fn run(
        &self,
        images: &'static [DockerImageFamily],
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<LecResult> {
        let mut result = self.attempt(images, cancel, log).await;
        if cancel.is_cancelled() {
            result = Err(CoreError::Cancelled);
        }
        let (severity, text) = match &result {
            Ok(result) => {
                let (severity, outcome) = match result.passed {
                    true => (LogSeverity::Info, "passed"),
                    false => (LogSeverity::Error, "failed"),
                };
                let seconds = result.duration_ms as f64 / 1e3;
                let text = format!("LEC {outcome} after {seconds:.1} s: {}", result.detail);
                (severity, text)
            }
            Err(CoreError::Cancelled) => (LogSeverity::Warning, "LEC was cancelled".into()),
            Err(e) => (LogSeverity::Error, e.to_string()),
        };
        log.end(severity, text).await;
        result
    }

    async fn attempt(
        &self,
        images: &'static [DockerImageFamily],
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<LecResult> {
        let start = Instant::now();
        let stage = self.request.target_stage;
        let project = &self.request.project;
        let runtime = build_runtime(&project.target, self.workspace_root.clone(), images);
        // Before the tools read it. If it changes while they work, the result is not about the new one.
        let (rtl, root) = (self.rtl.clone(), self.workspace_root.clone());
        let (compared, netlist) = (project.clone(), self.netlist.clone());
        let (rtl_sha256, fingerprint, ports) = blocking(move || {
            let fingerprint = proof_fingerprint(&root, &compared, stage, netlist.as_deref())?;
            let ports = pad_directions(&compared, &rtl, &root);
            Ok((rtl_digest(&rtl, &root), fingerprint, ports))
        })
        .await?;
        let macros = self.macro_views(&*runtime, cancel).await?;
        let defined = macros.defined.iter().filter_map(|(_, file)| file.as_ref());
        let files = self.rtl.files.iter().chain(&macros.files).chain(defined);
        let files = files.chain(&self.netlist);
        // What is on the server only does not have to be sent there.
        let local = files.filter(|path| self.workspace_root.join(path).is_file());
        runtime
            .sync_inputs(&local.cloned().collect::<Vec<_>>())
            .await?;
        let netlist = match &self.netlist {
            Some(netlist) => netlist.clone(),
            None => {
                let patterns = netlist_patterns(project, stage);
                let found = newest_on_target(&*runtime, &patterns, cancel).await?;
                found.ok_or_else(|| no_netlist(stage, self.design()))?
            }
        };

        let compared = self.compare(&netlist, &macros, &ports, images, cancel, log);
        let compared = compared.await;
        let (runtime, compared) = compared?;
        // Not always where it was supposed to go.
        let report = compared.value("report").map(String::from);
        let report = report.unwrap_or_else(|| self.report());
        let local = self.workspace_root.join(&report);
        runtime.fetch_artifact_to_local(&report, &local).await?;

        let mut result = self.result(&compared, netlist, report);
        result.duration_ms = start.elapsed().as_millis() as u64;
        result.sources_fingerprint = fingerprint;
        let saved = SavedLec {
            netlist_sha256: compared.value("sha256").map(String::from),
            rtl_sha256,
            result: result.clone(),
        };
        let (root, file) = (
            self.workspace_root.clone(),
            saved::file(&project.id, self.subject(), "json"),
        );
        if let Err(e) = blocking(move || saved::save(&root.join(file), &saved)).await {
            result.detail += &format!(" The result could not be saved: {e}");
        }
        Ok(result)
    }

    /// What tells the ports of the macros, which are black boxes: the empty modules that they were packaged with,
    /// their Liberty files, or empty modules that are made from their LEF files. Only the last ones know parameters,
    /// and Yosys stops at instances that set some if the module has none.
    async fn macro_views(
        &self,
        runtime: &dyn ExecutionRuntime,
        cancel: &CancellationToken,
    ) -> Result<MacroViews> {
        let project = &self.request.project;
        let mut views = MacroViews::default();
        if project.macros.is_empty() {
            return Ok(views);
        }
        let (root, files) = (self.workspace_root.clone(), self.rtl.files.clone());
        let lefs = project.macros.iter().map(|r| r.lef_path.clone());
        let lefs: Vec<String> = lefs.collect();
        let read = move || {
            let read = |file: String| {
                let bytes = std::fs::read(root.join(&file)).ok()?;
                Some((file, String::from_utf8_lossy(&bytes).into_owned()))
            };
            let sources: Vec<_> = files.into_iter().filter_map(read).collect();
            let packaged = lefs.iter().map(|lef| read(packaged_stub(lef)?));
            Ok((sources, packaged.collect::<Vec<_>>()))
        };
        let (sources, packaged) = blocking(read).await?;
        let (root, tool_root) = (&self.workspace_root, script::tool_root(&project.target));
        let modules = macro_modules(project, &sources, root, runtime, tool_root, cancel).await?;
        let macros = project.macros.iter().zip(modules).zip(packaged);
        for ((reference, (name, module)), packaged) in macros {
            if views.names.contains(&name) {
                continue;
            }
            let library = reference.lib_path.as_deref().map(str::trim);
            let library = library.filter(|file| !file.is_empty() && is_plain_path(file));
            // Somebody may have changed one of the two.
            let ports = match &module {
                MacroModule::Stub(text) => module_ports(&[(String::new(), text.clone())], &name),
                _ => module_ports(&sources, &name),
            };
            let packaged = packaged.filter(|_| self.is_hierarchical());
            let packaged = packaged.filter(|stub| {
                let own = module_ports(std::slice::from_ref(stub), &name);
                let has = |port| own.iter().any(|p| (&p.name, p.width) == port);
                defines_module(&stub.1, &name)
                    && ports.iter().all(|port| has((&port.name, port.width)))
            });
            let view = packaged.map(|(path, _)| path);
            let view = view.or_else(|| library.map(String::from));
            let has_parameters =
                self.rtl.slang.is_none() && !given_parameters(&name, &sources).is_empty();
            let view = view.filter(|_| !has_parameters);
            match module {
                // Its name becomes a part of the commands.
                MacroModule::Defined if !is_identifier(&name) => {}
                MacroModule::Defined => views.defined.push((name.clone(), view)),
                MacroModule::Stub(text) if view.is_none() => {
                    let path = format!("{}/lec/{name}.bb.v", work_dir(&project.id));
                    let (root, file) = (self.workspace_root.clone(), path.clone());
                    blocking(move || Ok(replace_file(&root, &file, text.as_bytes())?)).await?;
                    views.files.push(path);
                }
                MacroModule::Stub(_) => views.files.extend(view),
                MacroModule::Unknown(_) => views.files.extend(library.map(String::from)),
            }
            if is_identifier(&name) {
                views.names.push(name);
            }
        }
        views.files.sort();
        views.files.dedup();
        Ok(views)
    }

    /// Whether macros are black boxes even if the RTL has a module for them.
    fn is_hierarchical(&self) -> bool {
        let has_macros = !self.request.project.macros.is_empty();
        self.request.hierarchical_blackbox.unwrap_or(has_macros)
    }

    fn setting(&self, key: &str) -> &str {
        let value = self.request.project.config.get(key);
        value.and_then(|v| v.as_str()).unwrap_or_default().trim()
    }

    /// Runs the tools where they are installed.
    async fn compare(
        &self,
        netlist: &str,
        macros: &MacroViews,
        ports: &str,
        images: &'static [DockerImageFamily],
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<(Box<dyn ExecutionRuntime>, Finished)> {
        let project = &self.request.project;
        let defined = macros.defined.iter();
        let defined =
            defined.map(|(name, file)| format!("{name}={}", file.as_deref().unwrap_or("")));
        let defined = defined.collect::<Vec<_>>().join(" ");
        let guidance = match self.request.use_svf_guidance {
            Some(false) => String::new(),
            _ => synthesis_logs(netlist).join(" "),
        };
        let mut problem = None;
        for (target, images) in targets(&project.target, images) {
            let runtime = build_runtime(&target, self.workspace_root.clone(), images);
            let script = Script {
                code: &format!("{WRITABLE_DIR}{MAGIC}{FIND_TOOLS}{COMPARE}"),
                args: vec![],
                env: [
                    ("LEC_TOP", self.top()),
                    ("LEC_PORTS", ports),
                    ("LEC_NETLIST", netlist),
                    ("LEC_READ", &self.read),
                    ("LEC_LIBS", &macros.files.join(" ")),
                    ("LEC_MACROS", &macros.names.join(" ")),
                    ("LEC_DEFINED", &defined),
                    (
                        "LEC_HIERARCHICAL",
                        if self.is_hierarchical() { "1" } else { "" },
                    ),
                    ("LEC_GUIDANCE", &guidance),
                    ("LEC_PDKS", &pdk::pdk_names(&project.pdk).join(" ")),
                    ("LEC_KINDS", kinds_of_arithmetic(&project.backend_id)),
                    ("LEC_SECONDS", &ARITHMETIC_TIMEOUT.as_secs().to_string()),
                    ("LEC_REPORT", &self.report()),
                    ("LEC_FLOW_HOME", &odb::tool_root(project)),
                    ("LEC_PDK_ROOT", self.setting("pdk_root")),
                ]
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .into(),
                timeout: TIMEOUT,
            };
            let progress = Progress {
                log: &mut *log,
                is_noise: |_| false,
            };
            let finished = script
                .run_with_progress(&*runtime, script::tool_root(&target), cancel, progress)
                .await;
            // Another image may have what this one lacks.
            let lacking = match finished {
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => e,
                Ok(finished) => {
                    // Yosys can end without a word.
                    let problem = finished.value("problem").map(str::trim);
                    let because = problem.filter(|problem| !problem.is_empty());
                    let because = because.unwrap_or_else(|| finished.last_line());
                    match finished.exit_code {
                        0 => return Ok((runtime, finished)),
                        TOOL_MISSING => CoreError::Runtime(
                            "Yosys was not found on the execution target, or it has no slang plugin for SystemVerilog. Install Yosys and EQY (e.g. with the OSS CAD Suite), or use the Docker image hpretl/iic-osic-tools".into(),
                        ),
                        NO_CELLS => CoreError::Runtime(format!(
                            "the function of these cells in '{netlist}' is not known, because they are in no Liberty file of the PDK {} on the execution target: {}",
                            project.pdk,
                            finished.value("cell").unwrap_or_default().trim()
                        )),
                        NOT_WRITABLE => {
                            return Err(CoreError::Runtime(format!(
                                "the report '{}' cannot be written: {}",
                                self.report(),
                                finished.last_line()
                            )));
                        }
                        RTL_PROBLEM => {
                            return Err(CoreError::Runtime(format!(
                                "Yosys cannot use the RTL: {because}"
                            )));
                        }
                        NETLIST_PROBLEM => {
                            let text =
                                format!("Yosys cannot use the netlist '{netlist}': {because}");
                            // A better one can be chosen.
                            return Err(match self.is_custom {
                                true => CoreError::Config(text),
                                false => CoreError::Runtime(text),
                            });
                        }
                        PROOF_PROBLEM => {
                            return Err(CoreError::Runtime(format!(
                                "Yosys could not compare the designs: {because}"
                            )));
                        }
                        code => {
                            return Err(CoreError::Runtime(format!(
                                "Yosys failed with exit code {code}: {}",
                                finished.last_line()
                            )));
                        }
                    }
                }
            };
            problem.get_or_insert(lacking);
        }
        Err(problem.unwrap_or(CoreError::Cancelled))
    }

    fn result(&self, compared: &Finished, netlist: String, report: String) -> LecResult {
        let number = |name| compared.value(name).and_then(|v| v.parse::<u64>().ok());
        let checked_points = number("checked").unwrap_or(0);
        // Without the number, nothing is proven.
        let unproven_points = number("unproven").unwrap_or(checked_points.max(1));
        let mismatches: Vec<LecMismatch> = compared
            .values("mismatch")
            .map(|text| {
                let (signal, reason) = text.split_once('|').unwrap_or((text, ""));
                LecMismatch {
                    signal: signal.into(),
                    reason: reason.into(),
                }
            })
            .collect();
        let passed = checked_points > 0 && unproven_points == 0 && mismatches.is_empty();
        let mut detail = if passed {
            format!(
                "All {checked_points} registers and outputs do the same in the RTL and the netlist."
            )
        } else if checked_points == 0 {
            "The designs have no registers and outputs to compare.".into()
        } else {
            let names = mismatches.iter().take(3).map(|m| m.signal.as_str());
            let names = names.collect::<Vec<_>>().join(", ");
            let such_as = match unproven_points {
                1..=3 => ":",
                _ => ", such as",
            };
            format!(
                "It is not proven that {unproven_points} of {checked_points} registers and outputs do the same in the RTL and the netlist{such_as} {names}."
            )
        };
        detail += &black_boxes(compared);
        for note in compared.values("note") {
            detail += &format!(" {}", note.trim());
        }
        LecResult {
            passed,
            engine: compared.value("engine").unwrap_or("yosys_equiv").into(),
            target_stage: self.request.target_stage,
            netlist_path: netlist,
            checked_points,
            unproven_points,
            mismatches,
            report_path: Some(report),
            duration_ms: 0,
            detail,
            blackboxed_macros: compared.values("blackbox").map(String::from).collect(),
            svf_guidance_used: Some(number("guided").is_some_and(|machines| machines > 0)),
            sources_fingerprint: None,
        }
    }
}

fn is_remote(target: &ExecutionTargetConfig) -> bool {
    matches!(target, ExecutionTargetConfig::SshRemote { .. })
}

/// Goes into the digest of RTL with `inout` ports. Up to version 0.9.6, a clock that comes in through one of them was
/// constant in the proof, so that wrong netlists have passed. These results do not count anymore.
const INOUT_PORTS_ARE_DIRECTED: &str = "inout ports have a direction\0";

/// Changes if the RTL, a header that it can include, or the way to read it does. None if a file is
/// missing.
pub(crate) fn rtl_digest(rtl: &RtlOptions, workspace_root: &Path) -> Option<String> {
    let digests = rtl_digests(rtl, workspace_root)?;
    Some(digests.now)
}

pub(crate) struct RtlDigests {
    pub(crate) now: String,
    /// Of the same files, in a version whose results do not count anymore. None if they still do.
    pub(crate) unreliable: Option<String>,
}

pub(crate) fn rtl_digests(rtl: &RtlOptions, workspace_root: &Path) -> Option<RtlDigests> {
    let mut hash = Sha256::new();
    hash.update(format!("{rtl:?}\0"));
    let mut has_inout = false;
    for file in rtl.files.iter().chain(&rtl.headers(workspace_root)) {
        let content = std::fs::read(workspace_root.join(file)).ok()?;
        hash.update(format!("{file}\0{}\0", content.len()));
        has_inout |= content.windows(5).any(|word| word == b"inout");
        hash.update(content);
    }
    let text = |hash: Sha256| format!("{:x}", hash.finalize());
    let unreliable = has_inout.then(|| text(hash.clone()));
    if has_inout {
        hash.update(INOUT_PORTS_ARE_DIRECTED);
    }
    Some(RtlDigests {
        now: text(hash),
        unreliable,
    })
}

#[cfg(test)]
mod tests;

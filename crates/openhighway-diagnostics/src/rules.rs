//! The rules. Each turns what was found in the log and the metrics into diagnostics.

use openhighway_core::{
    AnalyzeDiagnosticsRequest, DiagnosticSeverity, ExecutionTargetConfig, FlowDiagnostic,
    ProjectManifest, QuickFix, RunMetrics, RunRecord,
};
use openhighway_rtl::macro_pins::listed;
use openhighway_rtl::{ChipPorts, defines_module, narrow_channel_problems, place_origins};
use openhighway_runtime::start_docker;
use openhighway_workspace::{Workspace, has_fixed_die, is_verilog, load_runs};

use crate::fixes;
use crate::limits::{Limit, OwnLimit};
use crate::scan::{Evidence, Found, Position, Signal, contains};
use crate::ssh;

pub(crate) struct Context<'a> {
    pub(crate) request: &'a AnalyzeDiagnosticsRequest,
    pub(crate) found: Found,
    /// Has the files of the project, if they can be read.
    pub(crate) workspace: Option<&'a Workspace>,
}

impl Context<'_> {
    pub(crate) fn project(&self) -> &ProjectManifest {
        &self.request.project
    }

    /// The text of a file of the project, if it can be read.
    pub(crate) fn read(&self, path: &str) -> Option<String> {
        self.workspace?.read_lossy(path).ok()
    }

    pub(crate) fn failed(&self) -> bool {
        self.request.failed_node_id.is_some()
    }

    pub(crate) fn diagnostic(
        &self,
        rule_id: &str,
        title: &str,
        summary: String,
        evidence: Option<&Evidence>,
        quick_fixes: Vec<QuickFix>,
    ) -> FlowDiagnostic {
        let node_id = evidence.and_then(|e| e.node_id.clone());
        FlowDiagnostic {
            id: String::new(), // Numbered at the end.
            rule_id: rule_id.into(),
            severity: DiagnosticSeverity::Error,
            node_id: node_id.or_else(|| self.request.failed_node_id.clone()),
            title: title.into(),
            summary,
            evidence: evidence.map(|e| e.text.clone()),
            file_path: None,
            line_number: None,
            quick_fixes,
        }
    }

    /// Errors only if they stopped the flow.
    pub(crate) fn severity(&self) -> DiagnosticSeverity {
        match self.failed() {
            true => DiagnosticSeverity::Error,
            false => DiagnosticSeverity::Warning,
        }
    }

    pub(crate) fn source(&self, extensions: &[&str]) -> Option<&str> {
        let mut sources = self.project().source_files.iter();
        let has = |path: &&String| {
            let extension = path.rsplit('.').next().unwrap_or_default();
            extensions.iter().any(|e| e.eq_ignore_ascii_case(extension))
        };
        sources.find(has).map(String::as_str)
    }

    /// The source file that defines a module. Without the files, one that is named like it.
    fn file_of_module(&self, module: &str) -> Option<String> {
        let sources = self.project().source_files.iter();
        let mut sources = sources.filter(|path| is_verilog(path));
        let defines = |path: &&String| {
            self.read(path)
                .is_some_and(|text| text.contains(module) && defines_module(&text, module))
        };
        let found = sources.clone().find(defines).or_else(|| {
            sources.find(|path| {
                let name = path.rsplit('/').next().unwrap_or(path);
                name.split('.')
                    .next()
                    .is_some_and(|stem| stem.eq_ignore_ascii_case(module))
            })
        });
        found.cloned()
    }
}

/// The names after `module` in messages such as ``Module `\a' referenced in module `\b'``.
fn modules_in(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let names = lower.match_indices("module").filter_map(|(at, word)| {
        let rest = text[at + word.len()..].trim_start_matches([':', ' ']);
        let rest = rest.strip_prefix(['`', '\''])?;
        let name = rest[..rest.find('\'')?].trim_start_matches('\\');
        // How Verilator writes names with several underscores.
        Some(name.replace("__05F", "_"))
    });
    names.filter(|name| !name.is_empty()).collect()
}

/// The server of an SSH target cannot be reached.
pub(crate) fn connection(cx: &Context) -> Vec<FlowDiagnostic> {
    let Some((problem, evidence)) = ssh::find(&cx.project().target, &cx.found) else {
        return vec![];
    };
    let command = problem.command.map(|(label, command)| {
        let description = "For a terminal on this computer.";
        fixes::command("ssh_command", label, description, command)
    });
    vec![cx.diagnostic(
        "env.ssh_connection",
        problem.title,
        problem.summary,
        Some(evidence),
        command.into_iter().collect(),
    )]
}

pub(crate) fn environment(cx: &Context) -> Vec<FlowDiagnostic> {
    const RULE: &str = "env.missing_tool_or_shell";
    let (found, project) = (&cx.found, cx.project());
    let image = fixes::image(project);
    if let Some(evidence) = found.get(Signal::NoDocker) {
        // The same advice as in the Environment Doctor, which knows what is installed here.
        let (hint, command) = start_docker();
        let summary = format!(
            "The flow is set to run in Docker, but Docker is not installed or not running. {hint} Then try again."
        );
        let start = fixes::command(
            "start_docker",
            "Start Docker",
            "For a terminal on this computer.",
            command.into(),
        );
        let check = fixes::command(
            "check_docker",
            "Check Docker",
            "Prints an error as long as Docker is not running.",
            "docker info".into(),
        );
        let mut diagnostic = cx.diagnostic(
            RULE,
            "Docker is not available",
            summary,
            Some(evidence),
            vec![start, check],
        );
        // The rest of the message is the same advice.
        let evidence = evidence.text.lines().next();
        diagnostic.evidence = evidence.map(String::from);
        return vec![diagnostic];
    }
    if let Some(evidence) = found.get(Signal::NoImage) {
        // The one that was asked for, unless it is chosen automatically.
        let wanted = match &project.target {
            ExecutionTargetConfig::Docker { image, .. } if image.contains('/') => image,
            _ => image,
        };
        let mut quick_fixes = vec![fixes::pull_image(wanted)];
        quick_fixes.extend(fixes::use_docker(project, image));
        let summary = format!(
            "The Docker image '{wanted}' is not installed on this computer. Images are never downloaded without asking, because they are several gigabytes."
        );
        return vec![cx.diagnostic(
            RULE,
            "Docker image is missing",
            summary,
            Some(evidence),
            quick_fixes,
        )];
    }

    let switch = |image: &str| {
        let mut quick_fixes: Vec<_> = fixes::use_docker(project, image).into_iter().collect();
        if !quick_fixes.is_empty() {
            quick_fixes.push(fixes::pull_image(image));
        }
        quick_fixes
    };
    if let Some(evidence) = found.get(Signal::NoShell) {
        let summary = "The tools are started by a POSIX shell (`sh`), which Windows does not have. Run the flow in Docker or on a Linux server instead.";
        return vec![cx.diagnostic(
            RULE,
            "No `sh` on this computer",
            summary.into(),
            Some(evidence),
            switch(image),
        )];
    }
    let mut diagnostics = Vec::new();
    if let Some(evidence) = found.get(Signal::NoTool) {
        let summary = match &project.target {
            ExecutionTargetConfig::Docker { image, .. } => {
                format!("The Docker image '{image}' does not contain a tool that this flow needs.")
            }
            ExecutionTargetConfig::SshRemote { host, .. } => format!(
                "A tool that this flow needs is not installed on '{host}', or its location is not set in the project settings."
            ),
            ExecutionTargetConfig::Local { .. } => "A tool that this flow needs is not installed on this computer, or its location is not set in the project settings.".into(),
        };
        // Simulators are not in the image for ORFS.
        let is_simulator = ["verilog", "verilator"]
            .iter()
            .any(|name| evidence.text.to_ascii_lowercase().contains(name));
        let image = match is_simulator {
            true => "hpretl/iic-osic-tools:latest",
            false => image,
        };
        diagnostics.push(cx.diagnostic(
            RULE,
            "A tool is missing",
            summary,
            Some(evidence),
            switch(image),
        ));
    }
    if let Some(evidence) = found.get(Signal::NoPdk) {
        let mut quick_fixes = switch(image);
        quick_fixes.extend(install_pdk(project));
        let summary = format!(
            "The PDK '{}' is not installed where the tools run, or its location is not set in the project settings.",
            project.pdk
        );
        diagnostics.push(cx.diagnostic(
            RULE,
            "PDK is missing",
            summary,
            Some(evidence),
            quick_fixes,
        ));
    }
    diagnostics
}

pub(crate) fn install_pdk(project: &ProjectManifest) -> Option<QuickFix> {
    let families = ["sky130", "gf180mcu", "ihp-sg13"];
    let family = families.iter().find(|f| project.pdk.starts_with(**f))?;
    Some(fixes::command(
        "install_pdk",
        "Install the PDK with ciel",
        "Installs the latest version into ~/.ciel.",
        format!(
            "python3 -m pip install --upgrade ciel && ciel enable --pdk-family {family} \"$(ciel ls-remote --pdk-family {family} | head -n 1)\""
        ),
    ))
}

/// The file as the project calls it. Tools may see it under another path, e.g. in a container.
pub(crate) fn in_project(project: &ProjectManifest, path: &str) -> String {
    let is_same = |source: &&String| {
        let rest = path.strip_suffix(source.as_str());
        rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    };
    if let Some(source) = project.source_files.iter().find(is_same) {
        return source.clone();
    }
    let name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_string();
    let mut same_name = project
        .source_files
        .iter()
        .filter(|source| name(source) == name(path));
    match (same_name.next(), same_name.next()) {
        (Some(source), None) if path.starts_with('/') => source.clone(),
        _ => path.into(),
    }
}

pub(crate) fn rtl(cx: &Context) -> Vec<FlowDiagnostic> {
    const RULE: &str = "rtl.syntax_or_port_error";
    let at_position = |(Position { path, line }, evidence): &(Position, Evidence)| {
        let path = in_project(cx.project(), path);
        let message = evidence.text.to_ascii_lowercase();
        let title = match () {
            _ if message.contains("syntax error") => "Syntax error in the RTL",
            _ if missing_module(cx.project(), &evidence.text).is_some() => "Module is missing",
            _ if ["pin", "port"].iter().any(|w| message.contains(w)) => "Port does not match",
            _ if message.contains("module") => "Module is missing",
            _ => "Error in the RTL",
        };
        // The file manager does not leave the workspace.
        let is_inside = !path.starts_with('/') && !path.contains(':');
        let open = is_inside.then(|| fixes::open_file(&path, Some(*line)));
        let summary = match missing_module(cx.project(), &evidence.text) {
            Some(summary) => format!("{summary} It is used in {path} at line {line}."),
            None => format!("The tools could not read {path} at line {line}."),
        };
        FlowDiagnostic {
            line_number: Some(*line),
            ..cx.diagnostic(
                RULE,
                title,
                summary,
                Some(evidence),
                open.into_iter().collect(),
            )
        }
        .in_file(path)
    };
    // Those at the pins of macros have a rule of their own.
    let positions = cx.found.positions.iter();
    let positions =
        positions.filter(|(position, evidence)| cx.undirected_macro(position, evidence).is_none());
    let positions: Vec<_> = positions.map(at_position).collect();
    if !cx.found.positions.is_empty() {
        return positions;
    }

    let top = &cx.project().top_module;
    let (title, summary, evidence, module) = if let Some(evidence) = cx.found.get(Signal::NoModule)
    {
        let mut modules = modules_in(&evidence.text).into_iter();
        let summary = missing_module(cx.project(), &evidence.text).unwrap_or_else(|| {
            "A module or file that the design needs was not found. Check that all sources are part of the project.".into()
        });
        let summary = format!("{summary} The top module is '{top}'.");
        // The one that uses it is the place to look.
        let user = modules.nth(1);
        ("Module is missing", summary, evidence, user)
    } else if let Some(evidence) = cx.found.get(Signal::NoPort) {
        let summary = format!(
            "The top module '{top}' does not have a port that the constraints refer to. Usually that is the clock port in the project settings."
        );
        ("Port is missing", summary, evidence, Some(top.clone()))
    } else {
        return vec![];
    };
    // Any other file would only mislead.
    let source = module.and_then(|module| cx.file_of_module(&module));
    let open = source.as_ref().map(|path| fixes::open_file(path, None));
    let diagnostic = cx.diagnostic(
        RULE,
        title,
        summary,
        Some(evidence),
        open.into_iter().collect(),
    );
    vec![match source {
        Some(path) => diagnostic.in_file(path),
        None => diagnostic,
    }]
}

/// What to do about a module that a message says is missing.
fn missing_module(project: &ProjectManifest, text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let is_missing = [
        "cannot find file containing module",
        "is not part of the design",
        "' not found!",
    ]
    .iter()
    .any(|message| lower.contains(message));
    let module = modules_in(text).into_iter().next().filter(|_| is_missing)?;
    if module == project.top_module {
        return Some(format!(
            "No source file has the top module '{module}'. Check its name in the project settings."
        ));
    }
    Some(match project.macros.iter().any(|m| m.name == module) {
        true => format!(
            "The tools do not know the macro '{module}'. They need an empty module '(* blackbox *) module {module} (…);' among the sources, or a LEF and a Liberty file in the macro library that can be read."
        ),
        false => format!(
            "No source file has the module '{module}'. Add the file that defines it, or register it in the macro library if it is a hard macro such as a memory."
        ),
    })
}

pub(crate) trait InFile {
    fn in_file(self, path: String) -> Self;
}

impl InFile for FlowDiagnostic {
    fn in_file(self, path: String) -> Self {
        Self {
            file_path: Some(path),
            ..self
        }
    }
}

pub(crate) fn congestion(cx: &Context) -> Vec<FlowDiagnostic> {
    // More space for wires does not help then.
    if Signal::MACROS
        .iter()
        .any(|signal| cx.found.get(*signal).is_some())
    {
        return vec![];
    }
    let overfull = cx.found.get(Signal::Overfull);
    let Some(evidence) = cx.found.get(Signal::Congestion).or(overfull) else {
        return vec![];
    };
    // The utilization knows nothing about the space that a macro needs.
    if overfull.is_some()
        && let Some((advice, quick_fixes)) = cx.die_for_macros()
    {
        let diagnostic = cx.diagnostic(
            "routing.congestion",
            "Core area is too small",
            format!(
                "The macros, the cells or the power grid do not fit into the core area. {advice}"
            ),
            Some(evidence),
            quick_fixes,
        );
        return vec![FlowDiagnostic {
            severity: cx.severity(),
            ..diagnostic
        }];
    }
    let (title, summary) = match overfull {
        Some(_) => (
            "Core area is too small",
            "The cells or the power grid do not fit into the core area.",
        ),
        None => (
            "Routing congestion",
            "There are more wires in some places than the metal layers have space for.",
        ),
    };
    let small = cx.workspace.filter(|_| overfull.is_some());
    let small = small.and_then(|workspace| fixes::enlarge_small_core(workspace, cx.project()));
    let (advice, quick_fixes) = match small {
        Some((advice, fix)) => (advice, vec![fix]),
        None => (
            match has_fixed_die(cx.project()) {
                true => "The project has a die of a fixed size, so a larger one is needed for more space. The utilization makes no difference.",
                false => "A lower utilization makes the core area larger.",
            }
            .into(),
            // Too little space for the cells is no reason to spread them.
            fixes::relax_layout(cx.project(), overfull.is_none()),
        ),
    };
    let diagnostic = cx.diagnostic(
        "routing.congestion",
        title,
        format!("{summary} {advice}"),
        Some(evidence),
        quick_fixes,
    );
    vec![FlowDiagnostic {
        severity: cx.severity(),
        ..diagnostic
    }]
}

/// The run that the metrics are from, or the latest one without metrics. None if the history does not have it.
pub(crate) fn run_of(cx: &Context) -> Option<RunRecord> {
    let project = cx.project();
    let runs = load_runs(cx.workspace?.root(), &project.id).ok()?;
    let slacks = |metrics: &RunMetrics| {
        let digital = metrics.digital.as_ref();
        digital.map(|digital| (digital.wns_ns, digital.tns_ns, digital.hold_wns_ns))
    };
    let wanted = cx.request.metrics.as_ref().and_then(slacks);
    let mut runs = runs
        .into_iter()
        .rev()
        .filter(|run| run.backend_id == project.backend_id);
    match wanted {
        Some(wanted) => runs.find(|run| slacks(&run.metrics) == Some(wanted)),
        None => runs.next(),
    }
}

/// Whether the flow got past a step. Until the steps that repair something have run, its violations mean nothing.
fn has_finished(cx: &Context, run: Option<&RunRecord>, node: &str) -> bool {
    const FIRST_NODES: [&str; 4] = ["synth", "floorplan", "place", "cts"];
    let place = |id: &str| FIRST_NODES.iter().position(|node| *node == id);
    let target = run.and_then(|run| run.target_node_id.as_deref());
    match (&cx.request.failed_node_id, target) {
        (Some(failed), _) => place(failed).is_none_or(|failed| Some(failed) > place(node)),
        (None, Some(target)) => place(target).is_none_or(|target| Some(target) >= place(node)),
        (None, None) => true,
    }
}

pub(crate) fn setup(cx: &Context) -> Vec<FlowDiagnostic> {
    let digital = cx.request.metrics.as_ref().and_then(|m| m.digital.as_ref());
    let measured = digital.and_then(|m| m.wns_ns).map(|slack| {
        let text = format!("wns_ns = {slack:.3}");
        let node_id = None;
        (slack, Evidence { text, node_id })
    });
    let printed = cx.found.get(Signal::SetupViolation);
    // Metrics are more reliable, and logs also have the slack of earlier stages.
    let (slack, evidence) = match measured.as_ref().or(cx.found.slack.as_ref()) {
        Some((slack, evidence)) if *slack < 0.0 => (Some(*slack), evidence),
        Some(_) => return vec![],
        None => match printed {
            Some(evidence) => (None, evidence),
            None => return vec![],
        },
    };
    let summary = match slack {
        Some(slack) => format!(
            "The slowest path misses the clock period by {:.3} ns.",
            -slack
        ),
        None => "At least one path is slower than the clock period.".into(),
    };
    let diagnostic = cx.diagnostic(
        "timing.setup_violation",
        "Setup timing is violated",
        format!(
            "{summary} Use a longer clock period, or shorten the path with pipeline registers."
        ),
        Some(evidence),
        fixes::relax_clock(
            cx.project(),
            run_of(cx).and_then(|run| run.config_snapshot).as_ref(),
            slack,
        )
        .into_iter()
        .collect(),
    );
    vec![FlowDiagnostic {
        severity: DiagnosticSeverity::Warning,
        ..diagnostic
    }]
}

/// Paths that are too fast. Unlike slow ones, they fail at any clock frequency.
pub(crate) fn hold(cx: &Context) -> Vec<FlowDiagnostic> {
    let digital = cx.request.metrics.as_ref().and_then(|m| m.digital.as_ref());
    let measured = digital.and_then(|m| m.hold_wns_ns).map(|slack| {
        let text = format!("hold_wns_ns = {slack:.3}");
        let node_id = None;
        (slack, Evidence { text, node_id })
    });
    let (slack, evidence) = match (&measured, cx.found.get(Signal::HoldViolation)) {
        (Some((slack, evidence)), _) if *slack < 0.0 => (Some(*slack), evidence),
        (None, Some(evidence)) => (None, evidence),
        _ => return vec![],
    };
    let run = run_of(cx);
    // The repair starts when the clock has a tree. It reaches all registers at the same time until then.
    let gave_up = cx.found.get(Signal::HoldRepairLimit);
    if gave_up.is_none() && !has_finished(cx, run.as_ref(), "cts") {
        return vec![];
    }
    let summary = match slack {
        Some(slack) => format!(
            "The fastest path changes its register {:.3} ns too early, which then may store the wrong value.",
            -slack
        ),
        None => "At least one path changes its register too early, which then may store the wrong value.".into(),
    };
    let setting = match cx.project().backend_id.as_str() {
        "librelane" => "PL_RESIZER_HOLD_SLACK_MARGIN",
        _ => "HOLD_SLACK_MARGIN",
    };
    let settings = run.and_then(|run| run.config_snapshot);
    let fix = match gave_up {
        Some(_) => None,
        None => fixes::hold_margin(cx.project(), settings.as_ref(), slack),
    };
    let advice = match gave_up {
        Some(_) => format!(
            "The repair has already put as many buffers into short paths as it may, so a larger hold margin ({setting}) would only make it worse. Look for what these paths have to wait for: a large `set_clock_uncertainty -hold`, a clock that reaches a macro much later than the registers, or a margin that is too large."
        ),
        None => format!(
            "Raise the hold margin ({setting}), so that the repair after clock tree synthesis puts more delay into short paths."
        ),
    };
    let diagnostic = cx.diagnostic(
        "timing.hold_violation",
        "Hold timing is violated",
        format!(
            "{summary} A longer clock period does not help, and a chip with this error does not work at any frequency. {advice} If only paths from inputs are concerned, check their `set_input_delay -min`."
        ),
        Some(gave_up.unwrap_or(evidence)),
        fix.into_iter().collect(),
    );
    // LibreLane ends with an error because of them. OpenROAD-flow-scripts only count them.
    let has_stopped = cx.found.get(Signal::HoldViolation);
    let has_stopped = cx.failed()
        && (gave_up.is_some()
            || has_stopped.is_some_and(|e| contains(&e.text, "violations found")));
    vec![FlowDiagnostic {
        severity: match has_stopped {
            true => DiagnosticSeverity::Error,
            false => DiagnosticSeverity::Warning,
        },
        ..diagnostic
    }]
}

/// Pads for analog signals that OpenSTA counts among the pins with slow edges. It assumes a transition of 200 ns at each,
/// because no cell drives them.
fn analog_pads(cx: &Context) -> u64 {
    let project = cx.project();
    // No other PDK has been seen to do that.
    let chip = ChipPorts::of(project, &[]).filter(|_| project.pdk == "ihp-sg13g2");
    let ports = chip.map_or(vec![], |chip| chip.ports);
    ports.iter().filter(|port| port.is_analog).count() as u64
}

/// Edges that take longer, and loads that are larger, than the cell library or the constraints allow.
pub(crate) fn limits(cx: &Context) -> Vec<FlowDiagnostic> {
    let extra = cx.request.metrics.as_ref().map(|metrics| &metrics.extra);
    let count = |key: &str| {
        let groups = ["limit_violations", "signoff"].into_iter();
        let mut groups = groups.filter_map(|group| extra?.get(group));
        groups.find_map(|group| group.get(key)?.as_u64())
    };
    let found = [
        (
            Limit::Transition,
            "max_slew_violations",
            Signal::SlewViolation,
        ),
        (
            Limit::Capacitance,
            "max_cap_violations",
            Signal::CapacitanceViolation,
        ),
    ];
    let analog = |limit: Limit| match limit {
        Limit::Transition => analog_pads(cx),
        Limit::Capacitance => 0,
    };
    let found = found.map(|(limit, key, signal)| match count(key) {
        Some(n) if n <= analog(limit) => None,
        Some(n) => {
            let text = format!("{key} = {n}");
            let node_id = None;
            Some((limit, Some(n - analog(limit)), Evidence { text, node_id }))
        }
        None => Some((limit, None, cx.found.get(signal)?.clone())),
    });
    if found.iter().all(Option::is_none) {
        return vec![];
    }
    let run = run_of(cx);
    // Placement repairs those of the netlist.
    if !has_finished(cx, run.as_ref(), "place") {
        return vec![];
    }
    let settings = run.and_then(|run| run.config_snapshot);
    let is_librelane = cx.project().backend_id == "librelane";
    let explain = |(limit, count, evidence): (Limit, Option<u64>, Evidence)| {
        let (rule, title, what, consequence, setting) = match limit {
            Limit::Transition => (
                "timing.max_slew_violation",
                "Edges are too slow",
                "slower edges than allowed (max_transition)",
                "The delays of cells with such edges are not known well, so the timing report is less reliable, and they need more power.",
                match is_librelane {
                    true => "DESIGN_REPAIR_MAX_SLEW_PCT",
                    false => "SLEW_MARGIN",
                },
            ),
            Limit::Capacitance => (
                "timing.max_capacitance_violation",
                "Loads are too large",
                "a larger load than allowed (max_capacitance)",
                "The delays of overloaded cells are not known well, so the timing report is less reliable, and their edges get slow.",
                match is_librelane {
                    true => "DESIGN_REPAIR_MAX_CAP_PCT",
                    false => "CAP_MARGIN",
                },
            ),
        };
        let who = match count {
            Some(1) => "1 pin has".into(),
            Some(n) => format!("{n} pins have"),
            None => "Some pins have".to_string(),
        };
        let own = cx.own_limit(limit, |_| true);
        let source = own.as_ref().map(|own| {
            format!(
                " The project has a limit of its own, {}, which counts wherever the one of the cell library is larger. Check first that it is not smaller than the design needs.",
                own.describe()
            )
        });
        let mut quick_fixes: Vec<_> = own.iter().map(OwnLimit::open).collect();
        quick_fixes.extend(fixes::limit_margin(cx.project(), settings.as_ref(), limit));
        let diagnostic = cx.diagnostic(
            rule,
            title,
            format!(
                "{who} {what}. {consequence}{} Usual reasons are signals with many loads and long wires between distant blocks. A larger margin ({setting}) makes the repair before routing add more buffers and use larger cells.",
                source.unwrap_or_default()
            ),
            Some(&evidence),
            quick_fixes,
        );
        let diagnostic = FlowDiagnostic {
            severity: DiagnosticSeverity::Warning,
            ..diagnostic
        };
        match own {
            Some(own) => own.locate(diagnostic),
            None => diagnostic,
        }
    };
    found.into_iter().flatten().map(explain).collect()
}

/// The backends say in the metrics if the registers have no clock.
pub(crate) fn unconstrained(cx: &Context) -> Vec<FlowDiagnostic> {
    let metrics = cx.request.metrics.as_ref();
    let warning = metrics.and_then(|m| m.extra.get("clock_warning")?.as_str());
    let Some(warning) = warning else {
        return vec![];
    };
    let diagnostic = cx.diagnostic(
        "timing.unconstrained",
        "Timing was not checked",
        format!(
            "{warning}. Without a clock, no path between registers can fail, so the run says nothing about the speed of the design. Correct the clock port in the project settings or the constraints, and run the flow again."
        ),
        None,
        vec![],
    );
    vec![FlowDiagnostic {
        severity: DiagnosticSeverity::Warning,
        ..diagnostic
    }]
}

/// The macros beside narrow strips of the core, whose cells may have no power.
fn macros_beside_strips(cx: &Context) -> Vec<String> {
    let Some(workspace) = cx.workspace else {
        return vec![];
    };
    let mut project = cx.project().clone();
    place_origins(workspace, &mut project);
    let problems = narrow_channel_problems(workspace, &project).into_iter();
    let mut names: Vec<String> = problems
        .filter_map(|problem| Some(format!("'{}'", problem.instance?)))
        .collect();
    names.dedup();
    names
}

pub(crate) fn drc(cx: &Context) -> Vec<FlowDiagnostic> {
    let digital = cx.request.metrics.as_ref().and_then(|m| m.digital.as_ref());
    let drc = digital.and_then(|m| m.drc_violations);
    let lvs = digital.and_then(|m| m.lvs_errors);
    // Metrics are more reliable.
    let printed = |known: Option<u64>, signal| match known {
        Some(_) => None,
        None => cx.found.get(signal),
    };
    let drc_line = printed(drc, Signal::Drc);
    let lvs_line = printed(lvs, Signal::Lvs);
    let has_drc = drc > Some(0) || drc_line.is_some();
    let has_lvs = lvs > Some(0) || lvs_line.is_some();
    if !has_drc && !has_lvs {
        return vec![];
    }

    let count = |count: Option<u64>, what: &str| match count {
        Some(1) => format!("1 {what}"),
        Some(n) => format!("{n} {what}s"),
        None => format!("{what}s"),
    };
    let mut problems = Vec::new();
    if has_drc {
        problems.push(count(drc, "DRC violation"));
    }
    if has_lvs {
        problems.push(count(lvs, "LVS error"));
    }
    let mut summary = format!("The layout has {}.", problems.join(" and "));
    if has_drc {
        summary += " Their markers are shown in the Layout view. If they are where wires are dense, more space helps.";
        if !cx.project().macros.is_empty() {
            summary += " Those inside of a macro come from the macro and not from the wires around it: Magic does not know the rules that memories are drawn with, so compare them with the DRC of KLayout.";
        }
    }
    if has_lvs {
        summary += " An LVS error means that the layout does not match the netlist, often because of a short, an open wire or a missing power connection. The log lists the nets.";
    }
    let beside_strips = macros_beside_strips(cx);
    if !beside_strips.is_empty() {
        summary += &format!(
            " The floorplan has a strip of less than 20 um beside {}. Cells in such a gap get no power where no strap of the power grid crosses it, and are then reported here. Move the macro up to its neighbor or to the edge of the core, make its halo wide enough to keep cells out, or leave at least 20 um.",
            listed(&beside_strips)
        );
    }
    let measured = [("drc_violations", drc), ("lvs_errors", lvs)]
        .into_iter()
        .filter_map(|(name, count)| Some(format!("{name} = {}", count.filter(|n| *n > 0)?)))
        .collect::<Vec<_>>()
        .join(", ");
    let measured = (!measured.is_empty()).then_some(Evidence {
        text: measured,
        node_id: None,
    });
    let evidence = measured.as_ref().or(drc_line).or(lvs_line);
    let title = match (has_drc, has_lvs) {
        (true, true) => "DRC violations and LVS errors",
        (true, false) => "DRC violations",
        _ => "Layout does not match the netlist",
    };
    let mut quick_fixes = Vec::new();
    if !beside_strips.is_empty() {
        quick_fixes.push(fixes::open_panel(
            "open_floorplan_editor",
            "Open Floorplan Editor",
            "Shows the places of the macros and the space around them.",
            "floorplan",
            None,
        ));
    }
    if has_drc {
        quick_fixes.extend(fixes::relax_layout(cx.project(), true));
    }
    let diagnostic = cx.diagnostic(
        "drc.violations_present",
        title,
        summary,
        evidence,
        quick_fixes,
    );
    vec![FlowDiagnostic {
        severity: cx.severity(),
        ..diagnostic
    }]
}

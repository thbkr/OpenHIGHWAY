//! The rules. Each turns what was found in the log and the metrics into diagnostics.

use openhighway_core::{
    AnalyzeDiagnosticsRequest, DiagnosticSeverity, ExecutionTargetConfig, FlowDiagnostic,
    ProjectManifest, QuickFix,
};

use crate::fixes;
use crate::scan::{Evidence, Found, Position, Signal};

pub(crate) struct Context<'a> {
    pub(crate) request: &'a AnalyzeDiagnosticsRequest,
    pub(crate) found: Found,
}

impl Context<'_> {
    fn project(&self) -> &ProjectManifest {
        &self.request.project
    }

    fn failed(&self) -> bool {
        self.request.failed_node_id.is_some()
    }

    fn diagnostic(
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
    fn severity(&self) -> DiagnosticSeverity {
        match self.failed() {
            true => DiagnosticSeverity::Error,
            false => DiagnosticSeverity::Warning,
        }
    }

    fn source(&self, extensions: &[&str]) -> Option<&str> {
        let mut sources = self.project().source_files.iter();
        let has = |path: &&String| {
            let extension = path.rsplit('.').next().unwrap_or_default();
            extensions.iter().any(|e| e.eq_ignore_ascii_case(extension))
        };
        sources.find(has).map(String::as_str)
    }
}

pub(crate) fn environment(cx: &Context) -> Vec<FlowDiagnostic> {
    const RULE: &str = "env.missing_tool_or_shell";
    let (found, project) = (&cx.found, cx.project());
    let image = fixes::image(project);
    if let Some(evidence) = found.get(Signal::NoDocker) {
        let summary = "The flow is set to run in Docker, but Docker is not installed or not running. Start it (e.g. Docker Desktop) and try again.";
        let check = fixes::command(
            "check_docker",
            "Check Docker",
            "Prints an error as long as Docker is not running.",
            "docker info".into(),
        );
        return vec![cx.diagnostic(
            RULE,
            "Docker is not available",
            summary.into(),
            Some(evidence),
            vec![check],
        )];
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

fn install_pdk(project: &ProjectManifest) -> Option<QuickFix> {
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
fn in_project(project: &ProjectManifest, path: &str) -> String {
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
    const VERILOG: &[&str] = &["v", "sv"];
    let at_position = |(Position { path, line }, evidence): &(Position, Evidence)| {
        let path = in_project(cx.project(), path);
        let message = evidence.text.to_ascii_lowercase();
        let title = match () {
            _ if message.contains("syntax error") => "Syntax error in the RTL",
            _ if ["pin", "port"].iter().any(|w| message.contains(w)) => "Port does not match",
            _ if message.contains("module") => "Module is missing",
            _ => "Error in the RTL",
        };
        // The file manager does not leave the workspace.
        let is_inside = !path.starts_with('/') && !path.contains(':');
        let open = is_inside.then(|| fixes::open_file(&path, Some(*line)));
        FlowDiagnostic {
            line_number: Some(*line),
            ..cx.diagnostic(
                RULE,
                title,
                format!("The tools could not read {path} at line {line}."),
                Some(evidence),
                open.into_iter().collect(),
            )
        }
        .in_file(path)
    };
    let positions: Vec<_> = cx.found.positions.iter().map(at_position).collect();
    if !positions.is_empty() {
        return positions;
    }

    let (title, summary, evidence) = if let Some(evidence) = cx.found.get(Signal::NoModule) {
        let summary = format!(
            "A module or file that the design needs was not found. Check that all sources are part of the project, and that the top module is really called '{}'.",
            cx.project().top_module
        );
        ("Module is missing", summary, evidence)
    } else if let Some(evidence) = cx.found.get(Signal::NoPort) {
        let summary = format!(
            "The top module '{}' does not have a port that the constraints refer to. Usually that is the clock port in the project settings.",
            cx.project().top_module
        );
        ("Port is missing", summary, evidence)
    } else {
        return vec![];
    };
    let source = cx.source(VERILOG).map(String::from);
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

trait InFile {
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

pub(crate) fn spice(cx: &Context) -> Vec<FlowDiagnostic> {
    const RULE: &str = "spice.convergence_or_model";
    let netlist = cx.source(&["spice", "sp", "cir", "ckt", "net", "sch"]);
    let open = || netlist.map(|path| fixes::open_file(path, None));
    let found = &cx.found;
    let convergence = found.get(Signal::Convergence).or_else(|| {
        let maybe = found.get(Signal::MaybeConvergence);
        maybe.filter(|_| cx.failed())
    });
    let mut diagnostics = Vec::new();
    if let Some(evidence) = found.get(Signal::NoModel) {
        let summary = "ngspice did not find a model, subcircuit or library file. Check the names in the netlist, and that 'Load PDK Models' and the PDK are set correctly.";
        let quick_fixes = open().into_iter().chain(install_pdk(cx.project()));
        diagnostics.push(cx.diagnostic(
            RULE,
            "SPICE model is missing",
            summary.into(),
            Some(evidence),
            quick_fixes.collect(),
        ));
    }
    if let Some(evidence) = convergence {
        let summary = "ngspice could not find a solution. Common reasons are floating nodes, missing supplies and steps without a rise time. Looser solver options may help as well.";
        let options = fixes::command(
            "relax_solver",
            "Add solver options to the netlist",
            "A line for the testbench, not for a terminal.",
            ".options method=gear reltol=0.003 gmin=1e-10 itl1=500 itl4=100".into(),
        );
        let quick_fixes = open().into_iter().chain([options]);
        diagnostics.push(cx.diagnostic(
            RULE,
            "Simulation does not converge",
            summary.into(),
            Some(evidence),
            quick_fixes.collect(),
        ));
    }
    if let Some(path) = netlist {
        let diagnostics = diagnostics.into_iter();
        return diagnostics.map(|d| d.in_file(path.into())).collect();
    }
    diagnostics
}

pub(crate) fn congestion(cx: &Context) -> Vec<FlowDiagnostic> {
    let overfull = cx.found.get(Signal::Overfull);
    let Some(evidence) = cx.found.get(Signal::Congestion).or(overfull) else {
        return vec![];
    };
    let (title, summary) = match overfull {
        Some(_) => (
            "The cells do not fit",
            "The core area is too small for the cells and the space that they need.",
        ),
        None => (
            "Routing congestion",
            "There are more wires in some places than the metal layers have space for.",
        ),
    };
    let diagnostic = cx.diagnostic(
        "routing.congestion",
        title,
        format!("{summary} A lower utilization makes the core area larger."),
        Some(evidence),
        // Too little space for the cells is no reason to spread them.
        fixes::relax_layout(cx.project(), overfull.is_none()),
    );
    vec![FlowDiagnostic {
        severity: cx.severity(),
        ..diagnostic
    }]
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
        fixes::relax_clock(cx.project(), slack)
            .into_iter()
            .collect(),
    );
    vec![FlowDiagnostic {
        severity: DiagnosticSeverity::Warning,
        ..diagnostic
    }]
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
    }
    if has_lvs {
        summary += " An LVS error means that the layout does not match the netlist, often because of a short, an open wire or a missing power connection. The log lists the nets.";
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
    let quick_fixes = match has_drc {
        true => fixes::relax_layout(cx.project(), true),
        false => vec![],
    };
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

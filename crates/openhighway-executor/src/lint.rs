//! Checks RTL with the linter of Verilator, or with Icarus Verilog if there is none.

use openhighway_core::{
    CoreError, DiagnosticSeverity, ExecutionTargetConfig, ProjectManifest, Result, RtlLintIssue,
    RtlLintRequest, RtlLintResponse,
};
use openhighway_rtl::{defines_module, packages_first, refuse_filelists};
use openhighway_runtime::{CONTAINER_WORKSPACE, ExecutionRuntime, build_runtime, replace_file};
use openhighway_workspace::{
    Workspace, include_dirs, is_plain_path, is_verilog, is_verilog_header, work_dir,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use crate::install::VERILATOR;
use crate::macro_stubs::{MacroModule, macro_modules};
use crate::script::{self, IMAGES, Script, TOOL_MISSING};

const TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Arguments: the files. `LINT_TOP` is empty if it is unknown, `LINT_INCLUDES` has options without spaces,
/// and `LINT_RULES` is a file with rules for Verilator, if there are any.
/// Warnings must not end the check, since those that are found last matter most.
const LINT: &str = r#"
for file in "$@"; do
  if [ ! -f "$file" ]; then say "missing:$file"; exit 92; fi
done
if has verilator; then
  say tool:verilator
  # Earlier versions do not know delays.
  case $(verilator --version 2>/dev/null) in
    "Verilator "[1-4].*) timing= ;;
    *) timing=--timing ;;
  esac
  verilator --lint-only -Wall -Wno-DECLFILENAME -Wno-fatal $timing $LINT_INCLUDES ${LINT_TOP:+--top-module "$LINT_TOP"} $LINT_RULES "$@"
elif has iverilog; then
  say tool:iverilog
  iverilog -g2012 -grelative-include -tnull -Wall $LINT_INCLUDES ${LINT_TOP:+-s "$LINT_TOP"} "$@"
else
  exit 93
fi
"#;
const FILE_MISSING: i32 = 92;

/// A checked request.
pub(crate) struct Lint {
    project: ProjectManifest,
    workspace_root: PathBuf,
    /// Everything that is needed, including headers.
    files: Vec<String>,
    /// Those to check, in the order of the command.
    sources: Vec<String>,
    /// Content of the files that are in the workspace.
    contents: HashMap<String, String>,
    top: Option<String>,
}

impl Lint {
    /// Reads the files, so it blocks.
    pub(crate) fn new(request: RtlLintRequest, workspace_root: PathBuf) -> Result<Self> {
        let RtlLintRequest { project, files } = request;
        let workspace = Workspace::open(&workspace_root)?;
        // The files of the project itself may be anywhere, e.g. in a PDK.
        for file in &files {
            workspace.relative_path(file)?;
        }
        let given = if files.is_empty() {
            &project.source_files
        } else {
            &files
        };
        // Without the files that they list, the result would say nothing about most of the design.
        refuse_filelists(&workspace, &project, given)?;
        let mut chosen: Vec<String> = Vec::new();
        // Constraints and other files of the flow are of no use here.
        for file in given
            .iter()
            .filter(|f| is_verilog(f) || is_verilog_header(f))
        {
            if !is_plain_path(file) {
                return Err(CoreError::Config(format!(
                    "'{file}' cannot be used: the tools do not support spaces and special characters in paths"
                )));
            }
            if !chosen.contains(file) {
                chosen.push(file.clone());
            }
        }
        if !chosen.iter().any(|f| is_verilog(f)) {
            return Err(CoreError::Config(
                "there are no Verilog or SystemVerilog files to check".into(),
            ));
        }
        let is_remote = matches!(project.target, ExecutionTargetConfig::SshRemote { .. });
        let mut contents = HashMap::new();
        for file in &chosen {
            match std::fs::read(workspace_root.join(file)) {
                Ok(bytes) => {
                    contents.insert(file.clone(), String::from_utf8_lossy(&bytes).into_owned());
                }
                // It may be on the server only.
                Err(_) if is_remote => {}
                Err(_) => return Err(CoreError::NotFound(format!("source file '{file}'"))),
            }
        }
        let texts: Vec<(String, String)> = chosen
            .iter()
            .map(|file| {
                (
                    file.clone(),
                    contents.get(file).cloned().unwrap_or_default(),
                )
            })
            .collect();
        let sources = packages_first(&texts).into_iter();
        // Of a few files, the top module may not be among them.
        let top = Some(project.top_module.trim())
            .filter(|top| contents.values().any(|text| defines_module(text, top)));
        Ok(Self {
            sources: sources.filter(|f| is_verilog(f)).collect(),
            top: top.map(String::from),
            files: chosen,
            contents,
            project,
            workspace_root,
        })
    }

    /// Runs the linter. What it finds is the result. Fails if there is none on the target.
    pub(crate) async fn run(&self, cancel: &CancellationToken) -> Result<RtlLintResponse> {
        let start = Instant::now();
        let mut includes: Vec<String> = Vec::new();
        let files = self.files.iter();
        let parents = files.map(|file| file.rsplit_once('/').map_or(".", |(parent, _)| parent));
        let around = include_dirs(&self.files);
        for dir in parents.chain(around.iter().map(String::as_str)) {
            let option = format!("-I{dir}");
            if !includes.contains(&option) {
                includes.push(option);
            }
        }
        let mut problem = None;
        for target in script::targets(&self.project.target) {
            let runtime = build_runtime(&target, self.workspace_root.clone(), IMAGES);
            let tool_root = script::tool_root(&target);
            let macros = self.macros(&*runtime, tool_root, cancel).await?;
            let script = Script {
                code: LINT,
                args: self.sources.iter().chain(&macros.stubs).cloned().collect(),
                env: [
                    ("LINT_TOP".into(), self.top.clone().unwrap_or_default()),
                    ("LINT_INCLUDES".into(), includes.join(" ")),
                    (
                        "LINT_RULES".into(),
                        macros.rules.clone().unwrap_or_default(),
                    ),
                ]
                .into(),
                timeout: TIMEOUT,
            };
            let finished = async {
                let own = macros.stubs.iter().chain(&macros.rules);
                let files: Vec<String> = self.files.iter().chain(own).cloned().collect();
                runtime.sync_inputs(&files).await?;
                script.run(&*runtime, tool_root, cancel).await
            };
            let finished = match finished.await {
                Ok(finished) if finished.exit_code == TOOL_MISSING => {
                    let advice = VERILATOR.advice(&self.project.target, "Install one of them");
                    problem.get_or_insert(CoreError::Runtime(format!(
                        "Verilator and Icarus Verilog were not found on the execution target. {advice}"
                    )));
                    continue;
                }
                Ok(finished) => finished,
                Err(e @ (CoreError::Cancelled | CoreError::NotFound(_))) => return Err(e),
                Err(e) => {
                    problem.get_or_insert(e);
                    continue;
                }
            };
            if finished.exit_code == FILE_MISSING {
                let file = finished.value("missing").unwrap_or_default();
                return Err(CoreError::NotFound(format!("source file '{file}'")));
            }
            let tool = finished.value("tool").unwrap_or("verilator").to_string();
            let mut issues = if tool == "verilator" {
                parse_verilator(&finished.output)
            } else {
                parse_iverilog(&finished.output)
            };
            // The stubs are not code of the user, and a missing macro is no mistake.
            let found = issues.len();
            issues.retain(|issue| !macros.is_about(issue));
            let is_error = |issue: &&RtlLintIssue| issue.severity == DiagnosticSeverity::Error;
            if finished.exit_code != 0
                && issues.len() == found
                && !issues.iter().any(|i| is_error(&i))
            {
                issues.push(RtlLintIssue {
                    severity: DiagnosticSeverity::Error,
                    code: "TOOL".into(),
                    file_path: None,
                    line: None,
                    column: None,
                    message: format!(
                        "{tool} failed with exit code {}: {}",
                        finished.exit_code,
                        finished.last_line()
                    ),
                    snippet: None,
                });
            }
            self.add_snippets(&mut issues);
            issues.extend(macros.unknown.iter().map(|(name, problem)| {
                let message = format!(
                    "The connections of the macro '{name}' were not checked, because its LEF could not be read: {problem}"
                );
                issue(DiagnosticSeverity::Info, "MACRO", None, &message)
            }));
            issues.sort_by_key(rank);
            let count = |severity| {
                let same = issues.iter().filter(|issue| issue.severity == severity);
                same.count() as u32
            };
            let error_count = count(DiagnosticSeverity::Error);
            let warning_count = count(DiagnosticSeverity::Warning);
            return Ok(RtlLintResponse {
                tool_used: tool,
                duration_ms: start.elapsed().as_millis() as u64,
                passed: error_count == 0,
                error_count,
                warning_count,
                issues,
                raw_output: finished.output,
            });
        }
        Err(problem.unwrap_or(CoreError::Cancelled))
    }

    /// Writes what the linter needs to know of the hard macros that the sources do not define.
    async fn macros(
        &self,
        runtime: &dyn ExecutionRuntime,
        tool_root: &str,
        cancel: &CancellationToken,
    ) -> Result<Macros> {
        let mut macros = Macros::default();
        if self.project.macros.is_empty() {
            return Ok(macros);
        }
        let texts = self.contents.iter();
        let texts: Vec<(String, String)> = texts.map(|(f, t)| (f.clone(), t.clone())).collect();
        let root = &self.workspace_root;
        let modules = macro_modules(&self.project, &texts, root, runtime, tool_root, cancel);
        let dir = format!("{}/lint", work_dir(&self.project.id));
        for (name, module) in modules.await? {
            match module {
                MacroModule::Defined => {}
                MacroModule::Stub(text) => {
                    let path = format!("{dir}/{name}.bb.v");
                    replace_file(root, &path, text.as_bytes())?;
                    macros.stubs.push(path);
                }
                MacroModule::Unknown(problem) => macros.unknown.push((name, problem)),
            }
        }
        if !macros.unknown.is_empty() {
            let mut text = String::from("`verilator_config\n");
            for (name, _) in &macros.unknown {
                text += &format!("lint_off -rule MODMISSING -file \"*\" -match \"*'{name}'*\"\n");
            }
            let path = format!("{dir}/macros.vlt");
            replace_file(root, &path, text.as_bytes())?;
            macros.rules = Some(path);
        }
        Ok(macros)
    }

    /// Icarus Verilog and old versions of Verilator do not show the code.
    fn add_snippets(&self, issues: &mut [RtlLintIssue]) {
        for issue in issues.iter_mut().filter(|issue| issue.snippet.is_none()) {
            let text = issue.file_path.as_ref().and_then(|f| self.contents.get(f));
            let line = issue.line.and_then(|line| line.checked_sub(1));
            if let (Some(text), Some(line)) = (text, line) {
                let code = text.lines().nth(line as usize).map(str::trim);
                issue.snippet = code.filter(|code| !code.is_empty()).map(String::from);
            }
        }
    }
}

/// Files for the hard macros of a project, relative to the workspace.
#[derive(Default)]
struct Macros {
    stubs: Vec<String>,
    /// Makes Verilator accept that the others are missing.
    rules: Option<String>,
    /// Names of the others, and why there is no stub.
    unknown: Vec<(String, String)>,
}

impl Macros {
    fn is_about(&self, issue: &RtlLintIssue) -> bool {
        let is_stub = |path: &String| self.stubs.contains(path);
        let is_missing = issue.code == "MODMISSING" || issue.message.contains("Unknown module");
        let named = |(name, _): &(String, String)| {
            let mut words = issue
                .message
                .split(|c: char| c.is_whitespace() || c == '\'');
            words.any(|word| word == name)
        };
        issue.file_path.as_ref().is_some_and(is_stub)
            || (is_missing && self.unknown.iter().any(named))
    }
}

/// Errors first, then what is most likely a mistake, and matters of style last.
fn rank(issue: &RtlLintIssue) -> usize {
    const LIKELY_MISTAKES: [&str; 5] = ["LATCH", "MULTIDRIVEN", "BLKSEQ", "PINMISSING", "WIDTH"];
    const STYLE: [&str; 9] = [
        "UNUSED",
        "PINCONNECTEMPTY",
        "PINNOCONNECT",
        "TIMESCALE",
        "EOFNEWLINE",
        "GENUNNAMED",
        "VARHIDDEN",
        "IMPORTSTAR",
        "INCABSPATH",
    ];
    if issue.severity == DiagnosticSeverity::Error {
        return 0;
    }
    // Newer versions divide them, such as into WIDTHTRUNC and WIDTHEXPAND.
    let position = |codes: &[&str]| codes.iter().position(|code| issue.code.starts_with(code));
    match (position(&LIKELY_MISTAKES), position(&STYLE)) {
        (Some(i), _) => 1 + i,
        (None, None) => 1 + LIKELY_MISTAKES.len(),
        (None, Some(_)) => 2 + LIKELY_MISTAKES.len(),
    }
}

/// `path:line:column` or `path:line`, as tools print it. The path becomes one of the workspace.
fn location(text: &str) -> Option<(String, u32, Option<u32>)> {
    let (rest, last) = text.rsplit_once(':')?;
    let last: u32 = last.trim().parse().ok()?;
    let (path, line, column) = match rest.rsplit_once(':') {
        Some((path, line)) if line.parse::<u32>().is_ok() => (path, line.parse().ok()?, Some(last)),
        _ => (rest, last, None),
    };
    let path = path.trim();
    let path = path
        .strip_prefix(CONTAINER_WORKSPACE)
        .and_then(|path| path.strip_prefix('/'))
        .unwrap_or(path);
    let path = path.trim_start_matches("./");
    (!path.is_empty()).then(|| (path.to_string(), line, column))
}

/// ```text
/// %Warning-LATCH: rtl/fsm.sv:4:3: Latch inferred for signal 'y'
///     4 |   always_comb begin
///       |   ^~~~~~~~~~~
/// %Error: rtl/bad.sv:2:3: syntax error, unexpected assign, expecting ';'
/// ```
fn parse_verilator(output: &str) -> Vec<RtlLintIssue> {
    let mut issues: Vec<RtlLintIssue> = Vec::new();
    // Whether the lines belong to the last issue.
    let mut is_open = false;
    for line in output.lines() {
        let found = [
            ("%Error", DiagnosticSeverity::Error),
            ("%Warning", DiagnosticSeverity::Warning),
        ];
        let found = found
            .into_iter()
            .find_map(|(prefix, severity)| Some((line.strip_prefix(prefix)?, severity)));
        let Some((rest, severity)) = found else {
            // The first line of code. Others show places that have to do with it.
            if is_open
                && let Some(issue) = issues.last_mut()
                && let Some((number, code)) = line.split_once(" | ")
                && issue.line.is_some()
                && number.trim().parse().ok() == issue.line
            {
                issue.snippet = Some(code.trim().into());
                is_open = false;
            }
            continue;
        };
        is_open = false;
        let Some((code, message)) = rest.split_once(':') else {
            continue;
        };
        let message = message.trim();
        if message.starts_with("Exiting due to") {
            continue;
        }
        let place = message.split_once(": ");
        let place = place.and_then(|(place, message)| Some((location(place)?, message.trim())));
        let (place, message) = match place {
            Some((place, message)) => (Some(place), message),
            None => (None, message),
        };
        let code = match code.trim_start_matches('-') {
            "" if message.contains("syntax error") => "SYNTAX",
            "" => "ERROR",
            code => code,
        };
        issues.push(issue(severity, code, place, message));
        is_open = true;
    }
    issues
}

/// ```text
/// rtl/bad.sv:2: syntax error
/// rtl/undef.sv:2: error: Unknown module type: nothere
/// rtl/fsm.sv:9: warning: Instantiating module sub with dangling input port 3 (c) floating.
/// ```
fn parse_iverilog(output: &str) -> Vec<RtlLintIssue> {
    let mut issues: Vec<RtlLintIssue> = Vec::new();
    for line in output.lines() {
        let Some((place, message)) = line.split_once(": ") else {
            continue;
        };
        let Some(place) = location(place) else {
            continue;
        };
        let message = message.trim();
        let (kind, text) = message.split_once(": ").unwrap_or(("", message));
        let (severity, code, text) = match kind {
            "error" => (DiagnosticSeverity::Error, "ERROR", text),
            // Not supported by Icarus Verilog.
            "sorry" => (DiagnosticSeverity::Error, "UNSUPPORTED", text),
            "warning" if text.contains("dangling input port") => {
                (DiagnosticSeverity::Warning, "PINMISSING", text)
            }
            "warning" if text.contains("timescale") => {
                (DiagnosticSeverity::Warning, "TIMESCALE", text)
            }
            "warning" if text.contains("implicit") => {
                (DiagnosticSeverity::Warning, "IMPLICIT", text)
            }
            "warning" => (DiagnosticSeverity::Warning, "WARNING", text),
            _ if message.starts_with("syntax error") => {
                (DiagnosticSeverity::Error, "SYNTAX", message)
            }
            // More about the line before.
            _ => continue,
        };
        issues.push(issue(severity, code, Some(place), text));
    }
    issues
}

fn issue(
    severity: DiagnosticSeverity,
    code: &str,
    place: Option<(String, u32, Option<u32>)>,
    message: &str,
) -> RtlLintIssue {
    let (file_path, line, column) = match place {
        Some((path, line, column)) => (Some(path), Some(line), column),
        None => (None, None, None),
    };
    RtlLintIssue {
        severity,
        code: code.to_ascii_uppercase(),
        file_path,
        line,
        column,
        message: message.into(),
        snippet: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Printed by Verilator 5.054.
    const VERILATOR: &str = r"%Warning-PINMISSING: rtl/fsm.sv:9:7: Instance has missing pin: 'c'
    9 |   sub u_sub (.a(m[0]), .b());
      |       ^~~~~
                     rtl/fsm.sv:13:56: ... Location of port declaration
   13 | module sub (input logic a, output logic b, input logic c);
      |                                                        ^
                     ... For warning description see https://verilator.org/warn/PINMISSING?v=5.054
%Warning-UNUSEDSIGNAL: rtl/fsm.sv:1:48: Bits of signal are not used: 'a'[7:4]
                                  : ... note: In instance 'fsm'
    1 | module fsm (input logic clk);
      |                                                ^
%Warning-CASEINCOMPLETE: rtl/fsm.sv:6:5: Case values incompletely covered (example pattern 0x3)
%Warning-WIDTHTRUNC: /workspace/rtl/fsm.sv:5:15: Operator ASSIGN expects 4 bits on the Assign RHS, but Assign RHS's VARREF 'a' generates 8 bits.
                                : ... note: In instance 'fsm'
    5 |     if (en) y = a;
      |               ^
%Warning-LATCH: rtl/fsm.sv:4:3: Latch inferred for signal 'y' (not all control paths of combinational always assign a value)
    4 |   always_comb begin
      |   ^~~~~~~~~~~
%Error: rtl/bad.sv:2:3: syntax error, unexpected assign, expecting ';'
    2 |   assign b = a;
      |   ^~~~~~
        ... See the manual at https://verilator.org/verilator_doc.html?v=5.054 for more assistance.
%Error-PINNOTFOUND: rtl/bad.sv:7:3: Pin not found: 'x'
%Error: Cannot find file containing module: 'top'
%Error: Exiting due to 3 error(s)
- V e r i l a t i o n   R e p o r t: Verilator 5.054 2026-11-01 rev v5.054
";

    #[test]
    fn reads_messages_of_verilator() {
        let mut issues = parse_verilator(VERILATOR);
        issues.sort_by_key(rank);
        let codes: Vec<&str> = issues.iter().map(|i| i.code.as_str()).collect();
        assert_eq!(
            codes,
            [
                "SYNTAX",
                "PINNOTFOUND",
                "ERROR",
                "LATCH",
                "PINMISSING",
                "WIDTHTRUNC",
                "CASEINCOMPLETE",
                "UNUSEDSIGNAL"
            ]
        );
        let syntax = &issues[0];
        assert_eq!(syntax.severity, DiagnosticSeverity::Error);
        assert_eq!(syntax.file_path.as_deref(), Some("rtl/bad.sv"));
        assert_eq!((syntax.line, syntax.column), (Some(2), Some(3)));
        assert_eq!(
            syntax.message,
            "syntax error, unexpected assign, expecting ';'"
        );
        assert_eq!(syntax.snippet.as_deref(), Some("assign b = a;"));
        assert_eq!((issues[2].file_path.as_ref(), issues[2].line), (None, None));
        assert_eq!(
            issues[2].message,
            "Cannot find file containing module: 'top'"
        );
        let missing = &issues[4];
        assert_eq!(
            missing.snippet.as_deref(),
            Some("sub u_sub (.a(m[0]), .b());")
        );
        assert_eq!(missing.message, "Instance has missing pin: 'c'");
        assert_eq!(issues[5].file_path.as_deref(), Some("rtl/fsm.sv"));
        assert_eq!(issues[6].snippet, None);
    }

    #[test]
    fn reads_messages_of_icarus_verilog() {
        let output = "rtl/undef.sv:4: warning: macro X undefined (and assumed null) at this point.\n\
            ./rtl/undef.sv:2: error: Unknown module type: nothere\n\
            2 error(s) during elaboration.\n\
            *** These modules were missing:\n        nothere referenced 1 times.\n***\n\
            rtl/bad.sv:2: syntax error\nI give up.\n\
            rtl/fsm.sv:9: warning: Instantiating module sub with dangling input port 3 (c) floating.\n\
            rtl/fsm.sv:9:        : Padding 4 high bits of the port.\n\
            rtl/fsm.sv:12: sorry: assert property is not supported.\n";
        let issues = parse_iverilog(output);
        let found: Vec<(&str, Option<u32>)> =
            issues.iter().map(|i| (i.code.as_str(), i.line)).collect();
        assert_eq!(
            found,
            [
                ("WARNING", Some(4)),
                ("ERROR", Some(2)),
                ("SYNTAX", Some(2)),
                ("PINMISSING", Some(9)),
                ("UNSUPPORTED", Some(12))
            ]
        );
        assert_eq!(issues[1].file_path.as_deref(), Some("rtl/undef.sv"));
        assert_eq!(issues[1].message, "Unknown module type: nothere");
        assert_eq!(issues[1].column, None);
    }
}

//! Explains what went wrong with an ECO: commands that the tools refuse, cells that do not fit anywhere, and
//! changes of the logic, which the equivalence check of ORFS finds in the last stage.

use openhighway_core::{DiagnosticSeverity, FlowDiagnostic, LogLine};

use crate::fixes;
use crate::rules::Context;
use crate::scan::{Evidence, Signal, contains};
use crate::warnings::message;

const SCRIPT_RULE: &str = "eco.script";
const SCRIPT_TITLE: &str = "ECO Tcl script error";

/// What the backends print before and after the commands of an ECO.
const START: &str = "Running the ECO commands";
const END: &str = "Starting from the result of";
const COMMANDS_FAILED: &str = "The ECO commands failed: ";
const NOT_LEGAL: [&str; 2] = [
    "There is no legal place for the cells after the ECO",
    "The ECO leaves cells that overlap",
];
/// The commands of the user, as the backends for ORFS and LibreLane call them.
const SCRIPTS: [&str; 2] = ["eco.tcl", "commands.tcl"];

/// The end of a summary.
const NOTHING_CHANGED: &str = " No stage has started, and the results of the last run are as they were. Correct the commands of the ECO, and resume from the same stage.";

const MAX_COMMAND_CHARS: usize = 100;

/// The log of the last ECO, without that of the stages after it. None if there was none.
fn log_of_eco<'a>(cx: &'a Context) -> Option<&'a [LogLine]> {
    let logs = &cx.request.logs;
    let start = logs.iter().rposition(|line| line.text.starts_with(START))? + 1;
    let after = &logs[start..];
    let end = after.iter().position(|line| line.text.starts_with(END));
    Some(&after[..end.unwrap_or(after.len())])
}

/// Why an ECO stopped a run. No stage has started then, so nothing else in the log matters.
pub(crate) fn failure(cx: &Context) -> Option<FlowDiagnostic> {
    let Some(log) = log_of_eco(cx) else {
        return sourced(cx);
    };
    let find = |text: &str| log.iter().find(|line| line.text.contains(text));
    if let Some(line) = find(COMMANDS_FAILED) {
        let (_, reason) = message(&line.text).split_once(COMMANDS_FAILED)?;
        let (line, reason) = explained(log, line, reason);
        return Some(script_error(cx, reason, place(log), &evidence(line)));
    }
    if let Some(line) = NOT_LEGAL.iter().find_map(|text| find(text)) {
        return Some(not_legal(cx, log, line));
    }
    if let Some(diagnostic) = sourced(cx) {
        return Some(diagnostic);
    }
    // The tools do not get to say anything if a script makes them crash.
    let crash = ["Signal 11 received", "Stack trace:", "Segmentation fault"];
    let line = crash.iter().find_map(|text| find(text))?;
    let summary = format!(
        "OpenROAD crashed while it ran the commands of the ECO. The usual reason is an object that does not exist: 'findInst', 'findNet' and 'findMaster' return NULL for a name that they do not know, and most commands crash with it. Compare what they return with 'NULL' before it is used.{NOTHING_CHANGED}"
    );
    Some(cx.diagnostic(
        SCRIPT_RULE,
        SCRIPT_TITLE,
        summary,
        Some(&evidence(line)),
        vec![fixes::open_config(None)],
    ))
}

/// `Error: eco.tcl, 3 invalid command name "foo"`, which is how OpenROAD itself reports errors of a script.
fn sourced(cx: &Context) -> Option<FlowDiagnostic> {
    let evidence = cx.found.get(Signal::EcoScript)?;
    let (_, rest) = evidence.text.split_once(".tcl, ")?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let line = rest[..digits].parse().ok();
    let place = line.map(|line| Place {
        line,
        command: None,
    });
    Some(script_error(cx, &rest[digits..], place, evidence))
}

fn is_script(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    SCRIPTS.contains(&name)
}

fn script_error(
    cx: &Context,
    reason: &str,
    place: Option<Place>,
    evidence: &Evidence,
) -> FlowDiagnostic {
    let at = match &place {
        Some(Place {
            line,
            command: Some(command),
        }) => format!(" at line {line}, `{command}`"),
        Some(Place { line, .. }) => format!(" at line {line}"),
        None => String::new(),
    };
    let summary = format!(
        "The ECO stopped{at}: {}{}{NOTHING_CHANGED}",
        sentence(reason),
        hint(cx, reason).unwrap_or_default()
    );
    let fixes = vec![fixes::open_config(None)];
    FlowDiagnostic {
        line_number: place.map(|place| place.line),
        ..cx.diagnostic(SCRIPT_RULE, SCRIPT_TITLE, summary, Some(evidence), fixes)
    }
}

fn not_legal(cx: &Context, log: &[LogLine], line: &LogLine) -> FlowDiagnostic {
    let text = message(&line.text);
    let text = text.strip_prefix("[ERROR] ").unwrap_or(text);
    let (line, summary) = match text.split_once(": ") {
        Some((what, reason)) => {
            let (line, reason) = explained(log, line, reason);
            let advice = "Use smaller cells, change fewer of them, or add none where the core is full. A larger core needs a new run from the floorplan, which starts without the ECO.";
            (line, format!("{what}: {} {advice}", sentence(reason)))
        }
        None => (line, sentence(text)),
    };
    cx.diagnostic(
        "eco.placement",
        "ECO leaves cells without a legal place",
        format!("{summary}{NOTHING_CHANGED}"),
        Some(&evidence(line)),
        vec![fixes::open_config(None)],
    )
}

/// Commands that only warn about a name that does not exist, and then do nothing: the run goes on as if there
/// had been no ECO.
pub(crate) fn unknown_names(cx: &Context) -> Vec<FlowDiagnostic> {
    let is_unknown = |line: &&LogLine| {
        let Some((_, text)) = split_code(message(&line.text)) else {
            return false;
        };
        let kinds = ["liberty cell '", "instance '", "net '", "pin '", "port '"];
        text.trim_end_matches('.').ends_with("' not found")
            && kinds.iter().any(|kind| text.starts_with(kind))
    };
    let Some(line) = log_of_eco(cx).and_then(|log| log.iter().find(is_unknown)) else {
        return vec![];
    };
    let (_, reason) = split_code(message(&line.text)).unwrap_or_default();
    let summary = format!(
        "A command of the ECO did nothing: {}{} The other commands were applied, and the run went on with them.",
        sentence(reason),
        hint(cx, reason).unwrap_or_default()
    );
    let (evidence, fixes) = (evidence(line), vec![fixes::open_config(None)]);
    vec![FlowDiagnostic {
        severity: DiagnosticSeverity::Warning,
        ..cx.diagnostic(SCRIPT_RULE, SCRIPT_TITLE, summary, Some(&evidence), fixes)
    }]
}

/// The check at the end of ORFS, which compares the netlist of the layout with that of the synthesis.
pub(crate) fn equivalence(cx: &Context) -> Vec<FlowDiagnostic> {
    let Some(evidence) = cx.found.get(Signal::NotEquivalent) else {
        return vec![];
    };
    let has_eco = log_of_eco(cx).is_some();
    let is_orfs = cx.project().backend_id == "orfs";
    let (title, summary) = if contains(&evidence.text, "repair timing output") {
        // Both netlists have the changes of an ECO then.
        (
            "Equivalence check failed after timing repair",
            "The netlist does something else after the clock tree synthesis has repaired the timing. Neither the design nor an ECO is the reason: ORFS asks to report this to OpenROAD.",
        )
    } else if has_eco {
        (
            "ECO broke logical equivalence",
            "The netlist of the layout does something else than that of the synthesis, because the ECO has changed the logic. An ECO for timing may only resize cells, swap them for others with the same function, and insert buffers. Check the masters and the connections that it changes, and resume from the same stage with the corrected commands.",
        )
    } else {
        (
            "Finish equivalence check failed",
            "The netlist of the layout does something else than that of the synthesis. If an ECO of an earlier run has changed cells, it is the likely reason: run the flow again from the stage of the ECO without it. If there was none, ORFS asks to report this to OpenROAD.",
        )
    };
    let mut summary = summary.to_string();
    let mut fix = fixes::open_config(None);
    if is_orfs {
        summary +=
            " The files '*_lec_check.log' among the logs of ORFS name the cells that differ.";
        if has_eco {
            summary += " If the ECO is meant to change the logic, no layout can pass this check: 'LEC_CHECK' = 0 in the extra make variables turns it off.";
            fix = fixes::open_config(Some("extra_mk_vars"));
        }
    }
    vec![cx.diagnostic("eco.equivalence", title, summary, Some(evidence), vec![fix])]
}

fn evidence(line: &LogLine) -> Evidence {
    Evidence {
        text: message(&line.text).to_string(),
        node_id: line.node_id.clone(),
    }
}

/// OpenROAD puts the reason into a line of its own, and only its code into the error of Tcl.
fn explained<'a>(log: &'a [LogLine], line: &'a LogLine, reason: &'a str) -> (&'a LogLine, &'a str) {
    let reason = reason.trim();
    let explains = |line: &'a LogLine| {
        let (code, text) = split_code(message(&line.text))?;
        (code == reason && !text.is_empty()).then_some((line, text))
    };
    let found = is_code(reason).then(|| log.iter().rev().find_map(explains));
    found.flatten().unwrap_or((line, reason))
}

/// `[ERROR STA-0125] instance 'a' not found.`, or without `ERROR`.
fn split_code(text: &str) -> Option<(&str, &str)> {
    let (code, text) = text.strip_prefix('[')?.split_once(']')?;
    let code = code.rsplit(' ').next()?;
    is_code(code).then_some((code, text.trim()))
}

fn is_code(text: &str) -> bool {
    text.split_once('-').is_some_and(|(tool, number)| {
        !tool.is_empty()
            && tool.bytes().all(|c| c.is_ascii_uppercase())
            && !number.is_empty()
            && number.bytes().all(|c| c.is_ascii_digit())
    })
}

fn sentence(text: &str) -> String {
    format!("{}.", text.trim().trim_end_matches('.'))
}

/// What to do about an error, with a space before it.
fn hint(cx: &Context, reason: &str) -> Option<String> {
    let lower = reason.to_ascii_lowercase();
    let has = |part: &str| lower.contains(part);
    let is_unpaired = ["missing \"", "missing close-", "extra characters after"]
        .iter()
        .any(|start| lower.starts_with(start));
    Some(match () {
        _ if has("invalid command name") && reason.contains("\"NULL\"") => " 'NULL' stands for something that the design or the libraries do not have, so a name that was looked up before is wrong.".into(),
        _ if has("invalid command name") || has("unknown command") => " Neither Tcl nor OpenROAD has such a command.".into(),
        _ if is_unpaired => " Braces, brackets and quotation marks have to come in pairs.".into(),
        _ if !has("not found") && !has("find") => return None,
        _ if has("liberty cell") || has("master") => format!(
            " The libraries of '{}' have no such cell. Check its name, and the drive strength at its end.",
            cx.project().pdk.trim()
        ),
        _ if has("instance") || has("net ") || has("pin ") => " Names change whenever the design is synthesized again. The netlist of the stage that the ECO starts from has the current ones.".into(),
        _ => return None,
    })
}

struct Place {
    line: u32,
    command: Option<String>,
}

/// Where the script of the user stopped, from the trace of Tcl:
///
/// ```text
///     invoked from within
/// "replace_cell _9999_ sky130_fd_sc_hd__nand2_4"
///     ("foreach" body line 3)
///     invoked from within
/// "foreach c {1 2} {
///   …
/// }"
///     (file "…/eco.tcl" line 2)
/// ```
fn place(log: &[LogLine]) -> Option<Place> {
    let text = |index: usize| log[index].text.trim();
    let line_of = |frame: &str| -> Option<u32> {
        let (_, number) = frame.strip_suffix(')')?.rsplit_once("line ")?;
        number.parse().ok()
    };
    let mut frame = (0..log.len()).find(|index| {
        let path = text(*index).strip_prefix("(file \"");
        path.and_then(|rest| rest.split_once('"'))
            .is_some_and(|(path, _)| is_script(path))
    })?;
    let mut line = line_of(text(frame))?;
    loop {
        // The command is between the frame and these words.
        let is_before =
            |index: &usize| ["invoked from within", "while executing"].contains(&text(*index));
        let Some(before) = (0..frame).rev().find(is_before) else {
            return Some(Place {
                line,
                command: None,
            });
        };
        // Bodies start in the line of their command, and count from there.
        let inner = before.checked_sub(1).filter(|index| {
            let frame = text(*index);
            frame.starts_with("(\"") && frame.contains("\" body line ")
        });
        if let Some(inner) = inner
            && let Some(offset) = line_of(text(inner))
        {
            line += offset.saturating_sub(1);
            frame = inner;
            continue;
        }
        let command = (before + 1 < frame).then(|| short(text(before + 1), before + 2 < frame));
        return Some(Place { line, command });
    }
}

/// The first line of a command, without the quotation marks around it.
fn short(line: &str, has_more: bool) -> String {
    let line = line.strip_prefix('"').unwrap_or(line);
    let line = match has_more {
        true => line,
        false => line.strip_suffix('"').unwrap_or(line),
    };
    let mut command: String = line.chars().take(MAX_COMMAND_CHARS).collect();
    if has_more || command.len() < line.len() {
        command = command.trim_end().to_string() + " …";
    }
    command
}

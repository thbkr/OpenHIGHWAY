//! RTL simulation: compiles a testbench with Icarus Verilog or Verilator, runs it, and finds the
//! waveform it wrote.
//!
//! Simulations run in the workspace root, like the flows, so that `$readmemh` finds the same files
//! in both.

use chrono::{DateTime, Utc};
use openhighway_core::{
    CoreError, ExecutionTargetConfig, LogLine, LogSeverity, Result, RtlSimRequest, RtlSimResult,
    RtlSimulator,
};
use openhighway_rtl::lexer::{is_identifier, tokens, without_comments};
use openhighway_rtl::testbench_top;
use openhighway_runtime::{DockerImageFamily, ExecRequest, ExecutionRuntime, build_runtime};
use openhighway_workspace::{
    Workspace, is_plain_path, is_systemverilog, is_verilog, is_verilog_header, work_dir,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// `openroad/orfs` has no simulator.
const IMAGES: &[DockerImageFamily] = &[DockerImageFamily::IicOsicTools];

/// Testbenches without `$finish` never end by themselves.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);
/// Same limit for every file that a simulation writes, in blocks of 512 bytes: 2 GiB.
const MAX_FILE_BLOCKS: u32 = 4 * 1024 * 1024;
/// Output returned per stream. Of longer ones, the middle is left out.
const MAX_OUTPUT_BYTES: usize = 512 * 1024;

/// Marks our lines among whatever containers and login scripts print.
const MARKER: &str = "openhighway-sim:";

/// Exit code of [`RUN`] if the sources could not be compiled.
const COMPILE_FAILED: i32 = 90;
/// Exit code of a shell whose command was stopped by `SIGXFSZ`.
const FILE_TOO_LARGE: i32 = 128 + 25;

/// First argument of all scripts: tool location of the target, which may be empty.
const SETUP: &str = r#"
if [ -n "$1" ]; then PATH="$1:$1/bin:$PATH"; export PATH; fi
shift
"#;

/// Arguments: testbench, and all files including it. Prints what is known about them.
const INSPECT: &str = r#"
testbench=$1; shift
for file in "$@"; do [ -f "$file" ] || echo "openhighway-sim:missing:$file"; done
if command -v iverilog >/dev/null 2>&1 && command -v vvp >/dev/null 2>&1; then echo openhighway-sim:iverilog:; fi
if command -v verilator >/dev/null 2>&1; then echo "openhighway-sim:verilator:$(verilator --version 2>/dev/null | head -n 1)"; fi
if sed 's|//.*||' "$@" 2>/dev/null | grep -q '[$]dumpvars'; then echo openhighway-sim:dumps:; fi
sed 's/^/openhighway-sim:text:/' "$testbench"
"#;

/// Arguments: directory for the results, simulator, format of the waveform, limit for files, top
/// module, plusargs separated by spaces, number of directories to create, those directories, and
/// the options and files for the compiler.
///
/// Verilator before 5.038 ignores assertions unless told otherwise, so that a testbench would pass
/// whatever they say.
const RUN: &str = r#"
dir=$1; simulator=$2; format=$3; limit=$4; top=$5; plusargs=$6; dirs=$7; shift 7
rm -rf -- "${dir:?}/obj" "$dir/simv"
: > "$dir/started"
ulimit -f "$limit" 2>/dev/null
exec >"$dir/stdout.log" 2>"$dir/stderr.log"
while [ "$dirs" -gt 0 ]; do mkdir -p -- "$1"; shift; dirs=$((dirs - 1)); done
case $simulator in
  iverilog)
    iverilog -g2012 -o "$dir/simv" -s "$top" "$@" || exit 90
    if [ "$format" = fst ]; then set -- -fst; else set --; fi
    vvp -n "$dir/simv" "$@" $plusargs ;;
  verilator)
    if [ "$format" = fst ]; then trace=--trace-fst; else trace=--trace; fi
    verilator --binary --timing --assert "$trace" -Wno-fatal -j 0 --top-module "$top" --Mdir "$dir/obj" -o simv "$@" || exit 90
    "$dir/obj/simv" $plusargs ;;
esac
"#;

/// Arguments: directory of the results, and the limit for the output. Prints the output, and the
/// latest waveform written since the start.
const COLLECT: &str = r#"
dir=$1; limit=$2; half=$((limit / 2))
for stream in stdout stderr; do
  file=$dir/$stream.log
  [ -f "$file" ] || continue
  size=$(($(wc -c < "$file")))
  if [ "$size" -gt "$limit" ]; then
    head -c "$half" "$file"; echo
    echo "[... $((size - limit)) bytes left out, see $file ...]"
    tail -c "$half" "$file"
  else
    cat "$file"
  fi | sed "s/^/openhighway-sim:$stream:/"
  echo
done
latest=
while read -r file; do
  if [ -z "$latest" ] || [ "$file" -nt "$latest" ]; then latest=$file; fi
done <<END
$(find . \( -name .git -o -name .openhighway-work -o -name .venv -o -name node_modules -o -name target \) -prune -o -type f \( -name '*.vcd' -o -name '*.fst' \) -newer "$dir/started" -print
find "$dir" -type f \( -name '*.vcd' -o -name '*.fst' \) -newer "$dir/started" -print)
END
if [ -n "$latest" ]; then echo "openhighway-sim:waveform:$latest"; fi
"#;

/// Records all signals of a testbench that does not do so itself.
const DUMP_MODULE: &str = "openhighway_dump";

/// `OPENHIGHWAY_SIM_TIMEOUT` in seconds, for testbenches that take longer than usual.
pub(crate) fn timeout() -> Duration {
    let configured = std::env::var("OPENHIGHWAY_SIM_TIMEOUT").ok();
    let seconds = configured.and_then(|s| s.trim().parse().ok());
    seconds.map_or(DEFAULT_TIMEOUT, Duration::from_secs)
}

/// A checked request.
pub(crate) struct Simulation {
    request: RtlSimRequest,
    workspace_root: PathBuf,
    /// Files to compile, the testbench last.
    sources: Vec<String>,
    /// Everything that is needed, including headers and data files.
    files: Vec<String>,
}

/// Nothing that separates arguments or that a shell replaces.
fn is_plusarg(argument: &str) -> bool {
    argument.len() > 1
        && argument.starts_with('+')
        && !argument
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "$;\\'\"`*?[](){}|&<>!#~^".contains(c))
}

impl Simulation {
    pub(crate) fn new(request: RtlSimRequest, workspace_root: PathBuf) -> Result<Self> {
        let testbench = &request.testbench_file;
        if !is_verilog(testbench) {
            return Err(CoreError::Config(format!(
                "'{testbench}' is not a Verilog or SystemVerilog file"
            )));
        }
        if let Some(top) = request.top_module.as_deref().map(str::trim)
            && !top.is_empty()
            && !is_identifier(top)
        {
            return Err(CoreError::Config(format!("invalid top module '{top}'")));
        }
        if let Some(wrong) = request.plusargs.iter().find(|arg| !is_plusarg(arg)) {
            return Err(CoreError::Config(format!(
                "invalid plusarg '{wrong}': it must start with '+', and have no spaces and special characters"
            )));
        }
        let given = || std::iter::once(testbench).chain(&request.extra_sources);
        // Constraints and other files of the flow are of no use here.
        let design = match &request.source_files_override {
            // Also if there are none, for testbenches that need nothing else.
            Some(files) => files,
            None => &request.project.source_files,
        };
        let design = design
            .iter()
            .filter(|f| is_verilog(f) || is_verilog_header(f));
        let mut files: Vec<String> = Vec::new();
        for file in design.chain(&request.extra_sources) {
            if !is_plain_path(file) || file.is_empty() {
                return Err(CoreError::Config(format!(
                    "'{file}' cannot be used: the tools do not support spaces and special characters in paths"
                )));
            }
            if file != testbench && !files.contains(file) {
                files.push(file.clone());
            }
        }
        if !is_plain_path(testbench) {
            return Err(CoreError::Config(format!("invalid path '{testbench}'")));
        }
        files.push(testbench.clone());

        // The files of the project itself may be anywhere, e.g. in a PDK.
        let workspace = Workspace::open(&workspace_root)?;
        for file in given() {
            match workspace.locate(file) {
                // The project may live on the server only. It is searched there later.
                Err(CoreError::NotFound(_))
                    if matches!(
                        request.project.target,
                        ExecutionTargetConfig::SshRemote { .. }
                    ) => {}
                located => drop(located?),
            }
        }
        Ok(Self {
            sources: files.iter().filter(|f| is_verilog(f)).cloned().collect(),
            files,
            request,
            workspace_root,
        })
    }

    /// Runs the simulation. Everything that goes wrong on the target is part of the result.
    pub(crate) async fn run(
        &self,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<RtlSimResult> {
        let start = Instant::now();
        let mut result = RtlSimResult {
            succeeded: false,
            simulator_used: match self.request.simulator {
                RtlSimulator::Verilator => "verilator",
                _ => "iverilog",
            }
            .into(),
            duration_ms: 0,
            waveform_path: None,
            stdout: String::new(),
            stderr: String::new(),
            error: None,
            cache_hit: false,
            sim_mode_used: self.request.sim_mode,
        };
        match self.attempt(cancel, timeout, &mut result).await {
            Ok(()) => {}
            // Mistakes in the request, as opposed to problems of the target.
            Err(e @ (CoreError::Config(_) | CoreError::NotFound(_) | CoreError::Cancelled)) => {
                return Err(e);
            }
            Err(e) => {
                result.succeeded = false;
                result.error = Some(e.to_string().replace("runtime execution error: ", ""));
            }
        }
        result.duration_ms = start.elapsed().as_millis() as u64;
        Ok(result)
    }

    async fn attempt(
        &self,
        cancel: &CancellationToken,
        timeout: Duration,
        result: &mut RtlSimResult,
    ) -> Result<()> {
        let target = &self.request.project.target;
        let mut runtime = build_runtime(target, self.workspace_root.clone(), IMAGES);
        let mut inspected = self.inspect(&*runtime, cancel).await;
        let usable = |found: &Result<Inspected>| {
            let found = found.as_ref().ok();
            found.is_some_and(|found| self.choose(found).is_some())
        };
        if !usable(&inspected)
            && let ExecutionTargetConfig::Docker { mounts, .. } = target
        {
            // The image of the flow may lack a simulator. Another one that is installed may do.
            let other = ExecutionTargetConfig::Docker {
                image: "auto".into(),
                mounts: mounts.clone(),
            };
            let other = build_runtime(&other, self.workspace_root.clone(), IMAGES);
            let found = self.inspect(&*other, cancel).await;
            if usable(&found) {
                (runtime, inspected) = (other, found);
            }
        }
        let inspected = inspected?;
        if let Some(file) = inspected.missing.first() {
            return Err(CoreError::NotFound(format!("source file '{file}'")));
        }
        let simulator = self.choose(&inspected).ok_or_else(|| {
            let wanted = match self.request.simulator {
                RtlSimulator::Iverilog => "Icarus Verilog was",
                RtlSimulator::Verilator => "Verilator was",
                RtlSimulator::Auto => "Icarus Verilog and Verilator were",
            };
            CoreError::Runtime(format!(
                "{wanted} not found on the execution target. Install it (e.g. `apt install iverilog`), or use the Docker image hpretl/iic-osic-tools."
            ))
        })?;
        result.simulator_used = simulator.into();

        let code = without_comments(&inspected.testbench);
        let top = match self.request.top_module.as_deref().map(str::trim) {
            Some(top) if !top.is_empty() => top.to_string(),
            _ => testbench_top(&code).ok_or_else(|| {
                CoreError::Config(format!(
                    "'{}' has no module to simulate",
                    self.request.testbench_file
                ))
            })?,
        };

        let dir = format!("{}/sim", work_dir(&self.request.project.id));
        let mut options = Vec::new();
        for file in &self.files {
            let parent = file.rsplit_once('/').map_or(".", |(parent, _)| parent);
            let option = format!("-I{parent}");
            if (is_verilog_header(file) || is_verilog(file)) && !options.contains(&option) {
                options.push(option);
            }
        }
        options.extend(self.sources.iter().cloned());
        // Also creates the directory.
        let dump_file = format!("{dir}/{DUMP_MODULE}.v");
        let dump = dump_module(simulator, &top, &format!("{dir}/waves.vcd"));
        runtime.write_text_file(&dump_file, &dump).await?;
        if !inspected.dumps {
            if simulator == "iverilog" {
                options.extend(["-s".into(), DUMP_MODULE.into()]);
            }
            // Last, so that the time scale of the testbench applies to it as well.
            options.push(dump_file);
        }
        let format = if inspected.dumps && writes_fst(&code) {
            "fst"
        } else {
            "vcd"
        };

        let limit = MAX_FILE_BLOCKS.to_string();
        let plusargs = self.request.plusargs.join(" ");
        let dump_dirs = dump_dirs(&code);
        let count = dump_dirs.len().to_string();
        let mut args = vec![
            dir.as_str(),
            simulator,
            format,
            &limit,
            &top,
            &plusargs,
            &count,
        ];
        args.extend(dump_dirs);
        args.extend(options.iter().map(String::as_str));
        let stop = cancel.child_token();
        let run = self.script(&*runtime, RUN, &args, &stop);
        tokio::pin!(run);
        let finished = tokio::select! {
            finished = &mut run => Some(finished?),
            _ = tokio::time::sleep(timeout) => {
                stop.cancel();
                match run.await {
                    // It ended at the last moment.
                    Ok(finished) => Some(finished),
                    Err(CoreError::Cancelled) if !cancel.is_cancelled() => None,
                    Err(e) => return Err(e),
                }
            }
        };

        let args = [dir.as_str(), &MAX_OUTPUT_BYTES.to_string()];
        let (_, lines) = self.script(&*runtime, COLLECT, &args, cancel).await?;
        let (stdout, stderr) = (stream(&lines, "stdout"), stream(&lines, "stderr"));
        (result.stdout, result.stderr) = (stdout, stderr);
        let waveform = marked(&lines, "waveform").next();
        let waveform = waveform.map(|path| path.trim_start_matches("./").to_string());
        if let Some(path) = waveform {
            let local = self.workspace_root.join(&path);
            runtime.fetch_artifact_to_local(&path, &local).await?;
            result.waveform_path = Some(path);
        }

        let problem = match &finished {
            Some((0, _)) => {
                result.succeeded = true;
                return Ok(());
            }
            Some((COMPILE_FAILED, _)) => {
                let messages = result.stderr.lines().chain(result.stdout.lines());
                let is_error = |l: &&str| l.to_ascii_lowercase().contains("error");
                let mut messages = messages.map(str::trim).filter(is_error);
                match messages.next() {
                    Some(message) => format!("the sources cannot be compiled: {message}"),
                    None => "the sources cannot be compiled".into(),
                }
            }
            Some((FILE_TOO_LARGE, _)) => {
                "the simulation was stopped because it wrote more than 2 GiB into a file. Does the testbench call $finish?".into()
            }
            // Containers and login shells that print something else are of no help here.
            Some((code, _)) => format!("the simulation failed with exit code {code}"),
            None => format!(
                "the simulation was stopped after {} seconds. Does the testbench call $finish?",
                timeout.as_secs()
            ),
        };
        Err(CoreError::Runtime(problem))
    }

    fn choose(&self, inspected: &Inspected) -> Option<&'static str> {
        let wanted = match self.request.simulator {
            // Icarus Verilog knows only a part of SystemVerilog.
            RtlSimulator::Auto if self.needs_systemverilog(inspected) => {
                &["verilator", "iverilog"][..]
            }
            // Compiles in an instant, unlike Verilator.
            RtlSimulator::Auto => &["iverilog", "verilator"][..],
            RtlSimulator::Iverilog => &["iverilog"],
            RtlSimulator::Verilator => &["verilator"],
        };
        let mut wanted = wanted.iter().copied();
        wanted.find(|s| inspected.simulators.iter().any(|found| found == s))
    }

    /// Whether Verilator is the better choice. Versions before 5 cannot run testbenches.
    fn needs_systemverilog(&self, inspected: &Inspected) -> bool {
        !inspected.old_verilator
            && (self.files.iter().any(|f| is_systemverilog(f))
                || uses_systemverilog(&without_comments(&inspected.testbench)))
    }

    async fn inspect(
        &self,
        runtime: &dyn ExecutionRuntime,
        cancel: &CancellationToken,
    ) -> Result<Inspected> {
        tokio::select! {
            status = runtime.health_check() => drop(status?),
            _ = cancel.cancelled() => return Err(CoreError::Cancelled),
        }
        runtime.sync_inputs(&self.files).await?;
        let mut args = vec![self.request.testbench_file.as_str()];
        args.extend(self.files.iter().map(String::as_str));
        let (_, lines) = self.script(runtime, INSPECT, &args, cancel).await?;
        let found = |name| marked(&lines, name).next().is_some();
        Ok(Inspected {
            missing: marked(&lines, "missing").map(String::from).collect(),
            simulators: ["iverilog", "verilator"]
                .into_iter()
                .filter(|s| found(s))
                .collect(),
            old_verilator: marked(&lines, "verilator").any(is_old_verilator),
            dumps: found("dumps"),
            testbench: stream(&lines, "text"),
        })
    }

    /// Runs a script after [`SETUP`]. Returns its exit code and what it printed.
    async fn script(
        &self,
        runtime: &dyn ExecutionRuntime,
        script: &str,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<(i32, Vec<String>)> {
        let tool_root = match &self.request.project.target {
            ExecutionTargetConfig::Local { tool_root } => tool_root.as_deref(),
            _ => None,
        };
        let script = format!("{SETUP}{script}");
        let fixed = [
            "-c",
            &script,
            "openhighway-sim",
            tool_root.unwrap_or("").trim(),
        ];
        let request = ExecRequest {
            program: "sh".into(),
            args: fixed.iter().chain(args).map(|a| a.to_string()).collect(),
            cwd: ".".into(),
            env: BTreeMap::new(),
            node_id: None,
            cancel: cancel.clone(),
        };
        let (tx, mut rx) = mpsc::channel::<LogLine>(1024);
        let collect = async {
            let mut lines = Vec::new();
            while let Some(line) = rx.recv().await {
                lines.push(line.text);
            }
            lines
        };
        let (output, lines) = tokio::join!(runtime.exec(request, tx), collect);
        Ok((output?.exit_code, lines))
    }
}

struct Inspected {
    missing: Vec<String>,
    simulators: Vec<&'static str>,
    old_verilator: bool,
    /// Whether the sources record waveforms.
    dumps: bool,
    testbench: String,
}

/// Lines printed for a purpose, without what marks them.
fn marked<'a>(lines: &'a [String], name: &'a str) -> impl Iterator<Item = &'a str> {
    let lines = lines.iter().filter_map(|line| line.strip_prefix(MARKER));
    lines.filter_map(move |line| line.strip_prefix(name)?.strip_prefix(':'))
}

fn stream(lines: &[String], name: &str) -> String {
    let lines: Vec<&str> = marked(lines, name).collect();
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

fn dump_module(simulator: &str, top: &str, path: &str) -> String {
    let (scope, bind) = match simulator {
        // A second top module.
        "iverilog" => (format!("(0, {top})"), String::new()),
        // Only one is possible, so it becomes a part of the testbench.
        _ => (
            String::new(),
            format!("bind {top} {DUMP_MODULE} {DUMP_MODULE}_i();\n"),
        ),
    };
    format!(
        "// Generated by OpenHIGHWAY: records the signals of testbenches without $dumpvars.\n\
         module {DUMP_MODULE};\n  initial begin\n    $dumpfile(\"{path}\");\n    $dumpvars{scope};\n  end\nendmodule\n{bind}"
    )
}

/// Whether the file given to `$dumpfile` is an FST file.
fn writes_fst(code: &str) -> bool {
    let calls = code.split("$dumpfile").skip(1);
    let names = calls.filter_map(|call| call.split('"').nth(1));
    names.into_iter().any(|name| name.ends_with(".fst"))
}

/// Directories of the files given to `$dumpfile`. The simulators do not create them. Paths outside
/// of the workspace are left alone, and so are those that are put together at run time.
fn dump_dirs(code: &str) -> Vec<&str> {
    let mut dirs = Vec::new();
    for call in code.split("$dumpfile").skip(1) {
        let path = call.trim_start().strip_prefix('(').map(str::trim_start);
        let path = path.and_then(|call| call.strip_prefix('"')?.split_once('"'));
        let Some((path, rest)) = path else { continue };
        let Some((dir, _)) = path.rsplit_once('/') else {
            continue;
        };
        if rest.trim_start().starts_with(')')
            && !path.starts_with('/')
            && !path.contains(['\\', ':', '\n'])
            && !dir.split('/').any(|part| part == "..")
            && !dirs.contains(&dir)
        {
            dirs.push(dir);
        }
    }
    dirs
}

/// From e.g. `Verilator 5.020 2024-01-01 rev (Debian 5.020-1)`.
fn is_old_verilator(version: &str) -> bool {
    let number = version.split_whitespace().nth(1);
    let major = number.and_then(|n| n.split('.').next()?.parse().ok());
    major.is_some_and(|major: u32| major < 5)
}

/// Whether a testbench has packages or concurrent assertions, whatever its file is called.
fn uses_systemverilog(code: &str) -> bool {
    let tokens = tokens(code);
    let is_assertion = |pair: &[&str]| pair == ["assert", "property"];
    tokens.iter().any(|t| ["package", "import"].contains(t)) || tokens.windows(2).any(is_assertion)
}

/// What a simulation printed, in the form of the log of a run.
pub(crate) fn log_lines(result: &RtlSimResult, started_at: DateTime<Utc>) -> Vec<LogLine> {
    let error = result.error.as_deref().unwrap_or_default();
    let parts = [
        (LogSeverity::Info, result.simulator_used.as_str()),
        (LogSeverity::Stdout, &result.stdout),
        (LogSeverity::Stderr, &result.stderr),
        (LogSeverity::Error, error),
    ];
    let lines = parts
        .into_iter()
        .flat_map(|(severity, text)| text.lines().map(move |line| (severity, line)));
    let lines = (1..).zip(lines).map(|(seq, (severity, text))| LogLine {
        seq,
        timestamp: started_at,
        node_id: Some("rtl_sim".into()),
        severity,
        text: text.into(),
    });
    lines.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_testbench_module() {
        let top = |code: &str| testbench_top(&without_comments(code));
        let simple = "// module fake;\n`timescale 1ns/1ps\nmodule tb; dut u_dut(); endmodule";
        assert_eq!(top(simple).as_deref(), Some("tb"));
        let several = "module dut(input a); endmodule : dut\n\
            module model #(parameter W = 8) (input [W-1:0] x); endmodule\n\
            /* module other; endmodule */\n\
            module automatic counter_test(); dut d(1'b0); model #(4) m(4'd0); initial $dumpvars(0, counter_test); endmodule";
        assert_eq!(top(several).as_deref(), Some("counter_test"));
        assert_eq!(
            top("module a; endmodule module b_tb; endmodule module c; endmodule").as_deref(),
            Some("b_tb")
        );
        assert_eq!(top("package p; endpackage"), None);
        assert_eq!(top("module"), None);
    }

    #[test]
    fn sources_can_be_replaced_for_a_simulation() {
        let root = std::env::temp_dir().join(format!("openhighway-sim-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for file in ["tb.v", "helper.v"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let files = |sources: Option<&[&str]>| {
            let request = serde_json::json!({
                "project": {
                    "id": "p", "name": "p", "domain": "digital", "pdk": "x", "backend_id": "orfs",
                    "top_module": "a", "source_files": ["stub.v", "a.v", "a.sdc"], "macros": [],
                    "target": {"kind": "local"}, "config": {},
                    "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
                },
                "testbench_file": "tb.v",
                "simulator": "auto",
                "extra_sources": ["helper.v"],
                "source_files_override": sources,
            });
            let request = serde_json::from_value(request).unwrap();
            Simulation::new(request, root.clone()).unwrap().files
        };
        assert_eq!(files(None), ["stub.v", "a.v", "helper.v", "tb.v"]);
        let chosen = ["p_pkg.sv", "a.v", "helper.v", "tb.v", "a.v"];
        assert_eq!(
            files(Some(&chosen)),
            ["p_pkg.sv", "a.v", "helper.v", "tb.v"]
        );
        // The testbench needs nothing else.
        assert_eq!(files(Some(&[])), ["helper.v", "tb.v"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn plusargs_are_plain() {
        for valid in ["+DUMP_VCD", "+N_CYCLES=1000", "+f=a/b-1.hex", "+t=1:2,3%"] {
            assert!(is_plusarg(valid), "{valid}");
        }
        for wrong in [
            "", "+", "DUMP", "-v", " +A", "+A B", "+A\n", "+A;id", "+A=$(id)", "+A=`id`", "+A|id",
            "+A&", "+A>x", "+A=*", "+A='x'", "+A=\"x\"", "+A\\", "+[a]", "+A\0",
        ] {
            assert!(!is_plusarg(wrong), "{wrong}");
        }
    }

    #[test]
    fn finds_directories_of_dumps() {
        let code = without_comments(
            "// $dumpfile(\"no/a.vcd\");\n\
             initial $dumpfile(\"results/xcelium/a.vcd\");\n\
             initial $dumpfile (\n  // where it goes\n  \"my waves/b.vcd\"\n);\n\
             initial $dumpfile(\"results/xcelium/c.fst\");\n\
             initial $dumpfile(\"plain.vcd\");\n\
             initial $dumpfile(\"/tmp/x/d.vcd\");\n\
             initial $dumpfile(\"../x/e.vcd\");\n\
             initial $dumpfile(\"a/../../x/f.vcd\");\n\
             initial $dumpfile({\"x/\", name});\n\
             initial $dumpfile(name); initial $dumpfile(\"unfinished/",
        );
        assert_eq!(dump_dirs(&code), ["results/xcelium", "my waves"]);
    }

    #[test]
    fn recognizes_systemverilog() {
        let uses = |code: &str| uses_systemverilog(&without_comments(code));
        assert!(uses("package p; endpackage"));
        assert!(uses("module tb; import p::*; endmodule"));
        assert!(uses("a: assert\n property (@(posedge clk) a |-> b);"));
        assert!(!uses("module tb; /* import p::*; */ // package\nendmodule"));
        assert!(!uses(
            "initial $display(\"import \\\" package\"); reg imported, property;"
        ));
        assert!(!uses("initial assert (property);"));

        assert!(is_old_verilator("Verilator 4.038 2020-07-11 rev v4.036"));
        assert!(!is_old_verilator("Verilator 5.020 2024-01-01 rev"));
        assert!(!is_old_verilator(""));
    }

    #[test]
    fn recognizes_fst_files() {
        assert!(writes_fst("$dumpfile( \"a/b.fst\" );"));
        assert!(!writes_fst("$dumpfile(\"a.vcd\"); x = \"b.fst\";"));
    }
}

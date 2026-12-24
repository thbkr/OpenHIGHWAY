//! Logs of runs, kept in `logs/` of the workspace: `<run id>.jsonl` for the application, and
//! `<run id>.log` for people.

use cap_std::fs::{File, OpenOptions};
use chrono::Utc;
use openhighway_core::{CoreError, LogLine, LogSeverity, Result};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::Mutex;

use crate::files::{Workspace, failed};

pub const LOGS_DIR: &str = "logs";

/// Lines returned at most. More would make the user interface unusable, and are in the files.
const MAX_LINES: usize = 200_000;

/// Ids become file names. None of ours has other characters.
pub(crate) fn check_run_id(run_id: &str) -> Result<()> {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    if run_id.is_empty()
        || run_id.len() > 200
        || run_id.starts_with('.')
        || !run_id.chars().all(is_plain)
    {
        return Err(CoreError::Config(format!("invalid run id '{run_id}'")));
    }
    Ok(())
}

fn severity(severity: LogSeverity) -> &'static str {
    match severity {
        LogSeverity::Info => "info",
        LogSeverity::Warning => "warning",
        LogSeverity::Error => "error",
        LogSeverity::Stdout => "stdout",
        LogSeverity::Stderr => "stderr",
    }
}

/// The log files of a run in progress.
#[derive(Debug)]
pub struct RunLog {
    /// The one for the application, and the one for people.
    files: Mutex<(File, File)>,
}

impl RunLog {
    /// Creates the files, and the directory if necessary.
    pub fn create(workspace_root: &Path, run_id: &str) -> Result<Self> {
        check_run_id(run_id)?;
        let workspace = Workspace::open(workspace_root)?;
        let dir = workspace.dir.create_dir_all(LOGS_DIR);
        dir.map_err(failed(LOGS_DIR))?;
        let create = |extension: &str| {
            let path = format!("{LOGS_DIR}/{run_id}.{extension}");
            let mut options = OpenOptions::new();
            let file = workspace
                .dir
                .open_with(&path, options.append(true).create(true));
            file.map_err(failed(&path))
        };
        Ok(Self {
            files: Mutex::new((create("jsonl")?, create("log")?)),
        })
    }

    /// Adds lines to both files at once, so that they are there even if the application crashes.
    pub fn append(&self, lines: &[LogLine]) -> Result<()> {
        let (mut records, mut text) = (String::new(), String::new());
        for line in lines {
            records.push_str(&serde_json::to_string(line)?);
            records.push('\n');
            let _ = writeln!(
                text,
                "[{}] [{}] [{}] {}",
                line.timestamp.format("%H:%M:%S"),
                line.node_id.as_deref().unwrap_or("run"),
                severity(line.severity),
                line.text
            );
        }
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        files.0.write_all(records.as_bytes())?;
        Ok(files.1.write_all(text.as_bytes())?)
    }
}

/// The log of a run in the order of its lines, also while it is still running. Empty if there is
/// none, such as for runs of earlier versions.
pub fn load_run_log(workspace_root: &Path, run_id: &str) -> Result<Vec<LogLine>> {
    load(workspace_root, run_id, MAX_LINES)
}

pub(crate) fn load(workspace_root: &Path, run_id: &str, limit: usize) -> Result<Vec<LogLine>> {
    check_run_id(run_id)?;
    let workspace = Workspace::open(workspace_root)?;
    let path = format!("{LOGS_DIR}/{run_id}.jsonl");
    let file = match workspace.dir.open(&path).map_err(failed(&path)) {
        Ok(file) => file,
        Err(CoreError::NotFound(_)) => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    // Reading a pipe or device could block forever.
    if !file.metadata()?.is_file() {
        return Ok(vec![]);
    }
    let mut lines: VecDeque<LogLine> = VecDeque::new();
    let mut left_out = 0u64;
    for record in BufReader::new(file).split(b'\n') {
        // The last one may be incomplete.
        let Ok(line) = serde_json::from_slice(&record?) else {
            continue;
        };
        if lines.len() == limit {
            lines.pop_front();
            left_out += 1;
        }
        lines.push_back(line);
    }
    let mut lines = Vec::from(lines);
    // Nodes that run at the same time write their lines independently of each other.
    lines.sort_by_key(|line| line.seq);
    if left_out > 0 {
        let first = lines.first();
        lines.insert(
            0,
            LogLine {
                seq: first.map_or(0, |line| line.seq.saturating_sub(1)),
                timestamp: first.map_or_else(Utc::now, |line| line.timestamp),
                node_id: None,
                severity: LogSeverity::Info,
                text: format!(
                    "[... {left_out} earlier lines left out, see {LOGS_DIR}/{run_id}.log ...]"
                ),
            },
        );
    }
    Ok(lines)
}

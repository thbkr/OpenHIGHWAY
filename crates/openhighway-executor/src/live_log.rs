//! Shows the output of a simulation, LVS or the like while it runs, and keeps it.

use chrono::Utc;
use openhighway_core::{CoreError, LogLine, LogSeverity, Result};
use openhighway_reports::ngspice::is_consequence;
use openhighway_workspace::RunLog;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::events::EventHub;
use crate::manager::new_id;
use crate::run::blocking;

/// Simulations may print without end. Clients get this much at most, and the log files as well.
const MAX_SHOWN_LINES: u64 = 50_000;
const MAX_SAVED_BYTES: usize = 64 * 1024 * 1024;

/// Output of a stream that is returned. Of a longer one, the middle is left out.
const MAX_OUTPUT_BYTES: usize = 512 * 1024;

/// The log of a simulation or LVS: sent to clients as that of a run, and written to `logs/`.
#[derive(Clone)]
pub(crate) struct LiveLog {
    hub: Arc<EventHub>,
    /// Always the same for a project, so that clients know it in advance.
    run_id: String,
    /// Where lines come from, for the user interface.
    node: &'static str,
    /// It is nice to have, so the work goes on without it.
    file: Option<Arc<RunLog>>,
    file_name: Arc<str>,
    /// In front of every line, to tell tests apart that share a log.
    label: String,
    written: Arc<Mutex<Written>>,
}

/// What a log already contains.
#[derive(Default)]
struct Written {
    seq: u64,
    saved: usize,
}

/// Reads a log to its end, and shows it if there is one for clients. That of every trial would be too much.
/// Returns the last line of a tool that tells about an error.
pub(crate) async fn last_error(
    mut log: mpsc::Receiver<LogLine>,
    mut shown: Option<&mut LiveLog>,
) -> Option<String> {
    let mut error = None;
    while let Some(line) = log.recv().await {
        if let Some(shown) = &mut shown {
            shown.add(vec![(line.severity, line.text.clone())]).await;
        }
        // The last one often only tells that there was another one before.
        let new = error_in(&line).filter(|new| error.is_none() || !is_consequence(new));
        error = new.or(error);
    }
    error
}

/// Like [`last_error`], but also returns the lines themselves, up to a limit.
pub(crate) async fn all_lines(
    mut log: mpsc::Receiver<LogLine>,
    shown: &mut LiveLog,
) -> (Vec<String>, Option<String>) {
    let (mut lines, mut bytes) = (Vec::new(), 0);
    let mut error = None;
    while let Some(line) = log.recv().await {
        shown.add(vec![(line.severity, line.text.clone())]).await;
        error = error_in(&line).or(error);
        bytes += line.text.len();
        if bytes <= MAX_SAVED_BYTES {
            lines.push(line.text);
        }
    }
    (lines, error)
}

fn error_in(line: &LogLine) -> Option<String> {
    let text = line.text.trim();
    let looks_so = || {
        let mut starts = ["[ERROR]", "Error"].iter();
        starts.any(|start| text.starts_with(start))
    };
    let is_error = match line.severity {
        LogSeverity::Error => true,
        // Those that the tool recovers from.
        LogSeverity::Warning => false,
        _ => looks_so(),
    };
    is_error.then(|| text.trim_start_matches("[ERROR]").trim().to_string())
}

/// The lines of a message, such as an error with advice below it. Logs are shown line by line, so all of it would
/// run together otherwise. An empty message is one empty line.
pub(crate) fn separate_lines(text: &str) -> impl Iterator<Item = &str> {
    let is_empty = text.is_empty();
    text.lines().chain(is_empty.then_some(""))
}

/// Backends often only know the exit code of a tool.
pub(crate) fn with_details(error: CoreError, details: Option<String>) -> CoreError {
    match (error, details) {
        // What ngspice prints last is no news.
        (CoreError::Backend { backend, message }, Some(details))
            if !message.contains(&details)
                && !(message.contains(": ") && is_consequence(&details)) =>
        {
            CoreError::Backend {
                backend,
                message: format!("{message}: {details}"),
            }
        }
        (error, _) => error,
    }
}

impl LiveLog {
    /// The log `<node>-<project id>`, with `-` in place of `_` in the name of the node.
    pub(crate) async fn create(
        node: &'static str,
        hub: Arc<EventHub>,
        project_id: &str,
        workspace_root: PathBuf,
    ) -> Self {
        let kind = node.replace('_', "-");
        let file_name = new_id(&kind);
        let name = file_name.clone();
        let file = tokio::task::spawn_blocking(move || RunLog::create(&workspace_root, &name));
        Self {
            hub,
            run_id: format!("{kind}-{project_id}"),
            node,
            file: file.await.ok().and_then(Result::ok).map(Arc::new),
            file_name: file_name.into(),
            label: String::new(),
            written: Arc::default(),
        }
    }

    /// The same log, for someone whose lines all start with `label`.
    pub(crate) fn labelled(&self, label: String) -> Self {
        Self {
            label,
            ..self.clone()
        }
    }

    fn line(&self, written: &mut Written, severity: LogSeverity, text: String) -> LogLine {
        written.seq += 1;
        LogLine {
            seq: written.seq,
            timestamp: Utc::now(),
            node_id: Some(self.node.into()),
            severity,
            text: format!("{}{text}", self.label),
        }
    }

    /// Keeps a result, so that it is there after a restart. The work itself is done, so problems are only
    /// shown.
    pub(crate) async fn keep<T: Clone + Send + 'static>(
        &mut self,
        workspace_root: &Path,
        project_id: &str,
        result: &T,
        save: fn(&Path, &str, &T) -> Result<()>,
    ) {
        let (root, id, result) = (
            workspace_root.into(),
            project_id.to_string(),
            result.clone(),
        );
        let saved = blocking(move || save(PathBuf::as_path(&root), &id, &result));
        if let Err(e) = saved.await {
            let text = format!("The result could not be saved: {e}");
            self.add(vec![(LogSeverity::Warning, text)]).await;
        }
    }

    /// Shows how a job ended. Whatever happens after it was cancelled is the consequence of that.
    pub(crate) async fn finish<T>(
        &mut self,
        cancel: &CancellationToken,
        what: &str,
        result: Result<T>,
        summary: impl Fn(&T) -> (LogSeverity, String),
    ) -> Result<T> {
        let result = match cancel.is_cancelled() {
            true => Err(CoreError::Cancelled),
            false => result,
        };
        let (severity, text) = match &result {
            Ok(result) => summary(result),
            Err(CoreError::Cancelled) => (LogSeverity::Warning, format!("{what} was cancelled")),
            Err(e) => (LogSeverity::Error, e.to_string()),
        };
        self.end(severity, text).await;
        result
    }

    pub(crate) async fn add(&mut self, lines: Vec<(LogSeverity, String)>) {
        if lines.is_empty() {
            return;
        }
        // Until all of it is written, so that lines stay in order.
        let written = Arc::clone(&self.written);
        let mut written = written.lock().await;
        let is_shown = written.seq < MAX_SHOWN_LINES;
        let lines = lines.iter().flat_map(|(severity, text)| {
            let lines = separate_lines(text);
            lines.map(|line| (*severity, line.to_string()))
        });
        let lines: Vec<LogLine> = lines
            .map(|(severity, text)| self.line(&mut written, severity, text))
            .collect();
        if written.saved < MAX_SAVED_BYTES {
            written.saved += lines.iter().map(|line| line.text.len() + 1).sum::<usize>();
            let mut saved = lines.clone();
            if written.saved >= MAX_SAVED_BYTES {
                let note = "[... further output is not saved ...]";
                saved.push(self.line(&mut written, LogSeverity::Info, note.into()));
            }
            self.save(saved).await;
        }
        if is_shown {
            let mut shown = lines;
            if written.seq >= MAX_SHOWN_LINES {
                let file = format!("logs/{}.log", self.file_name);
                let note = format!("[... further output is not shown here, see {file} ...]");
                shown.push(self.line(&mut written, LogSeverity::Info, note));
            }
            self.hub.publish_log(&self.run_id, shown);
        }
    }

    async fn save(&self, lines: Vec<LogLine>) {
        if let Some(file) = self.file.clone() {
            let _ = tokio::task::spawn_blocking(move || file.append(&lines)).await;
        }
    }

    /// How it ended. Clients get it however much there was before.
    pub(crate) async fn end(&mut self, severity: LogSeverity, text: String) {
        let written = Arc::clone(&self.written);
        let mut written = written.lock().await;
        let lines: Vec<LogLine> = separate_lines(&text)
            .map(|line| self.line(&mut written, severity, line.into()))
            .collect();
        self.hub.publish_log(&self.run_id, lines.clone());
        self.save(lines).await;
    }
}

/// The start and the end of what was printed.
#[derive(Default)]
pub(crate) struct Output {
    start: String,
    end: VecDeque<String>,
    end_bytes: usize,
    left_out: usize,
}

impl Output {
    pub(crate) fn add(&mut self, line: &str) {
        const HALF: usize = MAX_OUTPUT_BYTES / 2;
        let size = line.len() + 1;
        if self.end.is_empty() && self.left_out == 0 && self.start.len() + size <= HALF {
            self.start.push_str(line);
            self.start.push('\n');
            return;
        }
        self.end.push_back(line.into());
        self.end_bytes += size;
        while self.end_bytes > HALF {
            let Some(first) = self.end.pop_front() else {
                break;
            };
            self.end_bytes -= first.len() + 1;
            self.left_out += first.len() + 1;
        }
    }

    pub(crate) fn text(&self) -> String {
        let mut text = self.start.clone();
        if self.left_out > 0 {
            text.push_str(&format!("[... {} bytes left out ...]\n", self.left_out));
        }
        for line in &self.end {
            text.push_str(line);
            text.push('\n');
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::AppEvent;

    #[tokio::test]
    async fn advice_below_an_error_gets_lines_of_its_own() {
        let root = std::env::temp_dir().join(format!("openhighway-log-{}", std::process::id()));
        let hub = Arc::new(EventHub::new());
        let mut events = hub.subscribe();
        let mut log = LiveLog::create("lvs", Arc::clone(&hub), "p", root.clone()).await;
        let mut shown = Vec::new();
        let error = "Cannot connect to the Docker daemon\nColima is installed. Start it.\nCommand: colima start";
        log.add(vec![
            (LogSeverity::Info, String::new()),
            (LogSeverity::Error, error.into()),
        ])
        .await;
        log.end(LogSeverity::Error, error.into()).await;
        for _ in 0..2 {
            let Some(AppEvent::LogBatch { lines, .. }) = events.next().await else {
                panic!("not a log");
            };
            shown.extend(lines.into_iter().map(|line| (line.seq, line.text)));
        }
        let _ = std::fs::remove_dir_all(root);
        let lines: Vec<&str> = [""].into_iter().chain(error.lines()).collect();
        let lines: Vec<&str> = lines.into_iter().chain(error.lines()).collect();
        let expected = (1..).zip(lines.into_iter().map(String::from));
        assert_eq!(shown, expected.collect::<Vec<_>>());
    }

    #[test]
    fn long_output_loses_its_middle() {
        let mut output = Output::default();
        assert_eq!(output.text(), "");
        output.add("first");
        output.add("");
        assert_eq!(output.text(), "first\n\n");
        for i in 0..200_000 {
            output.add(&format!("line {i}"));
        }
        let text = output.text();
        assert!(text.len() <= MAX_OUTPUT_BYTES + 100);
        assert!(text.starts_with("first\n\nline 0\nline 1\n"));
        assert!(text.ends_with("\nline 199998\nline 199999\n"));
        assert_eq!(text.matches("bytes left out").count(), 1);
        // Even if it is one line.
        output.add(&"x".repeat(MAX_OUTPUT_BYTES));
        assert!(output.text().len() < MAX_OUTPUT_BYTES);
    }
}

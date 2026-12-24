//! Shows the output of a simulation, LVS or the like while it runs, and keeps it.

use chrono::Utc;
use openhighway_core::{LogLine, LogSeverity};
use openhighway_workspace::RunLog;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use crate::events::EventHub;
use crate::manager::new_id;

/// Simulations may print without end. Clients get this much at most, and the log files as well.
const MAX_SHOWN_LINES: u64 = 50_000;
const MAX_SAVED_BYTES: usize = 64 * 1024 * 1024;

/// Output of a stream that is returned. Of a longer one, the middle is left out.
const MAX_OUTPUT_BYTES: usize = 512 * 1024;

/// The log of a simulation or LVS: sent to clients as that of a run, and written to `logs/`.
pub(crate) struct LiveLog {
    hub: Arc<EventHub>,
    /// Always the same for a project, so that clients know it in advance.
    run_id: String,
    /// Where lines come from, for the user interface.
    node: &'static str,
    /// It is nice to have, so the work goes on without it.
    file: Option<Arc<RunLog>>,
    file_name: String,
    seq: u64,
    saved: usize,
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
            file_name,
            seq: 0,
            saved: 0,
        }
    }

    fn line(&mut self, severity: LogSeverity, text: String) -> LogLine {
        self.seq += 1;
        LogLine {
            seq: self.seq,
            timestamp: Utc::now(),
            node_id: Some(self.node.into()),
            severity,
            text,
        }
    }

    pub(crate) async fn add(&mut self, lines: Vec<(LogSeverity, String)>) {
        let is_shown = self.seq < MAX_SHOWN_LINES;
        let lines: Vec<LogLine> = lines
            .into_iter()
            .map(|(severity, text)| self.line(severity, text))
            .collect();
        if lines.is_empty() {
            return;
        }
        if self.saved < MAX_SAVED_BYTES {
            self.saved += lines.iter().map(|line| line.text.len() + 1).sum::<usize>();
            let mut saved = lines.clone();
            if self.saved >= MAX_SAVED_BYTES {
                let note = "[... further output is not saved ...]";
                saved.push(self.line(LogSeverity::Info, note.into()));
            }
            self.save(saved).await;
        }
        if is_shown {
            let mut shown = lines;
            if self.seq >= MAX_SHOWN_LINES {
                let file = format!("logs/{}.log", self.file_name);
                let note = format!("[... further output is not shown here, see {file} ...]");
                shown.push(self.line(LogSeverity::Info, note));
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
        let line = vec![self.line(severity, text)];
        self.hub.publish_log(&self.run_id, line.clone());
        self.save(line).await;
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

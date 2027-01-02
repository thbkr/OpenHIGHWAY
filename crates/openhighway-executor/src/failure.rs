//! Why a run failed, in a form that fits into a record: the errors of its log.

/// Tools can print an error for every net of a design. What does not fit is in the log of the run.
const MAX_LINES: usize = 50;

/// How [`openhighway_core::CoreError`] starts if a command could not run at all: Docker is stopped, a server cannot
/// be reached, a disk is full. Backends report what a tool itself complains about as an error of the backend.
const INFRASTRUCTURE: [&str; 2] = ["runtime execution error: ", "io error: "];

/// Whether the error of a sweep point or of a trial says that its tools could not run. It says nothing about the
/// settings then, and others would fail in the same way.
pub fn is_infrastructure_error(error: &str) -> bool {
    let is_kind = |text: &str| INFRASTRUCTURE.iter().any(|kind| text.starts_with(kind));
    error.lines().any(|line| {
        // The first line starts with the name of the step.
        let rest = line.split_once(": ").map(|(_, rest)| rest);
        is_kind(line) || rest.is_some_and(is_kind)
    })
}

/// The errors of one step, in the order of its log.
#[derive(Debug, Default)]
pub(crate) struct Errors {
    /// Errors of the flow, or lines that were recognized as errors of a tool.
    lines: Vec<String>,
    /// OpenROAD and others print errors in the middle of their other output. Backends often only know the exit code.
    of_tools: Vec<String>,
    dropped: usize,
}

impl Errors {
    pub(crate) fn add(&mut self, text: &str) {
        self.dropped += add(&mut self.lines, text);
    }

    pub(crate) fn add_of_tool(&mut self, text: &str) {
        self.dropped += add(&mut self.of_tools, text);
    }

    /// All of it. Advice and commands stay on lines of their own. None if there were no errors.
    pub(crate) fn text(&self) -> Option<String> {
        let is_news = |text: &&String| !self.lines.iter().any(|line| line.contains(text.as_str()));
        let of_tools: Vec<&String> = self.of_tools.iter().filter(is_news).collect();
        let lines = self.lines.iter().chain(of_tools.iter().copied());
        let lines: Vec<&str> = lines.map(String::as_str).collect();
        let text = match (self.lines.len(), of_tools.len()) {
            (0, 0) => return None,
            // The exit code, and what it is about.
            (1, 1) => lines.join(": "),
            _ => lines.join("\n"),
        };
        Some(match self.dropped {
            0 => text,
            count => format!("{count} earlier errors are in run.log\n{text}"),
        })
    }
}

/// Adds a line that says something new. Returns how many earlier ones had to go for it.
fn add(lines: &mut Vec<String>, text: &str) -> usize {
    let text = text.trim();
    if text.is_empty() || lines.iter().any(|line| line == text) {
        return 0;
    }
    // The error of a backend often repeats what the tool has said last.
    lines.retain(|line| !text.contains(line.as_str()));
    lines.push(text.into());
    let dropped = lines.len().saturating_sub(MAX_LINES);
    lines.drain(..dropped);
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::CoreError;

    const STOPPED: &str =
        "runtime execution error: Docker is not available: failed to connect to the docker API";
    const START: &str = "Start Docker: Colima is installed, but not running.";
    const COMMAND: &str = "Command: colima start";

    fn text(lines: &[&str], of_tools: &[&str]) -> Option<String> {
        let mut errors = Errors::default();
        lines.iter().for_each(|line| errors.add(line));
        of_tools.iter().for_each(|line| errors.add_of_tool(line));
        errors.text()
    }

    #[test]
    fn all_lines_of_an_error_stay() {
        assert_eq!(text(&[], &[]), None);
        assert_eq!(text(&["", " "], &[]), None);
        let all = [STOPPED, START, COMMAND];
        assert_eq!(text(&all, &[]).unwrap(), all.join("\n"));
        // Every command of a step that needs Docker says so.
        let twice = [all, all].concat();
        assert_eq!(text(&twice, &[]).unwrap(), all.join("\n"));
    }

    #[test]
    fn errors_of_tools_explain_exit_codes() {
        let (exit, tool) = ("make exited with 2", "[ERROR GRT-0119] Too full.");
        let both = format!("{exit}: {tool}");
        assert_eq!(text(&[exit], &[tool]).unwrap(), both);
        assert_eq!(text(&[], &[tool]).unwrap(), tool);
        // The backend has noticed it as well.
        assert_eq!(text(&[&both], &[tool]).unwrap(), both);
        assert_eq!(text(&[tool, &both], &[]).unwrap(), both);
        let other = "[ERROR GRT-0118] Too many.";
        let expected = [exit, tool, other].join("\n");
        assert_eq!(text(&[exit], &[tool, other]).unwrap(), expected);
    }

    #[test]
    fn there_is_a_limit() {
        let lines: Vec<String> = (100..170).map(|i| format!("ERROR: net {i}")).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let text = text(&lines, &[]).unwrap();
        assert!(text.starts_with("20 earlier errors are in run.log\nERROR: net 120\n"));
        assert!(text.ends_with("\nERROR: net 169"));
        assert_eq!(text.lines().count(), MAX_LINES + 1);
    }

    #[test]
    fn errors_of_tools_are_not_those_of_the_infrastructure() {
        let runtime = CoreError::Runtime("Docker is not available".into()).to_string();
        let disk = CoreError::Io(std::io::Error::other("no space left on device")).to_string();
        for error in [&runtime, &disk] {
            assert!(is_infrastructure_error(error), "{error}");
            assert!(is_infrastructure_error(&format!("place: {error}\n{START}")));
            assert!(is_infrastructure_error(&format!("[ERROR X] a\n{error}")));
        }
        let backend = CoreError::Backend {
            backend: "orfs".into(),
            message: "make exited with 2: [ERROR GRT-0119] Too full.".into(),
        };
        let config = CoreError::Config("'core_utilization' = 99 is outside".into());
        for error in [backend.to_string(), config.to_string(), String::new()] {
            assert!(!is_infrastructure_error(&error), "{error}");
            assert!(!is_infrastructure_error(&format!("place: {error}")));
        }
    }
}

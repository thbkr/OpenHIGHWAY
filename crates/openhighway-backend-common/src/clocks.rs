//! Tells whether the timing that a flow reports means anything. If the clock port in the settings does not
//! exist, OpenSTA makes a virtual clock instead: registers then have no paths that could fail, and the
//! results look better than any real ones.

use openhighway_core::{LogSeverity, Result, RunMetrics};
use openhighway_executor::ExecContext;
use serde_json::{Value, json};

/// `RunMetrics::extra` key holding a text about a missing clock. Without a problem, there is none.
pub const CLOCK_WARNING_KEY: &str = "clock_warning";
/// Name for the output of [`find_clock_problems`] among the reports of a run.
pub const CLOCK_PROBLEMS: &str = "openhighway_clocks.txt";

/// Slacks are about 1e30 (or more) if there is no constrained path.
pub const NO_PATH: f64 = 1e29;

/// Lines of the logs and reports that tell about ports and clocks that do not exist, each with its file in
/// front. `files` are patterns for names.
pub async fn find_clock_problems(
    ctx: &ExecContext,
    directory: &str,
    files: &[&str],
) -> Result<String> {
    const PATTERN: &str = "port '[^']*' not found|There (is|are) [0-9]+ unclocked register";
    let mut args = vec!["-rHoE".to_string()];
    args.extend(files.iter().map(|file| format!("--include={file}")));
    args.extend(["-e", PATTERN, "--", directory].map(String::from));
    let (_, mut lines) = ctx.exec_capture("grep", args).await?;
    // Stages and steps are numbered.
    lines.retain(|line| line.starts_with(directory));
    lines.sort();
    lines.dedup();
    Ok(lines.join("\n"))
}

/// Repeats the warning of [`Clocks::check`] in the log of the run.
pub async fn log_clock_warning(ctx: &ExecContext, metrics: &RunMetrics) {
    if let Some(Value::String(text)) = metrics.extra.get(CLOCK_WARNING_KEY) {
        ctx.log(LogSeverity::Warning, text.clone()).await;
    }
}

/// What is known about the clocks of a run.
pub struct Clocks<'a> {
    /// The port in the settings. None if the constraints do not use it.
    pub port: Option<&'a str>,
    /// Output of [`find_clock_problems`].
    pub problems: &'a str,
    /// Whether OpenSTA did not find any path with a constraint.
    pub has_no_paths: bool,
    /// Whether the constraints do not define any clock.
    pub has_no_clocks: bool,
}

impl Clocks<'_> {
    /// Adds a warning if the registers of the design have no clock, and removes the results that would only
    /// be about a virtual one.
    pub fn check(&self, metrics: &mut RunMetrics) {
        let Some(digital) = &mut metrics.digital else {
            return;
        };
        let Some(warning) = self.warning(digital.sequential_count) else {
            return;
        };
        digital.fmax_mhz = None;
        digital.wns_ns = None;
        digital.tns_ns = None;
        digital.hold_wns_ns = None;
        let extra = &mut metrics.extra;
        extra.insert(CLOCK_WARNING_KEY.into(), json!(warning));
    }

    fn warning(&self, registers: Option<u64>) -> Option<String> {
        // A virtual clock is all that other designs need.
        if registers == Some(0) {
            return None;
        }
        let missing = || self.problems.lines().filter_map(missing_port);
        // Those of the last stage count.
        let unclocked = self.problems.lines().rev().find_map(unclocked_pins);
        let has_no_clocks = registers
            .zip(unclocked)
            .is_some_and(|(registers, pins)| pins >= registers);
        let configured = self
            .port
            .filter(|port| missing().any(|missing| missing == *port));
        let reason = if let Some(port) = configured {
            format!("Configured clock port '{port}' was not found")
        } else if !self.has_no_paths && !has_no_clocks {
            return None;
        } else if let Some(port) = missing().next() {
            format!("Port '{port}' in the timing constraints was not found")
        } else if self.has_no_clocks {
            "No clock is defined".into()
        } else if has_no_clocks {
            "No clock reaches the registers".into()
        } else {
            "No path has a timing constraint".into()
        };
        Some(format!("{reason} — timing metrics are unconstrained"))
    }
}

/// `…/1_synth.log:port 'clk' not found`
fn missing_port(line: &str) -> Option<&str> {
    let (_, name) = line.strip_suffix("' not found")?.rsplit_once("port '")?;
    Some(name)
}

/// `…/checks.rpt:There are 8 unclocked register`
fn unclocked_pins(line: &str) -> Option<u64> {
    let (_, count) = line.strip_suffix(" unclocked register")?.rsplit_once(' ')?;
    count.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::DigitalMetrics;

    fn check(clocks: Clocks, registers: Option<u64>) -> RunMetrics {
        let mut metrics = RunMetrics {
            digital: Some(DigitalMetrics {
                sequential_count: registers,
                wns_ns: Some(5.2),
                tns_ns: Some(0.0),
                hold_wns_ns: Some(0.3),
                fmax_mhz: Some(372.9),
                die_area_um2: Some(3478.0),
                ..DigitalMetrics::default()
            }),
            ..RunMetrics::default()
        };
        clocks.check(&mut metrics);
        metrics
    }

    fn warning(clocks: Clocks, registers: Option<u64>) -> Option<String> {
        let metrics = check(clocks, registers);
        let digital = metrics.digital.unwrap();
        let timing = [
            digital.wns_ns,
            digital.tns_ns,
            digital.hold_wns_ns,
            digital.fmax_mhz,
        ];
        assert_eq!(digital.die_area_um2, Some(3478.0));
        let warning = metrics.extra.get(CLOCK_WARNING_KEY)?;
        assert_eq!(timing, [None; 4]);
        Some(warning.as_str().unwrap().to_string())
    }

    const NOTHING: Clocks = Clocks {
        port: Some("clk"),
        problems: "",
        has_no_paths: false,
        has_no_clocks: false,
    };

    #[test]
    fn a_missing_clock_port_is_named() {
        let problems = "logs/1_synth.log:port 'clk' not found\n\
                        logs/2_1_floorplan.log:There are 8 unclocked register";
        let expected =
            "Configured clock port 'clk' was not found — timing metrics are unconstrained";
        for has_no_paths in [true, false] {
            for registers in [Some(8), Some(20), None] {
                let clocks = Clocks {
                    problems,
                    has_no_paths,
                    ..NOTHING
                };
                assert_eq!(warning(clocks, registers).as_deref(), Some(expected));
            }
        }
        // Without registers, the paths between ports have their constraints from a virtual clock.
        let clocks = Clocks {
            problems,
            ..NOTHING
        };
        let metrics = check(clocks, Some(0));
        assert_eq!(metrics.digital.unwrap().fmax_mhz, Some(372.9));
        assert!(metrics.extra.is_empty());
    }

    #[test]
    fn other_causes_only_matter_if_nothing_is_constrained() {
        let other_port = "a.log:port 'ready' not found";
        let some = "12-sta/checks.rpt:There are 8 unclocked register\n\
                    55-sta/checks.rpt:There is 1 unclocked register";
        for (problems, has_no_paths, has_no_clocks, expected) in [
            ("", false, false, None),
            (other_port, false, false, None),
            // Such as those of a clock divider.
            (some, false, false, None),
            (
                other_port,
                true,
                false,
                Some("Port 'ready' in the timing constraints was not found"),
            ),
            ("", true, true, Some("No clock is defined")),
            ("", true, false, Some("No path has a timing constraint")),
            (
                "a.log:There are 8 unclocked register",
                false,
                false,
                Some("No clock reaches the registers"),
            ),
        ] {
            let clocks = Clocks {
                port: Some("clk"),
                problems,
                has_no_paths,
                has_no_clocks,
            };
            let expected =
                expected.map(|reason| format!("{reason} — timing metrics are unconstrained"));
            assert_eq!(warning(clocks, Some(8)), expected, "{problems}");
        }
    }
}

//! Results of a flow that an analysis needs, but that an incomplete run did not leave.

use openhighway_core::CoreError;

/// How OpenROAD and OpenSTA say that they cannot read a file:
/// `cannot read file results/6_final.spef.`, `cannot open 'results/6_final.sdc'`,
/// `[ERROR ORD-0054] odb file results/6_final.odb is invalid: …`
const PROBLEMS: [&str; 6] = [
    "cannot read",
    "cannot open",
    "can't open",
    "is invalid",
    "does not exist",
    "not readable",
];

/// Tells that the result of `stage` was analyzed because a later stage did not leave the file `missing`.
pub fn earlier_result_warning(missing: &str, stage: &str) -> String {
    let what = match stage {
        "synth" => "without the wires and the clock tree",
        _ => "so the parasitics of the wires are only estimated",
    };
    format!(
        "{}. The result of '{stage}' was used instead, {what}. Run the flow again up to its last stage for the final power",
        missing_result(missing)
    )
}

/// Tells that no stage can be analyzed, because the results of one lack the file `missing`.
pub fn incomplete_design(missing: &str) -> CoreError {
    CoreError::Config(format!(
        "{}, and there is no complete result of an earlier stage. Run the flow again before the power analysis",
        missing_result(missing)
    ))
}

/// Says which result of an earlier run is not there, and why.
pub(super) fn missing_result(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (what, are) = match kind(name) {
        Some(known) => known,
        None => ("result", "is"),
    };
    let what = match name.contains("final") {
        true => format!("final {what}"),
        false => what.into(),
    };
    format!(
        "The {what} ({name}) {are} missing or cannot be read, because the previous run or ECO did not complete"
    )
}

/// What a file of a design has, and the verb that goes with it.
fn kind(name: &str) -> Option<(&'static str, &'static str)> {
    let (_, extension) = name.rsplit_once('.')?;
    match extension {
        "spef" => Some(("parasitics", "are")),
        "odb" => Some(("layout", "is")),
        "v" => Some(("netlist", "is")),
        "sdc" => Some(("constraints", "are")),
        _ => None,
    }
}

/// The result of an earlier run that the tools could not read, if they say so.
pub(super) fn unreadable_result(lines: &[String]) -> Option<&str> {
    let is_problem = |line: &&String| PROBLEMS.iter().any(|problem| line.contains(problem));
    let words = lines.iter().filter(is_problem).flat_map(|line| {
        let words = line.split_whitespace();
        // A relative path begins with a dot.
        let words = words.map(|word| word.trim_start_matches(['\'', '"', '`', '(']));
        words.map(|word| word.trim_end_matches(['\'', '"', '`', ')', '.', ',', ':', ';']))
    });
    // Other files, such as the timing models, are not made by a run.
    let mut words = words.filter(|word| word.contains(".openhighway-work/"));
    words.find(|word| kind(word).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_result_is_explained() {
        for (path, start) in [
            (
                "a/6_final.spef",
                "The final parasitics (6_final.spef) are missing",
            ),
            ("5_route.odb", "The layout (5_route.odb) is missing"),
            ("run/blk.nl.v", "The netlist (blk.nl.v) is missing"),
            ("C:\\a\\blk.sdc", "The constraints (blk.sdc) are missing"),
            ("state", "The result (state) is missing"),
        ] {
            let text = missing_result(path);
            assert!(text.starts_with(start), "{text}");
            assert!(text.contains("previous run or ECO did not complete"));
        }
    }

    #[test]
    fn results_that_tools_cannot_read_are_found() {
        for root in ["", "/w/"] {
            find_results(&format!(
                "{root}.openhighway-work/p/results/sky130hd/blk/base"
            ));
        }
    }

    fn find_results(results: &str) {
        let found = |line: String| {
            let lines = ["read_db x".into(), line, "Error: 2".into()];
            unreadable_result(&lines).map(String::from)
        };
        for (line, file) in [
            (
                format!("cannot read file {results}/6_final.spef."),
                "6_final.spef",
            ),
            (
                format!("cannot open '{results}/6_final.sdc'."),
                "6_final.sdc",
            ),
            (
                format!(
                    "[ERROR ORD-0054] odb file {results}/6_final.odb is invalid: ios_base::clear"
                ),
                "6_final.odb",
            ),
            (
                format!("[ERROR ORD-0007] {results}/6_final.odb does not exist."),
                "6_final.odb",
            ),
        ] {
            assert_eq!(found(line), Some(format!("{results}/{file}")));
        }
        for line in [
            "cannot read file /pdk/cells.lib.".into(),
            format!("read_spef {results}/6_final.spef"),
            format!("[ERROR STA-0169] {results}/6_final.sdc line 4, syntax error"),
            format!("cannot open '{results}/lib/merged.lib'."),
        ] {
            assert_eq!(found(line), None);
        }
    }
}

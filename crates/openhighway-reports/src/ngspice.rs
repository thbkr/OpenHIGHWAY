//! Reads what ngspice prints.

use openhighway_rtl::lexer::is_identifier;

/// Printed when a simulation fails. The exit code is not enough: a `.control` section that ends
/// with `quit` hides the failure.
const FATAL: [&str; 4] = [
    "simulation(s) aborted",
    "Simulation interrupted due to error",
    "there aren't any circuits loaded",
    "no circuit loaded",
];

/// Whether a line says that the simulation itself failed.
pub fn is_fatal(line: &str) -> bool {
    FATAL.iter().any(|text| line.contains(text))
}

/// The result of a `.meas` card, or of a `meas` or `print` command, with its name in lower case:
/// `vm  =  8.09e-01 from=  0.0e+00 to=  1.0e-07` -> `("vm", 0.809)`
pub fn measurement(line: &str) -> Option<(String, f64)> {
    let (name, rest) = line.split_once('=')?;
    let name = name.trim().to_ascii_lowercase();
    let mut words = rest.split_whitespace();
    let value: f64 = words.next()?.parse().ok()?;
    // Only details such as `from=`, `at=` or `targ=` may follow, otherwise this is some message.
    let details = words.next().is_none_or(|word| word.contains('='));
    (is_identifier(&name) && details && value.is_finite()).then_some((name, value))
}

/// Name of a measurement that failed, in lower case:
/// `.meas ac ugbw_hz when vdb(out)=0 fall=1 failed!` -> `ugbw_hz`
pub fn failed_measurement(line: &str) -> Option<String> {
    let words: Vec<&str> = line.strip_suffix("failed!")?.split_whitespace().collect();
    let command = words.first()?.trim_start_matches('.').to_ascii_lowercase();
    let name = words.get(2)?.to_ascii_lowercase();
    command.starts_with("meas").then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurements_are_told_from_messages() {
        let measured = |line| measurement(line);
        assert_eq!(
            measured("vm  =  8.09e-01 from=  0.0e+00 to=  1.0e-07"),
            Some(("vm".into(), 0.809))
        );
        assert_eq!(
            measured("T_Settle = 1.5e-08"),
            Some(("t_settle".into(), 1.5e-8))
        );
        for line in [
            "Doing analysis at TEMP = 27.000000 and TNOM = 27",
            "a = b",
            "x = nan",
        ] {
            assert_eq!(measured(line), None, "{line}");
        }
        let failed = failed_measurement(".meas tran Bad find v(out) at=900n failed!");
        assert_eq!(failed.as_deref(), Some("bad"));
        assert_eq!(failed_measurement("the simulation failed!"), None);
        assert!(is_fatal("tran simulation(s) aborted"));
    }
}

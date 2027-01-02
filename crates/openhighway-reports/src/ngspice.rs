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

/// Lines that only tell that something else went wrong before.
const CONSEQUENCES: [&str; 3] = [
    "incomplete or empty netlist",
    "no simulations run",
    "error on line ",
];
/// ngspice prints this for a transistor whose size no model covers. The line before has the transistor.
pub const NO_MODEL_FITS: &str = "could not find a valid modelname";

/// Whether a line is an error that does not tell what the problem is.
pub fn is_consequence(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    CONSEQUENCES.iter().any(|text| line.contains(text)) || is_fatal(&line)
}

/// Whether an error is about a voltage that ngspice has only tried, such as `Error: -0.017592 out of range for sqrt`.
/// It goes on with others then.
fn is_only_a_step(lower: &str) -> bool {
    lower.starts_with("error:") && lower.contains(" out of range for ")
}

/// Why a simulation has failed: the first error that is not only a consequence of another one.
pub fn root_cause(log: &str) -> Option<String> {
    // Better than nothing.
    let mut step = None;
    let lines = log.lines().map(str::trim).filter(|line| !line.is_empty());
    // What an error is about, which ngspice prints before the error itself.
    let (mut previous, mut statement) = ("", None);
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if is_only_a_step(&lower) {
            step.get_or_insert(line["error:".len()..].trim());
            continue;
        }
        if lower.starts_with(NO_MODEL_FITS) {
            let fits = statement.and_then(no_model_fits);
            return Some(fits.unwrap_or_else(|| line.into()));
        }
        // `Error on line 12 or its substitute:`, followed by the line and what is wrong with it. That may start
        // like any other message.
        if previous.starts_with("error on line ") {
            statement = Some(line);
        } else if let Some(statement) = statement.take()
            && !is_consequence(line)
        {
            let statement: String = statement.chars().take(80).collect();
            return Some(format!("{line} ({})", statement.trim_end()));
        } else if lower.starts_with("error")
            && !is_consequence(line)
            && !lower.starts_with("error: measure")
        {
            let text = line["error".len()..].trim_start_matches(':').trim();
            return Some(if text.is_empty() { line } else { text }.into());
        }
        previous = if lower.starts_with("error on line ") {
            "error on line "
        } else {
            ""
        };
    }
    step.map(String::from)
}

/// Tells which size of a transistor the models do not cover:
/// `m.x1.xm1.mnfet d g s b nfet__model l=    1.5e-01     w=    3.0e-01     nf=    1.0e+00`
fn no_model_fits(statement: &str) -> Option<String> {
    let device = statement.split_whitespace().next()?;
    let (head, _) = statement.split_once('=')?;
    // The last word is the name of the first parameter.
    let model = head.split_whitespace().rev().nth(1)?;
    let model = model.strip_suffix("__model").unwrap_or(model);
    let words: Vec<&str> = statement.split(['=', ' ', '\t']).collect();
    let words: Vec<&str> = words.into_iter().filter(|word| !word.is_empty()).collect();
    let value = |name: &str| {
        let at = words
            .iter()
            .position(|word| word.eq_ignore_ascii_case(name))?;
        let text = words.get(at + 1)?;
        // Plain numbers are easier to compare to the schematic.
        let number = text.parse::<f64>().ok().map(|number| number.to_string());
        Some(number.unwrap_or_else(|| text.to_string()))
    };
    let size = match (value("w"), value("l")) {
        (Some(w), Some(l)) => format!(" for W={w} and L={l}"),
        _ => String::new(),
    };
    Some(format!(
        "{NO_MODEL_FITS}: the loaded models have no '{model}'{size}, which {device} needs"
    ))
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

    #[test]
    fn the_cause_of_a_failure_is_not_its_consequence() {
        // Printed by ngspice 47 for sky130A.
        let log = "option SCALE: Scale is set to 1e-06 for instance and model parameters\n\
            Error on line 329895 or its substitute:\n  \
              m.x1.xm1.msky130_fd_pr__nfet_01v8 out in 0 0 sky130_fd_pr__nfet_01v8__model l=    1.500000000000000e-01     w=    3.000000000000000e-01     nf=    1.000000000000000e+00\n\
            could not find a valid modelname\n    Simulation interrupted due to error!\n\n\
            Error: incomplete or empty netlist\n       or no \".plot\", \".print\", or \".fourier\" lines in batch mode;\n\
            no simulations run!\n";
        assert_eq!(
            root_cause(log).as_deref(),
            Some(
                "could not find a valid modelname: the loaded models have no 'sky130_fd_pr__nfet_01v8' for W=0.3 and L=0.15, which m.x1.xm1.msky130_fd_pr__nfet_01v8 needs"
            )
        );
        let cause = |log: &str| root_cause(log);
        assert_eq!(
            cause("Error on line 3 or its substitute:\n  r1 a b\nunknown parameter (b)\n")
                .as_deref(),
            Some("unknown parameter (b) (r1 a b)")
        );
        assert_eq!(
            cause("Error: unknown subckt: x1 a b ota\nError: there aren't any circuits loaded.")
                .as_deref(),
            Some("unknown subckt: x1 a b ota")
        );
        assert_eq!(
            cause("could not find a valid modelname").as_deref(),
            Some("could not find a valid modelname")
        );
        // Nothing but consequences, and measurements that are missing in any case.
        for log in [
            "Error: incomplete or empty netlist\nno simulations run!",
            "Error: measure  t  find(AT) : out of interval\nrun simulation(s) aborted",
            "Warning: something",
        ] {
            assert_eq!(cause(log), None, "{log}");
        }
        // ngspice tried a voltage that does not work, and went on.
        let step = "Error: -0.017592 out of range for sqrt\n    in line be1\n";
        let other = format!("{step}Error: unknown subckt: x1 a b ota\n");
        assert_eq!(cause(&other).unwrap(), "unknown subckt: x1 a b ota");
        assert_eq!(cause(step).unwrap(), "-0.017592 out of range for sqrt");
        assert!(is_consequence("Error: incomplete or empty netlist"));
        assert!(!is_consequence("Error: unknown subckt: x1 a b ota"));
    }
}

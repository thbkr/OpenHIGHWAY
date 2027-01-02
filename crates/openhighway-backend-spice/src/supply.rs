//! Finds supplies that stay the same in all corners, so that the results of a corner are not what its name
//! says.

use openhighway_executor::spice::statements;

use crate::config::Corner;
use crate::netlist::{GROUND, VDD, amplifier_node, has_supply, unquoted, uses_supply};

/// Starts the line of a testbench that has the supply for the simulations.
const COMMENT: &str = "* fixed supply: ";
const UNKNOWN: &str = "unknown";

/// The supply of a circuit that does not depend on the corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FixedSupply {
    /// None if it is not clear which source it is, or what its value is.
    volts: Option<f64>,
}

/// A number with an optional scale and unit: `1800m`, `1.8V`, `3meg`.
fn number(text: &str) -> Option<f64> {
    let is_part = |c: char| c.is_ascii_digit() || "+-.".contains(c);
    let end = text.find(|c| !is_part(c)).unwrap_or(text.len());
    let (mut digits, mut unit) = text.split_at(end);
    // `1.8e0`
    if let Some(rest) = unit.strip_prefix('e')
        && let exponent = rest.trim_start_matches(['+', '-'])
        && let count = exponent.chars().take_while(char::is_ascii_digit).count()
        && count > 0
    {
        let end = text.len() - exponent.len() + count;
        (digits, unit) = text.split_at(end);
    }
    let scale = match unit {
        unit if unit.starts_with("meg") => 1e6,
        unit => match unit.chars().next() {
            None | Some('v') => 1.0,
            Some('k') => 1e3,
            Some('m') => 1e-3,
            Some('u') => 1e-6,
            _ => return None,
        },
    };
    Some(digits.parse::<f64>().ok()? * scale)
}

/// Value of a parameter that is a plain number.
fn parameter(netlists: &[&str], name: &str) -> Option<f64> {
    let all = netlists.iter().flat_map(|netlist| statements(netlist));
    let mut values = all.filter_map(|statement| {
        let line = statement.text.to_ascii_lowercase();
        let assignments = line.strip_prefix(".param")?.replace('=', " = ");
        let words: Vec<&str> = assignments.split_whitespace().collect();
        let mut triples = words.windows(3);
        let value = triples.find(|w| w[0] == name && w[1] == "=")?[2];
        number(value)
    });
    // The last definition wins.
    values.next_back()
}

/// Voltage of a source with a constant value: `vdd vdd 0 dc 1.8 ac 0`
fn constant(netlists: &[&str], value: &str) -> Option<f64> {
    let value = value.replace(['=', '('], " ");
    let mut words = value.split_whitespace().filter(|word| *word != "dc");
    let first = words.next()?;
    let name = unquoted(first.trim_matches(['{', '}']));
    number(first).or_else(|| parameter(netlists, name))
}

impl FixedSupply {
    /// None if the circuit has no supply, or if it uses the one of the corner.
    pub(crate) fn find(netlists: &[&str], nominal_v: f64) -> Option<Self> {
        let has = |what: fn(&str) -> bool| netlists.iter().any(|netlist| what(netlist));
        if !has(has_supply) || has(uses_supply) {
            return None;
        }
        // Sources from a node to the ground, and what the node is by its name.
        let mut sources: Vec<(Option<&'static str>, Option<f64>)> = Vec::new();
        for statement in netlists.iter().flat_map(|netlist| statements(netlist)) {
            let line = statement.text.to_ascii_lowercase();
            let mut words = line.split_whitespace();
            let (Some(name), Some(node), Some(ground)) = (words.next(), words.next(), words.next())
            else {
                continue;
            };
            if name.starts_with('v') && amplifier_node(ground) == Some(GROUND) {
                let value = words.collect::<Vec<_>>().join(" ");
                let purpose = amplifier_node(node).or(amplifier_node(name));
                sources.push((purpose, constant(netlists, &value)));
            }
        }
        let of = |purpose: &str| {
            let mut found = sources.iter().filter(|(p, _)| *p == Some(purpose));
            found.next().map(|(_, volts)| *volts)
        };
        let volts = match (of(VDD), of(GROUND)) {
            (Some(high), None) => high,
            // A supply around the ground
            (Some(high), Some(low)) => high.zip(low).map(|(high, low)| high - low),
            // It does not tell its purpose, but its voltage does.
            (None, _) => {
                let mut values = sources.iter().filter_map(|(_, volts)| *volts);
                values.find(|volts| is_same(*volts, nominal_v))
            }
        };
        let volts = volts.map(|volts| (volts * 1e6).round() / 1e6);
        Some(Self { volts })
    }

    /// The warning for a corner that is simulated with another supply than it should have.
    pub(crate) fn warning(self, corner: &Corner, nominal_v: f64) -> Option<String> {
        let is_right = is_same(self.volts.unwrap_or(nominal_v), corner.voltage_v);
        let value = self.volts.map(|v| format!("{v}V ")).unwrap_or_default();
        (!is_right).then(|| {
            format!(
                "Fixed {value}supply ignored corner VDD ({}V)",
                corner.voltage_v
            )
        })
    }

    /// The warning for all corners. None if all of them have the supply that they should have.
    pub(crate) fn summary(self, corners: &[Corner], nominal_v: f64) -> Option<String> {
        let is_wrong = |corner: &Corner| self.warning(corner, nominal_v).is_some();
        if !corners.iter().any(is_wrong) {
            return None;
        }
        let mut supplies: Vec<f64> = corners.iter().map(|corner| corner.voltage_v).collect();
        supplies.sort_by(f64::total_cmp);
        supplies.dedup();
        let supplies: Vec<String> = supplies.iter().map(|v| format!("{v} V")).collect();
        let supplies = match &supplies[..] {
            [only] => format!("a supply of {only}"),
            all => format!("different supplies ({})", all.join(", ")),
        };
        let fixed = self.volts.map(|v| format!(" of {v} V")).unwrap_or_default();
        Some(format!(
            "The corners have {supplies}, but the netlist does not use the parameter VDD, so that the circuit has the same supply{fixed} in all of them. Give its supply source the value {{VDD}}."
        ))
    }

    /// A line for the testbench.
    pub(crate) fn comment(self) -> String {
        let volts = self.volts.map_or(UNKNOWN.into(), |v| v.to_string());
        format!("{COMMENT}{volts}\n")
    }

    /// Finds the line in a testbench.
    pub(crate) fn of_testbench(testbench: &str) -> Option<Self> {
        let mut lines = testbench.lines();
        let volts = lines.find_map(|line| line.strip_prefix(COMMENT))?;
        Some(Self {
            volts: volts.trim().parse().ok(),
        })
    }
}

fn is_same(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volts(netlist: &str) -> Option<Option<f64>> {
        FixedSupply::find(&[netlist], 1.8).map(|supply| supply.volts)
    }

    #[test]
    fn the_voltage_of_a_fixed_supply_is_found() {
        for netlist in [
            "Vdd vdd 0 1.8",
            "Vdd vdd vss dc 1.8 ac 0",
            "Vdd vdd 0 dc=1800m",
            "VVDD VDD GND 1.8V",
            "V1 VP 0 1.8\nV2 cm 0 0.9",
            ".param vsup = 1.8 l=1\nVsup avdd 0 {vsup}",
            ".param vsup=1\n.param vsup=1.8e0\nVsup avdd 0 'vsup'",
            "Vdd vdd 0 0.9\nVss vss 0 -0.9",
        ] {
            assert_eq!(volts(netlist), Some(Some(1.8)), "{netlist}");
        }
        assert_eq!(volts("V1 VDD 0 3.3\nVcm cm 0 1.8"), Some(Some(3.3)));
        // There is one, but which it is or what it has is not clear.
        for netlist in [
            "V1 a 0 1.2\nV2 b 0 3.3",
            "Vdd vdd 0 pwl(0 0 1u 1.8)",
            "Vdd vdd 0 {other*2}",
        ] {
            assert_eq!(volts(netlist), Some(None), "{netlist}");
        }
        for netlist in ["Vdd vdd 0 {VDD}", "Vin in 0 dc 0 ac 1", "R1 a 0 1k"] {
            assert_eq!(volts(netlist), None, "{netlist}");
        }
    }

    #[test]
    fn only_corners_with_another_supply_get_a_warning() {
        let corner = |volts: f64| Corner {
            name: "tt_25c".into(),
            process: "tt".into(),
            voltage_v: volts,
            temperature_c: 25.0,
        };
        let fixed = FixedSupply { volts: Some(1.8) };
        assert_eq!(fixed.warning(&corner(1.8), 1.8), None);
        assert_eq!(
            fixed.warning(&corner(1.62), 1.8).unwrap(),
            "Fixed 1.8V supply ignored corner VDD (1.62V)"
        );
        let unknown = FixedSupply { volts: None };
        assert_eq!(unknown.warning(&corner(3.3), 3.3), None);
        assert_eq!(
            unknown.warning(&corner(1.98), 1.8).unwrap(),
            "Fixed supply ignored corner VDD (1.98V)"
        );
        assert_eq!(fixed.summary(&[corner(1.8), corner(1.8)], 1.8), None);
        let summary = fixed.summary(&[corner(3.3)], 3.3).unwrap();
        assert!(summary.starts_with("The corners have a supply of 3.3 V, but"));
        assert!(summary.contains("the same supply of 1.8 V in all"));

        for supply in [fixed, unknown] {
            let testbench = format!("{}* design\n", supply.comment());
            assert_eq!(FixedSupply::of_testbench(&testbench), Some(supply));
        }
        assert_eq!(FixedSupply::of_testbench("* design\n"), None);
    }
}

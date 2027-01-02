//! Digital signals in the raw files of mixed-signal co-simulations. ngspice only writes voltages, so the
//! logic levels of the RTL are recorded as voltages from 0 to 1, and buses as sums of their bits.

use std::sync::Arc;

use crate::trace::DigitalTrace;

/// In the title of the netlists that are written for a co-simulation, and so in the raw file.
const TITLE: &str = "mixed-signal co-simulation";
/// Of an unknown value.
const UNKNOWN: f64 = 0.5;
/// Rounding of the simulator.
const TOLERANCE: f64 = 1e-6;

/// What a variable of a co-simulation is.
#[derive(Debug, PartialEq)]
pub(crate) enum Logic {
    Bit,
    /// With its bits, the lowest one first.
    Bus(Vec<String>),
}

/// The names that belong to the RTL.
pub(crate) struct Names<'a> {
    names: Vec<&'a str>,
    /// `dig_`, or `dig2_` and so on if the circuit has such names itself.
    prefix: String,
}

impl<'a> Names<'a> {
    /// None if the file does not come from a co-simulation.
    pub(crate) fn new(title: &str, names: Vec<&'a str>) -> Option<Self> {
        if !title.to_ascii_lowercase().contains(TITLE) {
            return None;
        }
        // The co-simulation takes the first one that is free, so the last one is its own.
        let number = names.iter().filter_map(|name| number(name)).max()?;
        let prefix = match number {
            1 => "dig_".into(),
            number => format!("dig{number}_"),
        };
        Some(Self { names, prefix })
    }

    pub(crate) fn logic(&self, name: &str) -> Option<Logic> {
        if node(name).starts_with(&self.prefix) && node(name) != name {
            return Some(Logic::Bit);
        }
        let port = name.strip_prefix(&self.prefix)?;
        let bits = (0..).map(|bit| format!("v({}{port}_{bit})", self.prefix));
        let bits: Vec<String> = bits
            .take_while(|bit| self.names.contains(&bit.as_str()))
            .collect();
        (!bits.is_empty()).then_some(Logic::Bus(bits))
    }
}

/// `out` for `v(out)`
fn node(name: &str) -> &str {
    let node = name.strip_prefix("v(").and_then(|n| n.strip_suffix(')'));
    node.unwrap_or(name)
}

/// 1 for `dig_code`, 2 for `dig2_code`
fn number(name: &str) -> Option<u32> {
    let (number, _) = node(name).strip_prefix("dig")?.split_once('_')?;
    match number {
        "" => Some(1),
        _ => number.parse().ok().filter(|number| *number > 1),
    }
}

/// The logic levels behind the voltages of a bit, with the index of the sample at which each starts.
fn levels(volts: &[f64]) -> Vec<(usize, char)> {
    let exact = |volts: f64| {
        let known = [(0.0, '0'), (1.0, '1'), (UNKNOWN, 'x')];
        let near = known.iter().find(|(v, _)| (volts - v).abs() < TOLERANCE);
        near.map(|(_, level)| *level)
    };
    let direction = |i: usize| match volts[i + 1] - volts[i] {
        change if change > TOLERANCE => 1,
        change if change < -TOLERANCE => -1,
        _ => 0,
    };
    let Some(first) = volts.first() else {
        return vec![];
    };
    let mut levels = vec![(0, exact(*first).unwrap_or('x'))];
    let mut i = 0;
    while i + 1 < volts.len() {
        let (start, moving) = (i, direction(i));
        while i + 1 < volts.len() && direction(i) == moving {
            i += 1;
        }
        // The level changes when the edge starts. An edge may be turned back before its end.
        let level = match moving {
            0 => continue,
            1 => exact(volts[i]).unwrap_or('1'),
            _ => exact(volts[i]).unwrap_or('0'),
        };
        if levels.last().is_some_and(|(_, last)| *last != level) {
            levels.push((start, level));
        }
    }
    levels
}

/// Combines the voltages of the bits, the lowest one first.
pub(crate) fn trace(x: &[f64], bits: &[Arc<Vec<f64>>]) -> DigitalTrace {
    let mut changes: Vec<(usize, usize, char)> = Vec::new();
    for (bit, volts) in bits.iter().enumerate() {
        // Values are written with the highest bit first.
        let position = bits.len() - 1 - bit;
        let levels = levels(volts).into_iter();
        changes.extend(levels.map(|(sample, level)| (sample, position, level)));
    }
    changes.sort_by_key(|(sample, ..)| *sample);
    let mut value = vec!['x'; bits.len()];
    let values = changes.chunk_by(|a, b| a.0 == b.0).map(|changes| {
        for (_, position, level) in changes {
            value[*position] = *level;
        }
        (x[changes[0].0], value.iter().collect())
    });
    DigitalTrace::from_values(values.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_the_rtl_are_found() {
        let title = "* Mixed-signal co-simulation of 'sar' and tb.spice";
        let names = vec![
            "time",
            "v(out)",
            "dig_code",
            "v(dig_code_0)",
            "v(dig_code_1)",
            "v(dig_comp)",
            "dig_lost",
        ];
        assert!(Names::new("* an amplifier", names.clone()).is_none());
        let found = Names::new(title, names).unwrap();
        let bits = vec!["v(dig_code_0)".to_string(), "v(dig_code_1)".into()];
        assert_eq!(found.logic("dig_code"), Some(Logic::Bus(bits)));
        assert_eq!(found.logic("v(dig_code_0)"), Some(Logic::Bit));
        assert_eq!(found.logic("v(dig_comp)"), Some(Logic::Bit));
        for other in ["v(out)", "time", "dig_lost"] {
            assert_eq!(found.logic(other), None, "{other}");
        }
        // The circuit has a node with such a name.
        let names = vec!["v(dig_supply)", "v(dig2_comp)", "v(digital)", "dig3x_y"];
        let found = Names::new(title, names).unwrap();
        assert_eq!(found.logic("v(dig_supply)"), None);
        assert_eq!(found.logic("v(dig2_comp)"), Some(Logic::Bit));
        assert!(Names::new(title, vec!["v(out)"]).is_none());
    }

    #[test]
    fn levels_change_where_edges_start() {
        let volts = [0.0, 0.0, 0.5, 1.0, 1.0, 0.7, 0.2, 0.0, 0.0];
        assert_eq!(levels(&volts), [(0, '0'), (1, '1'), (4, '0')]);
        // Unknown until the first reset.
        let volts = [0.5, 0.5, 0.2, 0.0, 0.3, 1.0 - 1e-9, 1.0];
        assert_eq!(levels(&volts), [(0, 'x'), (1, '0'), (3, '1')]);
        // Back to unknown, and a pulse that is shorter than its edges.
        let volts = [1.0, 0.7, 0.5, 0.5, 0.0, 0.4, 0.1, 0.0];
        assert_eq!(
            levels(&volts),
            [(0, '1'), (0, 'x'), (3, '0'), (4, '1'), (5, '0')]
        );
        assert!(levels(&[]).is_empty());
    }
}

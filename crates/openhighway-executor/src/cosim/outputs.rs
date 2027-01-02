//! Outputs of the RTL without a bridge: which of them the waveforms show, and which ones they cannot.

use openhighway_core::NetlistPortInfo;
use std::collections::{BTreeMap, BTreeSet};

use super::bridge::{Pin, Recorded, bit_names};

/// The bits of all recorded outputs together, ...
const MAX_BITS: f64 = 1024.0;
/// ... and their values at all time steps, which ngspice keeps in memory. Edges need several more steps:
/// 100 bits that change every 10 ns take 10 s and 100 MB for 20,000 steps of 1 ns.
const MAX_VALUES: f64 = 1e7;

/// What becomes of the ports that no bridge connects and that are not inputs.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Outputs {
    pub(super) recorded: Vec<Recorded>,
    /// Ports that stay open.
    pub(super) open: Vec<String>,
    /// Those of them that the waveforms lack, with the reason.
    problems: Vec<String>,
}

impl Outputs {
    /// `widths` has the outputs that wires can be connected to, and `steps` is how many time steps the
    /// simulation has at least.
    pub(super) fn of(
        ports: &[NetlistPortInfo],
        widths: &BTreeMap<String, u32>,
        pins: &[Pin],
        steps: f64,
    ) -> Self {
        let is_open = |name: &str| !pins.iter().any(|pin| pin.port == name);
        let known = ports.iter().filter(|port| port.direction != "input");
        let mut names: Vec<&str> = known.map(|port| port.name.as_str()).collect();
        // Some are only there in simulations.
        let others = widths.keys().map(String::as_str);
        names.extend(others.filter(|name| !ports.iter().any(|port| port.name == *name)));
        names.retain(|name| is_open(name));

        // SPICE ignores the case, and the bits of buses have a number.
        let words = |port: &str, width: usize| {
            let mut words = bit_names("", port, width);
            words.push(port.into());
            let words = words.iter().map(|word| word.to_ascii_lowercase());
            words.collect::<BTreeSet<String>>()
        };
        let bridged = pins.iter().map(|pin| words(&pin.port, pin.nodes.len()));
        let mut taken: BTreeSet<String> = bridged.flatten().collect();
        let mut left = (MAX_VALUES / steps).min(MAX_BITS);

        // Of too many bits, those of flags and short buses say the most.
        let mut order: Vec<usize> = (0..names.len()).collect();
        order.sort_by_key(|index| widths.get(names[*index]));
        let mut decided: BTreeMap<usize, Result<Recorded, String>> = BTreeMap::new();
        for index in order {
            let name = names[index];
            let is_inout = || {
                let mut ports = ports.iter();
                ports.any(|port| port.name == name && port.direction != "output")
            };
            let decision = match widths.get(name) {
                _ if name.contains('$') => Err("SPICE does not support its name".into()),
                None if is_inout() => Err("it is an inout port".into()),
                None => Err("it is not known to be a vector of a certain size".into()),
                Some(width) if f64::from(*width) > left => Err(format!(
                    "{width} bits over {steps:.0} time steps are too much to record"
                )),
                Some(width) => {
                    let words = words(name, *width as usize);
                    match words.is_disjoint(&taken) {
                        true => {
                            left -= f64::from(*width);
                            taken.extend(words);
                            Ok(Recorded {
                                port: name.into(),
                                width: *width as usize,
                            })
                        }
                        false => Err("SPICE cannot tell its name from that of another port".into()),
                    }
                }
            };
            decided.insert(index, decision);
        }

        let mut outputs = Self::default();
        for (index, decision) in decided {
            match decision {
                Ok(output) => outputs.recorded.push(output),
                Err(reason) => {
                    outputs.open.push(names[index].into());
                    let problem = format!("{} ({reason})", names[index]);
                    outputs.problems.push(problem);
                }
            }
        }
        outputs
    }

    /// Names the ports that the waveforms lack.
    pub(super) fn warning(&self, top: &str) -> Option<String> {
        let problems = self.problems.join(", ");
        (!problems.is_empty()).then(|| {
            format!(
                "Outputs of '{top}' without a bridge that are missing in the waveforms: {problems}."
            )
        })
    }
}

/// Ports that our module around the RTL, which is in `file`, lacks or connects in part. This is what
/// Verilator says, so it also knows those that we have not understood.
pub(super) fn lost_ports<'a>(log: &'a str, file: &str) -> BTreeSet<&'a str> {
    let ports = log.lines().filter_map(|line| {
        let (kind, rest) = line.strip_prefix("%Warning-")?.split_once(": ")?;
        let message = rest.strip_prefix(file)?.strip_prefix(':')?;
        let start = match kind {
            "PINMISSING" => "Instance has missing pin: '",
            "WIDTHEXPAND" => "Output port connection '",
            _ => return None,
        };
        let (_, name) = message.split_once(start)?;
        name.split('\'').next()
    });
    ports.collect()
}

#[cfg(test)]
mod tests {
    use super::super::bridge::tests::pin;
    use super::*;

    fn port(name: &str, direction: &str) -> NetlistPortInfo {
        NetlistPortInfo {
            name: name.into(),
            direction: direction.into(),
            width: 1,
        }
    }

    fn widths(widths: &[(&str, u32)]) -> BTreeMap<String, u32> {
        let widths = widths.iter();
        widths.map(|(name, w)| (name.to_string(), *w)).collect()
    }

    fn names(outputs: &Outputs) -> Vec<(&str, usize)> {
        let recorded = outputs.recorded.iter();
        recorded.map(|o| (o.port.as_str(), o.width)).collect()
    }

    #[test]
    fn outputs_without_a_bridge_are_recorded() {
        let ports = [
            port("clk", "input"),
            port("en", "input"),
            port("dac", "output"),
            port("result", "output"),
            port("done", "output"),
        ];
        let widths = widths(&[("dac", 2), ("result", 8), ("done", 1), ("debug", 3)]);
        let pins = [pin("clk", true, &["clk"]), pin("dac", false, &["d0", "d1"])];
        let outputs = Outputs::of(&ports, &widths, &pins, 1000.0);
        assert_eq!(names(&outputs), [("result", 8), ("done", 1), ("debug", 3)]);
        assert_eq!(outputs.open, [""; 0]);
        assert_eq!(outputs.warning("sar"), None);
    }

    #[test]
    fn missing_outputs_are_named_with_the_reason() {
        let ports = [
            "Dac_1", "DONE", "done", "level", "a$b", "trace", "result", "code", "CODE_1",
        ];
        let mut ports = ports.map(|name| port(name, "output")).to_vec();
        ports.push(port("pad", "inout"));
        let widths = widths(&[
            ("Dac_1", 1),
            ("DONE", 1),
            ("done", 1),
            ("a$b", 1),
            ("trace", 1020),
            ("result", 8),
            ("code", 2),
            ("CODE_1", 1),
        ]);
        let pins = [pin("dac", false, &["d0", "d1"])];
        let outputs = Outputs::of(&ports, &widths, &pins, 1000.0);
        assert_eq!(names(&outputs), [("DONE", 1), ("result", 8), ("CODE_1", 1)]);
        let open = ["Dac_1", "done", "level", "a$b", "trace", "code", "pad"];
        assert_eq!(outputs.open, open);
        let same = "SPICE cannot tell its name from that of another port";
        assert_eq!(
            outputs.warning("sar").unwrap(),
            format!(
                "Outputs of 'sar' without a bridge that are missing in the waveforms: Dac_1 ({same}), \
                 done ({same}), level (it is not known to be a vector of a certain size), \
                 a$b (SPICE does not support its name), trace (1020 bits over 1000 time steps are too much to record), \
                 code ({same}), pad (it is an inout port)."
            )
        );
    }

    #[test]
    fn long_simulations_record_fewer_bits() {
        let ports = [port("bus", "output"), port("done", "output")];
        let widths = widths(&[("bus", 64), ("done", 1)]);
        let recorded = |steps| names(&Outputs::of(&ports, &widths, &[], steps)).len();
        assert_eq!((recorded(1e5), recorded(1e6), recorded(1e7)), (2, 1, 1));
    }

    #[test]
    fn verilator_knows_all_ports() {
        let log = "\
%Warning-PINMISSING: sar_cosim.v:9:7: Instance has missing pin: 'weird+x'
    9 |   sar dut (
%Warning-WIDTHEXPAND: sar_cosim.v:11:6: Output port connection 'result' expects 16 bits on the pin connection, but pin connection's CONCAT generates 8 bits.
%Warning-WIDTHTRUNC: sar_cosim.v:12:6: Output port connection 'code' expects 1 bits on the pin connection, but pin connection's CONCAT generates 2 bits.
%Warning-WIDTHEXPAND: sar_cosim.v:13:6: Input port connection 'trim' expects 2 bits on the pin connection, but pin connection's VARREF 'x' generates 1 bits.
%Warning-PINMISSING: workspace/rtl/sar.v:9:7: Instance has missing pin: 'cout'
";
        let lost: Vec<&str> = lost_ports(log, "sar_cosim.v").into_iter().collect();
        assert_eq!(lost, ["result", "weird+x"]);
    }
}

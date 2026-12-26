//! Writes what connects the RTL to the circuit: a Verilog module with one port per bit, and a netlist
//! with the bridges between voltages and logic levels.

use openhighway_core::BridgePinDirection;

/// The first characters of all generated names, which no circuit uses.
const OWN: &str = "ohcs_";
/// How long the bridges and the RTL take in addition to the edges. The models of ngspice need a delay,
/// and would add 1 ns each.
const DELAY: &str = "1p";
/// Nodes in one line of the netlist.
const PER_LINE: usize = 8;

/// The voltages of a signal, in V.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Levels {
    /// Below, an input is 0.
    pub(super) low: f64,
    /// Above, an input is 1.
    pub(super) high: f64,
    /// Of an output that is 1.
    pub(super) supply: f64,
}

/// A port of the RTL that is connected to the circuit.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Pin {
    pub(super) port: String,
    pub(super) direction: BridgePinDirection,
    /// Of the circuit, the lowest bit first.
    pub(super) nodes: Vec<String>,
    pub(super) levels: Levels,
}

/// An output of the RTL that nothing in the circuit is connected to. Only its waveform is kept.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Recorded {
    pub(super) port: String,
    /// Number of bits.
    pub(super) width: usize,
}

/// Everything that connects both parts.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Bridge {
    pub(super) top: String,
    /// `NAME`, `VALUE`
    pub(super) parameters: Vec<(String, String)>,
    pub(super) pins: Vec<Pin>,
    pub(super) recorded: Vec<Recorded>,
    /// Ports that are connected to nothing: inputs, which are 0, ...
    pub(super) open_inputs: Vec<String>,
    /// ... and others.
    pub(super) open_outputs: Vec<String>,
    pub(super) rise_ns: f64,
    pub(super) fall_ns: f64,
    /// First characters of the names of digital waveforms.
    pub(super) prefix: String,
}

/// What the waveforms of the digital part are called.
#[derive(Debug, PartialEq)]
pub(super) struct Traces {
    /// Nodes with the logic level of one bit, from 0 to 1.
    bits: Vec<String>,
    /// Name and bits of buses.
    buses: Vec<(String, Vec<String>)>,
}

impl Traces {
    /// As they are called in the raw file.
    pub(super) fn signals(&self) -> impl Iterator<Item = String> {
        let buses = self.buses.iter().map(|(name, _)| name.clone());
        buses.chain(self.bits.iter().map(|bit| format!("v({bit})")))
    }
}

/// Lines of a netlist with a list of nodes in brackets.
fn array(nodes: &[String]) -> String {
    if nodes.is_empty() {
        return "null".into();
    }
    let lines: Vec<String> = nodes.chunks(PER_LINE).map(|line| line.join(" ")).collect();
    format!("[{}]", lines.join("\n+ "))
}

/// Brackets and other characters are special in the lists of nodes of XSPICE.
fn is_plain(node: &str) -> bool {
    node.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// Names for the bits of a port, the lowest one first.
pub(super) fn bit_names(prefix: &str, port: &str, width: usize) -> Vec<String> {
    match width {
        1 => vec![format!("{prefix}{port}")],
        width => {
            let bits = 0..width;
            bits.map(|bit| format!("{prefix}{port}_{bit}")).collect()
        }
    }
}

impl Recorded {
    /// Digital nodes of its bits, the lowest one first.
    fn bits(&self) -> Vec<String> {
        bit_names(&format!("{OWN}d_"), &self.port, self.width)
    }
}

impl Pin {
    /// Digital nodes of its bits, the lowest one first.
    fn bits(&self) -> Vec<String> {
        self.named(&format!("{OWN}d_"))
    }

    fn named(&self, prefix: &str) -> Vec<String> {
        bit_names(prefix, &self.port, self.nodes.len())
    }

    fn is_input(&self) -> bool {
        self.direction == BridgePinDirection::AnalogToDigital
    }

    /// The bridges from or to the circuit.
    fn netlist(&self, rise_ns: f64, fall_ns: f64) -> String {
        let port = &self.port;
        let Levels { low, high, supply } = self.levels;
        let (mut nodes, mut text) = (self.nodes.clone(), String::new());
        for (node, own) in nodes.iter_mut().zip(self.named(&format!("{OWN}a_"))) {
            if !is_plain(node) {
                text += &format!("V{own} {node} {own} 0\n");
                *node = own;
            }
        }
        let (nodes, bits) = (array(&nodes), array(&self.bits()));
        let model = format!("{OWN}m_{port}");
        text + &match self.is_input() {
            true => format!(
                "A{OWN}{port} {nodes} {bits} {model}\n\
                 .model {model} adc_bridge(in_low={low} in_high={high} rise_delay={DELAY} fall_delay={DELAY})\n"
            ),
            false => format!(
                "A{OWN}{port} {bits} {nodes} {model}\n\
                 .model {model} dac_bridge(out_low=0 out_high={supply} out_undef={} t_rise={rise_ns}n t_fall={fall_ns}n)\n",
                supply / 2.0
            ),
        }
    }
}

impl Bridge {
    /// The bits that the RTL takes, and those that it drives.
    fn bits(&self) -> (Vec<String>, Vec<String>) {
        let (inputs, outputs): (Vec<_>, Vec<_>) = self.pins.iter().partition(|pin| pin.is_input());
        let recorded = self.recorded.iter().flat_map(Recorded::bits);
        (
            inputs.into_iter().flat_map(Pin::bits).collect(),
            outputs
                .into_iter()
                .flat_map(Pin::bits)
                .chain(recorded)
                .collect(),
        )
    }

    /// All ports with the names of their bits.
    fn ports(&self) -> impl Iterator<Item = (&str, Vec<String>)> {
        let pins = self.pins.iter().map(|pin| (pin.port.as_str(), pin.bits()));
        let recorded = self.recorded.iter();
        pins.chain(recorded.map(|output| (output.port.as_str(), output.bits())))
    }

    /// Name of the module around the RTL.
    pub(super) fn module(&self) -> String {
        format!("openhighway_cosim_{}", self.top)
    }

    /// The module around the RTL. Its ports are single bits in the same order as in the netlist, so that
    /// it does not matter in which order the bits of a bus are declared.
    pub(super) fn verilog(&self) -> String {
        let (inputs, outputs) = self.bits();
        let ports = inputs.iter().map(|name| format!("  input wire {name}"));
        let ports = ports.chain(outputs.iter().map(|name| format!("  output wire {name}")));
        let ports: Vec<String> = ports.collect();
        let connected = self.ports().map(|(port, mut bits)| {
            bits.reverse();
            match &bits[..] {
                [bit] => format!("    .{port}({bit})"),
                bits => format!("    .{port}({{{}}})", bits.join(", ")),
            }
        });
        let grounded = self
            .open_inputs
            .iter()
            .map(|port| format!("    .{port}('0)"));
        let open = self
            .open_outputs
            .iter()
            .map(|port| format!("    .{port}()"));
        let connections: Vec<String> = connected.chain(grounded).chain(open).collect();
        let parameters = self.parameters.iter();
        let parameters: Vec<String> = parameters.map(|(n, v)| format!(".{n}({v})")).collect();
        let parameters = match parameters.is_empty() {
            true => String::new(),
            false => format!(" #({})", parameters.join(", ")),
        };
        format!(
            "// Generated by OpenHIGHWAY: '{top}' for the co-simulation with ngspice\n\
             module {module} (\n{ports}\n);\n  \
             {top}{parameters} dut (\n{connections}\n  );\nendmodule\n",
            top = self.top,
            module = self.module(),
            ports = ports.join(",\n"),
            connections = connections.join(",\n"),
        )
    }

    pub(super) fn traces(&self) -> Traces {
        let mut traces = Traces {
            bits: vec![],
            buses: vec![],
        };
        for (port, bits) in self.ports() {
            let bits = bit_names(&self.prefix, port, bits.len());
            // More do not fit into a number.
            if (2..=53).contains(&bits.len()) {
                let name = format!("{}{port}", self.prefix);
                traces.buses.push((name, bits.clone()));
            }
            traces.bits.extend(bits);
        }
        // ngspice does the same.
        traces
            .bits
            .iter_mut()
            .for_each(|bit| bit.make_ascii_lowercase());
        for (name, bits) in &mut traces.buses {
            name.make_ascii_lowercase();
            bits.iter_mut().for_each(|bit| bit.make_ascii_lowercase());
        }
        traces
    }

    /// The RTL in `library`, and its bridges.
    pub(super) fn netlist(&self, library: &str) -> String {
        let (rise, fall) = (self.rise_ns, self.fall_ns);
        let mut text = String::from("* Bridges between voltages and logic levels\n");
        for pin in &self.pins {
            text += &pin.netlist(rise, fall);
        }
        let (inputs, outputs) = self.bits();
        text += &format!(
            "* The RTL\n\
             A{OWN}rtl {} {} null {OWN}m_rtl\n\
             .model {OWN}m_rtl d_cosim(simulation=\"{library}\" delay={DELAY})\n",
            array(&inputs),
            array(&outputs),
        );
        let bits: Vec<String> = self.ports().flat_map(|(_, bits)| bits).collect();
        text += &format!(
            "* Logic levels as voltages from 0 to 1, for the waveforms\n\
             A{OWN}traces {} {} {OWN}m_traces\n\
             .model {OWN}m_traces dac_bridge(out_low=0 out_high=1 out_undef=0.5 t_rise={rise}n t_fall={fall}n)\n",
            array(&bits),
            array(&self.traces().bits),
        );
        text
    }

    /// Cards that save the nodes on both sides. Only needed if the circuit saves some results.
    pub(super) fn save(&self) -> String {
        let nodes = self.pins.iter().flat_map(|pin| &pin.nodes).cloned();
        let nodes: Vec<String> = nodes.chain(self.traces().bits).collect();
        let lines = nodes.chunks(PER_LINE).map(|line| {
            let line: Vec<String> = line.iter().map(|node| format!("v({node})")).collect();
            format!(".save {}\n", line.join(" "))
        });
        lines.collect()
    }

    /// Commands after the analysis that add the values of buses, ...
    pub(super) fn bus_values(&self) -> String {
        let buses = self.traces().buses.into_iter().map(|(name, bits)| {
            let mut text = format!("let {name} = 0\n");
            for (line, bits) in bits.chunks(PER_LINE).enumerate() {
                let bits = bits.iter().enumerate();
                let weight = |bit: usize| 1u64 << (line * PER_LINE + bit);
                let terms = bits.map(|(bit, node)| format!("{}*v({node})", weight(bit)));
                let terms: Vec<String> = terms.collect();
                text += &format!("let {name} = {name} + {}\n", terms.join(" + "));
            }
            text
        });
        buses.collect()
    }

    /// ... and that remove what nobody has asked for: the currents through the bridges.
    pub(super) fn cleanup(&self) -> String {
        let traces = self.traces().bits.len();
        let mut names: Vec<String> = (0..traces)
            .map(|bit| format!("a{OWN}traces#branch_1_{bit}"))
            .collect();
        for pin in &self.pins {
            for (bit, (node, own)) in pin
                .nodes
                .iter()
                .zip(pin.named(&format!("{OWN}a_")))
                .enumerate()
            {
                if !pin.is_input() {
                    names.push(format!("a{OWN}{}#branch_1_{bit}", pin.port));
                }
                if !is_plain(node) {
                    names.extend([own.clone(), format!("v{own}#branch")]);
                }
            }
        }
        let lines = names.chunks(PER_LINE);
        let lines = lines.map(|names| format!("unlet {}\n", names.join(" ").to_ascii_lowercase()));
        lines.collect()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) fn pin(port: &str, is_input: bool, nodes: &[&str]) -> Pin {
        Pin {
            port: port.into(),
            direction: match is_input {
                true => BridgePinDirection::AnalogToDigital,
                false => BridgePinDirection::DigitalToAnalog,
            },
            nodes: nodes.iter().map(|node| node.to_string()).collect(),
            levels: Levels {
                low: 0.54,
                high: 1.26,
                supply: 1.8,
            },
        }
    }

    fn recorded(port: &str, width: usize) -> Recorded {
        let port = port.into();
        Recorded { port, width }
    }

    fn bridge() -> Bridge {
        Bridge {
            top: "sar_ctrl".into(),
            parameters: vec![("W".into(), "2".into())],
            pins: vec![
                pin("code", false, &["dac[0]", "dac[1]"]),
                pin("comp", true, &["cmp_out"]),
                pin("Trim", true, &["trim_0", "trim_1"]),
            ],
            recorded: vec![recorded("result", 3), recorded("Done", 1)],
            open_inputs: vec!["scan_en".into()],
            open_outputs: vec!["pad".into()],
            rise_ns: 0.1,
            fall_ns: 0.2,
            prefix: "dig_".into(),
        }
    }

    #[test]
    fn the_module_has_the_ports_of_the_netlist() {
        let expected = "\
// Generated by OpenHIGHWAY: 'sar_ctrl' for the co-simulation with ngspice
module openhighway_cosim_sar_ctrl (
  input wire ohcs_d_comp,
  input wire ohcs_d_Trim_0,
  input wire ohcs_d_Trim_1,
  output wire ohcs_d_code_0,
  output wire ohcs_d_code_1,
  output wire ohcs_d_result_0,
  output wire ohcs_d_result_1,
  output wire ohcs_d_result_2,
  output wire ohcs_d_Done
);
  sar_ctrl #(.W(2)) dut (
    .code({ohcs_d_code_1, ohcs_d_code_0}),
    .comp(ohcs_d_comp),
    .Trim({ohcs_d_Trim_1, ohcs_d_Trim_0}),
    .result({ohcs_d_result_2, ohcs_d_result_1, ohcs_d_result_0}),
    .Done(ohcs_d_Done),
    .scan_en('0),
    .pad()
  );
endmodule
";
        assert_eq!(bridge().verilog(), expected);
    }

    #[test]
    fn bridges_expand_buses() {
        let netlist = bridge().netlist("./x.so");
        let expected = "\
* Bridges between voltages and logic levels
Vohcs_a_code_0 dac[0] ohcs_a_code_0 0
Vohcs_a_code_1 dac[1] ohcs_a_code_1 0
Aohcs_code [ohcs_d_code_0 ohcs_d_code_1] [ohcs_a_code_0 ohcs_a_code_1] ohcs_m_code
.model ohcs_m_code dac_bridge(out_low=0 out_high=1.8 out_undef=0.9 t_rise=0.1n t_fall=0.2n)
Aohcs_comp [cmp_out] [ohcs_d_comp] ohcs_m_comp
.model ohcs_m_comp adc_bridge(in_low=0.54 in_high=1.26 rise_delay=1p fall_delay=1p)
Aohcs_Trim [trim_0 trim_1] [ohcs_d_Trim_0 ohcs_d_Trim_1] ohcs_m_Trim
.model ohcs_m_Trim adc_bridge(in_low=0.54 in_high=1.26 rise_delay=1p fall_delay=1p)
* The RTL
Aohcs_rtl [ohcs_d_comp ohcs_d_Trim_0 ohcs_d_Trim_1] [ohcs_d_code_0 ohcs_d_code_1 ohcs_d_result_0 ohcs_d_result_1 ohcs_d_result_2 ohcs_d_Done] null ohcs_m_rtl
.model ohcs_m_rtl d_cosim(simulation=\"./x.so\" delay=1p)
* Logic levels as voltages from 0 to 1, for the waveforms
Aohcs_traces [ohcs_d_code_0 ohcs_d_code_1 ohcs_d_comp ohcs_d_Trim_0 ohcs_d_Trim_1 ohcs_d_result_0 ohcs_d_result_1 ohcs_d_result_2
+ ohcs_d_Done] [dig_code_0 dig_code_1 dig_comp dig_trim_0 dig_trim_1 dig_result_0 dig_result_1 dig_result_2
+ dig_done] ohcs_m_traces
.model ohcs_m_traces dac_bridge(out_low=0 out_high=1 out_undef=0.5 t_rise=0.1n t_fall=0.2n)
";
        assert_eq!(netlist, expected);
        // A clock generator has no inputs.
        let mut generator = bridge();
        generator.pins.truncate(1);
        let netlist = generator.netlist("./x.so");
        assert!(
            netlist.contains("\nAohcs_rtl null [ohcs_d_code_0 "),
            "{netlist}"
        );
    }

    #[test]
    fn waveforms_have_the_values_of_buses() {
        let bridge = bridge();
        let signals: Vec<String> = bridge.traces().signals().collect();
        let expected = [
            "dig_code",
            "dig_trim",
            "dig_result",
            "v(dig_code_0)",
            "v(dig_code_1)",
            "v(dig_comp)",
            "v(dig_trim_0)",
            "v(dig_trim_1)",
            "v(dig_result_0)",
            "v(dig_result_1)",
            "v(dig_result_2)",
            "v(dig_done)",
        ];
        assert_eq!(signals, expected);
        let values = bridge.bus_values();
        let line = "let dig_code = dig_code + 1*v(dig_code_0) + 2*v(dig_code_1)\n";
        assert!(values.contains(line), "{values}");
        let line = "1*v(dig_result_0) + 2*v(dig_result_1) + 4*v(dig_result_2)\n";
        assert!(values.contains(line), "{values}");
        let cleanup = bridge.cleanup();
        for name in [
            "aohcs_traces#branch_1_8",
            "aohcs_code#branch_1_1",
            "vohcs_a_code_0#branch",
        ] {
            assert!(cleanup.contains(name), "{name} is not in {cleanup}");
        }
        assert!(!cleanup.contains("comp#"), "{cleanup}");
        let save = bridge.save();
        assert!(save.contains(".save v(dac[0]) v(dac[1]) v(cmp_out)"));
        assert!(save.contains(" v(dig_result_2) v(dig_done)\n"), "{save}");
        // Longer ones have several lines.
        let nodes: Vec<String> = (0..12).map(|i| format!("n{i}")).collect();
        assert_eq!(array(&nodes).lines().count(), 2);
        let mut wide = bridge;
        wide.recorded.clear();
        let nodes: Vec<&str> = nodes.iter().map(String::as_str).collect();
        wide.pins = vec![pin("w", false, &nodes)];
        assert!(wide.bus_values().contains("dig_w + 256*v(dig_w_8) + 512*"));
    }
}

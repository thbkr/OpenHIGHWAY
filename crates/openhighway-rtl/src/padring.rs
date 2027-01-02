//! The ports of a chip with a padring: those of the module that has the design and the I/O cells inside.
//!
//! The Verilog of that module declares all of them as `inout`, like the pads that they are bonded to. What the design
//! does with a pad tells which way its signal really goes, and checks of the whole chip need that.

use openhighway_core::{NetlistPortInfo, PadRole, PadringPlan, ProjectManifest};
use openhighway_workspace::chip_wrapper;
use std::collections::HashSet;

/// Name of the instance of the design in the chip.
pub const CORE_INSTANCE: &str = "u_core";

/// Ports of the design that belong to a bidirectional pad, by the end of their names.
pub const PAD_INPUTS: [&str; 4] = ["_in", "_i", "_di", "_din"];
pub const PAD_OUTPUTS: [&str; 4] = ["_out", "_o", "_do", "_dout"];

/// A bit of a port of the chip, which has a pad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadPort {
    /// Name of the port of the chip, such as `data_PAD`.
    pub port: String,
    /// None if the port is no vector.
    pub bit: Option<u32>,
    /// Name of the signal of the design, such as `data`, or that of the pad if it has none.
    pub signal: String,
    /// `"input"`, `"output"`, or `"inout"` if the signal can go both ways.
    pub direction: &'static str,
    /// Analog signals have no timing that constraints could describe.
    pub is_analog: bool,
}

impl PadPort {
    /// Such as `data_PAD[3]`.
    pub fn name(&self) -> String {
        match self.bit {
            Some(bit) => format!("{}[{bit}]", self.port),
            None => self.port.clone(),
        }
    }

    /// Whether something outside of the chip drives it. An input delay means nothing for the others.
    pub fn is_timed_input(&self) -> bool {
        !self.is_analog && self.direction != "output"
    }

    /// Whether something outside of the chip reads it. An output delay means nothing for the others.
    pub fn is_timed_output(&self) -> bool {
        !self.is_analog && self.direction != "input"
    }
}

/// The top module of a chip, and its ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChipPorts {
    pub module: String,
    /// Without supplies, in the order of the pads.
    pub ports: Vec<PadPort>,
}

impl ChipPorts {
    /// None if the flow of the project builds no padring. `core` are the ports of the design, or nothing if they
    /// are not known.
    pub fn of(project: &ProjectManifest, core: &[NetlistPortInfo]) -> Option<Self> {
        chip_wrapper(project)?;
        let plan = project.floorplan.as_ref()?.padring.as_ref()?;
        Some(Self {
            module: format!("{}_chip", project.top_module.trim()),
            ports: pad_ports(plan, core),
        })
    }

    /// The port of the chip for a signal of the design, which may be one bit of a vector.
    pub fn port_of(&self, signal: &str) -> Option<String> {
        let (name, bit) = split(signal)?;
        let mut ports = self.ports.iter().filter(|port| port.signal == name);
        match bit {
            Some(_) => ports.find(|port| port.bit == bit).map(PadPort::name),
            None => ports.next().map(|port| port.port.clone()),
        }
    }

    /// The ports whose signals come in, apart from clocks, and those whose signals go out, as arguments of
    /// `set_input_delay` and `set_output_delay`. None if there are none. `[all_inputs]` and `[all_outputs]` both have
    /// all pads instead, because Verilog declares them as `inout`.
    pub fn sdc_ports(&self, clocks: &[&str]) -> (Option<String>, Option<String>) {
        let is_clock = |port: &PadPort| {
            let name = port.name();
            clocks.iter().any(|clock| *clock == name)
        };
        let collection = |is_meant: fn(&PadPort) -> bool| {
            let ports = self.ports.iter().filter(|port| is_meant(port));
            let names: Vec<String> = ports.filter(|p| !is_clock(p)).map(PadPort::name).collect();
            let lines: Vec<String> = names.chunks(8).map(|names| names.join(" ")).collect();
            (!names.is_empty()).then(|| format!("[get_ports {{{}}}]", lines.join("\n  ")))
        };
        (
            collection(PadPort::is_timed_input),
            collection(PadPort::is_timed_output),
        )
    }

    /// The ports as a module has them, with vectors as one port each.
    pub fn declared(&self) -> Vec<NetlistPortInfo> {
        let mut declared: Vec<NetlistPortInfo> = Vec::new();
        for port in &self.ports {
            let width = port.bit.map_or(1, |bit| bit + 1);
            match declared.iter_mut().find(|other| other.name == port.port) {
                Some(other) => {
                    other.width = other.width.max(width);
                    if other.direction != port.direction {
                        other.direction = "inout".into();
                    }
                }
                None => declared.push(NetlistPortInfo {
                    name: port.port.clone(),
                    direction: port.direction.into(),
                    width,
                }),
            }
        }
        declared
    }
}

/// Name and bit of `data[3]`.
fn split(signal: &str) -> Option<(&str, Option<u32>)> {
    match signal.strip_suffix(']') {
        Some(vector) => {
            let (name, bit) = vector.split_once('[')?;
            Some((name, Some(bit.parse().ok()?)))
        }
        None => Some((signal, None)),
    }
}

fn pad_ports(plan: &PadringPlan, core: &[NetlistPortInfo]) -> Vec<PadPort> {
    // Everything in a module shares its names, and those of the pads are given.
    let is_supply = |role: PadRole| {
        use PadRole::{Avdd, Avss, VddCore, VddIo, VssCore, VssIo};
        matches!(role, VddCore | VssCore | VddIo | VssIo | Avdd | Avss)
    };
    let taken: HashSet<&str> = plan
        .pads
        .iter()
        .flat_map(|pad| {
            let net = pad.signal_name.as_deref().map(str::trim);
            [
                Some(pad.instance_name.as_str()),
                net.filter(|_| is_supply(pad.role)),
            ]
        })
        .flatten()
        .collect();
    let is_free = |name: &String| !taken.contains(name.as_str());
    let mut found: Vec<PadPort> = Vec::new();
    for pad in &plan.pads {
        if !matches!(
            pad.role,
            PadRole::DigitalIn | PadRole::DigitalOut | PadRole::DigitalInout | PadRole::AnalogIo
        ) {
            continue;
        }
        let signal = pad.signal_name.as_deref().map(str::trim);
        let signal = signal.filter(|signal| !signal.is_empty()).and_then(split);
        let (signal, bit) = signal.unwrap_or((&pad.instance_name, None));
        let wanted = format!("{signal}_PAD");
        let numbered = (1..).map(|n| format!("{wanted}_{n}"));
        let port = std::iter::once(wanted.clone())
            .chain(numbered)
            .find(is_free);
        found.push(PadPort {
            port: port.unwrap_or_default(),
            bit,
            signal: signal.into(),
            direction: match pad.role {
                PadRole::DigitalIn => "input",
                PadRole::DigitalOut => "output",
                PadRole::DigitalInout => direction_of(signal, core),
                _ => "inout",
            },
            is_analog: pad.role == PadRole::AnalogIo,
        });
    }
    found
}

/// Which way the signal of a bidirectional pad goes. The design may only read it, or only drive it.
fn direction_of(signal: &str, core: &[NetlistPortInfo]) -> &'static str {
    let has = |endings: &[&str], direction: &str| {
        endings.iter().any(|ending| {
            let name = format!("{signal}{ending}");
            let mut ports = core.iter();
            ports.any(|port| port.name.eq_ignore_ascii_case(&name) && port.direction == direction)
        })
    };
    let own = |direction: &str| {
        let mut ports = core.iter();
        ports.any(|port| port.name == signal && port.direction == direction)
    };
    match (has(&PAD_INPUTS, "input"), has(&PAD_OUTPUTS, "output")) {
        (true, false) => "input",
        (false, true) => "output",
        (false, false) if own("input") => "input",
        (false, false) if own("output") => "output",
        _ => "inout",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project(backend: &str, enabled: bool) -> ProjectManifest {
        let pad = |instance: &str, role: &str, signal: Option<&str>| json!({ "instance_name": instance, "edge": "north", "order": 0, "role": role, "signal_name": signal });
        let pads = [
            pad("p_clk", "digital_in", Some("clk")),
            pad("p_d0", "digital_in", Some("d[0]")),
            pad("p_d1", "digital_in", Some("d[1]")),
            pad("p_q", "digital_out", Some("q")),
            pad("p_io", "digital_inout", Some("io")),
            pad("p_sense", "digital_inout", Some("sense")),
            pad("p_led", "digital_inout", Some("led")),
            pad("p_bias", "analog_io", None),
            pad("p_vdd", "vdd_core", Some("VDD")),
            pad("x_PAD", "digital_out", Some("x")),
        ];
        serde_json::from_value(json!({
            "id": "p", "name": "p", "domain": "digital", "pdk": "ihp-sg13g2", "backend_id": backend,
            "top_module": "core", "source_files": [], "target": { "kind": "local", "tool_root": null },
            "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            "floorplan": { "padring": {
                "enabled": enabled, "die_width_um": 1000.0, "die_height_um": 1000.0,
                "pad_ring_margin_um": 300.0, "pads": pads
            } }
        }))
        .unwrap()
    }

    fn core() -> Vec<NetlistPortInfo> {
        let ports = [
            ("clk", "input"),
            ("io_in", "input"),
            ("io_out", "output"),
            ("io_oe", "output"),
            ("sense", "input"),
            ("led_o", "output"),
        ];
        let port = |(name, direction): (&str, &str)| NetlistPortInfo {
            name: name.into(),
            direction: direction.into(),
            width: 1,
        };
        ports.map(port).into()
    }

    #[test]
    fn ports_go_the_way_that_the_design_uses_them() {
        let chip = ChipPorts::of(&project("orfs", true), &core()).unwrap();
        assert_eq!(chip.module, "core_chip");
        let ports = chip.ports.iter().map(|port| (port.name(), port.direction));
        let expected = [
            ("clk_PAD", "input"),
            ("d_PAD[0]", "input"),
            ("d_PAD[1]", "input"),
            ("q_PAD", "output"),
            ("io_PAD", "inout"),
            ("sense_PAD", "input"),
            ("led_PAD", "output"),
            ("p_bias_PAD", "inout"),
            // The pad has the usual name already.
            ("x_PAD_1", "output"),
        ];
        let expected = expected.map(|(name, direction)| (name.to_string(), direction));
        assert_eq!(ports.collect::<Vec<_>>(), expected);
        assert_eq!(chip.port_of("clk").as_deref(), Some("clk_PAD"));
        assert_eq!(chip.port_of("d[1]").as_deref(), Some("d_PAD[1]"));
        assert_eq!(chip.port_of("d").as_deref(), Some("d_PAD"));
        assert_eq!(chip.port_of("none"), None);
        let d = &chip.declared()[1];
        assert_eq!((d.name.as_str(), d.width), ("d_PAD", 2));

        // The bidirectional one is on both lists, and the analog one on none.
        let (inputs, outputs) = chip.sdc_ports(&["clk_PAD"]);
        let expected = "[get_ports {d_PAD[0] d_PAD[1] io_PAD sense_PAD}]";
        assert_eq!(inputs.as_deref(), Some(expected));
        let expected = "[get_ports {q_PAD io_PAD led_PAD x_PAD_1}]";
        assert_eq!(outputs.as_deref(), Some(expected));

        // Without the RTL, only the role of a pad tells something.
        let chip = ChipPorts::of(&project("orfs", true), &[]).unwrap();
        let sense = chip.ports.iter().find(|port| port.signal == "sense");
        assert_eq!(sense.unwrap().direction, "inout");
    }

    #[test]
    fn only_flows_that_build_the_padring_have_a_chip() {
        assert_eq!(ChipPorts::of(&project("orfs", false), &core()), None);
        assert_eq!(ChipPorts::of(&project("librelane", true), &core()), None);
    }
}

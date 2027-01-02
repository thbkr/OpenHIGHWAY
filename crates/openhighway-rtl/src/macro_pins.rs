//! What the pins of a hard macro are for, and the empty Verilog module that stands for it.

use openhighway_core::{MacroLefInfo, MacroPinRole, MacroPinSpec};

use crate::lexer::{after_group, is_identifier, split, tokens, without_comments};
use crate::macro_roles::{role_of_signal, roles_in_design};
use crate::selection::defines_module;
use crate::source::inside;

/// Of an input that nobody has measured, in pF.
const DEFAULT_CAPACITANCE: f64 = 0.02;
const MAX_NAMED: usize = 10;

/// A pin, or a bus of several pins such as `data[0]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Pin {
    pub spec: MacroPinSpec,
    /// Lowest and highest index of a bus.
    pub range: Option<(u32, u32)>,
    /// Whether the lowest index of the bus is on the left, as in `[0:7]`.
    pub is_ascending: bool,
}

impl Pin {
    pub fn is_supply(&self) -> bool {
        is_supply(self.spec.role)
    }

    /// The names of the pins in the LEF.
    pub fn bits(&self) -> Vec<String> {
        let name = &self.spec.name;
        match self.range {
            None => vec![name.clone()],
            Some((low, high)) => (low..=high).map(|i| format!("{name}[{i}]")).collect(),
        }
    }
}

pub fn is_supply(role: MacroPinRole) -> bool {
    matches!(role, MacroPinRole::Power | MacroPinRole::Ground)
}

/// `data[3]`: name and index.
fn bus_bit(name: &str) -> Option<(&str, u32)> {
    let (bus, index) = name.strip_suffix(']')?.rsplit_once('[')?;
    // Larger ones are none that a design could connect.
    let index = index.parse().ok().filter(|index| *index < 1 << 16)?;
    (!bus.is_empty()).then_some((bus, index))
}

/// What the name of a supply pin tells: `VDD`, `avdd1`, `vccd1`, `VGND`.
fn role_of_name(name: &str) -> Option<MacroPinRole> {
    const POWER: [&str; 18] = [
        "vdd", "avdd", "dvdd", "pvdd", "vdda", "vddd", "vddio", "vddh", "vddl", "vcc", "avcc",
        "dvcc", "vcca", "vccio", "vpwr", "vpb", "vdde", "vddarray",
    ];
    const GROUND: [&str; 17] = [
        "vss", "avss", "dvss", "pvss", "vssa", "vssio", "vsse", "gnd", "agnd", "dgnd", "pgnd",
        "gnda", "gndd", "vgnd", "vnb", "vsub", "vsubs",
    ];
    let name = name.to_ascii_lowercase();
    let plain = name.trim_end_matches(|c: char| c.is_ascii_digit() || "_!".contains(c));
    if POWER.contains(&plain) || name.starts_with("vccd") {
        Some(MacroPinRole::Power)
    } else if GROUND.contains(&plain) || name.starts_with("vssd") {
        Some(MacroPinRole::Ground)
    } else {
        None
    }
}

/// Lists names in a message.
pub fn listed<S: AsRef<str>>(names: &[S]) -> String {
    let shown: Vec<&str> = names.iter().take(MAX_NAMED).map(S::as_ref).collect();
    let mut text = shown.join(", ");
    if names.len() > MAX_NAMED {
        text += &format!(" and {} more", names.len() - MAX_NAMED);
    }
    text
}

/// The pins of a macro in the order of its LEF. The roles are the given ones, or else what the LEF
/// and the names tell. Also returns warnings.
pub fn classify(info: &MacroLefInfo, given: &[MacroPinSpec]) -> (Vec<Pin>, Vec<String>) {
    classify_by(info, given, |_| None)
}

/// Like [`classify`]. If neither the user nor the LEF tells what a pin is for, the instances of the macro in
/// a design do, or else the usual names of digital signals. Sources are given by path and text.
pub fn classify_in_design(
    info: &MacroLefInfo,
    given: &[MacroPinSpec],
    sources: &[(String, String)],
) -> (Vec<Pin>, Vec<String>) {
    let connected = roles_in_design(&info.macro_name, sources);
    classify_by(info, given, |name| {
        let role = connected.get(name).map(|role| (*role, Reason::Design));
        role.or_else(|| Some((role_of_signal(name)?, Reason::Name)))
    })
}

/// Why a pin has a role that neither the user nor the LEF has told.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reason {
    Design,
    Name,
}

fn classify_by(
    info: &MacroLefInfo,
    given: &[MacroPinSpec],
    guess: impl Fn(&str) -> Option<(MacroPinRole, Reason)>,
) -> (Vec<Pin>, Vec<String>) {
    let mut pins: Vec<Pin> = Vec::new();
    let mut warnings = Vec::new();
    let mut ambiguous = Vec::new();
    let mut guessed: Vec<(String, MacroPinRole, Reason)> = Vec::new();
    let mut is_used = vec![false; given.len()];
    let mut bits: Vec<usize> = Vec::new();
    for found in &info.pins {
        let bit = bus_bit(&found.name);
        let name = bit.map_or(found.name.as_str(), |(bus, _)| bus);
        if let Some((_, index)) = bit
            && let Some(i) = pins
                .iter()
                .position(|pin| pin.spec.name == name && pin.range.is_some())
        {
            let range = pins[i].range.get_or_insert((index, index));
            *range = (range.0.min(index), range.1.max(index));
            bits[i] += 1;
            continue;
        }
        let same = |spec: &MacroPinSpec| spec.name.trim() == name;
        let similar = |spec: &MacroPinSpec| spec.name.trim().eq_ignore_ascii_case(name);
        let spec = given.iter().position(same);
        let spec = spec.or_else(|| given.iter().position(similar));
        let role = match spec {
            Some(i) => {
                is_used[i] = true;
                given[i].role
            }
            None => {
                let has = |names: &[String]| names.contains(&found.name);
                let direction = found.direction.as_deref().unwrap_or_default();
                if has(&info.power_pins) {
                    MacroPinRole::Power
                } else if has(&info.ground_pins) {
                    MacroPinRole::Ground
                } else if let Some(role) = role_of_name(name) {
                    role
                } else if direction == "INPUT" {
                    MacroPinRole::DigitalIn
                } else if direction.starts_with("OUTPUT") {
                    MacroPinRole::DigitalOut
                } else if let Some((role, reason)) = guess(name) {
                    guessed.push((name.to_string(), role, reason));
                    role
                } else {
                    ambiguous.push(name.to_string());
                    MacroPinRole::AnalogIo
                }
            }
        };
        let capacitance = spec.and_then(|i| given[i].capacitance_pf);
        let capacitance = capacitance.unwrap_or(DEFAULT_CAPACITANCE);
        pins.push(Pin {
            spec: MacroPinSpec {
                name: name.into(),
                role,
                bus_width: None,
                capacitance_pf: (!is_supply(role)).then_some(capacitance),
            },
            range: bit.map(|(_, index)| (index, index)),
            is_ascending: false,
        });
        bits.push(1);
    }
    for (pin, bits) in pins.iter_mut().zip(bits) {
        let Some((low, high)) = pin.range else {
            continue;
        };
        let (name, width) = (&pin.spec.name, high - low + 1);
        pin.spec.bus_width = Some(width);
        if bits != width as usize {
            warnings.push(format!(
                "The bus {name}[{high}:{low}] has {bits} pins in the layout instead of {width}. Check the labels."
            ));
        }
        let same = |spec: &&MacroPinSpec| spec.name.trim().eq_ignore_ascii_case(name);
        let wanted = given.iter().find(same).and_then(|spec| spec.bus_width);
        if let Some(wanted) = wanted.filter(|wanted| *wanted != width) {
            warnings.push(format!(
                "The bus {name} has {width} bits in the layout, not {wanted}."
            ));
        }
    }
    for (reason, source) in [
        (Reason::Design, "how the RTL of the project uses them"),
        (Reason::Name, "their names"),
    ] {
        let of_role = |role, text: &str| {
            let names = guessed
                .iter()
                .filter(|(_, r, why)| (*r, *why) == (role, reason));
            let names: Vec<&str> = names.map(|(name, ..)| name.as_str()).collect();
            (!names.is_empty()).then(|| format!("{text} {}", listed(&names)))
        };
        let roles = [
            of_role(MacroPinRole::DigitalIn, "digital inputs:"),
            of_role(MacroPinRole::DigitalOut, "digital outputs:"),
        ];
        let roles: Vec<String> = roles.into_iter().flatten().collect();
        if !roles.is_empty() {
            warnings.push(format!(
                "The layout does not tell what these pins are for, but {source} {}. {}. Check their roles.",
                if reason == Reason::Design { "does" } else { "do" },
                capitalized(&roles.join("; "))
            ));
        }
    }
    if !ambiguous.is_empty() {
        warnings.push(format!(
            "The layout does not tell what these pins are for, so they are analog pins now: {}. Check their roles.",
            listed(&ambiguous)
        ));
    }
    let unused = given.iter().zip(is_used).filter(|(_, is_used)| !is_used);
    let unused: Vec<&str> = unused.map(|(spec, _)| spec.name.trim()).collect();
    if !unused.is_empty() {
        warnings.push(format!(
            "The layout has no pins {}. Put labels with these names on it, or remove them from the list.",
            listed(&unused)
        ));
    }
    (pins, warnings)
}

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}

fn verilog_name(name: &str) -> String {
    match is_identifier(name) {
        true => name.into(),
        // The space ends it.
        false => format!("\\{name} "),
    }
}

/// An empty module with the pins of the macro. `parameters` are those that instances set, with values that
/// mean nothing.
pub fn verilog(name: &str, pins: &[Pin], parameters: &[(String, String)]) -> String {
    let declare = |pin: &Pin| {
        let direction = match pin.spec.role {
            MacroPinRole::DigitalIn => "input",
            MacroPinRole::DigitalOut => "output",
            _ => "inout",
        };
        let range = match pin.range {
            Some((low, high)) if pin.is_ascending => format!("[{low}:{high}] "),
            Some((low, high)) => format!("[{high}:{low}] "),
            None => String::new(),
        };
        format!("    {direction} {range}{}", verilog_name(&pin.spec.name))
    };
    let (supplies, signals): (Vec<&Pin>, Vec<&Pin>) = pins.iter().partition(|pin| pin.is_supply());
    let signals: Vec<String> = signals.into_iter().map(declare).collect();
    let parameters: Vec<String> = parameters
        .iter()
        .map(|(name, value)| format!("    parameter {name} = {value}"))
        .collect();
    let parameters = match parameters.is_empty() {
        true => String::new(),
        false => format!("#(\n{}\n) ", parameters.join(",\n")),
    };
    let mut text = format!(
        "// The interface of the macro, without its contents.\n(* blackbox *)\nmodule {name} {parameters}(\n"
    );
    if !supplies.is_empty() {
        let supplies: Vec<String> = supplies.into_iter().map(declare).collect();
        let end = if signals.is_empty() { "" } else { "," };
        text += &format!(
            "`ifdef USE_POWER_PINS\n{}{end}\n`endif\n",
            supplies.join(",\n")
        );
    }
    if !signals.is_empty() {
        text += &format!("{}\n", signals.join(",\n"));
    }
    text + ");\nendmodule\n"
}

/// The empty module for a macro that the sources use without having one. None if they have it.
/// Sources are given by path and text.
pub fn macro_stub(info: &MacroLefInfo, name: &str, sources: &[(String, String)]) -> Option<String> {
    if sources.iter().any(|(_, text)| defines_module(text, name)) {
        return None;
    }
    let (pins, _) = classify(info, &[]);
    let parameters = given_parameters(name, sources);
    let parameters = parameters.into_iter().map(|name| (name, "0".to_string()));
    Some(verilog(name, &pins, &parameters.collect::<Vec<_>>()))
}

/// Finds out which way the buses go, which a LEF does not tell. Connections are made from the left, so the
/// empty module must be like the real one. That is given by the netlist of a tool.
pub fn read_directions(pins: &mut [Pin], netlist: &str, module: &str) {
    let mut lines = netlist.lines().map(str::trim_start);
    let is_start = |line: &str| {
        let rest = line.strip_prefix("module").map(str::trim_start);
        let name = rest.and_then(|rest| rest.split(['(', ' ', '#', ';']).next());
        name.is_some_and(|name| name.trim_start_matches('\\') == module)
    };
    if !lines.any(is_start) {
        return;
    }
    for line in lines.take_while(|line| !line.starts_with("endmodule")) {
        let is_port = ["input", "output", "inout"].iter().any(|kind| {
            let rest = line.strip_prefix(kind);
            rest.is_some_and(|rest| rest.starts_with([' ', '[']))
        });
        let range = line
            .split_once('[')
            .and_then(|(_, rest)| rest.split_once(']'));
        let Some((range, names)) = range.filter(|_| is_port) else {
            continue;
        };
        let ends = range.split_once(':');
        let ends = ends.map(|(left, right)| (left.trim().parse(), right.trim().parse()));
        let Some((Ok(left), Ok(right))) = ends else {
            continue;
        };
        let (left, right): (u32, u32) = (left, right);
        for name in names.split([',', ';']) {
            let name = name.trim().trim_start_matches('\\');
            for pin in pins.iter_mut().filter(|pin| pin.spec.name == name) {
                pin.is_ascending = pin.range == Some((left, right)) && left < right;
            }
        }
    }
}

/// Names of the parameters that instances of a module set: `#(.VERBOSE(0))`
pub fn given_parameters(module: &str, sources: &[(String, String)]) -> Vec<String> {
    let mut parameters: Vec<String> = Vec::new();
    for (_, text) in sources.iter().filter(|(_, text)| text.contains(module)) {
        let text = without_comments(text);
        let tokens = tokens(&text);
        let used = (0..tokens.len()).filter(|i| tokens[*i] == module);
        for list in used.filter(|i| tokens[i + 1..].starts_with(&["#", "("])) {
            let list = &tokens[list + 2..after_group(&tokens, list + 2)];
            for parameter in split(inside(list), ",") {
                if let [".", parameter, ..] = parameter
                    && !parameters.iter().any(|known| known == parameter)
                {
                    parameters.push(parameter.to_string());
                }
            }
        }
    }
    parameters
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::MacroPinGeometry;

    fn info(pins: &[(&str, Option<&str>)]) -> MacroLefInfo {
        let pins = pins.iter().map(|(name, direction)| MacroPinGeometry {
            name: name.to_string(),
            direction: direction.map(String::from),
            layer: None,
            bounds_um: None,
        });
        MacroLefInfo {
            lef_path: "m.lef".into(),
            macro_name: "m".into(),
            width_um: 1.0,
            height_um: 1.0,
            class_name: None,
            pins: pins.collect(),
            power_pins: vec!["supply".into()],
            ground_pins: vec![],
        }
    }

    fn spec(name: &str, role: MacroPinRole) -> MacroPinSpec {
        MacroPinSpec {
            name: name.into(),
            role,
            bus_width: None,
            capacitance_pf: None,
        }
    }

    #[test]
    fn roles_come_from_the_user_the_lef_and_the_names() {
        use MacroPinRole::*;
        let info = info(&[
            ("supply", None),
            ("AVDD1", None),
            ("vccd2", None),
            ("agnd", Some("INOUT")),
            ("VSS!", None),
            ("en", Some("INPUT")),
            ("ready", Some("OUTPUT TRISTATE")),
            ("vin", Some("INOUT")),
            ("Bias", None),
            ("vdd_ok", None),
        ]);
        let mut bias = spec("bias", DigitalInout);
        bias.capacitance_pf = Some(0.5);
        let (pins, warnings) = classify(&info, &[bias, spec("none", Power)]);
        let roles: Vec<MacroPinRole> = pins.iter().map(|pin| pin.spec.role).collect();
        let expected = [
            Power,
            Power,
            Power,
            Ground,
            Ground,
            DigitalIn,
            DigitalOut,
            AnalogIo,
            DigitalInout,
            AnalogIo,
        ];
        assert_eq!(roles, expected);
        // The spelling is that of the layout.
        assert_eq!(pins[8].spec.name, "Bias");
        assert_eq!(pins[8].spec.capacitance_pf, Some(0.5));
        assert_eq!(pins[5].spec.capacitance_pf, Some(DEFAULT_CAPACITANCE));
        assert_eq!(pins[0].spec.capacitance_pf, None);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains(": vin, vdd_ok."), "{warnings:?}");
        assert!(warnings[1].contains("no pins none."), "{warnings:?}");
    }

    #[test]
    fn a_design_and_names_tell_the_roles_that_are_missing() {
        use MacroPinRole::*;
        let info = info(&[
            ("supply", None),
            ("en", Some("INOUT")),
            ("d[0]", Some("INOUT")),
            ("d[1]", Some("INOUT")),
            ("cmp", None),
            ("ready", Some("INOUT")),
            ("vin", Some("INOUT")),
            ("trim", Some("INOUT")),
            ("sel", Some("OUTPUT")),
            ("bias", None),
        ]);
        let top = "module top (input [1:0] a, inout vin, output y);
            m u_m (.en(1'b1), .d(a), .cmp(y), .vin(vin), .sel(a[0]));
        endmodule";
        let sources = [("top.v".to_string(), top.to_string())];
        let (pins, warnings) = classify_in_design(&info, &[spec("trim", AnalogIo)], &sources);
        let roles: Vec<MacroPinRole> = pins.iter().map(|pin| pin.spec.role).collect();
        let expected = [
            Power, DigitalIn, DigitalIn, DigitalOut, DigitalOut, AnalogIo, AnalogIo, DigitalOut,
            AnalogIo,
        ];
        assert_eq!(roles, expected);
        assert_eq!(
            warnings,
            [
                "The layout does not tell what these pins are for, but how the RTL of the project uses them does. Digital inputs: en, d; digital outputs: cmp. Check their roles.",
                "The layout does not tell what these pins are for, but their names do. Digital outputs: ready. Check their roles.",
                "The layout does not tell what these pins are for, so they are analog pins now: bias. Check their roles.",
            ]
        );
        assert!(
            verilog("m", &pins, &[]).contains("    input en,\n    input [1:0] d,\n    output cmp")
        );
        // Without a design, only names are left.
        let (pins, _) = classify_in_design(&info, &[], &[]);
        assert_eq!(
            (pins[1].spec.role, pins[3].spec.role),
            (DigitalIn, AnalogIo)
        );
    }

    #[test]
    fn pins_with_an_index_are_a_bus() {
        let info = info(&[
            ("d[1]", Some("INPUT")),
            ("en", Some("INPUT")),
            ("d[0]", None),
            ("q[5]", Some("OUTPUT")),
            ("q[7]", Some("OUTPUT")),
        ]);
        let mut wide = spec("d", MacroPinRole::DigitalOut);
        wide.bus_width = Some(4);
        let (pins, warnings) = classify(&info, &[wide]);
        let names: Vec<&str> = pins.iter().map(|pin| pin.spec.name.as_str()).collect();
        assert_eq!(names, ["d", "en", "q"]);
        assert_eq!(pins[0].range, Some((0, 1)));
        assert_eq!(pins[0].spec.bus_width, Some(2));
        assert_eq!(pins[0].spec.role, MacroPinRole::DigitalOut);
        assert_eq!(pins[0].bits(), ["d[0]", "d[1]"]);
        assert_eq!((pins[1].range, pins[1].spec.bus_width), (None, None));
        assert_eq!(pins[2].range, Some((5, 7)));
        assert!(warnings[0].contains("2 bits in the layout, not 4"));
        assert!(warnings[1].contains("q[7:5] has 2 pins in the layout instead of 3"));
        assert_eq!(warnings.len(), 2);
    }

    fn pin(name: &str, role: MacroPinRole, range: Option<(u32, u32)>) -> Pin {
        Pin {
            spec: spec(name, role),
            range,
            is_ascending: false,
        }
    }

    fn pins() -> Vec<Pin> {
        vec![
            pin("en", MacroPinRole::DigitalIn, None),
            pin("q", MacroPinRole::DigitalOut, Some((0, 1))),
            pin("vin", MacroPinRole::AnalogIo, None),
            pin("VDD!", MacroPinRole::Power, None),
            pin("vss", MacroPinRole::Ground, None),
        ]
    }

    #[test]
    fn stubs_have_all_pins() {
        let expected = "\
(* blackbox *)
module stage (
`ifdef USE_POWER_PINS
    inout \\VDD! ,
    inout vss,
`endif
    input en,
    output [1:0] q,
    inout vin
);
endmodule
";
        let text = verilog("stage", &pins(), &[]);
        assert_eq!(text.split_once('\n').unwrap().1, expected);
        // No comma is left if there are only some of them.
        let text = verilog("stage", &pins()[3..], &[]);
        assert!(text.contains("    inout vss\n`endif\n);"), "{text}");
        let text = verilog("stage", &pins()[..1], &[]);
        assert!(text.contains("module stage (\n    input en\n);"), "{text}");
    }

    #[test]
    fn sources_get_stubs_for_macros_that_they_only_use() {
        let info = info(&[
            ("clk", Some("INPUT")),
            ("q[0]", Some("OUTPUT")),
            ("q[1]", None),
        ]);
        let top = "module top; // ram #(.NO(1)) u_no ();
            ram #(.VERBOSE(0), .DELAY((1 + 2))) u_a (); ram #(.DELAY(3)) u_b (); ram u_c ();
        endmodule";
        let stub = |text: &str| macro_stub(&info, "ram", &[("top.v".into(), text.into())]);
        let text = stub(top).unwrap();
        let expected = "(* blackbox *)
module ram #(
    parameter VERBOSE = 0,
    parameter DELAY = 0
) (
    input clk,
    output [1:0] q
);
endmodule
";
        assert!(text.ends_with(expected), "{text}");
        assert!(
            stub("module top; ram u_c (); endmodule")
                .unwrap()
                .contains("module ram (\n")
        );
        assert_eq!(stub(&format!("{top} module ram; endmodule")), None);
    }

    #[test]
    fn buses_keep_their_directions() {
        let input = Some("INPUT");
        let names = ["a[0]", "a[1]", "b[3]", "b[4]", "c[0]", "c[1]", "d"];
        let info = info(&names.map(|name| (name, input)));
        let (mut pins, _) = classify(&info, &[]);
        // As written by OpenROAD and by Yosys.
        let netlist = "module sub (a, b);\n input [4:3] a;\n input [1:0] c;\nendmodule\n\
            (* top =  1  *)\nmodule ram (a,\n    b);\n input [0:1] a;\n  input [4:3] b;\n  wire [0:1] c;\n\
            input [0:1] \\c ;\n input d;\nendmodule\nmodule rams (b);\n input [3:4] b;\nendmodule\n";
        read_directions(&mut pins, netlist, "ram");
        let text = verilog("ram", &pins, &[("W".into(), "8".into())]);
        let expected = "module ram #(\n    parameter W = 8\n) (\n    input [0:1] a,\n    input [4:3] b,\n    input [0:1] c,\n    input d\n);";
        assert!(text.contains(expected), "{text}");
    }
}

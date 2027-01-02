//! What a design and the names of pins tell about the pins of a hard macro whose layout does not say.

use openhighway_core::MacroPinRole;
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::classify::File;
use crate::code::{Connection, Instance, Item, Part, Statement, expand, items};
use crate::lexer::{is_identifier, without_comments};
use crate::source::{Direction, Module, Port};
use crate::top::{clock_rank, is_reset_name};

/// Signals of a module by what the module does with them.
#[derive(Default)]
struct Signals<'a> {
    /// The module or something in it gives them their values.
    driven: HashSet<&'a str>,
    /// The module or something in it needs their values.
    read: HashSet<&'a str>,
}

fn names<'t, 'a>(tokens: Part<'t, 'a>) -> impl Iterator<Item = &'a str> + 't {
    tokens.iter().copied().filter(|token| is_identifier(token))
}

/// The signals of `a`, `a[3:0]` and `{a, b[1]}`, without those of the indexes. None for anything that has a
/// value of its own, such as `~a` and `1'b1`.
fn nets<'a>(expression: Part<'_, 'a>) -> Option<Vec<&'a str>> {
    let mut found = Vec::new();
    let mut depth = 0;
    for token in expression {
        match *token {
            "[" => depth += 1,
            "]" => depth -= 1,
            _ if depth > 0 => {}
            "{" | "}" | "," => {}
            name if is_identifier(name) => found.push(name),
            _ => return None,
        }
    }
    Some(found)
}

impl<'a> Signals<'a> {
    fn drive(&mut self, target: Part<'_, 'a>) {
        match nets(target) {
            Some(nets) => self.driven.extend(nets),
            // Such as members of a structure.
            None => self.driven.extend(names(target).take(1)),
        }
    }

    fn statement(&mut self, statement: &Statement<'_, 'a>) {
        match statement {
            Statement::Block(statements) => statements.iter().for_each(|s| self.statement(s)),
            Statement::Choice {
                condition,
                branches,
                ..
            } => {
                self.read.extend(names(condition));
                branches.iter().for_each(|s| self.statement(s));
            }
            Statement::Loop { body, .. } => self.statement(body),
            Statement::Assign(assignment) => {
                self.drive(assignment.target);
                self.read.extend(names(assignment.value));
            }
            Statement::Declaration(_) | Statement::Macro(_) => {}
        }
    }
}

/// The modules of a design by name, and the instances of a macro in one of them.
struct Finder<'m, 's, 'a> {
    modules: &'m HashMap<&'a str, &'s Module<'a>>,
    name: &'m str,
}

/// The pins of an instance with what is connected to them.
type Connected<'t, 'a> = Vec<(&'a str, Part<'t, 'a>)>;

impl<'a> Finder<'_, '_, 'a> {
    /// Looks at everything except for the macro, whose instances are added to `found`.
    fn collect<'t>(
        &self,
        items: &[Item<'t, 'a>],
        signals: &mut Signals<'a>,
        found: &mut Vec<Connected<'t, 'a>>,
    ) {
        for item in items {
            match item {
                Item::Declaration(declaration) => {
                    // Nothing but the module itself can give one its value.
                    if declaration.data_type.contains(&"reg") {
                        signals.driven.insert(declaration.name);
                    }
                }
                Item::Assign(assignment) => {
                    signals.drive(assignment.target);
                    signals.read.extend(names(assignment.value));
                }
                Item::Process(process) => {
                    for edge in &process.edges {
                        signals.read.extend(names(edge.signal));
                    }
                    signals.statement(&process.body);
                }
                Item::Instance(instance) if instance.module == self.name => {
                    let pins = instance.ports.iter().filter_map(|port| match port {
                        Connection::Named(pin, value) => Some((*pin, *value)),
                        // The order of the pins is not known.
                        Connection::Positional(_) | Connection::All => None,
                    });
                    found.push(pins.collect());
                }
                Item::Instance(instance) => self.connect(instance, signals),
                Item::If { then, other, .. } => {
                    self.collect(then, signals, found);
                    self.collect(other, signals, found);
                }
                Item::For { body, .. } => self.collect(body, signals, found),
                Item::Block { items, .. } => self.collect(items, signals, found),
                Item::Macro(_) => {}
            }
        }
    }

    /// What an instance of another module does with the signals.
    fn connect(&self, instance: &Instance<'_, 'a>, signals: &mut Signals<'a>) {
        let Some(module) = self.modules.get(instance.module) else {
            return;
        };
        let mut use_port = |port: &Port<'a>, value: Part<'_, 'a>| match port.direction {
            Some(Direction::Output) => signals.drive(value),
            Some(Direction::Input) => signals.read.extend(names(value)),
            _ => {}
        };
        let mut ports = module.ports.iter();
        for connection in &instance.ports {
            match connection {
                Connection::Named(name, value) => {
                    if let Some(port) = module.ports.iter().find(|port| port.name == *name) {
                        use_port(port, value);
                    }
                }
                Connection::Positional(value) => {
                    if let Some(port) = ports.next() {
                        use_port(port, value);
                    }
                }
                Connection::All => {
                    for port in &module.ports {
                        use_port(port, &[port.name]);
                    }
                }
            }
        }
    }
}

/// What a module needs of a pin that is connected to a value.
fn role_in(module: &Module, signals: &Signals, value: Part) -> Option<MacroPinRole> {
    if value.is_empty() {
        return None;
    }
    // Only an input can have a value that is not a signal.
    let Some(nets) = nets(value) else {
        return Some(MacroPinRole::DigitalIn);
    };
    let is_port = |net: &str, direction: Direction| {
        let mut ports = module.ports.iter();
        ports.any(|port| port.name == net && port.direction == Some(direction))
    };
    let any = |is_it: &dyn Fn(&str) -> bool| nets.iter().any(|net| is_it(net));
    if any(&|net| is_port(net, Direction::Inout)) {
        Some(MacroPinRole::AnalogIo)
    } else if any(&|net| signals.driven.contains(net) || is_port(net, Direction::Input)) {
        Some(MacroPinRole::DigitalIn)
    } else if any(&|net| signals.read.contains(net) || is_port(net, Direction::Output)) {
        Some(MacroPinRole::DigitalOut)
    } else {
        None
    }
}

/// The roles that the pins of a macro have in a design, by the name of the pin or bus. Sources are given by
/// path and text. Pins that are only connected to those of other macros are missing, and so are those that
/// two instances use differently.
pub fn roles_in_design(name: &str, sources: &[(String, String)]) -> BTreeMap<String, MacroPinRole> {
    if !sources.iter().any(|(_, text)| text.contains(name)) {
        return BTreeMap::new();
    }
    let texts = sources.iter().map(|(_, text)| without_comments(text));
    let texts: Vec<String> = texts.collect();
    let files = sources.iter().zip(&texts);
    let files: Vec<File> = files
        .map(|((path, _), text)| File::new(path, text))
        .collect();
    let defines = files.iter().flat_map(|file| &file.source.defines);
    let defines = defines.map(|(name, value)| (*name, value)).collect();
    let modules = || files.iter().flat_map(|file| &file.source.modules);
    let finder = Finder {
        modules: &modules().map(|module| (module.name, module)).collect(),
        name,
    };
    let mut roles: BTreeMap<String, Vec<MacroPinRole>> = BTreeMap::new();
    for module in modules().filter(|module| module.body.contains(&name)) {
        let body = expand(&module.body, &defines);
        let (mut signals, mut instances) = (Signals::default(), Vec::new());
        finder.collect(&items(&body), &mut signals, &mut instances);
        for (pin, value) in instances.into_iter().flatten() {
            if let Some(role) = role_in(module, &signals, value) {
                roles.entry(pin.into()).or_default().push(role);
            }
        }
    }
    let agreed = roles.into_iter().filter_map(|(pin, roles)| {
        let first = *roles.first()?;
        let is_analog = roles.contains(&MacroPinRole::AnalogIo);
        let role = match is_analog {
            true => MacroPinRole::AnalogIo,
            false => first,
        };
        (is_analog || roles.iter().all(|role| *role == first)).then_some((pin, role))
    });
    agreed.collect()
}

/// The one of some modules that has an instance at a line of a file, which starts at 1.
pub fn instance_at<'n>(text: &str, line: u32, modules: &[&'n str]) -> Option<&'n str> {
    let text = without_comments(text);
    let line_of = |at: usize| text[..at].matches('\n').count() as u32 + 1;
    let is_instance = |name: &&&str| {
        text.match_indices(**name).any(|(at, _)| {
            let is_part =
                |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || "_$".contains(c));
            let rest = &text[at + name.len()..];
            if is_part(text[..at].chars().next_back()) || is_part(rest.chars().next()) {
                return false;
            }
            let next = rest.trim_start().chars().next();
            let has_name = next.is_some_and(|c| c == '#' || c == '_' || c.is_ascii_alphabetic());
            let end = at + name.len() + rest.find(';').unwrap_or(rest.len());
            has_name && (line_of(at)..=line_of(end)).contains(&line)
        })
    };
    modules.iter().find(is_instance).copied()
}

/// Whether a pin is an input or an output of digital circuits, as far as its name follows the usual rules:
/// `en`, `rst_n`, `trim`, `data_o`, `ready`. None for names such as `vin` and `out`, which analog pins have too.
pub(crate) fn role_of_signal(name: &str) -> Option<MacroPinRole> {
    const SINGLE_INPUTS: [&str; 3] = ["d", "di", "s"];
    const SINGLE_OUTPUTS: [&str; 4] = ["q", "qn", "qb", "do"];
    #[rustfmt::skip]
    const INPUTS: [&str; 32] = [
        "en", "ena", "enb", "enable", "dis", "disable", "pd", "pdn", "pwdn", "powerdown", "sleep",
        "standby", "stdby", "start", "sel", "select", "mode", "trim", "ctrl", "cfg", "config", "din",
        "wdata", "addr", "we", "web", "wen", "cs", "csb", "cen", "req", "load",
    ];
    #[rustfmt::skip]
    const OUTPUTS: [&str; 16] = [
        "dout", "rdata", "ready", "rdy", "valid", "vld", "eoc", "done", "busy", "lock", "locked", "ok",
        "pgood", "irq", "ack", "flag",
    ];
    /// Digital, but in any direction.
    const OTHERS: [&str; 3] = ["data", "code", "bits"];
    /// Those that make clocks and resets have them as outputs.
    const SOURCES: [&str; 7] = ["osc", "vco", "dco", "pll", "ring", "por", "porb"];
    let name = name.to_ascii_lowercase();
    let without_index = |part: &'_ str| part.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let parts: Vec<&str> = name
        .split('_')
        .map(|part| &part[..without_index(part)])
        .filter(|part| !part.is_empty())
        .collect();
    let has = |words: &[&str]| parts.iter().any(|part| words.contains(part));
    let is_control = || clock_rank(&name).is_some() || is_reset_name(&name);
    if let [only] = parts[..] {
        if SINGLE_INPUTS.contains(&only) {
            return Some(MacroPinRole::DigitalIn);
        }
        if SINGLE_OUTPUTS.contains(&only) {
            return Some(MacroPinRole::DigitalOut);
        }
    }
    let is_digital = has(&INPUTS) || has(&OUTPUTS) || has(&OTHERS) || is_control();
    if !is_digital {
        return None;
    }
    match (parts.first(), parts.last()) {
        (_, Some(&("i" | "in"))) | (Some(&"i"), _) => Some(MacroPinRole::DigitalIn),
        (_, Some(&("o" | "out"))) | (Some(&"o"), _) => Some(MacroPinRole::DigitalOut),
        _ if has(&OUTPUTS) => Some(MacroPinRole::DigitalOut),
        _ if has(&INPUTS) => Some(MacroPinRole::DigitalIn),
        _ if is_control() && !has(&SOURCES) => Some(MacroPinRole::DigitalIn),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MacroPinRole::{AnalogIo, DigitalIn, DigitalOut};

    fn roles(sources: &[&str]) -> Vec<(String, MacroPinRole)> {
        let sources = sources.iter().enumerate();
        let sources: Vec<(String, String)> = sources
            .map(|(i, text)| (format!("{i}.sv"), text.to_string()))
            .collect();
        roles_in_design("adc", &sources).into_iter().collect()
    }

    fn expected(roles: &[(&str, MacroPinRole)]) -> Vec<(String, MacroPinRole)> {
        let roles = roles.iter().map(|(pin, role)| (pin.to_string(), *role));
        roles.collect()
    }

    #[test]
    fn a_design_tells_what_the_pins_of_a_macro_are_for() {
        let top = "`define NONE 2'b0
        module top (input clk, input logic [3:0] a, inout vin, input vref, output [7:0] code, output ok);
          reg en; wire q, eoc, bias, sum; wire [1:0] gain = a[1:0]; logic sel; wire tie;
          // adc u_old (.vin(1'b0));
          always @(posedge clk) begin en <= a[0]; if (q) sel <= ~a[1]; end
          stage u_stage (.x(eoc), .y(sum));
          other u_other (.bias(bias));
          adc #(.N(8)) u_adc (.clk(clk), .en(en), .sel, .gain(gain), .code({code[7:4], code[3:0]}),
            .q(q), .eoc(eoc), .sum(sum), .vin(vin), .vref(vref), .bias(bias), .mode(`NONE),
            .en_n(~en), .bit_no(a[tie]), .open(), .ok(ok));
        endmodule";
        let stage = "module stage (input x, output y); assign y = x; endmodule";
        let found = roles(&[top, stage]);
        let all = [
            ("bit_no", DigitalIn),
            ("clk", DigitalIn),
            ("code", DigitalOut),
            ("en", DigitalIn),
            ("en_n", DigitalIn),
            ("eoc", DigitalOut),
            ("gain", DigitalIn),
            ("mode", DigitalIn),
            ("ok", DigitalOut),
            ("q", DigitalOut),
            ("sel", DigitalIn),
            ("sum", DigitalIn),
            ("vin", AnalogIo),
            ("vref", DigitalIn),
        ];
        // `bias` only goes to another macro, and `open` to nothing.
        assert_eq!(found, expected(&all));
        assert!(roles(&["module top; endmodule"]).is_empty());
    }

    #[test]
    fn several_instances_have_to_agree() {
        let top = "module top (input a, inout pad, output y);
          wire x, z; assign x = a; assign y = z;
          if (1) begin : g adc u_a (.p(x), .r(x), .s(x)); end
          for (genvar i = 0; i < 2; i++) begin adc u_b [1:0] (.p(a), .r(z), .s(pad)); end
        endmodule";
        let all = [("p", DigitalIn), ("s", AnalogIo)];
        assert_eq!(roles(&[top]), expected(&all));
        // Without names, the pins are not known.
        assert!(roles(&["module top (input a); adc u_a (a); endmodule"]).is_empty());
    }

    #[test]
    fn instances_have_several_lines() {
        let text = "module top (input a);\n  /* adc\n */ my_adc u_b (.a(a));\n  adc #(.N(1))\n    u_adc (\n      .a(a));\n  wire adc;\nendmodule\n";
        let at = |line| instance_at(text, line, &["dac", "adc"]);
        for line in 4..=6 {
            assert_eq!(at(line), Some("adc"), "{line}");
        }
        for line in [1, 2, 3, 7, 8, 20] {
            assert_eq!(at(line), None, "{line}");
        }
    }

    #[test]
    fn usual_names_tell_the_direction() {
        for name in [
            "en", "EN_LDO", "bias_en", "clk", "clk_i", "rst_n", "d", "D0", "trim", "sel1",
            "i_data", "data_in", "pd", "vref_sel",
        ] {
            assert_eq!(role_of_signal(name), Some(DigitalIn), "{name}");
        }
        for name in [
            "q", "QB", "dout", "data_o", "clk_out", "ready", "vdd_ok", "eoc", "o_data", "pll_lock",
        ] {
            assert_eq!(role_of_signal(name), Some(DigitalOut), "{name}");
        }
        for name in [
            "vin", "out", "in", "inp", "ibias", "vref", "bias", "iref_out", "v_i", "osc_clk",
            "por", "data", "a",
        ] {
            assert_eq!(role_of_signal(name), None, "{name}");
        }
    }
}

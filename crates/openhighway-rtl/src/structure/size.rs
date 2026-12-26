//! Estimates the size of small designs from their code. Synthesis would tell it exactly, but takes tools
//! and time.

use std::collections::{HashMap, HashSet};

use super::{MAX_DEPTH, Parsed, Place, Structure, is_standard_cell};
use crate::code::{Assignment, Instance, Item, Part, Statement, items};
use crate::lexer::{after_group, is_identifier, split};
use crate::top::Top;

/// Sizes of one bit in NAND gates, fitted to what ORFS makes of small counters, state machines, converters
/// and arithmetic for sky130hd.
const REGISTER: u64 = 6;
/// What a register needs besides to be reset, or to keep its value.
const HOLD: u64 = 2;
const ADDER: u64 = 8;
/// Adds a constant, as counters do.
const INCREMENTER: u64 = 2;
/// Tells which of two signals is larger.
const COMPARATOR: u64 = 4;
const MULTIPLEXER: u64 = 1;
const XOR: u64 = 2;
const GATE: u64 = 1;
/// Of each bit that a variable index may choose for a value: finds out if it is the one, and otherwise keeps
/// what it has.
const CHOSEN_BIT: u64 = 4;
/// Of one bit of both factors.
const MULTIPLIER: u64 = 6;
const STANDARD_CELL: u64 = 3;

/// Designs with more instances are not small.
const MAX_VISITED: usize = 1000;

struct Signal {
    bits: u64,
    is_array: bool,
    is_register: bool,
    /// If it only gets a value under some condition.
    is_held: bool,
}

struct Count<'w, 's, 't, 'a> {
    structure: &'w Structure<'s, 'a>,
    parsed: &'w Parsed<'t, 'a>,
    macros: &'w [&'w str],
    gates: u64,
    limit: u64,
    visited: usize,
    /// Calculations of the current module. Synthesis shares those that are the same.
    shared: HashSet<[&'t str; 3]>,
}

type Signals<'a> = HashMap<&'a str, Signal>;

impl<'s, 'a> Structure<'s, 'a> {
    /// About how many NAND gates with two inputs have the size of a design. None if they are more than
    /// `limit`, or if the design has something whose size cannot be told, such as a black box. Those of
    /// `macros` do not count.
    pub(crate) fn gates(
        &self,
        top: Top<'s, 'a>,
        parameters: &HashMap<String, i64>,
        macros: &[&str],
        limit: u64,
    ) -> Option<u64> {
        let mut bodies = self.bodies(top);
        bodies.retain(|name, _| !macros.contains(name));
        let mut words = bodies.values().flatten();
        if words.any(|word| ["`", "function", "task"].contains(word)) {
            return None;
        }
        let parsed: Parsed = bodies.iter().map(|(name, b)| (*name, items(b))).collect();
        let mut count = Count {
            structure: self,
            parsed: &parsed,
            macros,
            gates: 0,
            limit,
            visited: 0,
            shared: HashSet::new(),
        };
        count.module(top, parameters, 0)?;
        Some(count.gates)
    }
}

impl<'s, 't, 'a: 't> Count<'_, 's, 't, 'a> {
    fn add(&mut self, gates: u64, times: u64) -> Option<()> {
        self.gates = self.gates.checked_add(gates.checked_mul(times)?)?;
        (self.gates <= self.limit).then_some(())
    }

    fn module(
        &mut self,
        module: Top<'s, 'a>,
        values: &HashMap<String, i64>,
        depth: usize,
    ) -> Option<()> {
        self.visited += 1;
        let parsed = self.parsed;
        let items = parsed.get(module.module.name)?;
        // Without any code, it only tells the ports of something else.
        let is_stub = items.iter().all(|i| matches!(i, Item::Declaration(_)));
        if is_stub || self.visited > MAX_VISITED || depth > MAX_DEPTH {
            return None;
        }
        let place = Place {
            module,
            prefix: "",
            values,
            depth,
        };
        let mut signals = Signals::new();
        let shared = std::mem::take(&mut self.shared);
        for port in &module.module.ports {
            self.declare(
                port.name,
                &port.data_type,
                &port.unpacked,
                &place,
                &mut signals,
            )?;
        }
        self.items(items, &place, &mut signals)?;
        self.shared = shared;
        signals
            .values()
            .try_for_each(|signal| self.register(signal))
    }

    /// Counts a signal if it turned out to be a register.
    fn register(&mut self, signal: &Signal) -> Option<()> {
        let hold = if signal.is_held { HOLD } else { 0 };
        self.add(
            REGISTER + hold,
            if signal.is_register { signal.bits } else { 0 },
        )
    }

    fn declare(
        &mut self,
        name: &'a str,
        data_type: &[&str],
        unpacked: &[&str],
        place: &Place<'_, 's, 'a>,
        signals: &mut Signals<'a>,
    ) -> Option<()> {
        let signal = Signal {
            bits: self.structure.scope(place).width(data_type, unpacked)?,
            is_array: !unpacked.is_empty(),
            is_register: false,
            is_held: false,
        };
        // The block of a loop has signals of its own each time.
        match signals.insert(name, signal) {
            Some(previous) => self.register(&previous),
            None => Some(()),
        }
    }

    fn items(
        &mut self,
        items: &[Item<'_, 'a>],
        place: &Place<'_, 's, 'a>,
        signals: &mut Signals<'a>,
    ) -> Option<()> {
        for item in items {
            match item {
                Item::Declaration(d) => {
                    self.declare(d.name, d.data_type, d.unpacked, place, signals)?;
                }
                Item::Assign(assignment) => self.assignment(assignment, false, false, signals)?,
                Item::Process(process) => {
                    let is_register = !process.edges.is_empty();
                    self.statement(&process.body, is_register, false, place, signals)?;
                }
                Item::Instance(instance) => self.instance(instance, place)?,
                Item::If {
                    condition,
                    then,
                    other,
                } => {
                    let holds = self.structure.scope(place).evaluate(condition);
                    if holds != Some(0) {
                        self.items(then, place, signals)?;
                    }
                    if holds.is_none_or(|value| value == 0) {
                        self.items(other, place, signals)?;
                    }
                }
                Item::For { header, body } => {
                    let (variable, indexes) = self.structure.indexes(header, place)?;
                    for index in indexes {
                        let mut values = place.values.clone();
                        values.insert(variable.into(), index);
                        let place = Place {
                            values: &values,
                            ..*place
                        };
                        self.items(body, &place, signals)?;
                    }
                }
                Item::Block { items, .. } => self.items(items, place, signals)?,
            }
        }
        Some(())
    }

    fn instance(&mut self, instance: &Instance<'_, 'a>, place: &Place<'_, 's, 'a>) -> Option<()> {
        if self.macros.contains(&instance.module) {
            return Some(());
        }
        let structure = self.structure;
        let evaluate = |tokens| structure.scope(place).evaluate(tokens);
        let count = match split(instance.range, ":")[..] {
            [] => 1,
            [size] => u64::try_from(evaluate(size)?).ok()?,
            [high, low] => evaluate(high)?.abs_diff(evaluate(low)?).checked_add(1)?,
            _ => return None,
        };
        if is_standard_cell(instance.module) {
            return self.add(STANDARD_CELL, count);
        }
        let module = *structure.modules.get(instance.module)?;
        if module.module.is_other {
            return None;
        }
        let values = structure.parameters(instance, module, place);
        (0..count).try_for_each(|_| self.module(module, &values, place.depth + 1))
    }

    fn statement(
        &mut self,
        statement: &Statement<'_, 'a>,
        is_register: bool,
        is_choice: bool,
        place: &Place<'_, 's, 'a>,
        signals: &mut Signals<'a>,
    ) -> Option<()> {
        match statement {
            Statement::Block(statements) => statements
                .iter()
                .try_for_each(|s| self.statement(s, is_register, is_choice, place, signals)),
            Statement::Choice {
                condition,
                branches,
            } => {
                self.expression(condition, 1, signals)?;
                branches
                    .iter()
                    .try_for_each(|s| self.statement(s, is_register, true, place, signals))
            }
            Statement::Loop { body, .. } => {
                self.statement(body, is_register, is_choice, place, signals)
            }
            Statement::Declaration(d) => {
                self.declare(d.name, d.data_type, d.unpacked, place, signals)
            }
            Statement::Assign(assignment) => {
                self.assignment(assignment, is_register, is_choice, signals)
            }
        }
    }

    fn assignment(
        &mut self,
        assignment: &Assignment<'_, 'a>,
        is_register: bool,
        is_choice: bool,
        signals: &mut Signals<'a>,
    ) -> Option<()> {
        let targets = operands(assignment.target, signals);
        let bits = targets.iter().map(|(_, bits)| bits).sum::<u64>().max(1);
        for (name, _) in targets {
            let signal = signals.get_mut(name)?;
            signal.is_register |= is_register;
            signal.is_held |= is_choice;
        }
        // Choices between constants need less.
        let is_constant = operands(assignment.value, signals).is_empty();
        let choice = if is_constant { bits.div_ceil(2) } else { bits };
        self.add(GATE, if is_choice { choice } else { 0 })?;
        self.add(CHOSEN_BIT, chosen_bits(assignment.target, signals))?;
        self.add(ADDER, if assignment.is_update { bits } else { 0 })?;
        self.expression(assignment.value, bits, signals)
    }

    /// `bits` is the size of what the value is for.
    fn expression(&mut self, value: Part<'_, 'a>, bits: u64, signals: &Signals<'a>) -> Option<()> {
        let is_call = |pair: &[&str]| is_identifier(pair[0]) && pair[1] == "(";
        if value.windows(2).any(is_call) {
            return None;
        }
        let used = operands(value, signals);
        let bits = used.iter().map(|(_, bits)| *bits).fold(bits, u64::max);
        for (name, _) in used {
            // One of its words is chosen.
            let signal = signals.get(name).filter(|signal| signal.is_array);
            self.add(GATE, signal.map_or(0, |signal| signal.bits))?;
        }
        let is_operator = |token: &&str| "+-*/%&|^~!<>=?".contains(*token);
        let mut i = 0;
        while i < value.len() {
            let length = value[i..]
                .iter()
                .take_while(|token| is_operator(token))
                .count();
            if length == 0 {
                i = if value[i] == "[" {
                    after_group(value, i)
                } else {
                    i + 1
                };
                continue;
            }
            let operator = value[i..i + length].concat();
            let sides = [
                operand_before(&value[..i]),
                operand_after(&value[i + length..]),
            ];
            i += length;
            let is_constant =
                sides.map(|side| side.is_some_and(|name| !signals.contains_key(name)));
            if is_constant == [true, true] {
                continue;
            }
            if let [Some(left), Some(right)] = sides
                && !self.shared.insert([left, value[i - length], right])
            {
                continue;
            }
            let is_shift = operator.starts_with("<<") || operator.starts_with(">>");
            let has = |characters: &[char]| operator.contains(characters);
            let gates = match &operator {
                _ if is_shift => {
                    let is_variable = value[i..].iter().find(|token| **token != "(");
                    let is_variable = is_variable.is_some_and(|name| signals.contains_key(name));
                    let stages = if is_variable { bits.ilog2() + 1 } else { 0 };
                    MULTIPLEXER * u64::from(stages)
                }
                _ if has(&['*', '/', '%']) => MULTIPLIER.checked_mul(bits)?,
                _ if has(&['+', '-']) && is_constant.contains(&true) => INCREMENTER,
                _ if has(&['+', '-']) => ADDER,
                _ if has(&['<', '>', '=']) && is_constant.contains(&true) => GATE,
                _ if has(&['<', '>']) => COMPARATOR,
                _ if has(&['=']) => XOR,
                _ if has(&['^']) => XOR,
                _ if has(&['?']) && is_constant[1] => 0,
                _ if has(&['?']) => MULTIPLEXER,
                _ => GATE,
            };
            self.add(gates, bits)?;
        }
        Some(())
    }
}

/// The number of bits of which variable indexes choose one.
fn chosen_bits(tokens: Part<'_, '_>, signals: &Signals<'_>) -> u64 {
    let chosen = tokens.iter().enumerate().filter_map(|(i, name)| {
        let signal = signals.get(name).filter(|signal| !signal.is_array)?;
        let index = &tokens[i + 1..after_group(tokens, i + 1)];
        let is_variable = index.first() == Some(&"[")
            && !index.contains(&":")
            && index.iter().any(|name| signals.contains_key(name));
        is_variable.then_some(signal.bits)
    });
    chosen.sum()
}

/// The name or number in front of an operator. None if it is an expression of its own.
fn operand_before<'a>(tokens: Part<'_, 'a>) -> Option<&'a str> {
    tokens.last().copied().filter(|token| is_operand(token))
}

/// The same for what follows after an operator.
fn operand_after<'a>(tokens: Part<'_, 'a>) -> Option<&'a str> {
    // The size of a number is not part of its value.
    let value = match tokens {
        [size, "'", value, ..] if is_operand(size) => value,
        ["'", value, ..] => value,
        [_, "[" | "(" | "." | "::", ..] => return None,
        [value, ..] => value,
        [] => return None,
    };
    Some(*value).filter(|token| is_operand(token))
}

fn is_operand(token: &str) -> bool {
    is_identifier(token) || token.starts_with(|c: char| c.is_ascii_digit())
}

/// The signals of an expression with the number of bits that are used of them, without those that choose
/// some bits of others.
fn operands<'a>(tokens: Part<'_, 'a>, signals: &Signals<'a>) -> Vec<(&'a str, u64)> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let name = tokens[i];
        i += 1;
        if name == "[" {
            i = after_group(tokens, i - 1);
        } else if let Some(signal) = signals.get(name) {
            let is_bit = tokens.get(i) == Some(&"[")
                && !signal.is_array
                && !tokens[i..after_group(tokens, i)].contains(&":");
            found.push((name, if is_bit { 1 } else { signal.bits }));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::File;
    use crate::lexer::without_comments;
    use crate::top::find_module;

    fn gates(code: &str, limit: u64) -> Option<u64> {
        let code = without_comments(code);
        let file = File::new("top.v", &code);
        let files = [&file];
        let top = find_module(&files, "top").unwrap();
        Structure::new(&files).gates(top, &HashMap::new(), &[], limit)
    }

    /// With what Yosys makes of them for sky130hd in ORFS, in NAND gates of 3.75 um2.
    #[test]
    fn sizes_of_small_designs_are_close_to_those_of_synthesis() {
        let counter = "module top(input clk, rst_n, en, output reg [7:0] count, output carry);
            assign carry = en & (&count);
            always @(posedge clk)
              if (!rst_n) count <= 8'd0; else if (en) count <= count + 8'd1;
            endmodule";
        let toggle = "module top(input clk, rst, output reg q);
            always @(posedge clk) if (rst) q <= 0; else q <= ~q;
            endmodule";
        let lfsr = "module top(input clk, rst, output reg [15:0] q);
            wire fb = q[15] ^ q[13] ^ q[12] ^ q[10];
            always @(posedge clk) if (rst) q <= 16'h1; else q <= {q[14:0], fb};
            endmodule";
        // Modules, parameters and loops.
        let shift = "module dff(input clk, d, output reg q); always @(posedge clk) q <= d; endmodule
            module chain #(parameter N = 2) (input clk, d, output q);
            wire [N:0] s; assign s[0] = d; assign q = s[N];
            for (genvar i = 0; i < N; i++) begin : g dff u(.clk(clk), .d(s[i]), .q(s[i+1])); end
            endmodule
            module top(input clk, d, output q); chain #(.N(4)) u(.clk(clk), .d(d), .q(q)); endmodule";
        let fifo = "module top #(parameter W = 8, D = 8)
            (input clk, rst, push, pop, input [W-1:0] din, output [W-1:0] dout, output full, empty);
            localparam A = $clog2(D);
            reg [W-1:0] mem [0:D-1]; reg [A:0] wp, rp;
            assign dout = mem[rp[A-1:0]];
            assign empty = wp == rp;
            assign full = (wp[A-1:0] == rp[A-1:0]) && (wp[A] != rp[A]);
            always @(posedge clk)
              if (rst) begin wp <= 0; rp <= 0; end
              else begin
                if (push && !full) begin mem[wp[A-1:0]] <= din; wp <= wp + 1; end
                if (pop && !empty) rp <= rp + 1;
              end
            endmodule";
        for (code, real) in [
            (counter, 98),
            (toggle, 6),
            (lfsr, 121),
            (shift, 21),
            (fifo, 847),
        ] {
            let estimated = gates(code, 100_000).unwrap();
            assert!(
                is_close(estimated, real),
                "{estimated} instead of {real}: {code}"
            );
        }
        assert_eq!(gates(counter, 50), None);
    }

    /// A few gates make a large difference for a single register, but do not matter.
    fn is_close(estimated: u64, real: u64) -> bool {
        let is_similar = (real * 70..=real * 135).contains(&(estimated * 100));
        is_similar || estimated.abs_diff(real) <= 5
    }

    /// Also measured with ORFS.
    #[test]
    fn state_machines_and_converters_are_not_smaller_than_they_are() {
        let code = without_comments(include_str!("../fixtures/small_designs.sv"));
        let file = File::new("small_designs.sv", &code);
        let files = [&file];
        let size = |name: &str| {
            let top = find_module(&files, name).unwrap();
            let gates = Structure::new(&files).gates(top, &HashMap::new(), &[], 100_000);
            gates.unwrap_or_else(|| panic!("{name}"))
        };
        for (name, real) in [
            ("sar_steps", 150),
            ("sar_index", 151),
            ("sar_mask", 234),
            ("sar4", 110),
            ("sar8", 395),
            ("sar_two_process", 313),
            ("detector", 49),
            ("seqdet", 44),
            ("traffic", 88),
            ("arbiter", 140),
            ("compare", 266),
            ("pwm", 139),
            ("accumulator", 150),
            ("debounce", 164),
            ("uart_tx", 341),
            ("stretch", 60),
            ("mux4", 49),
            ("clkdiv", 73),
            ("gray", 110),
        ] {
            let estimated = size(name);
            assert!(
                is_close(estimated, real),
                "{name}: {estimated} instead of {real}"
            );
        }
    }

    #[test]
    fn what_cannot_be_told_has_no_size() {
        for (body, is_known) in [
            ("dff u(.d(a));", false),
            ("`CELL(a, q)", false),
            (
                "function f(input x); f = ~x; endfunction assign q = f(a);",
                false,
            ),
            ("assign q = pkg::f(a);", false),
            ("other_t x; assign q = a;", false),
            // A register file and a multiplier are large, whatever the length of their code.
            (
                "reg [31:0] m [0:255]; always @(posedge a) m[0] <= m[1];",
                false,
            ),
            ("wire [63:0] x, y; wire [63:0] p = x * y;", false),
            ("sky130_fd_sc_hd__inv_1 u(.A(a), .Y(q));", true),
            ("assign q = $signed(a) + 2'(a);", true),
            (
                "wire x; if (0) begin dff u(.d(a)); end assign q = ~a;",
                true,
            ),
        ] {
            let code = format!("module top(input a, output q); {body} endmodule");
            assert_eq!(gates(&code, 10_000).is_some(), is_known, "{body}");
        }
        // It may be a black box.
        assert_eq!(
            gates("module top(input a, output q); endmodule", 10_000),
            None
        );
        // Without an end.
        let recursive =
            "module top(input a, output q); wire x = ~a; top u(.a(x), .q(q)); endmodule";
        assert_eq!(gates(recursive, 10_000), None);
    }
}

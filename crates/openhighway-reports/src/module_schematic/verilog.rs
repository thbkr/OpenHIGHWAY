//! Reads the structural Verilog that Yosys and OpenROAD write: declarations, cells, and wires that are
//! connected to each other. Everything else is skipped.

use std::collections::HashMap;

/// A module of a netlist.
#[derive(Debug, Default)]
pub(super) struct Module<'a> {
    pub(super) name: &'a str,
    /// What the source code calls it, if the netlist tells.
    pub(super) source_name: Option<&'a str>,
    pub(super) is_top: bool,
    /// Everything between the name and `endmodule`.
    text: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Input,
    Output,
    Inout,
}

/// Left and right index of a bus.
type Range = (i64, i64);

#[derive(Debug, Default)]
pub(super) struct Contents<'a> {
    /// In the order of the header.
    pub(super) ports: Vec<(&'a str, Direction)>,
    pub(super) cells: Vec<Cell<'a>>,
    /// Both sides of `assign`.
    pub(super) assigns: Vec<(Expression<'a>, Expression<'a>)>,
    ranges: HashMap<&'a str, Range>,
    /// Places in the source code by the name of the wire, such as `rtl/top.v:5.3-5.9`.
    pub(super) sources: HashMap<&'a str, &'a str>,
}

#[derive(Debug)]
pub(super) struct Cell<'a> {
    pub(super) kind: &'a str,
    pub(super) name: &'a str,
    pub(super) source: Option<&'a str>,
    pub(super) pins: Vec<(&'a str, Expression<'a>)>,
}

/// What is connected, from the left to the right.
pub(super) type Expression<'a> = Vec<Part<'a>>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Part<'a> {
    Whole(&'a str),
    Slice(&'a str, i64, i64),
    /// Number of bits of a constant.
    Constant(usize),
}

impl<'a> Contents<'a> {
    /// The bits of an expression by the name of their wires. None stands for a constant.
    pub(super) fn bits(&self, expression: &[Part<'a>]) -> Vec<Option<String>> {
        // Larger buses are mistakes.
        const MAX_BITS: u64 = 65_536;
        let mut bits = Vec::new();
        for part in expression {
            let (name, (left, right)) = match *part {
                Part::Constant(width) => {
                    bits.extend(std::iter::repeat_n(None, width.min(MAX_BITS as usize)));
                    continue;
                }
                Part::Whole(name) => match self.ranges.get(name) {
                    Some(range) => (name, *range),
                    None => {
                        bits.push(Some(name.to_string()));
                        continue;
                    }
                },
                Part::Slice(name, left, right) => (name, (left, right)),
            };
            let bit = |i: i64| Some(format!("{name}[{i}]"));
            if left.abs_diff(right) >= MAX_BITS {
                continue;
            }
            match left >= right {
                true => bits.extend((right..=left).rev().map(bit)),
                false => bits.extend((left..=right).map(bit)),
            }
        }
        bits
    }
}

/// All modules of a netlist. Their contents are only read by [`Module::contents`].
pub(super) fn modules(text: &str) -> Vec<Module<'_>> {
    let mut lexer = Lexer { text, at: 0 };
    let mut modules = Vec::new();
    let mut attributes = Vec::new();
    while let Some(token) = lexer.next() {
        match token {
            Token::Attribute(text) => attributes.push(text),
            Token::Name("module") => {
                let Some(name) = lexer.name() else { continue };
                let start = lexer.at;
                let mut end = start;
                while let Some(token) = lexer.next() {
                    if token == Token::Name("endmodule") {
                        break;
                    }
                    end = lexer.at;
                }
                let named = |key| attributes.iter().find_map(|text| attribute(text, key));
                modules.push(Module {
                    name,
                    source_name: named("hdlname").map(unquoted),
                    is_top: named("top").is_some_and(|value| value.ends_with('1')),
                    text: &text[start..end],
                });
                attributes.clear();
            }
            _ => attributes.clear(),
        }
    }
    modules
}

/// The value of `name = value` in the text of an attribute.
fn attribute<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (found, value) = text.split_once('=')?;
    (found.trim() == name).then_some(value.trim())
}

fn unquoted(text: &str) -> &str {
    text.trim_matches('"').trim_start_matches('\\')
}

impl<'a> Module<'a> {
    pub(super) fn contents(&self) -> Contents<'a> {
        let mut contents = Contents::default();
        let mut lexer = Lexer {
            text: self.text,
            at: 0,
        };
        header(&mut lexer, &mut contents);
        let mut source = None;
        while let Some(token) = lexer.next() {
            match token {
                Token::Attribute(text) => {
                    source = attribute(text, "src").map(unquoted).or(source);
                    continue;
                }
                Token::Name(word @ ("input" | "output" | "inout" | "wire" | "tri" | "reg")) => {
                    let names = declaration(&mut lexer, &mut contents);
                    for name in names {
                        contents.sources.extend(source.map(|source| (name, source)));
                        let direction = match word {
                            "input" => Direction::Input,
                            "output" => Direction::Output,
                            "inout" => Direction::Inout,
                            _ => continue,
                        };
                        let port = contents.ports.iter_mut().find(|(port, _)| *port == name);
                        match port {
                            Some((_, known)) => *known = direction,
                            None => contents.ports.push((name, direction)),
                        }
                    }
                }
                Token::Name("assign") => {
                    let target = expression(&mut lexer);
                    if lexer.next() == Some(Token::Symbol('=')) {
                        let value = expression(&mut lexer);
                        // Anything else than wires is logic that has not become cells.
                        if lexer.next() == Some(Token::Symbol(';')) {
                            contents.assigns.push((target, value));
                        } else {
                            lexer.skip_statement();
                        }
                    }
                }
                // The end of a block has no semicolon.
                Token::Name("begin" | "end" | "endcase" | "endspecify") => {}
                Token::Name(kind) | Token::Escaped(kind) => {
                    if let Some(cell) = cell(&mut lexer, kind, source) {
                        contents.cells.push(cell);
                    }
                    lexer.skip_statement();
                }
                _ => {}
            }
            source = None;
        }
        contents
    }
}

/// `(a, b);` or `(input [3:0] a, output b);`, maybe after `#(…)`.
fn header<'a>(lexer: &mut Lexer<'a>, contents: &mut Contents<'a>) {
    let mut direction = None;
    let mut range = None;
    while let Some(token) = lexer.next() {
        match token {
            Token::Symbol('#') => lexer.skip_group(),
            Token::Symbol(';') => break,
            Token::Symbol('[') => range = lexer.range(),
            Token::Name(word @ ("input" | "output" | "inout")) => {
                direction = Some(match word {
                    "input" => Direction::Input,
                    "output" => Direction::Output,
                    _ => Direction::Inout,
                });
                range = None;
            }
            Token::Name("wire" | "reg" | "logic") => {}
            Token::Name(name) | Token::Escaped(name) => {
                // Others get their direction in the body.
                contents
                    .ports
                    .push((name, direction.unwrap_or(Direction::Inout)));
                contents.ranges.extend(range.map(|range| (name, range)));
            }
            _ => {}
        }
    }
}

/// `[3:0] a, b;`
fn declaration<'a>(lexer: &mut Lexer<'a>, contents: &mut Contents<'a>) -> Vec<&'a str> {
    let mut names = Vec::new();
    let mut range = None;
    while let Some(token) = lexer.next() {
        match token {
            Token::Symbol(';') => break,
            Token::Symbol('[') => range = lexer.range(),
            Token::Name("wire" | "reg" | "logic" | "signed") => {}
            Token::Name(name) | Token::Escaped(name) => {
                contents.ranges.extend(range.map(|range| (name, range)));
                names.push(name);
            }
            // `wire a = b;`
            Token::Symbol('=') => {
                let value = expression(lexer);
                if let Some(name) = names.last() {
                    contents.assigns.push((vec![Part::Whole(name)], value));
                }
            }
            _ => {}
        }
    }
    names
}

/// `#(…) name (.A(a), .Y(y))`, after the kind of the cell. None if this is something else.
fn cell<'a>(lexer: &mut Lexer<'a>, kind: &'a str, source: Option<&'a str>) -> Option<Cell<'a>> {
    if lexer.eat('#') {
        lexer.skip_group();
    }
    let name = lexer.name()?;
    if lexer.eat('[') {
        lexer.range();
    }
    if !lexer.eat('(') {
        return None;
    }
    let mut pins = Vec::new();
    while lexer.eat('.') {
        let pin = lexer.name()?;
        if !lexer.eat('(') {
            return None;
        }
        pins.push((pin, expression(lexer)));
        // Something that is not understood.
        while !lexer.eat(')') {
            lexer.next()?;
        }
        if !lexer.eat(',') {
            break;
        }
    }
    Some(Cell {
        kind,
        name,
        source,
        pins,
    })
}

/// A wire, a part of it, a constant, or several of them in braces. Empty if it is something else.
fn expression<'a>(lexer: &mut Lexer<'a>) -> Expression<'a> {
    let start = lexer.at;
    match lexer.next() {
        Some(Token::Symbol('{')) => {
            let mut parts = Vec::new();
            loop {
                let before = lexer.at;
                let inner = expression(lexer);
                // `{4{a}}`
                if let [Part::Constant(_)] = inner.as_slice()
                    && lexer.peek() == Some(Token::Symbol('{'))
                {
                    let times = &lexer.text[before..lexer.at];
                    let times: usize = times.trim().parse().unwrap_or(1);
                    let repeated = expression(lexer);
                    for _ in 0..times.min(1024) {
                        parts.extend(&repeated);
                    }
                } else {
                    parts.extend(inner);
                }
                if !lexer.eat(',') {
                    break;
                }
            }
            lexer.eat('}');
            parts
        }
        Some(Token::Number(number)) => {
            let width = number.split_once('\'').map(|(width, _)| width);
            let width = width.and_then(|width| width.trim().parse().ok());
            vec![Part::Constant(width.unwrap_or(32))]
        }
        Some(Token::Name(name) | Token::Escaped(name)) => match lexer.eat('[') {
            true => match lexer.range() {
                Some((left, right)) => vec![Part::Slice(name, left, right)],
                None => vec![],
            },
            false => vec![Part::Whole(name)],
        },
        _ => {
            lexer.at = start;
            vec![]
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token<'a> {
    Name(&'a str),
    /// `\name ` may have any characters, and is never a keyword. This is without the backslash.
    Escaped(&'a str),
    Number(&'a str),
    Text,
    /// What is between `(*` and `*)`.
    Attribute(&'a str),
    Symbol(char),
}

struct Lexer<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Lexer<'a> {
    fn peek(&mut self) -> Option<Token<'a>> {
        let start = self.at;
        let token = self.next();
        self.at = start;
        token
    }

    fn eat(&mut self, symbol: char) -> bool {
        let start = self.at;
        let is_next = self.next() == Some(Token::Symbol(symbol));
        if !is_next {
            self.at = start;
        }
        is_next
    }

    fn name(&mut self) -> Option<&'a str> {
        let start = self.at;
        match self.next() {
            Some(Token::Name(name) | Token::Escaped(name)) => Some(name),
            _ => {
                self.at = start;
                None
            }
        }
    }

    fn integer(&mut self) -> Option<i64> {
        let is_negative = self.eat('-');
        match self.next()? {
            Token::Number(number) => {
                let number: i64 = number.parse().ok()?;
                Some(if is_negative { -number } else { number })
            }
            _ => None,
        }
    }

    /// `7:0]` or `3]`
    fn range(&mut self) -> Option<Range> {
        let left = self.integer()?;
        let right = match self.eat(':') {
            true => self.integer()?,
            false => left,
        };
        self.eat(']').then_some((left, right))
    }

    /// Up to the `)` that belongs to the next `(`.
    fn skip_group(&mut self) {
        let mut depth = 0usize;
        while let Some(token) = self.next() {
            match token {
                Token::Symbol('(') => depth += 1,
                Token::Symbol(')') => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
    }

    fn skip_statement(&mut self) {
        while let Some(token) = self.next() {
            if token == Token::Symbol(';') {
                break;
            }
        }
    }

    /// Takes as much as the length of the next token is.
    fn take(&mut self, length: usize) -> &'a str {
        let start = self.at;
        self.at += length;
        &self.text[start..self.at]
    }
}

impl<'a> Iterator for Lexer<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            let rest = &self.text[self.at..];
            let trimmed = rest.trim_start();
            self.at += rest.len() - trimmed.len();
            let comment = match trimmed {
                text if text.starts_with("//") => text.find('\n').unwrap_or(text.len()),
                text if text.starts_with("/*") => {
                    text[2..].find("*/").map_or(text.len(), |n| n + 4)
                }
                _ => break,
            };
            self.at += comment;
        }
        let rest = &self.text[self.at..];
        let length = |is_part: fn(char) -> bool| rest.find(|c| !is_part(c)).unwrap_or(rest.len());
        let first = rest.chars().next()?;
        Some(match first {
            '\\' => {
                let length = rest.find(char::is_whitespace).unwrap_or(rest.len());
                Token::Escaped(&self.take(length)[1..])
            }
            '"' => {
                let mut is_escaped = false;
                let end = rest[1..].find(|c| {
                    let is_end = c == '"' && !is_escaped;
                    is_escaped = c == '\\' && !is_escaped;
                    is_end
                });
                self.take(end.map_or(rest.len(), |end| end + 2));
                Token::Text
            }
            '(' if rest.starts_with("(*") && !rest.starts_with("(*)") => {
                // Texts may have any characters.
                let mut is_text = false;
                let end = rest.match_indices(['"', '*']).find_map(|(at, found)| {
                    is_text ^= found == "\"";
                    (!is_text && at > 1 && rest[at..].starts_with("*)")).then_some(at)
                });
                let end = end.unwrap_or(rest.len());
                let text = self.take((end + 2).min(rest.len()));
                Token::Attribute(text[2..].trim_end_matches("*)").trim())
            }
            c if c.is_ascii_digit() => {
                Token::Number(self.take(length(|c| c.is_ascii_alphanumeric() || "'_?".contains(c))))
            }
            c if c.is_ascii_alphabetic() || c == '_' || c == '$' => {
                Token::Name(self.take(length(|c| c.is_ascii_alphanumeric() || "_$".contains(c))))
            }
            c => {
                self.take(c.len_utf8());
                Token::Symbol(c)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const YOSYS: &str = r#"/* Generated by Yosys 0.68 */
(* hdlname = "fifo" *)
(* src = "rtl/fifo.v:2.1-29.10" *)
module \$paramod$7b5b\fifo (clk, q, \odd.name );
  (* src = "rtl/fifo.v:6.29-6.32" *)
  input clk;
  wire clk;
  output [1:0] q;
  wire [1:0] q;
  input \odd.name ;
  wire \rp[0] ;
  // endmodule
  (* src = "rtl/fifo.v:9.1 *) not the end" *)
  sky130_fd_sc_hd__dfxtp_1 \rp[0]$_DFF_P_  (
    .CLK(clk),
    .D({ \rp[0] , q[1:0], 2'h0 }),
    .Q(q[0]),
    .Q_N()
  );
  assign q[1] = \rp[0] ;
  assign q = 2'h3;
  assign q = a & b;
  \$add  #(
    .A_WIDTH(32'd1)
  ) \$1  (.A({2{clk}}), .Y(q));
endmodule
(* top =  1  *)
module top(input [3:0] a, b, output y);
  initial y = 0;
  always @(*) begin y = 1; end
  wire z = a[3];
endmodule
"#;

    #[test]
    fn reads_the_netlists_of_yosys() {
        let found = modules(YOSYS);
        let [fifo, top] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert_eq!(
            (fifo.name, fifo.source_name),
            ("$paramod$7b5b\\fifo", Some("fifo"))
        );
        assert!(!fifo.is_top && top.is_top);
        let contents = fifo.contents();
        assert_eq!(
            contents.ports,
            [
                ("clk", Direction::Input),
                ("q", Direction::Output),
                ("odd.name", Direction::Input)
            ]
        );
        assert_eq!(contents.sources["clk"], "rtl/fifo.v:6.29-6.32");
        let [flip_flop, adder] = contents.cells.as_slice() else {
            panic!("{:?}", contents.cells)
        };
        assert_eq!(flip_flop.name, "rp[0]$_DFF_P_");
        assert_eq!(flip_flop.source, Some("rtl/fifo.v:9.1 *) not the end"));
        let bits = |expression: &Expression| -> Vec<String> {
            let bits = contents.bits(expression).into_iter();
            bits.map(|bit| bit.unwrap_or("-".into())).collect()
        };
        let (pin, value) = &flip_flop.pins[1];
        assert_eq!(
            (*pin, bits(value)),
            (
                "D",
                ["rp[0]", "q[1]", "q[0]", "-", "-"]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(flip_flop.pins[3], ("Q_N", vec![]));
        assert_eq!((adder.kind, adder.name), ("$add", "$1"));
        assert_eq!(bits(&adder.pins[0].1), ["clk", "clk"]);
        assert_eq!(bits(&adder.pins[1].1), ["q[1]", "q[0]"]);
        assert_eq!(contents.assigns.len(), 2);

        let contents = top.contents();
        let ports: Vec<_> = contents.ports.iter().map(|(name, _)| *name).collect();
        assert_eq!(ports, ["a", "b", "y"]);
        assert_eq!(contents.ports[1].1, Direction::Input);
        assert_eq!(contents.bits(&[Part::Whole("b")]).len(), 4);
        assert_eq!(contents.cells.len(), 0);
        assert_eq!(
            contents.assigns[0],
            (vec![Part::Whole("z")], vec![Part::Slice("a", 3, 3)])
        );
    }

    #[test]
    fn reads_the_netlists_of_openroad() {
        let text = "module top (clk,\n    d, \\bus[1] );\n input clk;\n input [0:2] d;\n output \\bus[1] ;\n\n wire _00_;\n
 sky130_fd_sc_hd__inv_1 _01_ (.A(d[1]),\n    .Y(_00_));\n BUF_X1 \\u1/buf  (.A(_00_),\n    .Z(\\bus[1] ));\nendmodule\n";
        let contents = modules(text)[0].contents();
        assert_eq!(contents.ports[2], ("bus[1]", Direction::Output));
        let names: Vec<_> = contents.cells.iter().map(|cell| cell.name).collect();
        assert_eq!(names, ["_01_", "u1/buf"]);
        let d: Vec<_> = contents
            .bits(&[Part::Whole("d")])
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(d, ["d[0]", "d[1]", "d[2]"]);
    }

    #[test]
    fn incomplete_netlists_are_read_as_far_as_possible() {
        for text in [
            "",
            "module",
            "module m",
            "module m (a",
            "module m (a); AND2 u1 (.A(",
            "module m (a); assign a = {",
            "(* x",
            "\"",
            "\\",
            "module m (a); wire [3:",
            "/*",
        ] {
            for module in modules(text) {
                module.contents();
            }
        }
    }
}

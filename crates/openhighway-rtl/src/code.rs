//! Reads what modules do: their assignments, processes and instances.

use std::collections::HashMap;

use crate::lexer::{after_group, is_identifier, split};
use crate::source::{
    NO_MODULES, Port, Tokens, inside, name_of, parse_ports, skip_to, statement_end,
};

/// Part of the code of a module.
pub(super) type Part<'t, 'a> = &'t [&'a str];

#[derive(Debug)]
pub(super) struct Declaration<'t, 'a> {
    pub(super) name: &'a str,
    pub(super) data_type: Part<'t, 'a>,
    /// Dimensions after the name.
    pub(super) unpacked: Part<'t, 'a>,
}

#[derive(Debug)]
pub(super) enum Item<'t, 'a> {
    /// Several names may share the type of the first one.
    Declaration(Declaration<'t, 'a>),
    Assign(Assignment<'t, 'a>),
    Process(Process<'t, 'a>),
    Instance(Instance<'t, 'a>),
    /// Code that depends on parameters.
    If {
        condition: Part<'t, 'a>,
        then: Vec<Item<'t, 'a>>,
        other: Vec<Item<'t, 'a>>,
    },
    /// Code that is repeated: `for (genvar i = 0; i < 4; i++)`.
    For {
        header: Part<'t, 'a>,
        body: Vec<Item<'t, 'a>>,
    },
    /// `begin : label … end`
    Block {
        label: Option<&'a str>,
        items: Vec<Item<'t, 'a>>,
    },
    /// A macro that was not expanded. It may stand for anything.
    Macro(&'a str),
}

#[derive(Debug)]
pub(super) struct Instance<'t, 'a> {
    pub(super) module: &'a str,
    pub(super) name: &'a str,
    /// `[3:0]` of an array of instances.
    pub(super) range: Part<'t, 'a>,
    pub(super) parameters: Vec<Connection<'t, 'a>>,
    pub(super) ports: Vec<Connection<'t, 'a>>,
}

/// `.name(value)`, or only the value.
#[derive(Debug, Clone, Copy)]
pub(super) enum Connection<'t, 'a> {
    Named(&'a str, Part<'t, 'a>),
    Positional(Part<'t, 'a>),
    /// `.*`
    All,
}

/// `posedge clk` or `negedge rst_n`
#[derive(Debug, Clone, Copy)]
pub(super) struct ClockEdge<'t, 'a> {
    pub(super) signal: Part<'t, 'a>,
    pub(super) is_falling: bool,
}

#[derive(Debug)]
pub(super) struct Process<'t, 'a> {
    /// `always`, `always_ff`, `always_comb` or `always_latch`.
    pub(super) keyword: &'a str,
    /// Empty if this is not a register.
    pub(super) edges: Vec<ClockEdge<'t, 'a>>,
    /// A macro among the edges that was not expanded.
    pub(super) unexpanded: Option<&'a str>,
    pub(super) body: Statement<'t, 'a>,
}

#[derive(Debug)]
pub(super) struct Function<'t, 'a> {
    pub(super) name: &'a str,
    /// What it gives.
    pub(super) data_type: Part<'t, 'a>,
    pub(super) arguments: Vec<Port<'a>>,
    /// Assigns the result to the name of the function.
    pub(super) body: Vec<Statement<'t, 'a>>,
}

#[derive(Debug)]
pub(super) struct Assignment<'t, 'a> {
    pub(super) target: Part<'t, 'a>,
    pub(super) value: Part<'t, 'a>,
    /// `+=` and the like also read the target.
    pub(super) is_update: bool,
    /// `=` instead of `<=`.
    pub(super) is_blocking: bool,
}

#[derive(Debug)]
pub(super) enum Statement<'t, 'a> {
    Block(Vec<Statement<'t, 'a>>),
    /// `if` or `case`: which of these is done depends on a condition.
    Choice {
        condition: Part<'t, 'a>,
        branches: Vec<Statement<'t, 'a>>,
        /// With an `else` or a `default`, so that one of them is always done.
        is_complete: bool,
    },
    /// Done once here, whatever the index is.
    Loop {
        variable: Option<&'a str>,
        body: Box<Statement<'t, 'a>>,
    },
    Declaration(Declaration<'t, 'a>),
    Assign(Assignment<'t, 'a>),
    /// A macro that was not expanded. It may stand for anything.
    Macro(&'a str),
}

/// Puts the values of macros without arguments in their place.
pub(super) fn expand<'a>(
    tokens: &[&'a str],
    defines: &HashMap<&'a str, &Tokens<'a>>,
) -> Tokens<'a> {
    fn add<'a>(
        tokens: &[&'a str],
        defines: &HashMap<&'a str, &Tokens<'a>>,
        depth: u32,
        result: &mut Tokens<'a>,
    ) {
        let mut i = 0;
        while i < tokens.len() {
            if tokens[i] != "`" {
                result.push(tokens[i]);
                i += 1;
                continue;
            }
            let name = tokens.get(i + 1).copied().unwrap_or_default();
            i += 2;
            match defines.get(name) {
                Some(value) if depth < 20 => add(value, defines, depth + 1, result),
                _ => result.extend(["`", name]),
            }
        }
    }
    let mut result = Vec::with_capacity(tokens.len());
    add(tokens, defines, 0, &mut result);
    result
}

/// A module or interface.
pub(super) struct Unit<'t, 'a> {
    pub(super) name: &'a str,
    /// Everything before the first item, such as the ports.
    pub(super) header: Part<'t, 'a>,
    pub(super) body: Part<'t, 'a>,
}

pub(super) fn modules<'t, 'a>(tokens: Part<'t, 'a>) -> Vec<Unit<'t, 'a>> {
    let mut modules = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let before = i.checked_sub(1).map_or("", |before| tokens[before]);
        let end = match tokens[i] {
            "module" | "macromodule" => "endmodule",
            "interface" => "endinterface",
            _ => {
                i += 1;
                continue;
            }
        };
        let is_lifetime = |t: &&str| ["automatic", "static"].contains(t);
        let name = i + 1 + usize::from(tokens.get(i + 1).is_some_and(is_lifetime));
        let is_start = !["virtual", "extern", ".", ":", "::"].contains(&before);
        let named = tokens.get(name).filter(|n| is_identifier(n));
        let Some(name_token) = named.filter(|n| is_start && **n != "class") else {
            i += 1;
            continue;
        };
        let after = skip_to(tokens, name, end);
        let mut start = name + 1;
        while tokens.get(start) == Some(&"import") {
            start = statement_end(tokens, start);
        }
        let start = statement_end(tokens, start).min(after);
        modules.push(Unit {
            name: name_token,
            header: &tokens[name + 1..start.max(name + 1)],
            body: &tokens[start..after],
        });
        i = after;
    }
    modules
}

/// Name and code of every package.
pub(super) fn packages<'t, 'a>(tokens: Part<'t, 'a>) -> Vec<(&'a str, Part<'t, 'a>)> {
    let starts = tokens.iter().enumerate();
    let starts = starts.filter(|(_, token)| **token == "package");
    let packages = starts.filter_map(|(at, _)| {
        let end = skip_to(tokens, at, "endpackage");
        let name = at + 1 + usize::from(tokens.get(at + 1) == Some(&"automatic"));
        let name = tokens[..end].get(name).filter(|name| is_identifier(name))?;
        Some((*name, &tokens[at + 1..end]))
    });
    packages.collect()
}

/// The functions that are declared in some code, except for those of its modules, packages and classes.
pub(super) fn functions<'t, 'a>(tokens: Part<'t, 'a>) -> Vec<Function<'t, 'a>> {
    let mut functions = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let end = match tokens[i] {
            "function" => "endfunction",
            "module" | "macromodule" => "endmodule",
            "interface" => "endinterface",
            "program" => "endprogram",
            "package" => "endpackage",
            "class" => "endclass",
            _ => {
                i += 1;
                continue;
            }
        };
        let is_declared = i.checked_sub(1).is_none_or(|before| {
            !["extern", "pure", "virtual", "import", "export", "with"].contains(&tokens[before])
        });
        if !is_declared {
            i += 1;
            continue;
        }
        let after = skip_to(tokens, i, end);
        if end == "endfunction" {
            functions.extend(function(&tokens[i + 1..after]));
        }
        i = after.max(i + 1);
    }
    functions
}

/// `automatic logic [3:0] name (input [3:0] a); … endfunction`
fn function<'t, 'a>(tokens: Part<'t, 'a>) -> Option<Function<'t, 'a>> {
    let header = &tokens[..statement_end(tokens, 0)];
    let (declared, mut body) = tokens.split_at(header.len());
    body = body.strip_suffix(&["endfunction"]).unwrap_or(body);
    let list = declared.iter().position(|t| ["(", ";"].contains(t))?;
    let (at, name) = (list.checked_sub(1)?, declared[list - 1]);
    let skipped = declared[..at]
        .iter()
        .take_while(|t| ["automatic", "static"].contains(t));
    let data_type = &declared[skipped.count()..at];
    if !is_identifier(name) {
        return None;
    }
    let mut arguments = match declared[list] {
        "(" => parse_ports(inside(&declared[list..after_group(declared, list)])),
        _ => vec![],
    };
    // `function [3:0] name; input [3:0] a; …`
    while body.first() == Some(&"input") {
        let end = statement_end(body, 0);
        let statement = &body[..end];
        arguments.extend(parse_ports(
            statement.strip_suffix(&[";"]).unwrap_or(statement),
        ));
        body = &body[end..];
    }
    let mut parser = Parser {
        tokens: body,
        at: 0,
        result: &declared[at..list],
    };
    let mut statements = Vec::new();
    while parser.at < body.len() {
        let start = parser.at;
        statements.push(parser.statement());
        parser.at += usize::from(parser.at == start);
    }
    Some(Function {
        name,
        data_type,
        arguments,
        body: statements,
    })
}

pub(super) fn items<'t, 'a>(tokens: Part<'t, 'a>) -> Vec<Item<'t, 'a>> {
    let mut parser = Parser::new(tokens);
    let mut items = Vec::new();
    while parser.at < tokens.len() {
        parser.item(&mut items);
    }
    items
}

struct Parser<'t, 'a> {
    tokens: Part<'t, 'a>,
    at: usize,
    /// What `return` gives a value to: the name of the function. Empty outside of functions.
    result: Part<'t, 'a>,
}

impl<'t, 'a> Parser<'t, 'a> {
    fn new(tokens: Part<'t, 'a>) -> Self {
        Self {
            tokens,
            at: 0,
            result: &[],
        }
    }

    fn peek(&self) -> &'a str {
        self.next_but(0)
    }

    fn next_but(&self, skipped: usize) -> &'a str {
        self.tokens
            .get(self.at + skipped)
            .copied()
            .unwrap_or_default()
    }

    fn eat(&mut self, token: &str) -> bool {
        let matches = self.peek() == token && self.at < self.tokens.len();
        self.at += usize::from(matches);
        matches
    }

    /// Contents of the brackets that begin here, if any.
    fn group(&mut self) -> Part<'t, 'a> {
        if !["(", "[", "{"].contains(&self.peek()) {
            return &[];
        }
        let start = self.at;
        self.at = after_group(self.tokens, start);
        inside(&self.tokens[start..self.at])
    }

    /// Everything before the next `;`, which is skipped.
    fn rest(&mut self) -> Part<'t, 'a> {
        let start = self.at;
        self.at = statement_end(self.tokens, start);
        let rest = &self.tokens[start..self.at];
        rest.strip_suffix(&[";"]).unwrap_or(rest)
    }

    fn skip_past(&mut self, end: &str) {
        self.at = skip_to(self.tokens, self.at, end);
        self.label();
    }

    /// `: name`
    fn label(&mut self) -> Option<&'a str> {
        let name = self.next_but(1);
        let has_label = self.peek() == ":" && is_identifier(name);
        self.at += if has_label { 2 } else { 0 };
        has_label.then_some(name)
    }

    /// `#5`, `#1.5`, `#DELAY` or `#(…)`
    fn delay(&mut self) {
        while self.eat("#") {
            if self.peek() == "(" {
                self.group();
                continue;
            }
            self.at += 1;
            if self.eat(".") {
                self.at += 1;
            }
        }
    }

    /// `(* name = value *)`
    fn attributes(&mut self) {
        while self.peek() == "(" && self.next_but(1) == "*" && self.next_but(2) != ")" {
            self.group();
        }
    }

    /// One item of a module, or several in a block.
    fn item(&mut self, items: &mut Vec<Item<'t, 'a>>) {
        self.attributes();
        match self.peek() {
            keyword @ ("always_ff" | "always" | "always_comb" | "always_latch") => {
                self.at += 1;
                let start = self.at;
                let edges = self.events();
                let end = self.at.min(self.tokens.len());
                let mut events = self.tokens[start..end].windows(2);
                let unexpanded = events.find(|pair| pair[0] == "`").map(|pair| pair[1]);
                let body = self.statement();
                items.push(Item::Process(Process {
                    keyword,
                    edges,
                    unexpanded,
                    body,
                }));
            }
            "assign" => {
                self.at += 1;
                self.delay();
                for assignment in split(self.rest(), ",") {
                    let Some(equals) = split(assignment, "=").first().map(|target| target.len())
                    else {
                        continue;
                    };
                    items.push(Item::Assign(Assignment {
                        target: &assignment[..equals],
                        value: assignment.get(equals + 1..).unwrap_or_default(),
                        is_update: false,
                        is_blocking: true,
                    }));
                }
            }
            "if" => {
                self.at += 1;
                let condition = self.group();
                let (mut then, mut other) = (vec![], vec![]);
                self.item(&mut then);
                if self.eat("else") {
                    self.item(&mut other);
                }
                items.push(Item::If {
                    condition,
                    then,
                    other,
                });
            }
            "for" => {
                self.at += 1;
                let header = self.group();
                let mut body = vec![];
                self.item(&mut body);
                items.push(Item::For { header, body });
            }
            "begin" => {
                self.at += 1;
                let label = self.label();
                let mut inner = vec![];
                while self.at < self.tokens.len() && !self.eat("end") {
                    self.item(&mut inner);
                }
                self.label();
                items.push(Item::Block {
                    label,
                    items: inner,
                });
            }
            "case" => {
                self.at += 1;
                let condition = self.group();
                while self.at < self.tokens.len() && !self.eat("endcase") {
                    self.case_label();
                    let mut then = vec![];
                    self.item(&mut then);
                    // Which one is chosen is not looked at.
                    let condition = &condition[..0];
                    items.push(Item::If {
                        condition,
                        then,
                        other: vec![],
                    });
                }
            }
            "initial" | "final" => {
                self.at += 1;
                self.statement();
            }
            "generate" | "endgenerate" | ";" | "end" | "else" => self.at += 1,
            "function" => self.skip_past("endfunction"),
            "task" => self.skip_past("endtask"),
            "property" => self.skip_past("endproperty"),
            "sequence" => self.skip_past("endsequence"),
            "covergroup" => self.skip_past("endgroup"),
            "specify" => self.skip_past("endspecify"),
            "clocking" => self.skip_past("endclocking"),
            "class" => self.skip_past("endclass"),
            "checker" => self.skip_past("endchecker"),
            "endmodule" | "endinterface" => self.at += 1,
            "assert" | "assume" | "cover" | "restrict" => self.assertion(),
            "`" => items.push(Item::Macro(self.macro_call())),
            name if is_identifier(name) && self.next_but(1) == ":" => self.at += 2,
            _ => {
                let statement = self.rest();
                match instances(statement) {
                    Some(found) => items.extend(found.into_iter().map(Item::Instance)),
                    None => self.declaration(statement, items),
                }
            }
        }
    }

    fn declaration(&self, statement: Part<'t, 'a>, items: &mut Vec<Item<'t, 'a>>) {
        const OTHER: [&str; 17] = [
            "typedef",
            "parameter",
            "localparam",
            "import",
            "export",
            "genvar",
            "defparam",
            "timeunit",
            "timeprecision",
            "input",
            "output",
            "inout",
            "modport",
            "default",
            "disable",
            "alias",
            "let",
        ];
        let Some(first) = statement.first().filter(|first| !OTHER.contains(first)) else {
            return;
        };
        // A variable only starts with its value. A wire always has it.
        let is_wire = ["wire", "tri", "wand", "wor", "uwire"].contains(first);
        for (declaration, value) in declarations(statement) {
            let name = std::slice::from_ref(&statement[position(statement, declaration.name)]);
            items.push(Item::Declaration(declaration));
            if is_wire && !value.is_empty() {
                items.push(Item::Assign(Assignment {
                    target: name,
                    value,
                    is_update: false,
                    is_blocking: true,
                }));
            }
        }
    }

    /// Signals whose edges start a process.
    fn events(&mut self) -> Vec<ClockEdge<'t, 'a>> {
        if !self.eat("@") {
            self.delay();
            return vec![];
        }
        if self.peek() != "(" {
            self.at += 1;
            return vec![];
        }
        let list = self.group();
        let events = split(list, ",");
        let events = events.into_iter().flat_map(|part| split(part, "or"));
        let edges = events.filter_map(|event| match event {
            [edge @ ("posedge" | "negedge" | "edge"), signal @ ..] => Some(ClockEdge {
                signal: split(signal, "iff").first()?,
                is_falling: *edge == "negedge",
            }),
            _ => None,
        });
        edges.collect()
    }

    /// Everything up to the `:` in front of a branch.
    fn case_label(&mut self) {
        if self.eat("default") {
            self.eat(":");
            return;
        }
        while self.at < self.tokens.len() {
            match self.peek() {
                "(" | "[" | "{" => _ = self.group(),
                "endcase" => return,
                ":" => {
                    self.at += 1;
                    return;
                }
                _ => self.at += 1,
            }
        }
    }

    fn assertion(&mut self) {
        self.at += 1;
        self.eat("property");
        self.eat("final");
        self.delay();
        self.group();
        if self.peek() != "else" {
            self.rest();
        }
        if self.eat("else") {
            self.statement();
        }
    }

    /// The name of a macro that was not expanded, whose call may end with a semicolon or not.
    fn macro_call(&mut self) -> &'a str {
        let name = self.next_but(1);
        self.at += 2;
        if self.peek() == "(" {
            self.group();
        }
        self.eat(";");
        name
    }

    fn statement(&mut self) -> Statement<'t, 'a> {
        self.attributes();
        let nothing = Statement::Block(vec![]);
        match self.peek() {
            "begin" => {
                self.at += 1;
                self.label();
                let mut statements = Vec::new();
                while self.at < self.tokens.len() && !self.eat("end") {
                    let start = self.at;
                    statements.push(self.statement());
                    // An end that belongs to something else: the code is broken.
                    self.at += usize::from(self.at == start);
                }
                self.label();
                Statement::Block(statements)
            }
            "unique" | "unique0" | "priority" => {
                self.at += 1;
                self.statement()
            }
            "if" => {
                self.at += 1;
                let condition = self.group();
                let mut branches = vec![self.statement()];
                if self.eat("else") {
                    branches.push(self.statement());
                }
                Statement::Choice {
                    condition,
                    is_complete: branches.len() == 2,
                    branches,
                }
            }
            "case" | "casez" | "casex" => {
                self.at += 1;
                let condition = self.group();
                let _ = self.eat("inside") || self.eat("matches");
                let mut branches = Vec::new();
                let mut is_complete = false;
                while self.at < self.tokens.len() && !self.eat("endcase") {
                    is_complete |= self.peek() == "default";
                    self.case_label();
                    if self.peek() != "endcase" {
                        let start = self.at;
                        branches.push(self.statement());
                        self.at += usize::from(self.at == start);
                    }
                }
                Statement::Choice {
                    condition,
                    branches,
                    is_complete,
                }
            }
            "for" | "foreach" | "while" | "repeat" => {
                self.at += 1;
                // `int i = 0; i < 4; i++`
                let header = self.group();
                let start = split(header, "=").first().copied().unwrap_or_default();
                Statement::Loop {
                    variable: name_of(start).map(|(name, _)| name),
                    body: Box::new(self.statement()),
                }
            }
            "forever" => {
                self.at += 1;
                self.statement()
            }
            "do" => {
                self.at += 1;
                let body = self.statement();
                self.rest();
                body
            }
            "fork" => {
                let ends = ["join", "join_any", "join_none"];
                let rest = &self.tokens[self.at..];
                let length = rest.iter().position(|t| ends.contains(t));
                self.at += length.map_or(rest.len(), |length| length + 1);
                nothing
            }
            "assert" | "assume" | "cover" => {
                self.assertion();
                nothing
            }
            "#" => {
                self.delay();
                self.statement()
            }
            "@" => {
                self.events();
                self.statement()
            }
            "`" => Statement::Macro(self.macro_call()),
            // The caller waits for these.
            "end" | "endcase" | "endmodule" => nothing,
            "" | ";" | "else" => {
                self.at += 1;
                nothing
            }
            _ => self.simple_statement(),
        }
    }

    fn simple_statement(&mut self) -> Statement<'t, 'a> {
        let statement = self.rest();
        const SKIPPED: [&str; 11] = [
            "return",
            "break",
            "continue",
            "disable",
            "wait",
            "typedef",
            "localparam",
            "parameter",
            "void",
            "import",
            "-",
        ];
        let first = statement.first().copied().unwrap_or_default();
        if first == "return" && !self.result.is_empty() && statement.len() > 1 {
            return Statement::Assign(Assignment {
                target: self.result,
                value: &statement[1..],
                is_update: false,
                is_blocking: true,
            });
        }
        if SKIPPED.contains(&first) || first.starts_with('$') {
            return Statement::Block(vec![]);
        }
        let second = statement.get(1).copied().unwrap_or_default();
        const TYPES: [&str; 18] = [
            "automatic",
            "static",
            "var",
            "logic",
            "reg",
            "bit",
            "int",
            "integer",
            "byte",
            "shortint",
            "longint",
            "real",
            "time",
            "string",
            "struct",
            "enum",
            "const",
            "genvar",
        ];
        let is_declaration = TYPES.contains(&first)
            || (is_identifier(first) && (is_identifier(second) || second == "::"));
        if is_declaration {
            let mut statements = Vec::new();
            for (declaration, value) in declarations(statement) {
                let target =
                    std::slice::from_ref(&statement[position(statement, declaration.name)]);
                statements.push(Statement::Declaration(declaration));
                if !value.is_empty() {
                    statements.push(Statement::Assign(Assignment {
                        target,
                        value,
                        is_update: false,
                        is_blocking: true,
                    }));
                }
            }
            return Statement::Block(statements);
        }
        match assignment(statement) {
            Some(assignment) => Statement::Assign(assignment),
            None => Statement::Block(vec![]),
        }
    }
}

/// Where a name that was found in some tokens is.
fn position(tokens: &[&str], name: &str) -> usize {
    let is_same = |token: &&str| std::ptr::eq(token.as_ptr(), name.as_ptr());
    tokens.iter().position(is_same).unwrap_or(0)
}

/// `logic [7:0] a = 1, b [4]` with the values that are given.
fn declarations<'t, 'a>(statement: Part<'t, 'a>) -> Vec<(Declaration<'t, 'a>, Part<'t, 'a>)> {
    let mut found: Vec<(Declaration, Part)> = Vec::new();
    let mut data_type: Part = &[];
    for item in split(statement, ",") {
        let Some(declared) = split(item, "=").first().copied() else {
            continue;
        };
        let value = item.get(declared.len() + 1..).unwrap_or_default();
        let Some((name, at)) = name_of(declared) else {
            continue;
        };
        if found.is_empty() {
            data_type = &declared[..at];
        }
        let declaration = Declaration {
            name,
            data_type,
            unpacked: &declared[at + 1..],
        };
        found.push((declaration, value));
    }
    found
}

/// Operators are split into characters: `q <= d`, `x += 1`, `i++`.
fn assignment<'t, 'a>(statement: Part<'t, 'a>) -> Option<Assignment<'t, 'a>> {
    let (mut depth, mut equals) = (0usize, None);
    for (i, token) in statement.iter().enumerate() {
        match *token {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "=" if depth == 0 => {
                equals = Some(i);
                break;
            }
            _ => {}
        }
    }
    let Some(equals) = equals else {
        let target = match statement {
            [target @ .., "+", "+"] | [target @ .., "-", "-"] => target,
            ["+", "+", target @ ..] | ["-", "-", target @ ..] => target,
            _ => return None,
        };
        return Some(Assignment {
            target,
            value: &[],
            is_update: true,
            is_blocking: true,
        });
    };
    let mut value = Parser::new(&statement[equals + 1..]);
    // `q <= #1 d`
    value.delay();
    let value = &value.tokens[value.at.min(value.tokens.len())..];
    let operators = ["+", "-", "*", "/", "%", "&", "|", "^", "<", ">"];
    let before = &statement[..equals];
    let mut target = before;
    while let [rest @ .., last] = target
        && operators.contains(last)
    {
        target = rest;
    }
    let is_nonblocking = before.len() == target.len() + 1 && before.last() == Some(&"<");
    Some(Assignment {
        target,
        value,
        is_update: before.len() > target.len() && !is_nonblocking,
        is_blocking: !is_nonblocking,
    })
}

/// `name #(…) first [3:0] (…), second (…)`. None if it is something else.
fn instances<'t, 'a>(statement: Part<'t, 'a>) -> Option<Vec<Instance<'t, 'a>>> {
    let is_name = |t: &str| is_identifier(t) && !NO_MODULES.contains(&t);
    let module = statement.first().copied().filter(|name| is_name(name))?;
    let mut parser = Parser::new(statement);
    parser.at = 1;
    let mut parameters = Vec::new();
    if parser.eat("#") {
        match parser.peek() {
            "(" => parameters = connections(parser.group()),
            _ => parser.at += 1,
        }
    }
    let mut found = Vec::new();
    loop {
        let name = parser.peek();
        if !is_name(name) {
            return None;
        }
        parser.at += 1;
        let mut range: Part = &[];
        while parser.peek() == "[" {
            range = parser.group();
        }
        if parser.peek() != "(" {
            return None;
        }
        found.push(Instance {
            module,
            name,
            range,
            parameters: parameters.clone(),
            ports: connections(parser.group()),
        });
        if !parser.eat(",") {
            return Some(found);
        }
    }
}

fn connections<'t, 'a>(list: Part<'t, 'a>) -> Vec<Connection<'t, 'a>> {
    let connections = split(list, ",").into_iter().map(|item| {
        let mut parser = Parser::new(item);
        parser.attributes();
        if !parser.eat(".") {
            return Connection::Positional(&item[parser.at..]);
        }
        let name = parser.peek();
        let at = parser.at;
        parser.at += 1;
        match (name, parser.peek()) {
            ("*", _) => Connection::All,
            (_, "(") => Connection::Named(name, parser.group()),
            // `.name` is short for `.name(name)`.
            _ => Connection::Named(name, item.get(at..at + 1).unwrap_or_default()),
        }
    });
    connections.collect()
}

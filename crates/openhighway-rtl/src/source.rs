//! Finds the modules, packages and declarations of a file.

use std::collections::{HashMap, HashSet};

use crate::lexer::{after_group, is_identifier, split};
use crate::preprocess::{FunctionMacro, Preprocessed, View, preprocess};

/// A type as it is written, such as `logic [7:0]`.
pub(crate) type Tokens<'a> = Vec<&'a str>;

/// Parameters and types that are declared in a module or package.
#[derive(Debug, Default)]
pub(crate) struct Declarations<'a> {
    pub(crate) constants: HashMap<&'a str, Tokens<'a>>,
    pub(crate) types: HashMap<&'a str, Tokens<'a>>,
    /// Those of the types that are unpacked arrays.
    pub(crate) arrays: HashSet<&'a str>,
    /// Packages of `import name::…`.
    pub(crate) imports: Vec<&'a str>,
}

#[derive(Debug)]
pub(crate) struct Parameter<'a> {
    pub(crate) name: &'a str,
    pub(crate) default: Tokens<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Input,
    Output,
    Inout,
}

#[derive(Debug, Clone)]
pub(crate) struct Port<'a> {
    pub(crate) name: &'a str,
    /// None for interfaces, and where a file does not tell.
    pub(crate) direction: Option<Direction>,
    pub(crate) data_type: Tokens<'a>,
    /// Dimensions after the name.
    pub(crate) unpacked: Tokens<'a>,
}

#[derive(Debug, Default)]
pub(crate) struct Module<'a> {
    pub(crate) name: &'a str,
    /// `interface` or `program` instead of `module`.
    pub(crate) is_other: bool,
    /// Those that can be set from outside.
    pub(crate) parameters: Vec<Parameter<'a>>,
    pub(crate) ports: Vec<Port<'a>>,
    pub(crate) declarations: Declarations<'a>,
    /// Names that may be those of instantiated modules. Types of signals are among them.
    pub(crate) uses: HashSet<&'a str>,
    /// What is instantiated for certain, in the order of the code: modules, interfaces, and
    /// checkers of `bind` directives.
    pub(crate) instances: Vec<&'a str>,
    /// Starts something at the beginning of a simulation, and ends it or records waveforms.
    pub(crate) controls_simulation: bool,
    /// The code after the ports.
    pub(crate) body: Tokens<'a>,
}

impl Module<'_> {
    pub(crate) fn has_outputs(&self) -> bool {
        let is_output =
            |p: &Port| matches!(p.direction, Some(Direction::Output | Direction::Inout));
        self.ports.iter().any(is_output)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Source<'a> {
    pub(crate) modules: Vec<Module<'a>>,
    pub(crate) packages: Vec<(&'a str, Declarations<'a>)>,
    /// Packages that are used anywhere in the file, and maybe classes.
    pub(crate) references: HashSet<&'a str>,
    pub(crate) includes: Vec<&'a str>,
    pub(crate) defines: HashMap<&'a str, Tokens<'a>>,
    /// Macros with arguments.
    pub(crate) function_macros: Vec<(&'a str, FunctionMacro<'a>)>,
    /// Macros that are used.
    pub(crate) macros: HashSet<&'a str>,
    /// Names of `primitive` tables.
    pub(crate) primitives: HashSet<&'a str>,
    /// Modules of `bind` directives.
    pub(crate) binds: HashSet<&'a str>,
    pub(crate) has_concurrent_assertions: bool,
    /// Has modules, but none that synthesis sees.
    pub(crate) is_simulation_only: bool,
    /// Declarations outside of everything.
    pub(crate) declarations: Declarations<'a>,
}

/// `code` is without comments.
pub(crate) fn parse(code: &str, view: View) -> Source<'_> {
    let Preprocessed {
        tokens,
        defines,
        function_macros,
        includes,
        macros,
    } = preprocess(code, view);
    let mut source = Source {
        defines,
        function_macros,
        includes,
        macros,
        ..Source::default()
    };
    let is_assertion = |pair: &[&str]| pair == ["assert", "property"];
    source.has_concurrent_assertions = tokens.windows(2).any(is_assertion);
    for scope in tokens.windows(2) {
        if scope[1] == "::" && is_identifier(scope[0]) {
            source.references.insert(scope[0]);
        }
        if scope[0] == "primitive" {
            source.primitives.insert(scope[1]);
        }
    }

    let is_empty = |tokens: &[&str]| !tokens.iter().any(|t| ["module", "package"].contains(t));
    source.is_simulation_only = is_empty(&tokens) && !is_empty(&crate::lexer::tokens(code));

    let mut i = 0;
    while i < tokens.len() {
        let before = i.checked_sub(1).map_or("", |before| tokens[before]);
        match tokens[i] {
            kind @ ("module" | "macromodule" | "interface" | "program" | "package")
                if !["virtual", "extern", ".", ":", "::"].contains(&before) =>
            {
                let end = match kind {
                    "macromodule" => "endmodule".to_string(),
                    kind => format!("end{kind}"),
                };
                let is_lifetime = |t: &str| ["automatic", "static"].contains(&t);
                let name = i + 1 + usize::from(tokens.get(i + 1).is_some_and(|t| is_lifetime(t)));
                let Some(name) = tokens.get(name).filter(|n| is_identifier(n)).map(|_| name) else {
                    i += 1;
                    continue;
                };
                // Not the declaration of an `interface class`.
                if tokens[name] == "class" {
                    i += 1;
                    continue;
                }
                let length = tokens[name..].iter().position(|t| *t == end);
                let body_end = length.map_or(tokens.len(), |length| name + length);
                let body = &tokens[name + 1..body_end];
                if kind == "package" {
                    let mut declarations = Declarations::default();
                    declare(body, &mut declarations, &mut None);
                    source.packages.push((tokens[name], declarations));
                } else {
                    let mut module = parse_module(tokens[name], body);
                    module.is_other = !kind.ends_with("module");
                    find_binds(body, &mut source.binds);
                    source.modules.push(module);
                }
                i = body_end + 1;
            }
            "bind" => {
                let end = statement_end(&tokens, i);
                find_binds(&tokens[i..end], &mut source.binds);
                i = end;
            }
            "import" | "typedef" | "parameter" | "localparam" => {
                let end = statement_end(&tokens, i);
                declare(&tokens[i..end], &mut source.declarations, &mut None);
                i = end;
            }
            _ => i += 1,
        }
    }
    source
}

/// Position after the next `;` that is not inside of brackets.
pub(crate) fn statement_end(tokens: &[&str], start: usize) -> usize {
    let mut i = start;
    while i < tokens.len() {
        match tokens[i] {
            "(" | "[" | "{" => i = after_group(tokens, i),
            ";" => return i + 1,
            _ => i += 1,
        }
    }
    tokens.len()
}

/// `bind target checker instance (…);`
fn find_binds<'a>(tokens: &[&'a str], binds: &mut HashSet<&'a str>) {
    for at in (0..tokens.len()).filter(|i| tokens[*i] == "bind") {
        // The target may be a path, and have a list of instances.
        let statement = &tokens[at..statement_end(tokens, at)];
        let instance = statement
            .windows(2)
            .skip(2)
            .find(|pair| is_identifier(pair[0]) && (pair[1] == "#" || is_identifier(pair[1])));
        binds.extend(instance.map(|pair| pair[0]));
    }
}

fn parse_module<'a>(name: &'a str, tokens: &[&'a str]) -> Module<'a> {
    let mut module = Module {
        name,
        ..Module::default()
    };
    // Everything up to the first `;`: imports, parameters, and ports.
    let end = statement_end(tokens, 0);
    let (header, body) = tokens.split_at(end);
    let mut ports: &[&str] = &[];
    let mut i = 0;
    let mut has_parameter_list = false;
    while i < header.len() {
        match header[i] {
            "import" => {
                let length = header[i..].iter().position(|t| *t == ";");
                let end = length.map_or(header.len(), |length| i + length);
                add_imports(&header[i + 1..end], &mut module.declarations);
                i = end + 1;
            }
            "#" if header.get(i + 1) == Some(&"(") => {
                let end = after_group(header, i + 1);
                has_parameter_list = true;
                parse_parameters(inside(&header[i + 1..end]), &mut module);
                i = end;
            }
            "(" => {
                ports = inside(&header[i..after_group(header, i)]);
                break;
            }
            _ => i += 1,
        }
    }
    // `module m import p::*; #(…) (…);` has an earlier semicolon.
    if header.first() == Some(&"import") && ports.is_empty() && !has_parameter_list {
        let imports = std::mem::take(&mut module.declarations.imports);
        let mut module = parse_module(name, body);
        module.declarations.imports.extend(imports);
        return module;
    }
    module.ports = parse_ports(ports);
    // `bus_if.master bus`
    let interfaces = module.ports.iter().filter(|p| p.data_type.contains(&"."));
    let interfaces = interfaces.filter_map(|p| p.data_type.first().copied());
    module.uses = interfaces.collect();

    // Without a list, parameters in the body can be set as well.
    let mut parameters = (!has_parameter_list).then_some(&mut module.parameters);
    declare(body, &mut module.declarations, &mut parameters);
    if module.ports.iter().all(|port| port.direction.is_none()) {
        complete_ports(body, &mut module.ports);
    }

    let mut has_initial = false;
    let mut has_control = false;
    for (i, token) in body.iter().enumerate() {
        match *token {
            "initial" => has_initial = true,
            "$finish" | "$dumpvars" => has_control = true,
            _ => {}
        }
        // `name instance (` or `name #(`. Not the target of `bind target checker`.
        let before = i.checked_sub(1).map_or("", |before| body[before]);
        if is_identifier(token)
            && ![":", "::", ".", "bind", "`"].contains(&before)
            && let Some(next) = body.get(i + 1)
            && (*next == "#" || is_identifier(next))
        {
            module.uses.insert(token);
        }
    }
    module.controls_simulation = has_initial && has_control;
    module.instances = instances(body);
    module.body = body.to_vec();
    module
}

/// Keywords that may stand in such places. They are no names of modules.
#[rustfmt::skip]
pub(crate) const NO_MODULES: [&str; 184] = [
    "alias", "always", "always_comb", "always_ff", "always_latch", "and", "assert", "assign",
    "assume", "automatic", "before", "begin", "bind", "bit", "break", "buf", "bufif0",
    "bufif1", "byte", "case", "casex", "casez", "chandle", "checker", "class", "clocking",
    "cmos", "config", "const", "constraint", "context", "continue", "cover", "covergroup",
    "coverpoint", "cross", "deassign", "default", "defparam", "disable", "do", "edge", "else",
    "end", "endcase", "endchecker", "endclass", "endclocking", "endfunction", "endgenerate",
    "endgroup", "endinterface", "endproperty", "endsequence", "endtask", "enum", "event",
    "expect", "export", "extends", "extern", "final", "first_match", "for", "force", "foreach",
    "forever", "fork", "function", "generate", "genvar", "if", "iff", "import", "initial",
    "inout", "input", "inside", "int", "integer", "interface", "intersect", "join", "join_any",
    "join_none", "let", "local", "localparam", "logic", "longint", "modport", "module", "nand",
    "negedge", "nettype", "new", "nmos", "nor", "not", "notif0", "notif1", "null", "or",
    "output", "package", "packed", "parameter", "pmos", "posedge", "primitive", "priority",
    "program", "property", "protected", "pulldown", "pullup", "pure", "rand", "randc",
    "randcase", "rcmos", "real", "realtime", "ref", "reg", "release", "repeat", "restrict",
    "return", "rnmos", "rpmos", "rtran", "rtranif0", "rtranif1", "sequence", "shortint",
    "shortreal", "signed", "soft", "solve", "specify", "static", "string", "strong", "struct",
    "super", "supply0", "supply1", "table", "task", "this", "throughout", "time",
    "timeprecision", "timeunit", "tran", "tranif0", "tranif1", "tri", "tri0", "tri1", "triand",
    "trior", "trireg", "typedef", "union", "unique", "unique0", "unsigned", "uwire", "var",
    "virtual", "void", "wait", "wait_order", "wand", "weak", "while", "wire", "with", "within",
    "wor", "xnor", "xor",
];

/// Finds `name #(…) instance [3:0] (`.
pub(crate) fn instances<'a>(body: &[&'a str]) -> Vec<&'a str> {
    let mut found: Vec<&str> = Vec::new();
    for (i, name) in body.iter().enumerate() {
        let before = i.checked_sub(1).map_or(";", |before| body[before]);
        // Delays, events, results of functions, and parts of names.
        const OTHER: [&str; 13] = [
            "#",
            "@",
            "`",
            ".",
            "::",
            "function",
            "task",
            "automatic",
            "static",
            "signed",
            "void",
            "virtual",
            "new",
        ];
        if !is_identifier(name) || NO_MODULES.contains(name) || OTHER.contains(&before) {
            continue;
        }
        let mut next = i + 1;
        if body.get(next) == Some(&"#") {
            next = match body.get(next + 1) {
                Some(&"(") => after_group(body, next + 1),
                _ => next + 2,
            };
        }
        let instance = body.get(next);
        if !instance.is_some_and(|t| is_identifier(t) && !NO_MODULES.contains(t)) {
            continue;
        }
        next += 1;
        while body.get(next) == Some(&"[") {
            next = after_group(body, next);
        }
        if body.get(next) == Some(&"(") && !found.contains(name) {
            found.push(name);
        }
    }
    found
}

/// Without the brackets around a group.
pub(crate) fn inside<'t, 'a>(group: &'t [&'a str]) -> &'t [&'a str] {
    let inside = group.get(1..).unwrap_or_default();
    match inside {
        [inside @ .., ")" | "]" | "}"] => inside,
        _ => inside,
    }
}

/// `#(parameter int A = 1, B = 2, localparam C = 3, parameter type T = logic)`
fn parse_parameters<'a>(tokens: &[&'a str], module: &mut Module<'a>) {
    let mut is_local = false;
    let mut is_type = false;
    for item in split(tokens, ",") {
        let item = match item {
            [kind @ ("parameter" | "localparam"), rest @ ..] => {
                (is_local, is_type) = (*kind == "localparam", false);
                rest
            }
            _ => item,
        };
        let item = match item {
            ["type", rest @ ..] => {
                is_type = true;
                rest
            }
            _ => item,
        };
        let Some((name, default)) = assignment(item) else {
            continue;
        };
        if is_type {
            module.declarations.types.insert(name, default);
            continue;
        }
        module.declarations.constants.insert(name, default.clone());
        if !is_local {
            module.parameters.push(Parameter { name, default });
        }
    }
}

/// `int unsigned NAME [2] = value` gives the name and the value, which may be missing.
fn assignment<'a>(tokens: &[&'a str]) -> Option<(&'a str, Tokens<'a>)> {
    let parts = split(tokens, "=");
    let (name, _) = name_of(parts.first()?)?;
    let start = parts[0].len() + 1;
    Some((name, tokens.get(start..).unwrap_or_default().to_vec()))
}

/// The name that ends a declaration, before its dimensions. Gives its position as well.
pub(crate) fn name_of<'a>(declaration: &[&'a str]) -> Option<(&'a str, usize)> {
    let mut name = None;
    let mut i = 0;
    while i < declaration.len() {
        match declaration[i] {
            "(" | "[" | "{" => i = after_group(declaration, i),
            token => {
                if is_identifier(token) {
                    name = Some((token, i));
                }
                i += 1;
            }
        }
    }
    name
}

pub(crate) fn parse_ports<'a>(tokens: &[&'a str]) -> Vec<Port<'a>> {
    let mut ports: Vec<Port> = Vec::new();
    for item in split(tokens, ",") {
        let mut item = item;
        // `(* attribute *)`
        while let ["(", "*", ..] = item {
            item = &item[after_group(item, 0)..];
        }
        let direction = match item.first() {
            Some(&"input") => Some(Direction::Input),
            Some(&"output") => Some(Direction::Output),
            Some(&"inout" | &"ref") => Some(Direction::Inout),
            _ => None,
        };
        if direction.is_some() {
            item = &item[1..];
        }
        let declaration = split(item, "=").first().copied().unwrap_or_default();
        let Some((name, at)) = name_of(declaration) else {
            continue;
        };
        let mut port = Port {
            name,
            direction,
            data_type: declaration[..at].to_vec(),
            unpacked: declaration[at + 1..].to_vec(),
        };
        if direction.is_none()
            && let Some(previous) = ports.last()
        {
            let is_interface =
                port.data_type.contains(&".") || port.data_type.first() == Some(&"interface");
            if !is_interface {
                port.direction = previous.direction;
            }
            // `input logic [7:0] a, b`
            if port.data_type.is_empty() {
                port.data_type = previous.data_type.clone();
            }
        }
        ports.push(port);
    }
    ports
}

/// Older code declares its ports in the body: `module m (a, b); input [3:0] a, b;`
fn complete_ports<'a>(body: &[&'a str], ports: &mut [Port<'a>]) {
    if ports.is_empty() {
        return;
    }
    let mut i = 0;
    while i < body.len() {
        match body[i] {
            "input" | "output" | "inout" => {
                let end = statement_end(body, i);
                let statement = &body[i..end.saturating_sub(1).max(i)];
                for declared in parse_ports(statement) {
                    if let Some(port) = ports.iter_mut().find(|p| p.name == declared.name) {
                        *port = declared;
                    }
                }
                i = end;
            }
            // Their arguments look the same.
            "function" => i = skip_to(body, i, "endfunction"),
            "task" => i = skip_to(body, i, "endtask"),
            _ => i += 1,
        }
    }
}

pub(crate) fn skip_to(tokens: &[&str], start: usize, end: &str) -> usize {
    let length = tokens[start..].iter().position(|t| *t == end);
    length.map_or(tokens.len(), |length| start + length + 1)
}

/// `p::*, q::name`
fn add_imports<'a>(tokens: &[&'a str], declarations: &mut Declarations<'a>) {
    let items = split(tokens, ",").into_iter();
    let names = items.filter_map(|item| item.first().copied());
    declarations
        .imports
        .extend(names.filter(|n| is_identifier(n)));
}

/// Collects the parameters, types and imports of a module or package. Those of functions and
/// generate blocks inside of it are not told apart.
fn declare<'a>(
    tokens: &[&'a str],
    declarations: &mut Declarations<'a>,
    parameters: &mut Option<&mut Vec<Parameter<'a>>>,
) {
    let mut i = 0;
    while i < tokens.len() {
        let end = match tokens[i] {
            "import" | "typedef" | "parameter" | "localparam" => statement_end(tokens, i),
            _ => {
                i += 1;
                continue;
            }
        };
        let statement = tokens[i + 1..end].strip_suffix(&[";"]);
        let statement = statement.unwrap_or(&tokens[i + 1..end]);
        match tokens[i] {
            "import" => add_imports(statement, declarations),
            "typedef" => {
                if let Some((name, at)) = name_of(statement)
                    && at > 0
                {
                    let mut data_type = statement[..at].to_vec();
                    // Dimensions after the name. The order does not matter for the size.
                    data_type.extend(&statement[at + 1..]);
                    if at + 1 < statement.len() {
                        declarations.arrays.insert(name);
                    }
                    declarations.types.insert(name, data_type);
                }
            }
            kind => {
                let is_type = statement.first() == Some(&"type");
                for item in split(statement, ",") {
                    let Some((name, value)) = assignment(item) else {
                        continue;
                    };
                    if is_type {
                        declarations.types.insert(name, value);
                        continue;
                    }
                    declarations.constants.insert(name, value.clone());
                    if kind == "parameter"
                        && let Some(parameters) = parameters
                    {
                        let default = value;
                        parameters.push(Parameter { name, default });
                    }
                }
            }
        }
        i = end;
    }
}

//! Puts the bodies of macros with arguments in their place, as long as they only stand for logic or for nothing at all.
//! Everything else stays in the code, so that the audit can tell what it has not seen.

use std::cell::Cell;
use std::collections::HashMap;

use crate::lexer::{after_group, is_identifier, split};
use crate::preprocess::FunctionMacro;
use crate::source::{NO_MODULES, Tokens, inside, instances};

/// Macros in macros.
const MAX_DEPTH: u32 = 20;
/// Calls in all files. Those in each other could go on for very long otherwise.
const MAX_CALLS: u32 = 200_000;

/// The macros of all files by name.
pub(super) struct Macros<'t, 'a> {
    defines: &'t HashMap<&'a str, &'t Tokens<'a>>,
    /// More than one if files do not agree.
    functions: HashMap<&'a str, Vec<&'t FunctionMacro<'a>>>,
    calls: Cell<u32>,
}

impl<'t, 'a> Macros<'t, 'a> {
    pub(super) fn new(
        defines: &'t HashMap<&'a str, &'t Tokens<'a>>,
        all: impl Iterator<Item = &'t (&'a str, FunctionMacro<'a>)>,
    ) -> Self {
        let mut functions: HashMap<&str, Vec<&FunctionMacro>> = HashMap::new();
        for (name, function) in all {
            functions.entry(name).or_default().push(function);
        }
        Self {
            defines,
            functions,
            calls: Cell::new(0),
        }
    }

    /// The code with all macros that could be replaced. Of the others, the name stays behind its `` ` ``.
    pub(super) fn expand(&self, code: &[&'a str]) -> Tokens<'a> {
        let mut result = Vec::with_capacity(code.len());
        self.add(code, 0, &mut result);
        result
    }

    fn add(&self, code: &[&'a str], depth: u32, result: &mut Tokens<'a>) {
        let mut i = 0;
        while i < code.len() {
            if code[i] != "`" {
                result.push(code[i]);
                i += 1;
                continue;
            }
            let name = code.get(i + 1).copied().unwrap_or_default();
            i += 2;
            let value = self.defines.get(name).filter(|_| depth < MAX_DEPTH);
            let functions = self.functions.get(name);
            let functions = functions.filter(|_| code.get(i) == Some(&"(") && depth < MAX_DEPTH);
            match (value, functions) {
                (Some(value), None) => self.add(value, depth + 1, result),
                (None, Some(functions)) => {
                    let end = after_group(code, i);
                    let arguments = split(inside(&code[i..end]), ",");
                    match self.call(functions, &arguments, depth) {
                        Some(body) => {
                            // `if (a) `NOTHING(b)` still needs a statement.
                            let is_open = matches!(result.last(), Some(&(")" | "else")));
                            if body.is_empty() && is_open && code.get(end) != Some(&";") {
                                result.push(";");
                            }
                            result.extend(body);
                            i = end;
                        }
                        None => result.extend(["`", name]),
                    }
                }
                _ => result.extend(["`", name]),
            }
        }
    }

    /// What a call stands for. None if that is not certain, or if there is more to it than logic.
    fn call(
        &self,
        functions: &[&FunctionMacro<'a>],
        arguments: &[&[&'a str]],
        depth: u32,
    ) -> Option<Tokens<'a>> {
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() > MAX_CALLS {
            return None;
        }
        let mut bodies = functions
            .iter()
            .map(|function| self.body(function, arguments, depth));
        let first = bodies.next()??;
        bodies
            .all(|body| body.as_ref() == Some(&first))
            .then_some(first)
    }

    fn body(
        &self,
        function: &FunctionMacro<'a>,
        arguments: &[&[&'a str]],
        depth: u32,
    ) -> Option<Tokens<'a>> {
        if arguments.len() > function.parameters.len() {
            return None;
        }
        let mut replaced = Vec::new();
        for token in &function.body {
            let parameter = function
                .parameters
                .iter()
                .position(|(name, _)| name == token);
            match parameter {
                Some(at) => match arguments.get(at).filter(|argument| !argument.is_empty()) {
                    Some(argument) => replaced.extend(*argument),
                    None => replaced.extend(&function.parameters[at].1),
                },
                None => replaced.push(*token),
            }
        }
        let (replaced, has_conditions) = without_conditions(&replaced);
        let mut body = Vec::new();
        self.add(&replaced, depth + 1, &mut body);
        let body = without_assertions(&body);
        if does_nothing(&body) {
            return Some(vec![]);
        }
        (!has_conditions && (is_logic(&body) || is_event_list(&body))).then_some(body)
    }
}

/// Leaves out `` `ifdef `` and the like, but keeps the code of all branches. Tells whether there was any.
fn without_conditions<'a>(code: &[&'a str]) -> (Tokens<'a>, bool) {
    let mut result = Vec::with_capacity(code.len());
    let mut i = 0;
    while i < code.len() {
        let length = match code.get(i..i + 2) {
            Some(["`", "ifdef" | "ifndef" | "elsif"]) => 3,
            Some(["`", "else" | "endif"]) => 2,
            _ => {
                result.push(code[i]);
                i += 1;
                continue;
            }
        };
        i += length;
    }
    let has_conditions = result.len() < code.len();
    (result, has_conditions)
}

/// Leaves out what assertions ask for, which is no hardware. What they do if they fail stays.
fn without_assertions<'a>(code: &[&'a str]) -> Tokens<'a> {
    let mut result: Tokens = Vec::with_capacity(code.len());
    let mut i = 0;
    while i < code.len() {
        if !["assert", "assume", "cover", "restrict"].contains(&code[i]) {
            result.push(code[i]);
            i += 1;
            continue;
        }
        // Names of assertions may be put together: ``name``_A:``
        if result.last() == Some(&":") {
            result.pop();
            let is_label = |token: &&str| {
                *token == "`" || (is_identifier(token) && !["begin", "end", "else"].contains(token))
            };
            while result.last().is_some_and(is_label) {
                result.pop();
            }
        }
        i += 1;
        while matches!(
            code.get(i),
            Some(&("property" | "sequence" | "final" | "#" | "0"))
        ) {
            i += 1;
        }
        if code.get(i) == Some(&"(") {
            i = after_group(code, i);
        }
    }
    result
}

/// Whether there is nothing but messages.
fn does_nothing(code: &[&str]) -> bool {
    const TASKS: [&str; 14] = [
        "$display",
        "$write",
        "$strobe",
        "$monitor",
        "$fdisplay",
        "$fwrite",
        "$info",
        "$warning",
        "$error",
        "$fatal",
        "$finish",
        "$stop",
        "$assertoff",
        "$asserton",
    ];
    let mut i = 0;
    while i < code.len() {
        i += 1;
        match code[i - 1] {
            ";" | "begin" | "end" | "else" | "initial" | "final" => {}
            "if" if code.get(i) == Some(&"(") => i = after_group(code, i),
            task if TASKS.contains(&task) => {
                if code.get(i) == Some(&"(") {
                    i = after_group(code, i);
                }
            }
            _ => return false,
        }
    }
    true
}

/// `posedge clk or negedge rst_n`
fn is_event_list(code: &[&str]) -> bool {
    let is_edge = |token: &&str| ["posedge", "negedge"].contains(token);
    let is_name = |token: &&str| is_identifier(token) && !NO_MODULES.contains(token);
    let is_part = |token: &&str| ["or", ",", "(", ")", "."].contains(token);
    code.iter().any(is_edge) && code.iter().all(|t| is_edge(t) || is_name(t) || is_part(t))
}

/// Whether a code has neither registers nor anything that may have some.
fn is_logic(code: &[&str]) -> bool {
    const OTHER: [&str; 21] = [
        "`",
        "always_ff",
        "always_latch",
        "posedge",
        "negedge",
        "edge",
        "module",
        "macromodule",
        "endmodule",
        "primitive",
        "program",
        "interface",
        "package",
        "class",
        "checker",
        "bind",
        "event",
        "fork",
        "force",
        "release",
        "deassign",
    ];
    if code.iter().any(|token| OTHER.contains(token)) || !instances(code).is_empty() {
        return false;
    }
    // `always @*` is logic.
    let is_free = |at: usize| match code.get(at + 1..).unwrap_or_default() {
        ["*", ..] | ["(", "*", ")", ..] => at > 0 && code[at - 1] == "always",
        _ => false,
    };
    let is_event = |(at, token): (usize, &&str)| *token == "@" && !is_free(at);
    let is_clocked =
        |(at, token): (usize, &&str)| *token == "always" && code.get(at + 1) != Some(&"@");
    if code.iter().enumerate().any(is_event) || code.iter().enumerate().any(is_clocked) {
        return false;
    }
    // `q <= d`, unlike `x = a <= b`.
    let (mut depth, mut has_target) = (0usize, false);
    for (i, token) in code.iter().enumerate() {
        match *token {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            ";" | "begin" | "end" | "else" if depth == 0 => has_target = false,
            "=" if depth == 0 && !has_target => {
                if i > 0 && code[i - 1] == "<" {
                    return false;
                }
                has_target = true;
            }
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::{join, without_comments};
    use crate::preprocess::{View, preprocess};

    fn expanded(code: &str) -> String {
        let code = without_comments(code);
        let found = preprocess(&code, View::Synthesis);
        let defines = found.defines.iter().map(|(name, value)| (*name, value));
        let defines = defines.collect();
        let macros = Macros::new(&defines, found.function_macros.iter());
        join(&macros.expand(&found.tokens))
    }

    #[test]
    fn logic_is_put_in_place() {
        let defines = "`define W 4
            `define MAX(a, b) ((a) > (b) ? (a) : (b))
            `define DRIVE(y, x = 1'b0) assign y = x;
            `define BOTH(y, a, b) `DRIVE(y, `MAX(a, b)) \\
              always @(*) z = a <= b;\n";
        for (code, expected) in [
            ("`MAX(x, {y, z})", "((x)>({y,z})?(x):({y,z}))"),
            ("`DRIVE(a[`W-1])", "assign a[4-1]=1'b0;"),
            ("`DRIVE(a, b);", "assign a=b;;"),
            (
                "`BOTH(y, c, d)",
                "assign y=((c)>(d)?(c):(d));always@(*)z=c<=d;",
            ),
        ] {
            assert_eq!(expanded(&format!("{defines}{code}")), expected, "{code}");
        }
    }

    #[test]
    fn assertions_are_nothing() {
        let defines = "`define ASSERT(name, prop, clk = clk_i) \\
              `ifndef NO_ASSERTIONS \\
                name``_A: assert property (@(posedge clk) (prop)) \\
                  else $error(\"%m\"); \\
              `endif
            `define NEVER(name, prop) `ASSERT(name, !(prop))
            `define NOTHING(x)\n";
        for (code, expected) in [
            ("`ASSERT(Known, a) q", "q"),
            ("`NEVER(Full, a && b) q", "q"),
            ("if (a) `NOTHING(b) q = 1;", "if(a);q=1;"),
            ("if (a) `NOTHING(b); q = 1;", "if(a);q=1;"),
        ] {
            assert_eq!(expanded(&format!("{defines}{code}")), expected, "{code}");
        }
    }

    #[test]
    fn everything_else_stays() {
        for definition in [
            "`define M(q, d) always_ff @(posedge clk) q <= d;",
            "`define M(q, d) always @(posedge clk) q = d;",
            "`define M(q, d) always @(clk) if (clk) q = d;",
            "`define M(q, d) q <= d;",
            "`define M(q, d) if (en) q <= d",
            "`define M(q, d) dff u_``q (.clk(clk), .q(q), .d(d));",
            "`define M(q, d) dff #(1) u_dff (.clk(clk), .q(q), .d(d));",
            "`define M(q, d) assign q``_o = d;",
            "`define M(q, d) `UNKNOWN(q, d)",
            "`define M(q, d) assert (d) else q <= d;",
            // The files do not agree, or the call does not fit.
            "`define M(q, d) assign q = d;\n`define M(q, d) assign q = ~d;",
            "`define M(q) assign q = 1;",
            "`define M(q, d) `ifdef FAST assign q = d; `else assign q = ~d; `endif",
            // No definition.
            "",
        ] {
            let code = format!("{definition}\n`M(a, b)");
            assert_eq!(expanded(&code), "`M(a,b)", "{definition}");
        }
        // An argument may have a register as well.
        let code = "`define ONCE(x) x\n`ONCE(always_ff @(posedge clk) q <= d;)";
        assert!(expanded(code).starts_with("`ONCE("));
        // No end.
        assert!(expanded("`define A(x) `A(x)\n`A(1)").starts_with("`A("));
    }
}

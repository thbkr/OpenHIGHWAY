//! The part of the preprocessor that decides which code synthesis sees.

use std::collections::{HashMap, HashSet};

use crate::lexer::{after_group, is_identifier, split, string_end, tokens};

/// A macro with arguments: `` `define NAME(parameters) body ``.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FunctionMacro<'a> {
    /// With the default value of each, which may be empty.
    pub(crate) parameters: Vec<(&'a str, Vec<&'a str>)>,
    pub(crate) body: Vec<&'a str>,
}

/// Code of a file after conditional compilation. Macros are not expanded.
#[derive(Debug, Default)]
pub(crate) struct Preprocessed<'a> {
    pub(crate) tokens: Vec<&'a str>,
    /// Macros without arguments.
    pub(crate) defines: HashMap<&'a str, Vec<&'a str>>,
    /// Macros with arguments. Files may define one more than once.
    pub(crate) function_macros: Vec<(&'a str, FunctionMacro<'a>)>,
    /// Files named by `include`, as they are written.
    pub(crate) includes: Vec<&'a str>,
    /// Macros that are used, whether they are defined here or not.
    pub(crate) macros: HashSet<&'a str>,
}

/// Which tools the code is read for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    /// `SYNTHESIS` is defined, as in all synthesis tools.
    Synthesis,
    Simulation,
}

/// One `ifdef` that has not ended yet.
struct Condition {
    /// Whether the code around it is used.
    outer: bool,
    active: bool,
    /// Whether one of the branches was used.
    done: bool,
}

/// `code` is without comments.
pub(crate) fn preprocess(code: &str, view: View) -> Preprocessed<'_> {
    let mut result = Preprocessed::default();
    let mut defined: HashSet<&str> = HashSet::new();
    if view == View::Synthesis {
        defined.insert("SYNTHESIS");
    }
    let mut conditions: Vec<Condition> = Vec::new();
    let mut rest = code;
    loop {
        let active = conditions.last().is_none_or(|c| c.active);
        let Some(at) = find_directive(rest) else {
            if active {
                result.tokens.extend(tokens(rest));
            }
            break;
        };
        if active {
            result.tokens.extend(tokens(&rest[..at]));
        }
        rest = &rest[at + 1..];
        let end = word_end(rest);
        let directive = &rest[..end];
        let argument = rest[end..].trim_start_matches([' ', '\t']);
        let name = &argument[..word_end(argument)];
        let mut takes_name = false;
        match directive {
            "ifdef" | "ifndef" => {
                let holds = defined.contains(name) == (directive == "ifdef");
                conditions.push(Condition {
                    outer: active,
                    active: active && holds,
                    done: holds,
                });
                takes_name = true;
            }
            "elsif" | "else" => {
                if let Some(condition) = conditions.last_mut() {
                    let holds = directive == "else" || defined.contains(name);
                    condition.active = condition.outer && !condition.done && holds;
                    condition.done |= holds;
                }
                takes_name = directive == "elsif";
            }
            "endif" => drop(conditions.pop()),
            "define" => {
                let after = &argument[name.len()..];
                let end = line_end(after);
                if active && is_identifier(name) {
                    defined.insert(name);
                    let value = tokens(&after[..end]).into_iter().filter(|t| *t != "\\");
                    let value: Vec<&str> = value.collect();
                    match after.starts_with('(') {
                        true => result.function_macros.push((name, function_macro(&value))),
                        false => _ = result.defines.insert(name, value),
                    }
                }
                rest = &after[end..];
                continue;
            }
            "undef" => {
                if active {
                    defined.remove(name);
                }
                takes_name = true;
            }
            "include" => {
                let line = &rest[end..][..line_end(&rest[end..])];
                if active && let Some(file) = line.split('"').nth(1) {
                    result.includes.push(file);
                }
                rest = &rest[end + line.len()..];
                continue;
            }
            "timescale" | "default_nettype" | "line" | "pragma" | "begin_keywords"
            | "unconnected_drive" => {
                rest = &rest[end..];
                rest = &rest[line_end(rest)..];
                continue;
            }
            "celldefine"
            | "endcelldefine"
            | "resetall"
            | "end_keywords"
            | "nounconnected_drive" => {}
            // Use of a macro, or a character inside of one.
            _ => {
                if active {
                    result.tokens.push("`");
                    result.macros.insert(directive);
                }
                continue;
            }
        }
        rest = if takes_name {
            &argument[name.len()..]
        } else {
            &rest[end..]
        };
    }
    result
}

/// `(a, b = 1) body`
fn function_macro<'a>(definition: &[&'a str]) -> FunctionMacro<'a> {
    let end = after_group(definition, 0);
    let list = &definition[1..end.saturating_sub(1).max(1)];
    let parameters = split(list, ",").into_iter().filter_map(|parameter| {
        let (name, default) = parameter.split_first()?;
        Some((*name, default.get(1..).unwrap_or_default().to_vec()))
    });
    FunctionMacro {
        parameters: parameters.collect(),
        body: definition[end..].to_vec(),
    }
}

/// Position of the next backtick outside of strings.
fn find_directive(code: &str) -> Option<usize> {
    let mut start = 0;
    loop {
        let at = start + code[start..].find(['`', '"'])?;
        if code[at..].starts_with('`') {
            return Some(at);
        }
        start = at + string_end(&code[at..]);
    }
}

fn word_end(code: &str) -> usize {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    code.find(|c| !is_word(c)).unwrap_or(code.len())
}

/// End of a line, including those that it continues on.
fn line_end(code: &str) -> usize {
    let mut start = 0;
    while let Some(at) = code[start..].find('\n').map(|at| start + at) {
        if !code[..at].trim_end_matches('\r').ends_with('\\') {
            return at;
        }
        start = at + 1;
    }
    code.len()
}

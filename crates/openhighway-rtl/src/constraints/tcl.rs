//! Enough of Tcl to run constraint files: variables, lists, conditions, loops and procedures.
//!
//! Values that only the flow knows become [`UNKNOWN`], and so does everything that depends on them.

use std::collections::HashMap;

mod expression;
mod lists;

pub(super) use lists::{all_of, has_all, is_match, join, split};

/// Stands for a value that cannot be told, such as that of a variable of the flow.
pub(super) const UNKNOWN: &str = "\u{E000}";

/// Ends a list that has everything of its kind, such as `[all_inputs]`. It is no element.
const ALL: &str = "\u{E003}";

/// Rounds of all loops and calls of procedures.
const MAX_ROUNDS: usize = 50_000;
/// Commands within commands, and procedures that call each other.
const MAX_DEPTH: usize = 60;

pub(super) fn is_unknown(value: &str) -> bool {
    value.contains(UNKNOWN)
}

/// What a script can do besides Tcl itself.
pub(super) trait Commands {
    /// Runs a command, and returns its result. None if there is no such command.
    fn call(&mut self, line: u32, name: &str, arguments: &[String]) -> Option<String>;

    /// Tells that a command has a `#` among its arguments, which only begins a comment in front of a
    /// command. `arguments` are those before it. The command is run with them next.
    fn commented(&mut self, _line: u32, _name: &str, _arguments: &[String]) {}

    /// Text of a file that a script includes.
    fn read(&mut self, path: &str) -> Option<String>;

    /// A part of a script that could not be run, because it depends on something unknown.
    fn skipped(&mut self, line: u32, name: &str, script: &str);
}

/// Why the rest of a script is not run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Break,
    Continue,
    Return,
    /// The end of everything.
    Exit,
}

struct Procedure {
    parameters: String,
    body: String,
    line: u32,
}

pub(super) struct Interpreter<'c, C: Commands> {
    pub(super) commands: &'c mut C,
    globals: HashMap<String, String>,
    /// Variables of the procedures that are running.
    locals: Vec<HashMap<String, String>>,
    procedures: HashMap<String, Procedure>,
    stop: Option<Stop>,
    rounds: usize,
    depth: usize,
}

/// A position in a script.
struct Cursor<'t> {
    text: &'t str,
    line: u32,
}

impl<'t> Cursor<'t> {
    fn peek(&self) -> Option<char> {
        self.text.chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.skip(c.len_utf8());
        Some(c)
    }

    fn skip(&mut self, bytes: usize) -> &'t str {
        let (skipped, rest) = self.text.split_at(bytes);
        self.line += skipped.matches('\n').count() as u32;
        self.text = rest;
        skipped
    }

    fn take_while(&mut self, is_part: impl Fn(char) -> bool) -> &'t str {
        let end = self.text.find(|c| !is_part(c)).unwrap_or(self.text.len());
        self.skip(end)
    }

    /// Blanks between words, with ends of lines that are escaped.
    fn skip_blanks(&mut self) {
        loop {
            self.take_while(|c| c.is_whitespace() && c != '\n');
            if self.text.starts_with("\\\n") {
                self.skip(2);
            } else if self.text.starts_with("\\\r\n") {
                self.skip(3);
            } else {
                return;
            }
        }
    }

    /// Everything between commands, with comments.
    fn skip_separators(&mut self) {
        loop {
            self.skip_blanks();
            match self.peek() {
                Some('\n' | ';') => _ = self.next(),
                Some('#') => {
                    // A backslash at the end of the line continues comments as well.
                    while let Some(c) = self.next() {
                        match c {
                            '\\' => _ = self.next(),
                            '\n' => break,
                            _ => {}
                        }
                    }
                }
                _ => return,
            }
        }
    }

    /// The text in braces, without them.
    fn braces(&mut self) -> &'t str {
        self.next();
        let mut depth = 1;
        let mut chars = self.text.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => _ = chars.next(),
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                let inside = self.skip(i);
                self.next();
                return inside;
            }
        }
        self.skip(self.text.len())
    }

    /// The character that stands behind a backslash.
    fn escaped(&mut self) -> char {
        self.next();
        match self.next() {
            Some('n') => '\n',
            Some('t') => '\t',
            Some('\n') => {
                self.take_while(|c| c == ' ' || c == '\t');
                ' '
            }
            c => c.unwrap_or('\\'),
        }
    }
}

impl<'c, C: Commands> Interpreter<'c, C> {
    pub(super) fn new(commands: &'c mut C) -> Self {
        Self {
            commands,
            globals: HashMap::new(),
            locals: Vec::new(),
            procedures: HashMap::new(),
            stop: None,
            rounds: 0,
            depth: 0,
        }
    }

    pub(super) fn set(&mut self, name: &str, value: String) {
        let global = name.strip_prefix("::");
        let variables = match self.locals.last_mut() {
            Some(locals) if global.is_none() && !name.starts_with("env(") => locals,
            _ => &mut self.globals,
        };
        variables.insert(global.unwrap_or(name).into(), value);
    }

    fn get(&self, name: &str) -> Option<&String> {
        let global = name.strip_prefix("::");
        let local = self.locals.last().filter(|_| global.is_none());
        let local = local.and_then(|variables| variables.get(name));
        local.or_else(|| self.globals.get(global.unwrap_or(name)))
    }

    /// Runs all commands of a script that starts at a line of its file. Returns the last result.
    pub(super) fn run(&mut self, script: &str, line: u32) -> String {
        let mut cursor = Cursor { text: script, line };
        self.commands_of(&mut cursor, false)
    }

    /// Runs commands up to the end, or up to the bracket that closes them.
    fn commands_of(&mut self, cursor: &mut Cursor, is_nested: bool) -> String {
        let mut result = String::new();
        self.depth += 1;
        loop {
            cursor.skip_separators();
            if is_nested && cursor.peek() == Some(']') {
                cursor.next();
                break;
            }
            if cursor.text.is_empty() || self.depth > MAX_DEPTH {
                cursor.skip(cursor.text.len());
                break;
            }
            let line = cursor.line;
            let (words, comment) = self.words(cursor, is_nested);
            if self.stop.is_some() {
                // The rest still has to be read.
                if !is_nested {
                    break;
                }
                continue;
            }
            if let Some((name, arguments)) = words.split_first() {
                result = self.call(line, name, (arguments, comment), is_nested);
            }
        }
        self.depth -= 1;
        result
    }

    /// The words of one command, after everything in them was replaced. The number is that of the arguments
    /// in front of what looks like a comment.
    fn words(&mut self, cursor: &mut Cursor, is_nested: bool) -> (Vec<String>, Option<usize>) {
        let mut words = Vec::new();
        let mut comment = None;
        loop {
            cursor.skip_blanks();
            let is_end = |c| matches!(c, '\n' | ';') || (is_nested && c == ']');
            if cursor.peek().is_none_or(is_end) {
                return (words, comment);
            }
            if cursor.peek() == Some('#') && comment.is_none() {
                comment = words.len().checked_sub(1);
            }
            let is_list = cursor.text.starts_with("{*}")
                && cursor.text[3..].starts_with(|c: char| !c.is_whitespace());
            if is_list {
                cursor.skip(3);
            }
            let word = match cursor.peek() {
                Some('{') => cursor.braces().replace("\\\n", " "),
                Some('"') => {
                    cursor.next();
                    self.text_until(cursor, |c| c == '"', true)
                }
                _ => self.text_until(cursor, |c| c.is_whitespace() || is_end(c), false),
            };
            match is_list {
                true => words.extend(split(&word)),
                false => words.push(word),
            }
        }
    }

    /// Text with variables and commands in it.
    fn text_until(
        &mut self,
        cursor: &mut Cursor,
        is_end: impl Fn(char) -> bool,
        is_quoted: bool,
    ) -> String {
        let mut text = String::new();
        while let Some(c) = cursor.peek() {
            match c {
                c if is_end(c) => {
                    if is_quoted {
                        cursor.next();
                    }
                    break;
                }
                '\\' if !is_quoted && cursor.text.starts_with("\\\n") => break,
                '\\' => text.push(cursor.escaped()),
                '$' => text += &self.variable(cursor),
                '[' => {
                    cursor.next();
                    text += &self.commands_of(cursor, true);
                }
                c => {
                    cursor.next();
                    text.push(c);
                }
            }
        }
        text
    }

    /// The value of the variable after a `$`.
    fn variable(&mut self, cursor: &mut Cursor) -> String {
        cursor.next();
        let mut name = match cursor.peek() {
            Some('{') => cursor.braces().to_string(),
            _ => {
                let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
                cursor.take_while(is_part).to_string()
            }
        };
        if name.is_empty() {
            return "$".into();
        }
        if cursor.peek() == Some('(') {
            cursor.next();
            let index = self.text_until(cursor, |c| c == ')', true);
            name += &format!("({index})");
        }
        self.get(&name).cloned().unwrap_or_else(|| UNKNOWN.into())
    }

    fn call(
        &mut self,
        line: u32,
        name: &str,
        (arguments, comment): (&[String], Option<usize>),
        is_nested: bool,
    ) -> String {
        let name = name.strip_prefix("::").unwrap_or(name);
        if let Some(result) = self.built_in(line, name, arguments) {
            return result;
        }
        if self.procedures.contains_key(name) {
            return self.procedure(name, arguments);
        }
        // `data[3]` is the bit of a bus. OpenSTA allows it without any quotes.
        let is_index = |c: char| c.is_ascii_digit() || "*?:".contains(c);
        if is_nested && arguments.is_empty() && name.chars().all(is_index) {
            return format!("[{name}]");
        }
        // Tcl has no comments there, but takes `#` for one more argument.
        let arguments = &arguments[..comment.unwrap_or(arguments.len())];
        if comment.is_some() {
            self.commands.commented(line, name, arguments);
        }
        let result = self.commands.call(line, name, arguments);
        result.unwrap_or_else(|| UNKNOWN.into())
    }

    fn procedure(&mut self, name: &str, arguments: &[String]) -> String {
        let procedure = &self.procedures[name];
        let mut locals = HashMap::new();
        let parameters = split(&procedure.parameters);
        for (i, parameter) in parameters.iter().enumerate() {
            let parts = split(parameter);
            let value = match (arguments.get(i), &parts[..]) {
                _ if parameter == "args" => join(arguments.get(i..).unwrap_or_default()),
                (Some(value), _) => value.clone(),
                (None, [_, default]) => default.clone(),
                (None, _) => UNKNOWN.into(),
            };
            let name = parts.first().unwrap_or(parameter);
            locals.insert(name.clone(), value);
        }
        let (body, line) = (procedure.body.clone(), procedure.line);
        if self.depth > MAX_DEPTH || self.is_too_long(line) {
            return UNKNOWN.into();
        }
        self.locals.push(locals);
        let result = self.run(&body, line);
        self.locals.pop();
        if self.stop != Some(Stop::Exit) {
            self.stop = None;
        }
        result
    }

    /// Commands of Tcl itself.
    fn built_in(&mut self, line: u32, name: &str, arguments: &[String]) -> Option<String> {
        let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
        Some(match (name, &words[..]) {
            ("set", [name]) => self.get(name).cloned().unwrap_or_else(|| UNKNOWN.into()),
            ("set", [name, value]) => {
                self.set(name, value.to_string());
                value.to_string()
            }
            ("unset", names) => {
                for name in names {
                    self.globals.remove(*name);
                }
                String::new()
            }
            ("append", [name, values @ ..]) => {
                let value = self.get(name).cloned().unwrap_or_default() + &values.concat();
                self.set(name, value.clone());
                value
            }
            ("lappend", [name, ..]) => {
                let list = self.get(name).map_or("", String::as_str);
                let mut elements = split(list);
                elements.extend(arguments[1..].iter().cloned());
                let list = lists::changed(list, &elements);
                self.set(name, list.clone());
                list
            }
            ("incr", [name, by @ ..]) => {
                let number = |text: &str| text.trim().parse::<i64>().ok();
                let by = by.first().map_or(Some(1), |by| number(by));
                let value = self.get(name).map_or(Some(0), |value| number(value));
                let sum = value.zip(by).and_then(|(value, by)| value.checked_add(by));
                let value = sum.map_or(UNKNOWN.into(), |sum| sum.to_string());
                self.set(name, value.clone());
                value
            }
            ("expr", _) => self.expression(&words.join(" "), line),
            ("if", _) => self.choose(line, &words),
            ("foreach", [.., body]) if words.len() >= 3 => {
                self.for_each(line, &words[..words.len() - 1], body);
                String::new()
            }
            ("while", [condition, body]) => {
                self.repeat(line, condition, "", body);
                String::new()
            }
            ("for", [start, condition, next, body]) => {
                self.run(start, line);
                self.repeat(line, condition, next, body);
                String::new()
            }
            ("proc", [name, parameters, body]) => {
                let (parameters, body) = (parameters.to_string(), body.to_string());
                let procedure = Procedure {
                    parameters,
                    body,
                    line,
                };
                self.procedures.insert(name.to_string(), procedure);
                String::new()
            }
            ("eval", _) => self.run(&words.join(" "), line),
            ("catch", [script, ..]) => {
                self.run(script, line);
                "0".into()
            }
            ("source", [.., path]) => {
                let text = Some(path).filter(|path| !is_unknown(path));
                match text.and_then(|path| self.commands.read(path)) {
                    Some(text) if self.depth <= MAX_DEPTH => {
                        let result = self.run(&text, 1);
                        // Only the included file ends early.
                        self.stop = self.stop.filter(|stop| *stop == Stop::Exit);
                        result
                    }
                    _ => {
                        self.commands.skipped(line, name, "");
                        String::new()
                    }
                }
            }
            ("info", ["exists", name]) => match self.get(name) {
                Some(_) => "1".into(),
                // The flow may set it.
                None if name.contains("env(") => UNKNOWN.into(),
                None => "0".into(),
            },
            ("break", _) => self.stop_with(Stop::Break),
            ("continue", _) => self.stop_with(Stop::Continue),
            ("return", _) => {
                self.stop = Some(Stop::Return);
                words.last().unwrap_or(&"").to_string()
            }
            ("exit" | "error", _) => self.stop_with(Stop::Exit),
            ("puts" | "global" | "variable" | "package" | "namespace", _) => String::new(),
            _ => return lists::call(name, arguments),
        })
    }

    fn stop_with(&mut self, stop: Stop) -> String {
        self.stop = Some(stop);
        String::new()
    }

    /// `if a b elseif c d else e`
    fn choose(&mut self, line: u32, words: &[&str]) -> String {
        let mut rest = words;
        while let [condition, after @ ..] = rest {
            let (body, after) = match after {
                ["then", body, after @ ..] | [body, after @ ..] => (*body, after),
                [] => return String::new(),
            };
            match self.condition(condition, line) {
                Some(true) => return self.run(body, line),
                Some(false) => {}
                None => {
                    // Whatever else there is may be the right one as well.
                    self.commands.skipped(line, "if", &words.join("\n"));
                    return String::new();
                }
            }
            rest = match after {
                ["elseif", after @ ..] => after,
                ["else", body, ..] | [body, ..] => return self.run(body, line),
                [] => &[],
            };
        }
        String::new()
    }

    /// Runs a script for the elements of one or more lists.
    fn for_each(&mut self, line: u32, lists: &[&str], body: &str) {
        let lists: Vec<(Vec<String>, Vec<String>)> = lists
            .chunks_exact(2)
            .map(|pair| (split(pair[0]), split(pair[1])))
            .collect();
        if lists
            .iter()
            .any(|(_, values)| values.iter().any(|v| is_unknown(v)))
        {
            self.commands.skipped(line, "foreach", body);
            return;
        }
        let rounds = lists
            .iter()
            .map(|(names, values)| values.len().div_ceil(names.len().max(1)));
        for round in 0..rounds.max().unwrap_or(0) {
            for (names, values) in &lists {
                for (i, name) in names.iter().enumerate() {
                    let value = values.get(round * names.len() + i);
                    self.set(name, value.cloned().unwrap_or_default());
                }
            }
            self.run(body, line);
            if self.is_loop_over() || self.is_too_long(line) {
                return;
            }
        }
    }

    fn repeat(&mut self, line: u32, condition: &str, next: &str, body: &str) {
        loop {
            match self.condition(condition, line) {
                Some(true) => {}
                Some(false) => return,
                None => return self.commands.skipped(line, "loop", body),
            }
            self.run(body, line);
            if self.is_loop_over() || self.is_too_long(line) {
                return;
            }
            self.run(next, line);
        }
    }

    /// Counts a round. Ends the script if there are too many, because it may never end by itself.
    fn is_too_long(&mut self, line: u32) -> bool {
        self.rounds += 1;
        let is_too_long = self.rounds > MAX_ROUNDS;
        if is_too_long {
            self.stop = Some(Stop::Exit);
            self.commands.skipped(line, "loop", "");
        }
        is_too_long
    }

    fn is_loop_over(&mut self) -> bool {
        match self.stop {
            Some(Stop::Break) => {
                self.stop = None;
                true
            }
            Some(Stop::Continue) => {
                self.stop = None;
                false
            }
            stop => stop.is_some(),
        }
    }
}

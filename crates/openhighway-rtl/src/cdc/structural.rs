//! Reads a design from its sources, without any tool. This is no compiler: loops are looked at once,
//! and whatever is not understood is taken for logic with all signals in it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::MISSING_MODULES;
use super::graph::{Bits, Edge, Graph, Id, Kind, Location, Net, Node};
use super::shape::Shape;
use crate::classify::File;
use crate::code::{Assignment, Connection, Instance, Item, Part, Process, Statement};
use crate::code::{expand, items, modules};
use crate::expr::Scope;
use crate::lexer::{after_group, is_identifier, join, split};
use crate::preprocess::{View, preprocess};
use crate::source::{self, Declarations, Direction, Source, Tokens, inside};
use crate::top::{clock_names, find_top};

/// Larger designs are only looked at in part.
const MAX_NODES: usize = 300_000;
const MAX_DEPTH: usize = 60;

/// What the sources say about a design.
pub(super) struct Design {
    pub(super) graph: Graph,
    /// Modules that none of the files has.
    pub(super) missing: BTreeSet<String>,
    pub(super) warnings: Vec<String>,
}

/// Reads the design below `top`, or below the module that seems to be the top one. Files are given by
/// path and text without comments. Tells why if there is no design.
pub(super) fn read(files: &[(&str, &str)], top: &str) -> Result<Design, String> {
    let sources: Vec<File> = files.iter().map(|(p, t)| File::new(p, t)).collect();
    let packages = sources.iter().flat_map(|file| &file.source.packages);
    let packages = packages.map(|(name, d)| (*name, d)).collect();
    let defines = sources.iter().flat_map(|file| &file.source.defines);
    let defines: HashMap<&str, &Tokens> = defines.map(|(name, value)| (*name, value)).collect();
    let mut unknown_macros = BTreeSet::new();
    let codes = files.iter().map(|(_, text)| {
        let tokens = preprocess(text, View::Synthesis).tokens;
        expand(&tokens, &defines, &mut unknown_macros)
    });
    let codes: Vec<Tokens> = codes.collect();

    let mut library = Library {
        modules: HashMap::new(),
        packages,
        defines,
        files: files
            .iter()
            .map(|(path, text)| Text::new(path, text))
            .collect(),
    };
    for (file, (source, code)) in sources.iter().zip(&codes).enumerate() {
        for (name, body) in modules(code) {
            let declared = source.source.modules.iter().find(|m| m.name == name);
            if let Some(declared) = declared {
                let module = Module {
                    declared,
                    source: &source.source,
                    items: items(body),
                    file,
                };
                library.modules.entry(name).or_insert(module);
            }
        }
    }

    let top = match top.trim() {
        "" => {
            let files: Vec<&File> = sources.iter().collect();
            let found = find_top(&files).map(|top| top.module.name);
            found.ok_or("the sources have no module")?
        }
        name => name,
    };
    let Some(top) = library.modules.get(top) else {
        return Err(format!("the module '{top}' is not in the sources"));
    };
    let mut elaborator = Elaborator {
        library: &library,
        nodes: vec![],
        black_boxes: vec![],
        is_too_large: false,
    };
    elaborator.instantiate(top, "", &HashMap::new(), HashMap::new(), 0);
    elaborator.connect_black_boxes();

    let mut warnings = Vec::new();
    let missing: BTreeSet<&str> = elaborator.black_boxes.iter().map(|b| b.module).collect();
    if !missing.is_empty() {
        let names = listed(&missing);
        warnings.push(format!(
            "{MISSING_MODULES}, so crossings in them are not found: {names}"
        ));
    }
    let is_register = |name: &&str| {
        let name = name.to_ascii_uppercase();
        name.contains("FF") || name.contains("FLOP") || name.contains("REG")
    };
    let macros: BTreeSet<&str> = unknown_macros.into_iter().filter(is_register).collect();
    if !macros.is_empty() {
        let names = listed(&macros);
        warnings.push(format!(
            "These macros are not expanded, so registers in them are not found: {names}"
        ));
    }
    if elaborator.is_too_large {
        warnings.push("The design is too large for this check. Only a part of it was read".into());
    }
    // Primitives have a table instead of a module.
    let is_primitive = |name: &&str| {
        let mut sources = sources.iter();
        sources.any(|file| file.source.primitives.contains(name))
    };
    let missing = missing.into_iter().filter(|name| !is_primitive(name));
    Ok(Design {
        missing: missing.map(String::from).collect(),
        graph: Graph::new(elaborator.nodes),
        warnings,
    })
}

fn listed(names: &BTreeSet<&str>) -> String {
    const SHOWN: usize = 8;
    let shown: Vec<&str> = names.iter().copied().take(SHOWN).collect();
    match names.len().checked_sub(SHOWN + 1) {
        None => shown.join(", "),
        Some(_) => format!("{} and {} more", shown.join(", "), names.len() - SHOWN),
    }
}

/// Finds the lines of tokens, which are parts of the text.
struct Text<'a> {
    path: &'a str,
    text: &'a str,
    /// Where the lines end.
    ends: Vec<usize>,
}

impl<'a> Text<'a> {
    fn new(path: &'a str, text: &'a str) -> Self {
        let ends = text.match_indices('\n').map(|(at, _)| at).collect();
        Self { path, text, ends }
    }

    fn location(&self, token: &str) -> Location {
        let at = (token.as_ptr() as usize).checked_sub(self.text.as_ptr() as usize);
        // Not if it comes from a macro of another file.
        let at = at.filter(|at| *at < self.text.len());
        let line = at.map(|at| self.ends.partition_point(|end| *end < at) + 1);
        Location {
            path: self.path.into(),
            line: line.and_then(|line| u32::try_from(line).ok()),
        }
    }
}

struct Module<'t, 'a> {
    declared: &'t source::Module<'a>,
    source: &'t Source<'a>,
    items: Vec<Item<'t, 'a>>,
    file: usize,
}

struct Library<'t, 'a> {
    modules: HashMap<&'a str, Module<'t, 'a>>,
    packages: HashMap<&'a str, &'t Declarations<'a>>,
    defines: HashMap<&'a str, &'t Tokens<'a>>,
    files: Vec<Text<'a>>,
}

#[derive(Debug, Clone)]
struct Signal<'a> {
    id: Id,
    shape: Shape<'a>,
}

#[derive(Debug, Clone)]
enum Variable<'a> {
    Signal(Signal<'a>),
    /// An interface with its signals.
    Bus(Rc<Names<'a>>),
}

type Names<'a> = HashMap<&'a str, Variable<'a>>;

/// An instance of a module without code.
struct BlackBox<'a> {
    module: &'a str,
    /// Names of ports, and the signals at them.
    ports: Vec<(&'a str, Net)>,
}

/// Where a piece of code is, and what its names mean.
struct Context<'c, 'a> {
    names: &'c Names<'a>,
    scope: &'c Scope<'c, 'a>,
    text: &'c Text<'a>,
    prefix: &'c str,
}

/// What a process has done so far.
#[derive(Default)]
struct State<'a> {
    locals: HashMap<&'a str, Signal<'a>>,
    loop_variables: Vec<&'a str>,
    /// Signals with a value that was assigned with `=` in this process, which is a wire until the
    /// process ends.
    current: HashMap<Id, Id>,
    /// Conditions around the current statement.
    conditions: Vec<Edge>,
    is_clocked: bool,
    in_reset: bool,
    /// Asynchronous resets, and whether they are active when low.
    resets: Vec<(Id, bool)>,
    registers: BTreeMap<Id, Draft>,
}

/// A register while its process is read.
#[derive(Default)]
struct Draft {
    inputs: Vec<Edge>,
    /// None for places that are not known.
    written: BTreeSet<Option<Bits>>,
    has_reset: bool,
    /// Of the first assignment, if possible outside of the reset.
    location: Option<Location>,
    is_reset_location: bool,
    /// Words that are chosen by an address.
    word: Option<Option<u32>>,
}

/// Value of an expression.
#[derive(Debug, Default)]
struct Value {
    edges: Vec<Edge>,
    width: Option<u32>,
    is_gray: bool,
}

/// `name.member[3]`
struct Reference<'a> {
    id: Id,
    bits: Option<Bits>,
    /// Whether these are the bits, or whether they are somewhere among them.
    is_exact: bool,
    /// Signals that choose the bits.
    index: Vec<Edge>,
    is_memory: bool,
    shape: Shape<'a>,
}

impl Reference<'_> {
    fn edges(self) -> Vec<Edge> {
        let from = Net {
            id: self.id,
            bits: self.bits,
        };
        let mut edges = vec![Edge {
            is_logic: !self.index.is_empty() && !self.is_memory,
            ..Edge::wire(from, self.is_exact.then_some(0))
        }];
        edges.extend(self.index);
        edges
    }
}

fn as_control(edges: Vec<Edge>) -> impl Iterator<Item = Edge> {
    edges.into_iter().map(|edge| Edge {
        at: None,
        is_control: true,
        ..edge
    })
}

/// Reading of expressions.
impl<'a> Context<'_, 'a> {
    /// A name at the beginning of the code, and the number of its tokens. None if it is no signal.
    fn reference(&self, state: &State<'a>, code: &[&'a str]) -> (Option<Reference<'a>>, usize) {
        let mut length = 1;
        let name = code[0];
        if code.get(1) == Some(&"::") {
            return (None, 3.min(code.len()));
        }
        if state.loop_variables.contains(&name) {
            return (None, 1);
        }
        let mut names = self.names;
        let mut name = name;
        let signal = loop {
            if let Some(local) = state.locals.get(name).filter(|_| length == 1) {
                break local;
            }
            match names.get(name) {
                Some(Variable::Signal(signal)) => break signal,
                Some(Variable::Bus(bus)) if code.get(length) == Some(&".") => {
                    let Some(member) = code.get(length + 1) else {
                        return (None, length + 1);
                    };
                    (names, name) = (bus, member);
                    length += 2;
                }
                _ => return (None, length),
            }
        };
        let id = state.current.get(&signal.id).copied();
        let mut shape = signal.shape.clone();
        let mut reference = Reference {
            id: id.unwrap_or(signal.id),
            bits: shape.width().map(|width| Bits::new(0, width)),
            is_exact: shape.width().is_some(),
            index: vec![],
            is_memory: false,
            shape: Shape::default(),
        };
        while let Some(next) = code.get(length) {
            let selected = match *next {
                "[" => {
                    let end = after_group(code, length);
                    let index = inside(&code[length..end]);
                    length = end;
                    let is_array = shape.is_array;
                    let selected = shape.select(self.scope, index);
                    if selected.is_none() {
                        let index = self.value(state, index).edges;
                        let is_word = is_array || shape.width().is_some_and(|width| width > 1);
                        reference.is_memory |= !index.is_empty() && is_word;
                        reference.index.extend(as_control(index));
                    }
                    selected
                }
                "." => {
                    let Some(name) = code.get(length + 1) else {
                        break;
                    };
                    length += 2;
                    shape.member(name).flatten()
                }
                _ => break,
            };
            let place = reference.bits.zip(selected).filter(|_| reference.is_exact);
            match place {
                Some((outer, selected)) => {
                    let start = outer.start + selected.start;
                    reference.bits = Some(Bits::new(start, selected.count));
                }
                None => reference.is_exact = false,
            }
        }
        reference.shape = shape;
        (Some(reference), length)
    }

    fn value(&self, state: &State<'a>, code: &[&'a str]) -> Value {
        let is_group = |code: &[&str], at: usize, open: &str| {
            code.get(at) == Some(&open) && after_group(code, at) == code.len()
        };
        match code {
            [] => return Value::default(),
            ["(", ..] if is_group(code, 0, "(") => return self.value(state, inside(code)),
            ["{", ..] if is_group(code, 0, "{") => return self.concatenation(state, inside(code)),
            // `'{a, b}` or `'{name: a, default: b}`
            ["'", "{", ..] if is_group(code, 1, "{") => {
                let mut value = Value::default();
                for item in split(inside(&code[1..]), ",") {
                    let item = split(item, ":").last().copied().unwrap_or_default();
                    let edges = self.value(state, item).edges.into_iter();
                    value
                        .edges
                        .extend(edges.map(|edge| Edge { at: None, ..edge }));
                }
                return value;
            }
            ["$signed" | "$unsigned", rest @ ..] if is_group(rest, 0, "(") => {
                return self.value(state, inside(rest));
            }
            _ => {}
        }
        if let Some(value) = self.ternary(state, code) {
            return value;
        }
        if let [operator @ ("~" | "!"), rest @ ..] = code {
            let is_simple = is_group(rest, 0, "(")
                || (rest.first().is_some_and(|name| is_identifier(name))
                    && self.reference(state, rest).1 == rest.len());
            if is_simple {
                let mut value = self.value(state, rest);
                if *operator == "!" && value.width != Some(1) {
                    for edge in &mut value.edges {
                        (edge.is_logic, edge.at) = (true, None);
                    }
                    value.width = Some(1);
                }
                return value;
            }
        }
        // `4'(x)`, `type_t'(x)`
        let cast = code.windows(2).position(|pair| pair == ["'", "("]);
        if let Some(cast) = cast.filter(|at| is_group(code, at + 1, "(")) {
            let is_name =
                |t: &&str| **t == *"::" || t.chars().all(|c| c.is_alphanumeric() || c == '_');
            if code[..cast].iter().all(is_name) {
                let value = self.value(state, inside(&code[cast + 1..]));
                let width = self.scope.evaluate(&code[..cast]);
                let width = width.and_then(|width| u32::try_from(width).ok());
                return Value {
                    width: width.or(value.width),
                    ..value
                };
            }
        }
        if is_identifier(code[0])
            && let (Some(reference), length) = self.reference(state, code)
            && length == code.len()
        {
            let width = reference.shape.width();
            return Value {
                edges: reference.edges(),
                width,
                is_gray: false,
            };
        }
        // `8'hFF`
        if let [size, "'", _] = code {
            return Value {
                width: size.parse().ok(),
                ..Value::default()
            };
        }
        self.logic(state, code)
    }

    fn ternary(&self, state: &State<'a>, code: &[&'a str]) -> Option<Value> {
        let condition = split(code, "?").first()?.len();
        let rest = code.get(condition + 1..).filter(|rest| !rest.is_empty())?;
        // The colon of this question, not of one inside of it.
        let (mut depth, mut open) = (0usize, 0usize);
        let colon = rest.iter().position(|token| {
            match *token {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                "?" if depth == 0 => open += 1,
                ":" if depth == 0 && open > 0 => open -= 1,
                ":" if depth == 0 => return true,
                _ => {}
            }
            false
        })?;
        let condition = self.value(state, &code[..condition]);
        let mut value = self.value(state, &rest[..colon]);
        let other = self.value(state, &rest[colon + 1..]);
        value.width = value.width.max(other.width);
        value.is_gray |= other.is_gray;
        value.edges.extend(other.edges);
        value.edges.extend(as_control(condition.edges));
        Some(value)
    }

    /// What is between `{` and `}`.
    fn concatenation(&self, state: &State<'a>, code: &[&'a str]) -> Value {
        // `{4{x}}`
        let inner = code.iter().position(|token| *token == "{");
        if let Some(inner) = inner.filter(|at| *at > 0 && !code[..*at].contains(&","))
            && after_group(code, inner) == code.len()
            && code[inner - 1] != "'"
        {
            let mut value = self.value(state, inside(&code[inner..]));
            for edge in &mut value.edges {
                edge.at = None;
                // `{<<8{x}}` changes the order.
                edge.is_logic |= code[0] == "<" || code[0] == ">";
            }
            let count = self.scope.evaluate(&code[..inner]);
            let count = count.and_then(|count| u32::try_from(count).ok());
            value.width = value.width.zip(count).and_then(|(w, n)| w.checked_mul(n));
            return value;
        }
        let mut value = Value {
            width: Some(0),
            ..Value::default()
        };
        // The last one is on the right.
        for part in split(code, ",").into_iter().rev() {
            let part = self.value(state, part);
            let start = value.width;
            let edges = part.edges.into_iter().map(|edge| Edge {
                at: edge.at.zip(start).map(|(at, start)| at + start),
                ..edge
            });
            value.edges.extend(edges);
            value.width = start.zip(part.width).map(|(start, width)| start + width);
        }
        value
    }

    /// All signals in an expression.
    fn logic(&self, state: &State<'a>, code: &[&'a str]) -> Value {
        let mut value = Value {
            width: is_truth_value(code).then_some(1),
            is_gray: is_gray_code(code),
            ..Value::default()
        };
        let mut i = 0;
        while i < code.len() {
            let next = code.get(i + 1).copied().unwrap_or_default();
            match code[i] {
                "." | "`" | "'" if next != "(" && next != "{" => i += 2,
                token if is_identifier(token) && next == "(" => {
                    let name = token.to_ascii_lowercase();
                    value.is_gray |= name.contains("gray") && !name.contains("gray2");
                    i += 1;
                }
                token if is_identifier(token) => {
                    let (reference, length) = self.reference(state, &code[i..]);
                    let edges = reference.map(Reference::edges).into_iter().flatten();
                    value.edges.extend(edges.map(|edge| Edge {
                        at: None,
                        is_logic: true,
                        ..edge
                    }));
                    i += length;
                }
                _ => i += 1,
            }
        }
        value
    }

    /// The signals on the left side of an assignment, that on the right first.
    fn targets(&self, state: &State<'a>, code: &[&'a str], found: &mut Vec<Option<Reference<'a>>>) {
        match code {
            ["{", ..] => {
                for part in split(inside(code), ",").into_iter().rev() {
                    self.targets(state, part, found);
                }
            }
            [name, ..] if is_identifier(name) => found.push(self.reference(state, code).0),
            _ => found.push(None),
        }
    }
}

/// Comparisons and the like, which have one bit.
fn is_truth_value(code: &[&str]) -> bool {
    let mut depth = 0usize;
    let is_reduction = ["&", "|", "^", "!"].contains(&code[0]);
    is_reduction
        || code.windows(3).any(|window| {
            match window[0] {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0
                && match window {
                    ["=" | "!", "=", _] | ["&", "&", _] | ["|", "|", _] => true,
                    [before, "<" | ">", after] => {
                        ![before, after].iter().any(|t| ["<", ">"].contains(t))
                    }
                    _ => false,
                }
        })
}

/// `x ^ (x >> 1)` in any order.
fn is_gray_code(code: &[&str]) -> bool {
    let strip = |mut code: &[&str]| {
        while let ["(", ..] = code
            && after_group(code, 0) == code.len()
        {
            code = inside(code);
        }
        join(code)
    };
    let [left, right] = split(code, "^")[..] else {
        return false;
    };
    let (left, right) = (strip(left), strip(right));
    let is_shifted = |shifted: &str, plain: &str| {
        let rest = shifted.strip_prefix(plain).unwrap_or_default();
        let is_part = shifted.starts_with("{1'b0,") && shifted.contains(&format!("{plain}["));
        [">>1", ">>>1"].contains(&rest) || is_part
    };
    is_shifted(&left, &right) || is_shifted(&right, &left)
}

struct Elaborator<'l, 't, 'a> {
    library: &'l Library<'t, 'a>,
    nodes: Vec<Node>,
    black_boxes: Vec<BlackBox<'a>>,
    is_too_large: bool,
}

impl<'l, 't, 'a> Elaborator<'l, 't, 'a> {
    fn add(&mut self, name: String, kind: Kind, width: Option<u32>) -> Id {
        self.nodes.push(Node::new(name, kind, width));
        self.nodes.len() - 1
    }

    /// Adds all signals of a module, and connects them. `buses` are the interfaces at its ports.
    fn instantiate(
        &mut self,
        module: &'l Module<'t, 'a>,
        prefix: &str,
        overrides: &HashMap<String, i64>,
        buses: Names<'a>,
        depth: usize,
    ) -> Rc<Names<'a>> {
        if depth > MAX_DEPTH || self.nodes.len() > MAX_NODES {
            self.is_too_large = true;
            return Rc::default();
        }
        let library = self.library;
        let own = &module.declared.declarations;
        let (packages, defines) = (&library.packages, &library.defines);
        let scope = Scope::new(
            own,
            &module.source.declarations,
            packages,
            defines,
            overrides,
        );
        let mut names = buses;
        for port in &module.declared.ports {
            let Some(direction) = port.direction.filter(|_| !names.contains_key(port.name)) else {
                continue;
            };
            let kind = match direction {
                Direction::Input | Direction::Inout if depth == 0 => Kind::Input,
                _ => Kind::Wire,
            };
            let shape = Shape::new(&scope, &port.data_type, &port.unpacked);
            let id = self.add(format!("{prefix}{}", port.name), kind, shape.width());
            names.insert(port.name, Variable::Signal(Signal { id, shape }));
        }
        self.declare(
            &module.items,
            &scope,
            prefix,
            module.file,
            depth,
            &mut names,
        );
        let names = Rc::new(names);
        let context = Context {
            names: &names,
            scope: &scope,
            text: &library.files[module.file],
            prefix,
        };
        self.connect(&module.items, &context, depth);
        names
    }

    /// The items of a module, without those that its parameters leave out.
    fn chosen<'i>(
        items: &'i [Item<'t, 'a>],
        scope: &Scope<'_, 'a>,
        found: &mut Vec<&'i Item<'t, 'a>>,
    ) {
        for item in items {
            let (condition, then, other) = match item {
                Item::If {
                    condition,
                    then,
                    other,
                } => (condition, then, other),
                // What is repeated is looked at once. Its index is no known value.
                Item::For { body: inner, .. } | Item::Block { items: inner, .. } => {
                    Self::chosen(inner, scope, found);
                    continue;
                }
                item => {
                    found.push(item);
                    continue;
                }
            };
            let holds = scope.evaluate(condition).map(|value| value != 0);
            if holds != Some(false) {
                Self::chosen(then, scope, found);
            }
            if holds != Some(true) {
                Self::chosen(other, scope, found);
            }
        }
    }

    fn declare(
        &mut self,
        items: &'l [Item<'t, 'a>],
        scope: &Scope<'_, 'a>,
        prefix: &str,
        file: usize,
        depth: usize,
        names: &mut Names<'a>,
    ) {
        let mut all = Vec::new();
        Self::chosen(items, scope, &mut all);
        for item in all {
            match item {
                Item::Declaration(declaration) if !names.contains_key(declaration.name) => {
                    let shape = Shape::new(scope, declaration.data_type, declaration.unpacked);
                    let name = format!("{prefix}{}", declaration.name);
                    let id = self.add(name, Kind::Wire, shape.width());
                    names.insert(declaration.name, Variable::Signal(Signal { id, shape }));
                }
                // Other instances need the signals of interfaces.
                Item::Instance(instance) => {
                    let module = self.library.modules.get(instance.module);
                    let Some(module) = module.filter(|module| module.declared.is_other) else {
                        continue;
                    };
                    let context = Context {
                        names,
                        scope,
                        text: &self.library.files[file],
                        prefix,
                    };
                    let bus = self.add_instance(module, instance, &context, depth);
                    names.insert(instance.name, Variable::Bus(bus));
                }
                _ => {}
            }
        }
    }

    fn connect(&mut self, items: &'l [Item<'t, 'a>], context: &Context<'_, 'a>, depth: usize) {
        let mut all = Vec::new();
        Self::chosen(items, context.scope, &mut all);
        for item in all {
            match item {
                Item::Assign(assignment) => {
                    self.assign(context, &mut State::default(), assignment);
                }
                Item::Process(process) => self.process(context, process),
                Item::Instance(instance) => match self.library.modules.get(instance.module) {
                    Some(module) if module.declared.is_other => {}
                    Some(module) => _ = self.add_instance(module, instance, context, depth),
                    None => self.add_black_box(context, instance),
                },
                // Those with items of their own are not among the chosen ones.
                Item::Declaration(_) | Item::If { .. } | Item::For { .. } | Item::Block { .. } => {}
            }
        }
    }

    fn add_instance(
        &mut self,
        module: &'l Module<'t, 'a>,
        instance: &Instance<'t, 'a>,
        context: &Context<'_, 'a>,
        depth: usize,
    ) -> Rc<Names<'a>> {
        let state = State::default();
        let parameters = module.declared.parameters.iter().map(|p| p.name);
        let mut overrides = HashMap::new();
        for (name, value) in connected(&instance.parameters, parameters) {
            if let Some(value) = value.and_then(|value| context.scope.evaluate(value)) {
                overrides.insert(name.to_string(), value);
            }
        }
        let ports = module.declared.ports.iter().map(|port| port.name);
        let ports = connected(&instance.ports, ports);
        let mut buses = Names::new();
        for (port, value) in &ports {
            let name = value.map_or(*port, |value| value.first().copied().unwrap_or_default());
            if let Some(bus @ Variable::Bus(_)) = context.names.get(name) {
                buses.insert(port, bus.clone());
            }
        }
        let prefix = format!("{}{}.", context.prefix, instance.name);
        let names = self.instantiate(module, &prefix, &overrides, buses, depth + 1);

        for (port, value) in ports {
            let Some(Variable::Signal(inner)) = names.get(port) else {
                continue;
            };
            // `.*` takes the signal with the name of the port.
            let same = [port];
            let value = value.unwrap_or(&same);
            let declared = module.declared.ports.iter().find(|p| p.name == port);
            match declared.and_then(|port| port.direction) {
                Some(Direction::Input) => {
                    let value = context.value(&state, value);
                    let node = &mut self.nodes[inner.id];
                    node.inputs.extend(value.edges);
                    node.is_gray |= value.is_gray;
                }
                Some(Direction::Output) => {
                    let width = inner.shape.width();
                    let from = Net {
                        id: inner.id,
                        bits: width.map(|width| Bits::new(0, width)),
                    };
                    let mut targets = Vec::new();
                    context.targets(&state, value, &mut targets);
                    let value = Value {
                        edges: vec![Edge::wire(from, width.map(|_| 0))],
                        width,
                        is_gray: false,
                    };
                    for (target, edges, _) in distribute(targets, value) {
                        self.nodes[target.id].inputs.extend(edges);
                    }
                }
                _ => {}
            }
        }
        names
    }

    fn add_black_box(&mut self, context: &Context<'_, 'a>, instance: &Instance<'t, 'a>) {
        let state = State::default();
        let mut ports = Vec::new();
        for connection in &instance.ports {
            let (name, value) = match connection {
                Connection::Named(name, value) => (*name, *value),
                Connection::Positional(value) => ("", *value),
                Connection::All => continue,
            };
            let mut found = Vec::new();
            context.targets(&state, value, &mut found);
            let nets = found.into_iter().flatten().map(|reference| Net {
                id: reference.id,
                bits: reference.bits,
            });
            ports.extend(nets.map(|net| (name, net)));
        }
        self.black_boxes.push(BlackBox {
            module: instance.module,
            ports,
        });
    }

    /// Guesses from their names what modules without code do to clocks and synchronized signals.
    fn connect_black_boxes(&mut self) {
        for black_box in &self.black_boxes {
            let name = black_box.module.to_ascii_lowercase();
            let is = |words: &[&str]| words.iter().any(|word| name.contains(word));
            let is_open = |net: &Net| {
                let node = &self.nodes[net.id];
                node.kind == Kind::Wire && node.inputs.is_empty()
            };
            let outputs = black_box.ports.iter().map(|(_, net)| *net);
            let outputs: Vec<Net> = outputs.filter(is_open).collect();
            if is(&["sync", "cdc", "fifo"]) {
                for output in outputs {
                    self.nodes[output.id].kind = Kind::Synchronized;
                }
            } else if is(&[
                "gat", "icg", "dlclk", "clkbuf", "clk_buf", "clkinv", "clk_inv", "bufg",
            ]) {
                let is_clock = |port: &str| {
                    let port = port.to_ascii_lowercase();
                    ["ck", "cp", "i", "a"].contains(&port.as_str())
                        || !clock_names([port.as_str()].into_iter()).is_empty()
                };
                let mut inputs = black_box
                    .ports
                    .iter()
                    .filter(|(_, net)| !outputs.contains(net));
                let clock = inputs.find(|(port, _)| is_clock(port)).map(|(_, net)| *net);
                for (output, clock) in outputs.into_iter().zip(clock.into_iter().cycle()) {
                    let at = output.bits.map(|bits| bits.start);
                    self.nodes[output.id].inputs.push(Edge::wire(clock, at));
                }
            }
        }
    }

    fn process(&mut self, context: &Context<'_, 'a>, process: &Process<'t, 'a>) {
        let mut state = State {
            is_clocked: !process.edges.is_empty(),
            ..State::default()
        };
        // Which of the signals is the clock: the one that the code does not ask for.
        let mut events: Vec<(Net, bool)> = Vec::new();
        for edge in &process.edges {
            let value = context.value(&state, edge.signal);
            events.extend(value.edges.first().map(|e| (e.from, edge.is_falling)));
        }
        let mut asked = HashSet::new();
        if events.len() > 1 {
            asked_first(context, &process.body, &events, &mut asked);
        }
        let name = |net: &Net| {
            self.nodes[net.id]
                .name
                .rsplit('.')
                .next()
                .unwrap_or_default()
        };
        let is_named = |net: &Net| !clock_names([name(net)].into_iter()).is_empty();
        let mut candidates = events.iter().filter(|(net, _)| !asked.contains(&net.id));
        let first = candidates.next();
        let named = candidates.find(|(net, _)| is_named(net));
        let clock = first.filter(|(net, _)| is_named(net)).or(named).or(first);
        let clock = clock.or(events.first()).map(|(net, _)| *net);
        let resets = events.iter().filter(|(net, _)| asked.contains(&net.id));
        let resets: Vec<(Net, bool)> = resets.copied().collect();
        state.resets = resets.iter().map(|(net, low)| (net.id, *low)).collect();
        self.statement(context, &mut state, &process.body);

        for (signal, draft) in std::mem::take(&mut state.registers) {
            let (name, width) = (self.nodes[signal].name.clone(), self.nodes[signal].width);
            let kind = match draft.word {
                Some(_) => Kind::Memory,
                None => Kind::Register,
            };
            let id = self.add(name, kind, width);
            let node = &mut self.nodes[id];
            node.word = draft.word.flatten();
            node.inputs = draft.inputs;
            node.clock = clock;
            node.location = draft.location;
            if draft.has_reset {
                node.resets = resets.iter().map(|(net, _)| *net).collect();
            }
            let all = width.map(|width| Bits::new(0, width));
            let mut written = draft.written;
            if written.contains(&None) {
                written = BTreeSet::from([all]);
            }
            let edges = written.into_iter().map(|bits| {
                let from = Net { id, bits };
                Edge::wire(from, bits.map(|bits| bits.start))
            });
            self.nodes[signal].inputs.extend(edges);
        }
    }

    fn statement(
        &mut self,
        context: &Context<'_, 'a>,
        state: &mut State<'a>,
        statement: &Statement<'t, 'a>,
    ) {
        match statement {
            Statement::Block(statements) => {
                for statement in statements {
                    self.statement(context, state, statement);
                }
            }
            Statement::Loop { variable, body } => {
                state.loop_variables.extend(*variable);
                self.statement(context, state, body);
                if variable.is_some() {
                    state.loop_variables.pop();
                }
            }
            Statement::Declaration(declaration) => {
                let shape = Shape::new(context.scope, declaration.data_type, declaration.unpacked);
                let name = format!("{}{}", context.prefix, declaration.name);
                let id = self.add(name, Kind::Wire, shape.width());
                state.locals.insert(declaration.name, Signal { id, shape });
            }
            Statement::Choice {
                condition,
                branches,
                ..
            } => {
                let edges = context.value(state, condition).edges;
                let reset = state
                    .resets
                    .iter()
                    .find(|(id, _)| edges.iter().any(|edge| edge.from.id == *id));
                if let Some((_, is_low)) = reset {
                    // `if (!rst_n)` and `if (rst)` begin with the reset, `if (rst_n)` does not.
                    let is_first = *is_low == asks_for_low(condition);
                    for (i, branch) in branches.iter().enumerate() {
                        let before = state.in_reset;
                        state.in_reset |= (i == 0) == is_first;
                        self.statement(context, state, branch);
                        state.in_reset = before;
                    }
                    return;
                }
                let outer = state.conditions.len();
                state.conditions.extend(as_control(edges));
                for branch in branches {
                    self.statement(context, state, branch);
                }
                state.conditions.truncate(outer);
            }
            Statement::Assign(assignment) => self.assign(context, state, assignment),
        }
    }

    fn assign(
        &mut self,
        context: &Context<'_, 'a>,
        state: &mut State<'a>,
        assignment: &Assignment<'t, 'a>,
    ) {
        let mut targets = Vec::new();
        context.targets(state, assignment.target, &mut targets);
        let mut pairs = Vec::new();
        // `{b, a} <= {a, d}` is clear even where the widths are not.
        let parts = match assignment.value {
            ["{", ..] if after_group(assignment.value, 0) == assignment.value.len() => {
                split(inside(assignment.value), ",")
            }
            _ => vec![],
        };
        if targets.len() > 1 && parts.len() == targets.len() {
            let values = parts.iter().rev().map(|part| context.value(state, part));
            let values: Vec<Value> = values.collect();
            let fits = |(target, value): (&Option<Reference>, &Value)| {
                let target = target.as_ref().and_then(|t| t.shape.width());
                target.is_none() || value.width.is_none() || target == value.width
            };
            if targets.iter().zip(&values).all(fits) {
                for (target, value) in std::mem::take(&mut targets).into_iter().zip(values) {
                    pairs.extend(distribute(vec![target], value));
                }
            }
        }
        if !targets.is_empty() {
            let mut value = context.value(state, assignment.value);
            if assignment.is_update {
                let target = context.value(state, assignment.target);
                value.edges.extend(target.edges);
                value.edges.iter_mut().for_each(|edge| {
                    (edge.is_logic, edge.at) = (true, None);
                });
            }
            pairs = distribute(targets, value);
        }

        let location = assignment
            .target
            .first()
            .map(|token| context.text.location(token));
        for (target, mut edges, is_gray) in pairs {
            edges.extend(target.index.iter().copied());
            edges.extend(&state.conditions);
            let is_local = state.locals.values().any(|local| local.id == target.id);
            if !state.is_clocked || is_local {
                let node = &mut self.nodes[target.id];
                node.inputs.extend(edges);
                node.is_gray |= is_gray;
                continue;
            }
            // The register, also if its value inside of the process was used before.
            let known = state.current.iter().find(|(_, wire)| **wire == target.id);
            let signal = known.map_or(target.id, |(signal, _)| *signal);
            if assignment.is_blocking {
                let wire = match state.current.get(&signal) {
                    Some(wire) => *wire,
                    None => {
                        let node = &self.nodes[signal];
                        let (name, width) = (node.name.clone(), node.width);
                        let wire = self.add(name, Kind::Wire, width);
                        state.current.insert(signal, wire);
                        let bits = width.map(|width| Bits::new(0, width));
                        let edge = Edge::wire(Net { id: wire, bits }, width.map(|_| 0));
                        let draft = state.registers.entry(signal).or_default();
                        draft.inputs.push(edge);
                        wire
                    }
                };
                self.nodes[wire].inputs.append(&mut edges);
                self.nodes[wire].is_gray |= is_gray;
            }
            if is_gray && !assignment.is_blocking {
                // The logic in front of the register is a node of its own.
                let name = self.nodes[signal].name.clone();
                let logic = self.add(name, Kind::Wire, None);
                self.nodes[logic].is_gray = true;
                self.nodes[logic].inputs = std::mem::take(&mut edges);
                edges.push(Edge::wire(
                    Net {
                        id: logic,
                        bits: None,
                    },
                    None,
                ));
            }
            let draft = state.registers.entry(signal).or_default();
            draft.inputs.extend(edges);
            draft
                .written
                .insert(target.bits.filter(|_| target.is_exact));
            draft.has_reset |= state.in_reset;
            if draft.location.is_none() || (draft.is_reset_location && !state.in_reset) {
                draft.location = location.clone();
                draft.is_reset_location = state.in_reset;
            }
            if target.is_memory {
                draft.word = Some(target.shape.width());
            }
        }
    }
}

/// Names of ports or parameters with what is connected to them. None stands for the signal of the
/// same name.
fn connected<'t, 'a>(
    connections: &[Connection<'t, 'a>],
    names: impl Iterator<Item = &'a str>,
) -> Vec<(&'a str, Option<Part<'t, 'a>>)> {
    let named = |wanted: &str| {
        connections.iter().find_map(|connection| match connection {
            Connection::Named(name, value) if *name == wanted => Some(Some(*value)),
            _ => None,
        })
    };
    let has_all = connections.iter().any(|c| matches!(c, Connection::All));
    let connected = names.enumerate().filter_map(|(i, name)| {
        let value = match connections.get(i) {
            Some(Connection::Positional(value)) => Some(Some(*value)),
            _ => named(name).or(has_all.then_some(None)),
        };
        Some((name, value?))
    });
    connected.collect()
}

/// Shares the bits of a value between signals, the first of which gets those on the right.
fn distribute(
    targets: Vec<Option<Reference<'_>>>,
    value: Value,
) -> Vec<(Reference<'_>, Vec<Edge>, bool)> {
    let is_single = targets.len() == 1;
    let mut start = Some(0u32);
    let mut shared = Vec::new();
    for target in targets {
        let width = target.as_ref().and_then(|target| target.shape.width());
        let own = start
            .zip(width)
            .map(|(start, width)| Bits::new(start, width));
        start = own.map(Bits::end);
        let Some(target) = target else {
            continue;
        };
        let place = target.bits.filter(|_| target.is_exact);
        let edges = value.edges.iter().filter_map(|edge| {
            let known = edge.at.zip(edge.from.bits).zip(own);
            let Some(((at, bits), own)) = known.filter(|_| !is_single) else {
                let at = edge.at.filter(|_| is_single).zip(place);
                let at = at.map(|(at, place)| place.start + at);
                return Some(Edge { at, ..*edge });
            };
            let from = own.start.max(at);
            let count = own.end().min(at + bits.count).checked_sub(from)?;
            if count == 0 {
                return None;
            }
            let bits = Some(Bits::new(bits.start + (from - at), count));
            let from_net = Net {
                id: edge.from.id,
                bits,
            };
            Some(Edge {
                from: from_net,
                at: place.map(|place| place.start + (from - own.start)),
                ..*edge
            })
        });
        let edges = edges.collect();
        shared.push((target, edges, value.is_gray));
    }
    shared
}

/// `!rst_n`, `~rst_n` or `rst_n == 1'b0`
fn asks_for_low(condition: &[&str]) -> bool {
    match condition {
        ["(", ..] if after_group(condition, 0) == condition.len() => {
            asks_for_low(inside(condition))
        }
        ["!" | "~", ..] => true,
        [.., "=", "=", "0"] | [.., "=", "=", _, "'", "b0" | "h0" | "d0"] => {
            !condition.windows(2).any(|pair| pair == ["!", "="])
        }
        _ => false,
    }
}

/// The signals of the event list that the first conditions of a process ask for.
fn asked_first<'a>(
    context: &Context<'_, 'a>,
    statement: &Statement<'_, 'a>,
    events: &[(Net, bool)],
    found: &mut HashSet<Id>,
) {
    match statement {
        Statement::Block(statements) => {
            let mut choices = statements.iter();
            let first = choices.find(|s| !matches!(s, Statement::Declaration(_)));
            if let Some(first) = first {
                asked_first(context, first, events, found);
            }
        }
        Statement::Choice {
            condition,
            branches,
            ..
        } => {
            let edges = context.value(&State::default(), condition).edges;
            let before = found.len();
            let is_event = |id: &Id| events.iter().any(|(net, _)| net.id == *id);
            found.extend(edges.iter().map(|edge| edge.from.id).filter(is_event));
            // `if (!rst_n) … else if (!set_n) …`
            if found.len() > before {
                for branch in branches {
                    asked_first(context, branch, events, found);
                }
            }
        }
        _ => {}
    }
}

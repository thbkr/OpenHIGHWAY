//! Reads a design from its sources, without any tool. This is no compiler: loops are looked at once,
//! and whatever is not understood is taken for logic with all signals in it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::graph::{Bits, Bus, Edge, Function, Graph, Id, Kind, Location, Net, Node};
use super::macros::Macros;
use super::shape::Shape;
use crate::classify::File;
use crate::code::{self, Assignment, Connection, Instance, Item, Part, Process, Statement};
use crate::code::{functions, items, modules};
use crate::expr::Scope;
use crate::lexer::{Lines, after_group, is_identifier, split};
use crate::preprocess::{View, preprocess};
use crate::source::{self, Declarations, Direction, Source, Tokens, inside};
use crate::top::{clock_names, find_top};

/// Larger designs are only looked at in part.
const MAX_NODES: usize = 300_000;
const MAX_DEPTH: usize = 60;
/// Functions that call each other.
const MAX_CALLS: usize = 8;

/// What the sources say about a design.
pub(super) struct Design {
    pub(super) graph: Graph,
    /// Modules that none of the files has.
    pub(super) missing: BTreeSet<String>,
    /// Those of them that are no tables of a primitive.
    pub(super) needed: BTreeSet<String>,
    /// Macros in the code of the design that may stand for anything.
    pub(super) unexpanded: BTreeSet<String>,
    /// Only a part of the design was read.
    pub(super) is_too_large: bool,
}

/// Reads the design below `top`, or below the module that seems to be the top one. Files are given by
/// path and text without comments. Tells why if there is no design.
pub(super) fn read(files: &[(&str, &str)], top: &str) -> Result<Design, String> {
    let sources: Vec<File> = files.iter().map(|(p, t)| File::new(p, t)).collect();
    let packages = sources.iter().flat_map(|file| &file.source.packages);
    let packages = packages.map(|(name, d)| (*name, d)).collect();
    let defines = sources.iter().flat_map(|file| &file.source.defines);
    let defines: HashMap<&str, &Tokens> = defines.map(|(name, value)| (*name, value)).collect();
    let function_macros = sources.iter().flat_map(|file| &file.source.function_macros);
    let macros = Macros::new(&defines, function_macros);
    let codes = files.iter().map(|(_, text)| {
        let tokens = preprocess(text, View::Synthesis).tokens;
        macros.expand(&tokens)
    });
    let codes: Vec<Tokens> = codes.collect();

    let mut library = Library {
        modules: HashMap::new(),
        functions: HashMap::new(),
        packages,
        defines: &defines,
        files: files
            .iter()
            .map(|(path, text)| Text::new(path, text))
            .collect(),
        nodes: RefCell::default(),
        unexpanded: RefCell::default(),
        is_too_large: Cell::new(false),
    };
    for (file, (source, tokens)) in sources.iter().zip(&codes).enumerate() {
        let source: &Source = &source.source;
        let mut add = |owner, code| {
            for function in functions(code) {
                let named: &mut Vec<_> = library.functions.entry(function.name).or_default();
                named.push(Callable {
                    owner,
                    source,
                    function,
                });
            }
        };
        add(Owner::File, tokens);
        for (name, body) in code::packages(tokens) {
            add(Owner::Package(name), body);
        }
        for unit in modules(tokens) {
            add(Owner::Module(unit.name), unit.body);
            let declared = source.modules.iter().find(|m| m.name == unit.name);
            if let Some(declared) = declared {
                let module = Module {
                    declared,
                    source,
                    unexpanded: unexpanded_ports(unit.header),
                    items: items(unit.body),
                    file,
                };
                library.modules.entry(unit.name).or_insert(module);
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
        black_boxes: vec![],
    };
    elaborator.instantiate(top, "", &HashMap::new(), HashMap::new(), 0);
    elaborator.connect_black_boxes();

    let missing = elaborator.black_boxes.iter().map(|b| b.module);
    let missing: BTreeSet<&str> = missing.collect();
    // Primitives have a table instead of a module.
    let is_primitive = |name: &str| {
        let mut sources = sources.iter();
        sources.any(|file| file.source.primitives.contains(name))
    };
    let needed = missing.iter().filter(|name| !is_primitive(name));
    let unexpanded = library.unexpanded.take();
    Ok(Design {
        needed: needed.map(|name| name.to_string()).collect(),
        missing: missing.into_iter().map(String::from).collect(),
        unexpanded: unexpanded.into_iter().map(String::from).collect(),
        is_too_large: library.is_too_large.get(),
        graph: Graph::new(library.nodes.take()),
    })
}

/// Macros that stand where a port of a module should be declared.
fn unexpanded_ports<'a>(header: &[&'a str]) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < header.len() {
        let end = match header[i] {
            "(" => after_group(header, i),
            _ => i + 1,
        };
        if end > i + 1 {
            let ports = split(inside(&header[i..end]), ",").into_iter();
            found.extend(ports.filter_map(|port| match port {
                ["`", name, ..] => Some(*name),
                _ => None,
            }));
        }
        i = end;
    }
    found
}

/// Finds the lines of tokens, which are parts of the text.
struct Text<'a> {
    path: &'a str,
    lines: Lines<'a>,
}

impl<'a> Text<'a> {
    fn new(path: &'a str, text: &'a str) -> Self {
        Self {
            path,
            lines: Lines::new(text),
        }
    }

    fn location(&self, token: &str) -> Location {
        Location {
            path: self.path.into(),
            // None if it comes from a macro of another file.
            line: self.lines.of(token),
        }
    }
}

struct Module<'t, 'a> {
    declared: &'t source::Module<'a>,
    source: &'t Source<'a>,
    /// Macros among the ports that were not expanded.
    unexpanded: Vec<&'a str>,
    items: Vec<Item<'t, 'a>>,
    file: usize,
}

/// Where a function is declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner<'a> {
    File,
    Package(&'a str),
    Module(&'a str),
}

struct Callable<'t, 'a> {
    owner: Owner<'a>,
    source: &'t Source<'a>,
    function: code::Function<'t, 'a>,
}

struct Library<'t, 'a> {
    modules: HashMap<&'a str, Module<'t, 'a>>,
    /// Functions of all files by name.
    functions: HashMap<&'a str, Vec<Callable<'t, 'a>>>,
    packages: HashMap<&'a str, &'t Declarations<'a>>,
    defines: &'t HashMap<&'a str, &'t Tokens<'a>>,
    files: Vec<Text<'a>>,
    /// What was found so far.
    nodes: RefCell<Vec<Node>>,
    /// Macros that were not expanded.
    unexpanded: RefCell<BTreeSet<&'a str>>,
    is_too_large: Cell<bool>,
}

impl Library<'_, '_> {
    fn add(&self, name: String, kind: Kind, width: Option<u32>) -> Id {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(Node::new(name, kind, width));
        nodes.len() - 1
    }

    /// Name and width of a node.
    fn described(&self, id: Id) -> (String, Option<u32>) {
        let node = &self.nodes.borrow()[id];
        (node.name.clone(), node.width)
    }

    fn connect(&self, id: Id, edges: impl IntoIterator<Item = Edge>) {
        self.nodes.borrow_mut()[id].inputs.extend(edges);
    }

    /// Whether there is room for more. Remembers if not.
    fn has_room(&self) -> bool {
        let has_room = self.nodes.borrow().len() <= MAX_NODES;
        self.is_too_large.set(self.is_too_large.get() || !has_room);
        has_room
    }
}

#[derive(Debug, Clone)]
struct Signal<'a> {
    id: Id,
    shape: Shape<'a>,
}

impl<'a> Signal<'a> {
    fn reference(&self) -> Reference<'a> {
        let width = self.shape.width();
        Reference {
            id: self.id,
            bits: width.map(|width| Bits::new(0, width)),
            is_exact: width.is_some(),
            is_whole: true,
            index: vec![],
            is_memory: false,
            shape: self.shape.clone(),
        }
    }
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
#[derive(Clone, Copy)]
struct Context<'c, 't, 'a> {
    library: &'c Library<'t, 'a>,
    /// Name of the module. Empty for functions that are not in one.
    module: &'a str,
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
    /// Functions around this code.
    calls: usize,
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
}

impl Value {
    /// Everything that a node gives.
    fn of(id: Id, width: Option<u32>) -> Self {
        let bits = width.map(|width| Bits::new(0, width));
        Self {
            edges: vec![Edge::wire(Net { id, bits }, Some(0))],
            width,
        }
    }

    /// Without the bits above a width.
    fn cut(mut self, width: u32) -> Self {
        self.edges.retain_mut(|edge| {
            let (Some(at), Some(bits)) = (edge.at, &mut edge.from.bits) else {
                return true;
            };
            bits.count = bits.count.min(width.saturating_sub(at));
            bits.count > 0
        });
        self.width = Some(width);
        self
    }

    /// Whether every bit is either constant or one of another node.
    fn is_exact(&self) -> bool {
        let is_wire = |edge: &Edge| {
            edge.at.is_some() && edge.from.bits.is_some() && !edge.is_logic && !edge.is_control
        };
        self.width.is_some() && !self.edges.is_empty() && self.edges.iter().all(is_wire)
    }
}

/// `name.member[3]`
struct Reference<'a> {
    id: Id,
    bits: Option<Bits>,
    /// Whether these are the bits, or whether they are somewhere among them.
    is_exact: bool,
    /// Nothing was chosen. Of a signal with an unknown width, nobody knows more.
    is_whole: bool,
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
            ..Edge::wire(from, (self.is_exact || self.is_whole).then_some(0))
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
impl<'t, 'a> Context<'_, 't, 'a> {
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
        let mut reference = signal.reference();
        reference.id = state.current.get(&signal.id).copied().unwrap_or(signal.id);
        let mut shape = std::mem::take(&mut reference.shape);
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
            reference.is_whole = false;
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
                for edge in value.edges.iter_mut().filter(|edge| !edge.is_control) {
                    edge.is_inverted = !edge.is_inverted;
                }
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
                let inner = inside(&code[cast + 1..]);
                let value = self.value(state, inner);
                let is_number = matches!(inner, [n] if n.parse::<u64>().is_ok());
                if value.edges.is_empty() && value.width.is_none() && !is_number {
                    // Nothing is known about it.
                    return value;
                }
                let width = self.scope.evaluate(&code[..cast]);
                return match width.and_then(|width| u32::try_from(width).ok()) {
                    Some(width) => value.cut(width),
                    None => value,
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
            };
        }
        if let Some((value, _)) = self.call(state, code).filter(|(_, n)| *n == code.len()) {
            return value;
        }
        // `8'hFF`
        if let [size, "'", _] = code {
            return Value {
                width: size.parse().ok(),
                ..Value::default()
            };
        }
        let value = self.exclusive_or(state, code);
        let value = value.or_else(|| self.shift(state, code));
        value.unwrap_or_else(|| self.logic(state, code))
    }

    /// The value of `name(…)` or `package::name(…)` at the beginning of the code, and the number of its tokens. None if
    /// this is no function, or none that can be followed.
    fn call(&self, state: &State<'a>, code: &[&'a str]) -> Option<(Value, usize)> {
        let (package, name, open) = match code {
            [package, "::", name, "(", ..] => (Some(*package), *name, 3),
            [name, "(", ..] => (None, *name, 1),
            _ => return None,
        };
        let Callable {
            owner,
            source,
            function,
        } = self.callable(package, name)?;
        let end = after_group(code, open);
        let values = split(inside(&code[open..end]), ",");
        let is_named = values.iter().any(|value| value.first() == Some(&"."));
        let has_places = values.len() <= function.arguments.len() && !is_named;
        if !has_places || state.calls >= MAX_CALLS || !self.library.has_room() {
            return None;
        }

        let library = self.library;
        let (nothing, no_names, no_values) = Default::default();
        let scope;
        let context = if let Owner::Module(_) = owner {
            *self
        } else {
            let declarations = match owner {
                Owner::Package(name) => library.packages.get(name).copied(),
                _ => None,
            };
            scope = Scope::new(
                declarations.unwrap_or(&nothing),
                &source.declarations,
                &library.packages,
                library.defines,
                &no_values,
            );
            Context {
                module: "",
                names: &no_names,
                scope: &scope,
                ..*self
            }
        };
        let add = |name: &str, shape: Shape<'a>| {
            let name = format!("{}{name}", self.prefix);
            let id = library.add(name, Kind::Wire, shape.width());
            Signal { id, shape }
        };
        let mut inner = State {
            calls: state.calls + 1,
            ..State::default()
        };
        for (i, argument) in function.arguments.iter().enumerate() {
            let shape = Shape::new(context.scope, &argument.data_type, &argument.unpacked);
            let signal = add(argument.name, shape);
            if let Some(value) = values.get(i) {
                let value = self.value(state, value);
                for (target, edges) in distribute(vec![Some(signal.reference())], value) {
                    library.connect(target.id, edges);
                }
            }
            inner.locals.insert(argument.name, signal);
        }
        let result = add(name, Shape::new(context.scope, function.data_type, &[]));
        let (id, width) = (result.id, result.shape.width());
        inner.locals.insert(function.name, result);
        for statement in &function.body {
            context.statement(&mut inner, statement);
        }
        let is_known = !library.nodes.borrow()[id].inputs.is_empty();
        is_known.then(|| (Value::of(id, width), end))
    }

    fn callable(&self, package: Option<&str>, name: &str) -> Option<&Callable<'t, 'a>> {
        let all = self.library.functions.get(name)?;
        let wanted = match package {
            Some(package) => Owner::Package(package),
            None => Owner::Module(self.module),
        };
        let found = all.iter().find(|callable| callable.owner == wanted);
        if found.is_some() || package.is_some() {
            return found;
        }
        // Imported, or outside of everything.
        let is_module = |callable: &&Callable| matches!(callable.owner, Owner::Module(_));
        let mut others = all.iter().filter(|callable| !is_module(callable));
        let first = others.next()?;
        others.next().is_none().then_some(first)
    }

    /// `a ^ b` and `a ~^ b`, if it is known what becomes of each bit: either because this is the Gray code
    /// `x ^ (x >> 1)`, or because both are made of bits of other signals.
    fn exclusive_or(&self, state: &State<'a>, code: &[&'a str]) -> Option<Value> {
        let [left, right] = split(code, "^")[..] else {
            return None;
        };
        let left = without_brackets(left.strip_suffix(&["~"]).unwrap_or(left));
        let right = without_brackets(right);
        if left.is_empty() || right.is_empty() {
            return None;
        }
        let add = |function: Function, width: Option<u32>, edges: Vec<Edge>| {
            let id = self
                .library
                .add(format!("{}logic", self.prefix), Kind::Wire, width);
            let node = &mut self.library.nodes.borrow_mut()[id];
            (node.function, node.inputs) = (function, edges);
            Value::of(id, width)
        };
        let values = [left, right].map(|part| self.value(state, part));
        if values.iter().all(Value::is_exact) {
            let width = values[0].width.max(values[1].width);
            let edges = values.into_iter().flat_map(|value| value.edges);
            let edges = edges.map(|edge| Edge {
                is_logic: true,
                ..edge
            });
            return Some(add(Function::Xor, width, edges.collect()));
        }
        let is_half = |part, number| {
            let shifted = self.shifted(part);
            shifted.is_some_and(|(shifted, amount)| (shifted, amount) == (number, 1))
        };
        let number = match (is_half(right, left), is_half(left, right)) {
            (true, _) => left,
            (_, true) => right,
            _ => return None,
        };
        let value = self.number(state, number)?;
        let edges = value.edges.into_iter().map(|edge| Edge {
            at: None,
            is_logic: true,
            ..edge
        });
        let edges: Vec<Edge> = edges.collect();
        (!edges.is_empty()).then(|| add(Function::Gray, value.width, edges))
    }

    /// `x >> 1`, if it is known where the bits of `x` are.
    fn shift(&self, state: &State<'a>, code: &[&'a str]) -> Option<Value> {
        let (number, amount) = self.shifted(code)?;
        let mut value = Some(self.value(state, number)).filter(Value::is_exact)?;
        value.edges.retain_mut(|edge| {
            let (Some(at), Some(bits)) = (edge.at, edge.from.bits) else {
                return false;
            };
            let lost = amount.saturating_sub(at);
            edge.at = Some(at.saturating_sub(amount));
            edge.from.bits = Some(Bits::new(
                bits.start.saturating_add(lost),
                bits.count.saturating_sub(lost),
            ));
            lost < bits.count
        });
        Some(value)
    }

    /// `x` and 1 for `x >> 1` or `(x) >> 1`.
    fn shifted<'p>(&self, code: &'p [&'a str]) -> Option<(&'p [&'a str], u32)> {
        let number = split(code, ">").first().copied()?;
        let amount = code[number.len()..].strip_prefix(&[">", ">"])?;
        let amount = amount.strip_prefix(&[">"]).unwrap_or(amount);
        let amount = match amount {
            [_] | [_, "'", _] => self.scope.evaluate(amount)?,
            _ => return None,
        };
        Some((without_brackets(number), u32::try_from(amount).ok()?))
    }

    /// The value of some signal, or of a calculation with numbers that have a size. With others, such as in `x + 1`,
    /// the result may have more bits than `x`, which the shift would bring back.
    fn number(&self, state: &State<'a>, code: &[&'a str]) -> Option<Value> {
        let code = without_brackets(code);
        let parts = operands(code);
        if parts.len() > 1 {
            let values = parts.iter().map(|part| self.number(state, part)?.width);
            let widths = values.collect::<Option<Vec<u32>>>()?;
            let value = self.logic(state, code);
            return Some(Value {
                width: widths.into_iter().max(),
                ..value
            });
        }
        let is_primary = match code {
            ["{", ..] => after_group(code, 0) == code.len(),
            ["$signed" | "$unsigned", "(", ..] => after_group(code, 1) == code.len(),
            [_, "'", value] => is_identifier(value) || value.parse::<u32>().is_ok(),
            [name, ..] if is_identifier(name) => {
                let (reference, length) = self.reference(state, code);
                let is_signal = reference.is_some() && length == code.len();
                is_signal || self.call(state, code).is_some_and(|(_, n)| n == code.len())
            }
            _ => false,
        };
        is_primary.then(|| self.value(state, code))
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
        let parts = split(code, ",");
        let is_single = parts.len() == 1;
        // The last one is on the right.
        for part in parts.into_iter().rev() {
            let part = self.value(state, part);
            let start = value.width;
            let edges = part.edges.into_iter().map(|edge| {
                let at = edge.at.filter(|_| edge.from.bits.is_some() || is_single);
                let at = at.zip(start).map(|(at, start)| at + start);
                Edge { at, ..edge }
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
            ..Value::default()
        };
        let mut i = 0;
        while i < code.len() {
            let next = code.get(i + 1).copied().unwrap_or_default();
            let (edges, length) = match code[i] {
                "`" if code.get(i + 2) == Some(&"(") => {
                    self.library.unexpanded.borrow_mut().insert(next);
                    (vec![], 2)
                }
                "." | "`" | "'" if next != "(" && next != "{" => (vec![], 2),
                token if is_identifier(token) && ["(", "::"].contains(&next) => {
                    match self.call(state, &code[i..]) {
                        Some((value, length)) => (value.edges, length),
                        None if next == "(" => (vec![], 1),
                        None => (vec![], 3),
                    }
                }
                token if is_identifier(token) => {
                    let (reference, length) = self.reference(state, &code[i..]);
                    (reference.map(Reference::edges).unwrap_or_default(), length)
                }
                _ => (vec![], 1),
            };
            value.edges.extend(edges.into_iter().map(|edge| Edge {
                at: None,
                is_logic: true,
                ..edge
            }));
            i += length;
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
            _ => {
                if let ["`", name, "(", ..] = code {
                    self.library.unexpanded.borrow_mut().insert(name);
                }
                found.push(None);
            }
        }
    }
}

/// `x` for `((x))`.
fn without_brackets<'t, 'a>(mut code: Part<'t, 'a>) -> Part<'t, 'a> {
    while let ["(", ..] = code
        && after_group(code, 0) == code.len()
    {
        code = inside(code);
    }
    code
}

/// What is added, multiplied and so on. Parts in brackets stay together.
fn operands<'t, 'a>(code: Part<'t, 'a>) -> Vec<Part<'t, 'a>> {
    let mut parts = vec![code];
    for operator in ["+", "-", "*", "/", "%"] {
        let split = parts.into_iter().flat_map(|part| split(part, operator));
        parts = split.collect();
    }
    parts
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

struct Elaborator<'l, 't, 'a> {
    library: &'l Library<'t, 'a>,
    black_boxes: Vec<BlackBox<'a>>,
}

impl<'l, 't, 'a> Elaborator<'l, 't, 'a> {
    /// Adds all signals of a module, and connects them. `buses` are the interfaces at its ports.
    fn instantiate(
        &mut self,
        module: &'l Module<'t, 'a>,
        prefix: &str,
        overrides: &HashMap<String, i64>,
        buses: Names<'a>,
        depth: usize,
    ) -> Rc<Names<'a>> {
        let library = self.library;
        if depth > MAX_DEPTH || !library.has_room() {
            library.is_too_large.set(true);
            return Rc::default();
        }
        let unexpanded = module.unexpanded.iter().copied();
        library.unexpanded.borrow_mut().extend(unexpanded);
        let own = &module.declared.declarations;
        let (packages, defines) = (&library.packages, library.defines);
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
            let id = library.add(format!("{prefix}{}", port.name), kind, shape.width());
            names.insert(port.name, Variable::Signal(Signal { id, shape }));
        }
        self.declare(module, &scope, prefix, depth, &mut names);
        let names = Rc::new(names);
        let context = Context {
            library,
            module: module.declared.name,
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
        own: &'l Module<'t, 'a>,
        scope: &Scope<'_, 'a>,
        prefix: &str,
        depth: usize,
        names: &mut Names<'a>,
    ) {
        let mut all = Vec::new();
        Self::chosen(&own.items, scope, &mut all);
        for item in all {
            match item {
                Item::Declaration(declaration) if !names.contains_key(declaration.name) => {
                    let shape = Shape::new(scope, declaration.data_type, declaration.unpacked);
                    let name = format!("{prefix}{}", declaration.name);
                    let id = self.library.add(name, Kind::Wire, shape.width());
                    names.insert(declaration.name, Variable::Signal(Signal { id, shape }));
                }
                // Other instances need the signals of interfaces.
                Item::Instance(instance) => {
                    let module = self.library.modules.get(instance.module);
                    let Some(module) = module.filter(|module| module.declared.is_other) else {
                        continue;
                    };
                    let context = Context {
                        library: self.library,
                        module: own.declared.name,
                        names,
                        scope,
                        text: &self.library.files[own.file],
                        prefix,
                    };
                    let bus = self.add_instance(module, instance, &context, depth);
                    names.insert(instance.name, Variable::Bus(bus));
                }
                _ => {}
            }
        }
    }

    fn connect(&mut self, items: &'l [Item<'t, 'a>], context: &Context<'_, 't, 'a>, depth: usize) {
        let mut all = Vec::new();
        Self::chosen(items, context.scope, &mut all);
        for item in all {
            match item {
                Item::Assign(assignment) => {
                    context.assign(&mut State::default(), assignment);
                }
                Item::Process(process) => context.process(process),
                Item::Instance(instance) => match self.library.modules.get(instance.module) {
                    Some(module) if module.declared.is_other => {}
                    Some(module) => _ = self.add_instance(module, instance, context, depth),
                    None => self.add_black_box(context, instance),
                },
                Item::Macro(name) => _ = self.library.unexpanded.borrow_mut().insert(name),
                // Those with items of their own are not among the chosen ones.
                Item::Declaration(_) | Item::If { .. } | Item::For { .. } | Item::Block { .. } => {}
            }
        }
    }

    fn add_instance(
        &mut self,
        module: &'l Module<'t, 'a>,
        instance: &Instance<'t, 'a>,
        context: &Context<'_, 't, 'a>,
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
                    for (target, edges) in distribute(vec![Some(inner.reference())], value) {
                        self.library.connect(target.id, edges);
                    }
                }
                Some(Direction::Output) => {
                    let mut targets = Vec::new();
                    context.targets(&state, value, &mut targets);
                    let value = Value::of(inner.id, inner.shape.width());
                    for (target, edges) in distribute(targets, value) {
                        self.library.connect(target.id, edges);
                    }
                }
                _ => {}
            }
        }
        names
    }

    fn add_black_box(&mut self, context: &Context<'_, 't, 'a>, instance: &Instance<'t, 'a>) {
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
        let nodes = &mut *self.library.nodes.borrow_mut();
        for black_box in &self.black_boxes {
            let name = black_box.module.to_ascii_lowercase();
            let is = |words: &[&str]| words.iter().any(|word| name.contains(word));
            let is_open = |net: &Net| {
                let node = &nodes[net.id];
                node.kind == Kind::Wire && node.inputs.is_empty()
            };
            let outputs = black_box.ports.iter().map(|(_, net)| *net);
            let outputs: Vec<Net> = outputs.filter(is_open).collect();
            if is(&["sync", "cdc", "fifo"]) {
                for output in outputs {
                    nodes[output.id].kind = Kind::Synchronized;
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
                    nodes[output.id].inputs.push(Edge::wire(clock, at));
                }
            }
        }
    }
}

/// Reading of statements.
impl<'t, 'a> Context<'_, 't, 'a> {
    fn process(&self, process: &Process<'t, 'a>) {
        let mut state = State {
            is_clocked: !process.edges.is_empty(),
            ..State::default()
        };
        let unexpanded = process.unexpanded;
        self.library.unexpanded.borrow_mut().extend(unexpanded);
        // Which of the signals is the clock: the one that the code does not ask for.
        let mut events: Vec<(Net, bool)> = Vec::new();
        for edge in &process.edges {
            let value = self.value(&state, edge.signal);
            events.extend(value.edges.first().map(|e| (e.from, edge.is_falling)));
        }
        let mut asked = HashSet::new();
        if events.len() > 1 {
            asked_first(self, &process.body, &events, &mut asked);
        }
        let library = self.library;
        let is_named = |net: &Net| {
            let nodes = library.nodes.borrow();
            let name = nodes[net.id].name.rsplit('.').next().unwrap_or_default();
            !clock_names([name].into_iter()).is_empty()
        };
        let mut candidates = events.iter().filter(|(net, _)| !asked.contains(&net.id));
        let first = candidates.next();
        let named = candidates.find(|(net, _)| is_named(net));
        let clock = first.filter(|(net, _)| is_named(net)).or(named).or(first);
        let clock = clock.or(events.first()).map(|(net, _)| *net);
        let resets = events.iter().filter(|(net, _)| asked.contains(&net.id));
        let resets: Vec<(Net, bool)> = resets.copied().collect();
        state.resets = resets.iter().map(|(net, low)| (net.id, *low)).collect();
        self.statement(&mut state, &process.body);

        let mut outputs = Vec::new();
        for (signal, draft) in std::mem::take(&mut state.registers) {
            let (name, width) = library.described(signal);
            let kind = match draft.word {
                Some(_) => Kind::Memory,
                None => Kind::Register,
            };
            // Several processes may each have a part of it.
            let bus = Bus {
                name: name.as_str().into(),
                start: 0,
                width,
                is_register: true,
            };
            let id = library.add(name, kind, width);
            let node = &mut library.nodes.borrow_mut()[id];
            node.buses = vec![bus];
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
                let start = bits.map_or(0, |bits| bits.start);
                Edge::wire(Net { id, bits }, Some(start))
            });
            outputs.push((signal, edges.collect::<Vec<Edge>>()));
        }
        for (signal, edges) in outputs {
            library.connect(signal, edges);
        }
    }

    fn statement(&self, state: &mut State<'a>, statement: &Statement<'t, 'a>) {
        match statement {
            Statement::Block(statements) => {
                for statement in statements {
                    self.statement(state, statement);
                }
            }
            Statement::Loop { variable, body } => {
                state.loop_variables.extend(*variable);
                self.statement(state, body);
                if variable.is_some() {
                    state.loop_variables.pop();
                }
            }
            Statement::Declaration(declaration) => {
                let shape = Shape::new(self.scope, declaration.data_type, declaration.unpacked);
                let name = format!("{}{}", self.prefix, declaration.name);
                let id = self.library.add(name, Kind::Wire, shape.width());
                state.locals.insert(declaration.name, Signal { id, shape });
            }
            Statement::Choice {
                condition,
                branches,
                ..
            } => {
                let edges = self.value(state, condition).edges;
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
                        self.statement(state, branch);
                        state.in_reset = before;
                    }
                    return;
                }
                let outer = state.conditions.len();
                state.conditions.extend(as_control(edges));
                for branch in branches {
                    self.statement(state, branch);
                }
                state.conditions.truncate(outer);
            }
            Statement::Assign(assignment) => self.assign(state, assignment),
            Statement::Macro(name) => _ = self.library.unexpanded.borrow_mut().insert(name),
        }
    }

    /// Puts a wire between the value of some bits and the signal that they belong to.
    fn behind_wire(&self, part: Bits, edges: Vec<Edge>) -> Vec<Edge> {
        let name = format!("{}logic", self.prefix);
        let id = self.library.add(name, Kind::Wire, Some(part.count));
        let own = edges.into_iter().map(|edge| Edge {
            at: edge.at.and_then(|at| at.checked_sub(part.start)),
            ..edge
        });
        self.library.connect(id, own);
        let bits = Some(Bits::new(0, part.count));
        vec![Edge::wire(Net { id, bits }, Some(part.start))]
    }

    fn assign(&self, state: &mut State<'a>, assignment: &Assignment<'t, 'a>) {
        let mut targets = Vec::new();
        self.targets(state, assignment.target, &mut targets);
        let mut pairs = Vec::new();
        // `{b, a} <= {a, d}` is clear even where the widths are not.
        let parts = match assignment.value {
            ["{", ..] if after_group(assignment.value, 0) == assignment.value.len() => {
                split(inside(assignment.value), ",")
            }
            _ => vec![],
        };
        if targets.len() > 1 && parts.len() == targets.len() {
            let values = parts.iter().rev().map(|part| self.value(state, part));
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
            let mut value = self.value(state, assignment.value);
            if assignment.is_update {
                let target = self.value(state, assignment.target);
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
            .map(|token| self.text.location(token));
        for (target, mut edges) in pairs {
            edges.extend(target.index.iter().copied());
            edges.extend(&state.conditions);
            if let Some(part) = target.bits.filter(|_| target.is_exact && !target.is_whole)
                && !state.conditions.is_empty()
            {
                // These conditions are not those of the other bits.
                edges = self.behind_wire(part, edges);
            }
            let is_local = state.locals.values().any(|local| local.id == target.id);
            if !state.is_clocked || is_local {
                self.library.connect(target.id, edges);
                continue;
            }
            // The register, also if its value inside of the process was used before.
            let known = state.current.iter().find(|(_, wire)| **wire == target.id);
            let signal = known.map_or(target.id, |(signal, _)| *signal);
            if assignment.is_blocking {
                let wire = match state.current.get(&signal) {
                    Some(wire) => *wire,
                    None => {
                        let (name, width) = self.library.described(signal);
                        let wire = self.library.add(name, Kind::Wire, width);
                        state.current.insert(signal, wire);
                        let draft = state.registers.entry(signal).or_default();
                        draft.inputs.extend(Value::of(wire, width).edges);
                        wire
                    }
                };
                self.library.connect(wire, edges.drain(..));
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
) -> Vec<(Reference<'_>, Vec<Edge>)> {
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
            let Some(((at, bits), own)) = known else {
                // All of them, or somewhere.
                let is_clear = target.is_whole || edge.from.bits.is_some();
                let at = edge.at.filter(|_| is_single && is_clear);
                let start = place.map(|place| place.start);
                let start = start.or(target.is_whole.then_some(0));
                let at = at.zip(start).map(|(at, start)| start + at);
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
        shared.push((target, edges));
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
    context: &Context<'_, '_, 'a>,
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

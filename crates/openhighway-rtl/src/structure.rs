//! Follows the instances of a design from its top module down: what they are called, and what they do
//! with a clock.

use openhighway_core::{RtlMacroInstance, RtlPortInfo};
use std::collections::{HashMap, HashSet};

use crate::classify::File;
use crate::code::{Connection, Instance, Item, Part, Statement, expand, items};
use crate::expr::Scope;
use crate::lexer::{after_group, is_identifier, split, without_comments};
use crate::source::{Declarations, Direction, Tokens};
use crate::top::{Top, clock_names, find_module, is_interface, ports};

mod size;

/// Larger designs are only looked at in part.
const MAX_INSTANCES: usize = 20_000;
const MAX_REPEATED: usize = 4096;
const MAX_DEPTH: usize = 60;

/// Cells of the PDKs that are in every design. Memories and pads are not among them.
const CELL_LIBRARIES: [&str; 7] = [
    "sky130_fd_sc_",
    "sky130_ef_sc_",
    "sky130_as_sc_",
    "gf180mcu_fd_sc_",
    "gf180mcu_as_sc_",
    "gf180mcu_osu_sc_",
    "sg13g2_",
];

/// Whether a module is a standard cell of a PDK, which synthesis and layout tools know.
pub(crate) fn is_standard_cell(module: &str) -> bool {
    // The pads of IHP are called like its cells.
    let is_pad = module.starts_with("sg13g2_IOPad") || module.starts_with("sg13g2_Corner");
    !is_pad && CELL_LIBRARIES.iter().any(|name| module.starts_with(name))
}

/// The instances in the top module, and those of black boxes below it.
#[derive(Debug, Clone, Default)]
pub struct DesignInstances {
    /// Black boxes come first, since only they can be hard macros.
    pub instances: Vec<RtlMacroInstance>,
    /// Whether nothing was left out because it was not understood, such as a macro of the
    /// preprocessor.
    pub is_complete: bool,
    /// All words of the sources.
    words: HashSet<String>,
}

impl DesignInstances {
    /// The instance with this name, however the parts of a path are separated.
    pub fn find(&self, name: &str) -> Option<&RtlMacroInstance> {
        let name = path_of(name);
        self.instances
            .iter()
            .find(|i| path_of(&i.instance_name) == name)
    }

    /// Whether the design cannot have an instance with this name.
    pub fn lacks(&self, name: &str) -> bool {
        let path = path_of(name);
        let last = path.rsplit('/').next().unwrap_or_default();
        let last = last.split('[').next().unwrap_or_default();
        self.find(name).is_none() && (self.is_complete || !self.words.contains(last))
    }
}

/// `u_core.u_ram`, `u_core/u_ram` and `\u_core.u_ram ` are the same.
fn path_of(name: &str) -> String {
    let name: String = name.trim().chars().filter(|c| *c != '\\').collect();
    name.replace('.', "/")
}

/// What a design is made of.
#[derive(Debug, Clone, Default)]
pub struct Outline {
    /// All modules of the files.
    pub modules: Vec<String>,
    /// Ports of the top module, without those that are interfaces.
    pub ports: Vec<RtlPortInfo>,
    /// Names of its ports that are interfaces.
    pub interfaces: Vec<String>,
    /// Names of its parameters, without types.
    pub parameters: Vec<String>,
    /// Inputs that are named like clocks, but that registers only take as data.
    pub sampled: Vec<String>,
    pub instances: DesignInstances,
}

/// Looks at the design below a module in files that are given by path and text. `macros` are modules to
/// take for black boxes, also if there is a model of them, and `parameters` are values for those of the
/// module, such as `8` or `8'h10`. None if there is no such module.
pub fn outline(
    files: &[(String, String)],
    module: &str,
    macros: &[&str],
    parameters: &[(String, String)],
) -> Option<Outline> {
    let texts = files.iter().map(|(_, text)| without_comments(text));
    let texts: Vec<String> = texts.collect();
    let parsed = files.iter().zip(&texts);
    let parsed: Vec<File> = parsed.map(|((p, _), text)| File::new(p, text)).collect();
    let parsed: Vec<&File> = parsed.iter().collect();
    let top = find_module(&parsed, module)?;
    let structure = Structure::new(&parsed);
    let own = &top.module.declarations;
    let none = HashMap::new();
    let scope = Scope::new(own, own, &structure.packages, &structure.defines, &none);
    let values = parameters.iter().filter_map(|(name, value)| {
        let value = scope.evaluate(&crate::lexer::tokens(value))?;
        Some((name.clone(), value))
    });
    let mut instances = structure.instances(top, macros, &values.collect());
    let words = texts.iter().flat_map(|text| crate::lexer::tokens(text));
    let words = words.filter(|word| is_identifier(word));
    instances.words = words.map(String::from).collect();
    let modules = parsed.iter().flat_map(|file| &file.source.modules);
    let modules = modules.filter(|module| !module.is_other);
    let open = top.module.ports.iter();
    let open = open.filter(|port| is_interface(port, &parsed));
    let named = clock_names(top.module.ports.iter().map(|port| port.name));
    let named: Vec<&str> = named.iter().map(String::as_str).collect();
    let own = top.module.parameters.iter();
    Some(Outline {
        modules: modules.map(|module| module.name.into()).collect(),
        ports: ports(top, &parsed),
        interfaces: open.map(|port| port.name.into()).collect(),
        parameters: own.map(|parameter| parameter.name.into()).collect(),
        sampled: structure.sampled(top, &named).into_iter().collect(),
        instances,
    })
}

/// What the modules of some files have to do with each other.
pub(crate) struct Structure<'s, 'a> {
    modules: HashMap<&'a str, Top<'s, 'a>>,
    packages: HashMap<&'a str, &'s Declarations<'a>>,
    defines: HashMap<&'a str, &'s Tokens<'a>>,
}

/// The code of all modules that are below another one, with macros in their place.
type Bodies<'a> = HashMap<&'a str, Tokens<'a>>;
type Parsed<'t, 'a> = HashMap<&'a str, Vec<Item<'t, 'a>>>;

impl<'s, 'a> Structure<'s, 'a> {
    pub(crate) fn new(files: &[&'s File<'a>]) -> Self {
        let mut modules = HashMap::new();
        for file in files {
            let source = &file.source;
            for module in &source.modules {
                modules.entry(module.name).or_insert(Top { source, module });
            }
        }
        let packages = files.iter().flat_map(|file| &file.source.packages);
        let defines = files.iter().flat_map(|file| &file.source.defines);
        Self {
            modules,
            packages: packages.map(|(name, d)| (*name, d)).collect(),
            defines: defines.map(|(name, value)| (*name, value)).collect(),
        }
    }

    /// Code of a module and of those below it.
    fn bodies(&self, top: Top<'s, 'a>) -> Bodies<'a> {
        let mut bodies = HashMap::new();
        let mut pending = vec![top.module.name];
        while let Some(name) = pending.pop() {
            let Some(found) = self
                .modules
                .get(name)
                .filter(|_| !bodies.contains_key(name))
            else {
                continue;
            };
            let body = expand(&found.module.body, &self.defines);
            pending.extend(body.iter().filter(|word| self.modules.contains_key(*word)));
            bodies.insert(found.module.name, body);
        }
        bodies
    }

    /// What code at a place can refer to.
    fn scope<'p>(&'p self, place: &'p Place<'_, 's, 'a>) -> Scope<'p, 'a> {
        Scope::new(
            &place.module.module.declarations,
            &place.module.source.declarations,
            &self.packages,
            &self.defines,
            place.values,
        )
    }

    /// The variable of a loop and its values: `genvar i = 0; i < N; i = i + 1`.
    fn indexes<'h>(
        &self,
        header: &[&'h str],
        place: &Place<'_, 's, 'a>,
    ) -> Option<(&'h str, Vec<i64>)> {
        let [start, condition, step] = split(header, ";")[..] else {
            return None;
        };
        let start = match start {
            ["genvar", start @ ..] => start,
            start => start,
        };
        let [variable, "=", first @ ..] = start else {
            return None;
        };
        let next: Vec<&str> = match step {
            [name, "+", "+"] | ["+", "+", name] if name == variable => vec![name, "+", "1"],
            [name, "-", "-"] | ["-", "-", name] if name == variable => vec![name, "-", "1"],
            [name, "=", rest @ ..] if name == variable => rest.to_vec(),
            [name, operator, "=", rest @ ..] if name == variable => {
                let mut next = vec![*name, *operator, "("];
                next.extend(rest);
                next.push(")");
                next
            }
            _ => return None,
        };
        let mut value = self.scope(place).evaluate(first)?;
        let mut values = place.values.clone();
        let mut indexes = Vec::new();
        loop {
            values.insert(variable.to_string(), value);
            let place = Place {
                values: &values,
                ..*place
            };
            if self.scope(&place).evaluate(condition)? == 0 {
                return Some((variable, indexes));
            }
            if indexes.len() >= MAX_REPEATED {
                return None;
            }
            indexes.push(value);
            value = self.scope(&place).evaluate(&next)?;
        }
    }

    /// The values that an instance gives to the parameters of its module.
    fn parameters(
        &self,
        instance: &Instance<'_, 'a>,
        module: Top<'s, 'a>,
        place: &Place<'_, 's, 'a>,
    ) -> HashMap<String, i64> {
        let mut values = HashMap::new();
        let mut names = module.module.parameters.iter().map(|p| p.name);
        for parameter in &instance.parameters {
            let (name, value) = match parameter {
                Connection::Named(name, value) => (Some(*name), *value),
                Connection::Positional(value) => (names.next(), *value),
                Connection::All => continue,
            };
            if let Some((name, value)) = name.zip(self.scope(place).evaluate(value)) {
                values.insert(name.to_string(), value);
            }
        }
        values
    }

    /// The instances in a module, and those of black boxes below it.
    pub(crate) fn instances(
        &self,
        top: Top<'s, 'a>,
        macros: &[&str],
        parameters: &HashMap<String, i64>,
    ) -> DesignInstances {
        let bodies = self.bodies(top);
        let mut parsed: Parsed = bodies.iter().map(|(name, b)| (*name, items(b))).collect();
        // Without any code, it only tells the ports of something else.
        parsed.retain(|name, items| {
            let is_stub = items
                .iter()
                .all(|item| matches!(item, Item::Declaration(_) | Item::Macro(_)));
            *name == top.module.name || !(is_stub || macros.contains(name))
        });
        // Most modules have no black box below them, so there is nothing to find.
        let mut with_boxes: HashSet<&str> = HashSet::new();
        loop {
            let before = with_boxes.len();
            for (name, items) in &parsed {
                let is_box = |instance: &Instance| {
                    let module = instance.module;
                    with_boxes.contains(module)
                        || (!parsed.contains_key(module) && !is_standard_cell(module))
                };
                if any_instance(items, &is_box) {
                    with_boxes.insert(name);
                }
            }
            if with_boxes.len() == before {
                break;
            }
        }
        let mut walk = Walk {
            structure: self,
            parsed: &parsed,
            with_boxes: &with_boxes,
            found: vec![],
            visited: 0,
            is_complete: parsed.keys().all(|name| !bodies[name].contains(&"`")),
        };
        walk.module(top, "", parameters, 0);
        let (is_complete, mut instances) = (walk.is_complete, walk.found);
        instances.sort_by_key(|(_, is_box)| !is_box);
        DesignInstances {
            instances: instances.into_iter().map(|(found, _)| found).collect(),
            is_complete,
            words: HashSet::new(),
        }
    }

    /// Of some inputs, those that registers only take as data, such as the clock of a serial interface
    /// that is sampled with a faster one.
    pub(crate) fn sampled(&self, top: Top<'s, 'a>, ports: &[&str]) -> HashSet<String> {
        let bodies = self.bodies(top);
        let parsed: Parsed = bodies.iter().map(|(name, b)| (*name, items(b))).collect();
        let mut uses = Uses {
            structure: self,
            bodies: &bodies,
            parsed: &parsed,
            known: HashMap::new(),
        };
        let found = uses.of(top.module.name, 0);
        let is_sampled =
            |port: &&&str| found.sampled.contains(**port) && !found.clocks.contains(**port);
        ports
            .iter()
            .filter(is_sampled)
            .map(|port| port.to_string())
            .collect()
    }
}

fn any_instance(items: &[Item], is_wanted: &dyn Fn(&Instance) -> bool) -> bool {
    items.iter().any(|item| match item {
        Item::Instance(instance) => is_wanted(instance),
        Item::If { then, other, .. } => {
            any_instance(then, is_wanted) || any_instance(other, is_wanted)
        }
        Item::For { body, .. } => any_instance(body, is_wanted),
        Item::Block { items, .. } => any_instance(items, is_wanted),
        _ => false,
    })
}

/// Goes through all instances with the parameters that they have.
struct Walk<'w, 's, 't, 'a> {
    structure: &'w Structure<'s, 'a>,
    parsed: &'w Parsed<'t, 'a>,
    /// Modules with a black box below them.
    with_boxes: &'w HashSet<&'a str>,
    /// With whether it is a black box.
    found: Vec<(RtlMacroInstance, bool)>,
    visited: usize,
    is_complete: bool,
}

/// Where the walk is.
struct Place<'p, 's, 'a> {
    module: Top<'s, 'a>,
    prefix: &'p str,
    /// Parameters and the indexes of loops.
    values: &'p HashMap<String, i64>,
    depth: usize,
}

impl<'s, 'a> Walk<'_, 's, '_, 'a> {
    fn evaluate(&self, place: &Place<'_, 's, 'a>, tokens: &[&str]) -> Option<i64> {
        self.structure.scope(place).evaluate(tokens)
    }

    fn module(
        &mut self,
        module: Top<'s, 'a>,
        prefix: &str,
        values: &HashMap<String, i64>,
        depth: usize,
    ) {
        if depth > MAX_DEPTH {
            self.is_complete = false;
            return;
        }
        let parsed = self.parsed;
        if let Some(items) = parsed.get(module.module.name) {
            let place = Place {
                module,
                prefix,
                values,
                depth,
            };
            self.items(items, &place);
        }
    }

    fn items(&mut self, items: &[Item<'_, 'a>], place: &Place<'_, 's, 'a>) {
        // Blocks without a name are numbered.
        let mut unnamed = 0;
        for item in items {
            match item {
                Item::Instance(instance) => self.instance(instance, place),
                Item::If {
                    condition,
                    then,
                    other,
                } => {
                    unnamed += 1;
                    let holds = self.evaluate(place, condition).map(|value| value != 0);
                    self.is_complete &=
                        holds.is_some() || !(has_instances(then) || has_instances(other));
                    if holds != Some(false) {
                        self.block(then, place, unnamed, None);
                    }
                    if holds != Some(true) {
                        self.block(other, place, unnamed, None);
                    }
                }
                Item::For { header, body } => {
                    unnamed += 1;
                    if !has_instances(body) {
                        continue;
                    }
                    let Some((variable, indexes)) = self.structure.indexes(header, place) else {
                        self.is_complete = false;
                        self.block(body, place, unnamed, None);
                        continue;
                    };
                    for index in indexes {
                        let mut values = place.values.clone();
                        values.insert(variable.into(), index);
                        let place = Place {
                            values: &values,
                            ..*place
                        };
                        self.block(body, &place, unnamed, Some(index));
                    }
                }
                Item::Block { .. } => self.block(std::slice::from_ref(item), place, 0, None),
                Item::Declaration(_) | Item::Assign(_) | Item::Process(_) | Item::Macro(_) => {}
            }
        }
    }

    /// What a condition or a loop is followed by.
    fn block(
        &mut self,
        items: &[Item<'_, 'a>],
        place: &Place<'_, 's, 'a>,
        number: usize,
        index: Option<i64>,
    ) {
        let (label, items) = match items {
            [Item::Block { label, items }] => (*label, &items[..]),
            // `else if` belongs to the same construct.
            [Item::If { .. }] if index.is_none() => return self.items(items, place),
            _ => (None, items),
        };
        if !has_instances(items) {
            return;
        }
        let name = match label {
            Some(label) => label.to_string(),
            // Tools do not agree about these names.
            None => {
                self.is_complete = false;
                format!("genblk{}", number.max(1))
            }
        };
        let index = index.map(|index| format!("[{index}]")).unwrap_or_default();
        let prefix = format!("{}{name}{index}.", place.prefix);
        let place = Place {
            prefix: &prefix,
            ..*place
        };
        self.items(items, &place);
    }

    fn instance(&mut self, instance: &Instance<'_, 'a>, place: &Place<'_, 's, 'a>) {
        self.visited += 1;
        if self.visited > MAX_INSTANCES {
            self.is_complete = false;
            return;
        }
        let structure = self.structure;
        let module = structure.modules.get(instance.module);
        if module.is_some_and(|m| m.module.is_other) || is_standard_cell(instance.module) {
            return;
        }
        let module = module.filter(|_| self.parsed.contains_key(instance.module));
        let bounds = match split(instance.range, ":")[..] {
            [] => None,
            [size] => self.evaluate(place, size).map(|size| (0, size - 1)),
            [high, low] => self.evaluate(place, high).zip(self.evaluate(place, low)),
            _ => None,
        };
        let names: Vec<String> = match bounds {
            Some((a, b)) if a.abs_diff(b) < MAX_REPEATED as u64 => {
                let indexes = a.min(b)..=a.max(b);
                indexes.map(|i| format!("{}[{i}]", instance.name)).collect()
            }
            _ => {
                self.is_complete &= instance.range.is_empty();
                vec![instance.name.to_string()]
            }
        };
        let values = module.map(|module| structure.parameters(instance, *module, place));
        let values = values.unwrap_or_default();
        for name in names {
            let path = format!("{}{name}", place.prefix);
            if place.depth == 0 || module.is_none() {
                let found = RtlMacroInstance {
                    instance_name: path.clone(),
                    module_name: instance.module.into(),
                };
                self.found.push((found, module.is_none()));
            }
            if let Some(module) = module.filter(|m| self.with_boxes.contains(m.module.name)) {
                self.module(*module, &format!("{path}."), &values, place.depth + 1);
            }
        }
    }
}

fn has_instances(items: &[Item]) -> bool {
    any_instance(items, &|_| true)
}

/// Signals of a module by what they are used for.
#[derive(Debug, Clone, Default)]
struct Used {
    /// Their edges matter, or it cannot be told.
    clocks: HashSet<String>,
    /// Registers take their value.
    sampled: HashSet<String>,
    /// For each output, the inputs that it follows without a register in between.
    follows: HashMap<String, HashSet<String>>,
}

struct Uses<'w, 's, 't, 'a> {
    structure: &'w Structure<'s, 'a>,
    bodies: &'w Bodies<'a>,
    parsed: &'w Parsed<'t, 'a>,
    known: HashMap<&'a str, Used>,
}

fn names<'t, 'a>(tokens: Part<'t, 'a>) -> impl Iterator<Item = &'a str> + 't {
    tokens.iter().copied().filter(|token| is_identifier(token))
}

/// What the items of one module say.
#[derive(Default)]
struct Collected<'a> {
    clocks: HashSet<&'a str>,
    sampled: HashSet<&'a str>,
    /// Signals with those that they follow at once.
    sources: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Collected<'a> {
    /// Adds everything that leads to one of the signals.
    fn before(&self, signals: &HashSet<&'a str>) -> HashSet<&'a str> {
        let mut found = signals.clone();
        let mut pending: Vec<&str> = signals.iter().copied().collect();
        while let Some(name) = pending.pop() {
            for source in self.sources.get(name).into_iter().flatten() {
                if found.insert(source) {
                    pending.push(source);
                }
            }
        }
        found
    }

    fn follow(&mut self, target: Part<'_, 'a>, value: impl Iterator<Item = &'a str>) {
        let value: Vec<&str> = value.collect();
        for target in names(target) {
            self.sources.entry(target).or_default().extend(&value);
        }
    }

    /// `conditions` are those around the statement.
    fn statement(
        &mut self,
        statement: &Statement<'_, 'a>,
        is_register: bool,
        is_latch: bool,
        conditions: &mut Vec<&'a str>,
    ) {
        match statement {
            Statement::Block(statements) => {
                for statement in statements {
                    self.statement(statement, is_register, is_latch, conditions);
                }
            }
            Statement::Choice {
                condition,
                branches,
                ..
            } => {
                if is_latch {
                    self.clocks.extend(names(condition));
                } else if is_register {
                    self.sampled.extend(names(condition));
                }
                let before = conditions.len();
                conditions.extend(names(condition));
                for branch in branches {
                    self.statement(branch, is_register, is_latch, conditions);
                }
                conditions.truncate(before);
            }
            Statement::Loop { body, .. } => self.statement(body, is_register, is_latch, conditions),
            Statement::Assign(assignment) if is_register => {
                self.sampled.extend(names(assignment.value));
            }
            Statement::Assign(assignment) => {
                let value = names(assignment.value).chain(conditions.iter().copied());
                self.follow(assignment.target, value.collect::<Vec<_>>().into_iter());
            }
            Statement::Declaration(_) | Statement::Macro(_) => {}
        }
    }
}

impl<'a> Uses<'_, '_, '_, 'a> {
    fn of(&mut self, module: &'a str, depth: usize) -> Used {
        if let Some(known) = self.known.get(module) {
            return known.clone();
        }
        // Of a recursive module, nothing is known the second time.
        self.known.insert(module, Used::default());
        let mut collected = Collected::default();
        let parsed = self.parsed;
        if let Some(items) = parsed.get(module) {
            self.collect(items, &mut collected, depth);
        }
        // Calls of macros that are not known, which may be registers.
        let body = self.bodies.get(module).map(|b| &b[..]).unwrap_or_default();
        for at in (0..body.len()).filter(|i| body[*i] == "`" && body.get(i + 2) == Some(&"(")) {
            collected
                .clocks
                .extend(names(&body[at + 2..after_group(body, at + 2)]));
        }
        let owned = |names: HashSet<&str>| names.into_iter().map(String::from).collect();
        let ports = self.structure.modules.get(module).map(|m| &m.module.ports);
        let outputs = ports.into_iter().flatten();
        let outputs = outputs.filter(|port| port.direction != Some(Direction::Input));
        let used = Used {
            follows: outputs
                .map(|port| {
                    (
                        port.name.into(),
                        owned(collected.before(&[port.name].into())),
                    )
                })
                .collect(),
            clocks: owned(collected.before(&collected.clocks)),
            sampled: owned(collected.before(&collected.sampled)),
        };
        self.known.insert(module, used.clone());
        used
    }

    fn collect(&mut self, items: &[Item<'_, 'a>], collected: &mut Collected<'a>, depth: usize) {
        for item in items {
            match item {
                Item::Assign(assignment) => {
                    collected.follow(assignment.target, names(assignment.value));
                }
                Item::Process(process) => {
                    let is_register = !process.edges.is_empty();
                    for edge in &process.edges {
                        collected.clocks.extend(names(edge.signal));
                    }
                    // `always @* if (en) q = d;`
                    let first = match &process.body {
                        Statement::Block(statements) => statements.first(),
                        statement => Some(statement),
                    };
                    let is_incomplete = matches!(first, Some(Statement::Choice { branches, .. }) if branches.len() == 1);
                    let is_latch = process.keyword == "always_latch"
                        || (process.keyword == "always" && !is_register && is_incomplete);
                    collected.statement(&process.body, is_register, is_latch, &mut vec![]);
                }
                Item::Instance(instance) => self.connect(instance, collected, depth),
                Item::If { then, other, .. } => {
                    self.collect(then, collected, depth);
                    self.collect(other, collected, depth);
                }
                Item::For { body, .. } => self.collect(body, collected, depth),
                Item::Block { items, .. } => self.collect(items, collected, depth),
                Item::Declaration(_) | Item::Macro(_) => {}
            }
        }
    }

    fn connect(
        &mut self,
        instance: &Instance<'_, 'a>,
        collected: &mut Collected<'a>,
        depth: usize,
    ) {
        let structure = self.structure;
        let module = structure.modules.get(instance.module);
        let Some(module) = module.filter(|_| depth < MAX_DEPTH) else {
            // Such as a clock gate or a memory. Which of its pins are clocks is not known.
            for connection in &instance.ports {
                if let Connection::Named(_, value) | Connection::Positional(value) = connection {
                    collected.clocks.extend(names(value));
                }
            }
            return;
        };
        let used = self.of(module.module.name, depth + 1);
        let mut nets: Vec<(&str, Vec<&'a str>)> = Vec::new();
        let mut ports = module.module.ports.iter().map(|port| port.name);
        for connection in &instance.ports {
            match connection {
                Connection::Named(port, value) => nets.push((port, names(value).collect())),
                Connection::Positional(value) => {
                    if let Some(port) = ports.next() {
                        nets.push((port, names(value).collect()));
                    }
                }
                Connection::All => {
                    let own = module.module.ports.iter().map(|port| port.name);
                    nets.extend(own.map(|port| (port, vec![port])));
                }
            }
        }
        for (port, signals) in &nets {
            if used.clocks.contains(*port) {
                collected.clocks.extend(signals);
            }
            if used.sampled.contains(*port) {
                collected.sampled.extend(signals);
            }
            let Some(inputs) = used.follows.get(*port) else {
                continue;
            };
            let from = nets
                .iter()
                .filter(|(input, _)| input != port && inputs.contains(*input));
            let from: Vec<&str> = from.flat_map(|(_, signals)| signals).copied().collect();
            for signal in signals {
                collected.sources.entry(signal).or_default().extend(&from);
            }
        }
    }
}

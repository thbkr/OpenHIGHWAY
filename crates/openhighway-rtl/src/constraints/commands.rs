//! The commands of constraint files that say what is constrained.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::hazards::{Hazard, Hazards, Scope, shortened};
use super::tcl::{Commands, UNKNOWN, all_of, has_all, is_match, is_unknown, join, split};

/// Marks the names of clocks in lists, because ports often have the same ones.
pub(super) const CLOCK: char = '\u{E001}';
/// Marks the names of pins, cells and nets.
pub(super) const PIN: char = '\u{E002}';
/// More bits than any real bus has.
const MAX_BITS: i64 = 4096;
const MAX_NOTES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Input,
    Output,
    Both,
}

#[derive(Debug, Clone)]
pub(super) struct Port {
    pub(super) name: String,
    pub(super) direction: Direction,
    pub(super) width: u32,
}

#[derive(Debug, Clone)]
pub(super) struct Clock {
    pub(super) name: String,
    pub(super) period_ns: Option<f64>,
    /// Ports and pins.
    pub(super) sources: Vec<String>,
    /// The clock that this one is generated from.
    pub(super) master: Option<String>,
    pub(super) is_generated: bool,
}

/// Which bits of the ports have some constraint.
#[derive(Debug, Default)]
pub(super) struct Coverage {
    whole: HashSet<String>,
    bits: HashMap<String, HashSet<String>>,
}

impl Coverage {
    pub(super) fn add(&mut self, object: &str) {
        match object.strip_suffix(']').and_then(|o| o.rsplit_once('[')) {
            Some((name, bit)) => {
                let bits = self.bits.entry(name.into()).or_default();
                bits.insert(bit.into());
            }
            None => _ = self.whole.insert(object.into()),
        }
    }

    pub(super) fn has(&self, port: &Port) -> bool {
        // The first bit does not have to be 0, so only their number counts.
        let bits = self.bits.get(&port.name).map_or(0, HashSet::len);
        self.whole.contains(&port.name) || bits >= port.width.max(1) as usize
    }

    /// Whether at least one bit has one.
    pub(super) fn has_any(&self, name: &str) -> bool {
        self.whole.contains(name) || self.bits.contains_key(name)
    }
}

/// What was found in a constraint file.
#[derive(Default)]
pub(super) struct Constraints<'r> {
    pub(super) ports: Vec<Port>,
    by_name: HashSet<String>,
    unit_ns: f64,
    reader: Option<&'r dyn Fn(&str) -> Option<String>>,
    pub(super) clocks: Vec<Clock>,
    pub(super) inputs: Coverage,
    pub(super) outputs: Coverage,
    /// Inputs with a fixed value.
    pub(super) constants: Coverage,
    /// Whether the relationship of some clocks is given.
    pub(super) has_groups: bool,
    /// Lines that use ports or clocks that do not exist.
    pub(super) unknown_objects: BTreeMap<String, u32>,
    /// Ports with a delay for the other direction, and the line. By the command, and whether they are inputs.
    pub(super) misplaced: BTreeMap<(String, bool), BTreeMap<String, u32>>,
    /// Lines whose effect cannot be told.
    pub(super) skipped: BTreeSet<(u32, String)>,
    /// The same for lines that hide paths at most, but do not constrain anything.
    pub(super) unjudged: BTreeSet<(u32, String)>,
    /// Lines that are not what somebody meant.
    pub(super) broken: BTreeMap<(u32, String), Broken>,
    /// Lines that hide paths.
    pub(super) hazards: Hazards,
    /// Clocks and resets, as far as the sources tell.
    pub(super) controls: BTreeSet<String>,
    /// Ports that the arguments of the next command name as such. Names of clocks look the same.
    pub(super) recent_ports: HashSet<String>,
}

/// What is wrong with a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Broken {
    /// Something begins with `#` in the middle of it. OpenSTA stops there, ...
    Comment,
    /// ... except for a few commands that only get a warning. They are complete in front of it.
    TolerableComment,
    /// It is only an option, because the command that it belongs to ended before.
    Option,
    /// `set_clock_groups` without a group. OpenSTA says nothing.
    NoGroups,
    /// `set_clock_groups` that does not tell how the groups are related.
    NoRelation,
}

/// Options for the two ends of a path, and for what lies between them.
const FROM: [&str; 3] = ["-from", "-rise_from", "-fall_from"];
const TO: [&str; 3] = ["-to", "-rise_to", "-fall_to"];
const THROUGH: [&str; 3] = ["-through", "-rise_through", "-fall_through"];

/// The options of path exceptions that are followed by a value.
fn with_comment() -> Vec<&'static str> {
    [&FROM[..], &TO, &THROUGH, &["-comment"]].concat()
}

/// Options and other arguments of a command.
struct Arguments<'a> {
    options: Vec<(&'a str, &'a str)>,
    others: Vec<&'a str>,
}

/// The options of `set_clock_groups`.
const GROUP_OPTIONS: [&str; 7] = [
    "-name",
    "-group",
    "-comment",
    "-asynchronous",
    "-logically_exclusive",
    "-physically_exclusive",
    "-allow_paths",
];

/// Replaces abbreviations of options, which are allowed as long as they are unique.
fn with_full_options(words: &[String], options: &[&str]) -> Vec<String> {
    let full = |word: &String| {
        let mut matching = options.iter().filter(|o| o.starts_with(word.as_str()));
        match (matching.next(), matching.next()) {
            (Some(option), None) if word.starts_with('-') => option.to_string(),
            _ => word.clone(),
        }
    };
    words.iter().map(full).collect()
}

impl<'a> Arguments<'a> {
    /// `with_value` are the options that are followed by a value.
    fn new(words: &'a [String], with_value: &[&str]) -> Self {
        let mut arguments = Self {
            options: vec![],
            others: vec![],
        };
        let mut words = words.iter().map(String::as_str);
        while let Some(word) = words.next() {
            let is_option = word.starts_with('-') && word.parse::<f64>().is_err();
            match is_option {
                true if with_value.contains(&word) => {
                    arguments
                        .options
                        .push((word, words.next().unwrap_or_default()));
                }
                true => arguments.options.push((word, "")),
                false => arguments.others.push(word),
            }
        }
        arguments
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        let mut options = self.options.iter();
        options.find(|(option, _)| *option == name).map(|(_, v)| *v)
    }

    /// Values of all options with one of these names.
    fn all(&self, names: &[&str]) -> Vec<&'a str> {
        let options = self.options.iter().filter(|(name, _)| names.contains(name));
        options.map(|(_, value)| *value).collect()
    }
}

/// The names in a collection, as the user knows them.
pub(super) fn plain(objects: &str) -> String {
    let objects = match has_all(objects) {
        true => join(&split(objects)),
        false => objects.into(),
    };
    objects.replace([CLOCK, PIN], "")
}

/// The objects of a list and of the lists in it.
pub(super) fn flat(list: &str) -> Vec<String> {
    // Only a query for pins has blanks.
    let is_query = |element: &str| element.trim_start_matches(PIN).starts_with('[');
    let elements = split(list).into_iter();
    let elements = elements.flat_map(|element| match is_query(&element) {
        true => vec![element],
        false => split(&element),
    });
    elements.collect()
}

/// Whether a list of patterns has one that fits to everything.
fn is_everything(patterns: &str) -> bool {
    has_all(patterns) || split(patterns).iter().any(|pattern| pattern == "*")
}

impl<'r> Constraints<'r> {
    /// `unit_ns` is the time unit of the file. `reader` gets the text of included files.
    pub(super) fn new(
        ports: Vec<Port>,
        unit_ns: f64,
        reader: &'r dyn Fn(&str) -> Option<String>,
    ) -> Self {
        Self {
            by_name: ports.iter().map(|port| port.name.clone()).collect(),
            ports,
            unit_ns,
            reader: Some(reader),
            ..Self::default()
        }
    }

    fn skip(&mut self, line: u32, name: &str) {
        if self.skipped.len() < MAX_NOTES {
            self.skipped.insert((line, name.into()));
        }
    }

    fn missing(&mut self, line: u32, object: String) {
        if self.unknown_objects.len() < MAX_NOTES {
            let object = plain(&object);
            self.unknown_objects.entry(object).or_insert(line);
        }
    }

    fn doubt(&mut self, line: u32, name: &str) {
        if self.unjudged.len() < MAX_NOTES {
            self.unjudged.insert((line, name.into()));
        }
    }

    /// The ports that a pattern stands for.
    pub(super) fn find_ports(&self, pattern: &str) -> Vec<String> {
        if self.by_name.contains(pattern) || is_unknown(pattern) {
            return vec![pattern.into()];
        }
        let matching = |pattern: &str| {
            let names = self.ports.iter().map(|port| port.name.clone());
            names.filter(|name| is_match(pattern, name)).collect()
        };
        let Some((base, bit)) = pattern.strip_suffix(']').and_then(|p| p.rsplit_once('[')) else {
            return matching(pattern);
        };
        let ports: Vec<String> = matching(base);
        let bits: Vec<String> = match bit.split_once(':') {
            _ if bit.contains(['*', '?']) => return ports,
            Some((first, last)) => {
                let (Ok(first), Ok(last)) = (first.parse::<i64>(), last.parse::<i64>()) else {
                    return vec![];
                };
                let (low, high) = (first.min(last), first.max(last));
                (low..=high.min(low.saturating_add(MAX_BITS)))
                    .map(|bit| bit.to_string())
                    .collect()
            }
            None => vec![bit.into()],
        };
        let all = ports
            .iter()
            .flat_map(|port| bits.iter().map(move |bit| format!("{port}[{bit}]")));
        all.collect()
    }

    /// The ports in a list, which may be patterns if the file does without `get_ports`.
    fn ports_in(&mut self, line: u32, list: &str) -> Vec<String> {
        let mut found = Vec::new();
        for object in flat(list) {
            if object.starts_with(CLOCK) || object.starts_with(PIN) {
                continue;
            }
            let ports = self.find_ports(&object);
            if ports.is_empty() && !self.ports.is_empty() && !object.contains('/') {
                self.missing(line, format!("port {object}"));
            }
            found.extend(ports);
        }
        found
    }

    pub(super) fn clocks_in(&self, list: &str) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        for object in split(list) {
            let name = object.strip_prefix(CLOCK).unwrap_or(&object);
            let clocks = self
                .clocks
                .iter()
                .filter(|clock| is_match(name, &clock.name));
            found.extend(clocks.map(|clock| clock.name.clone()));
        }
        found
    }

    fn get_ports(&mut self, line: u32, words: &[String]) -> String {
        let arguments = Arguments::new(words, &["-filter", "-of_objects", "-hsc"]);
        if arguments.get("-of_objects").is_some() || arguments.get("-regexp").is_some() {
            return UNKNOWN.into();
        }
        let wanted = match arguments.get("-filter") {
            None => None,
            Some(filter) => match direction_in(filter) {
                Some(direction) => Some(direction),
                None => return UNKNOWN.into(),
            },
        };
        let is_quiet = arguments.get("-quiet").is_some();
        let patterns = arguments.others.join(" ");
        let known = self.unknown_objects.clone();
        let patterns = if patterns.is_empty() { "*" } else { &patterns };
        let mut found = self.ports_in(line, patterns);
        if is_quiet {
            self.unknown_objects = known;
        }
        if let Some(wanted) = wanted {
            let ports = self.ports.iter();
            let fits = ports.filter(|p| p.direction == wanted || p.direction == Direction::Both);
            let fits: HashSet<&str> = fits.map(|port| port.name.as_str()).collect();
            found.retain(|object| fits.contains(object.split('[').next().unwrap_or(object)));
        }
        self.recent_ports.extend(found.iter().cloned());
        match is_everything(patterns) {
            true => all_of(&found),
            false => join(&found),
        }
    }

    fn all_ports(&self, not: Direction, words: &[String]) -> String {
        let without_clocks = words.iter().any(|word| word == "-no_clocks");
        let is_clock = |port: &Port| {
            let mut sources = self.clocks.iter().flat_map(|clock| &clock.sources);
            sources.any(|source| *source == port.name)
        };
        let ports = self.ports.iter().filter(|port| port.direction != not);
        let ports = ports.filter(|port| !without_clocks || !is_clock(port));
        let names: Vec<&String> = ports.map(|port| &port.name).collect();
        match names.is_empty() && !self.ports.is_empty() {
            true => String::new(),
            false => all_of(&names),
        }
    }

    /// Ports and pins that a clock is defined at.
    fn sources(&mut self, line: u32, lists: &[&str]) -> Vec<String> {
        let mut sources = Vec::new();
        for list in lists {
            for object in split(list) {
                if let Some(pin) = object.strip_prefix(PIN) {
                    sources.push(pin.into());
                } else if is_unknown(&object) {
                    self.skip(line, "clock");
                } else {
                    let ports = self.ports_in(line, &object);
                    match ports.is_empty() {
                        // Of a design whose ports are not known, or a pin without `get_pins`.
                        true => sources.push(object),
                        false => sources.extend(ports),
                    }
                }
            }
        }
        sources
    }

    fn create_clock(&mut self, line: u32, words: &[String]) {
        let with_value = ["-name", "-period", "-waveform", "-comment"];
        let arguments = Arguments::new(words, &with_value);
        let sources = self.sources(line, &arguments.others);
        let period: Option<f64> = arguments.get("-period").and_then(|p| p.trim().parse().ok());
        let period_ns = period
            .filter(|p| p.is_finite())
            .map(|p| rounded(p * self.unit_ns));
        self.add_clock(line, &arguments, sources, period_ns, None, false);
    }

    fn create_generated_clock(&mut self, line: u32, words: &[String]) {
        let with_value = [
            "-name",
            "-source",
            "-master_clock",
            "-divide_by",
            "-multiply_by",
            "-edges",
            "-edge_shift",
            "-duty_cycle",
            "-comment",
        ];
        let arguments = Arguments::new(words, &with_value);
        let sources = self.sources(line, &arguments.others);
        let master = match arguments.get("-master_clock") {
            Some(name) => self.clocks_in(name).into_iter().next(),
            None => {
                let from = arguments.get("-source").map(plain).unwrap_or_default();
                let from = split(&from);
                let is_master = |clock: &&Clock| clock.sources.iter().any(|s| from.contains(s));
                match (self.clocks.iter().find(is_master), &self.clocks[..]) {
                    (Some(clock), _) | (None, [clock]) => Some(clock.name.clone()),
                    // Its source is somewhere behind one of them.
                    _ => None,
                }
            }
        };
        let of_master = self
            .clocks
            .iter()
            .find(|clock| Some(&clock.name) == master.as_ref());
        let number = |name: &str| match arguments.get(name) {
            None => Some(1.0),
            Some(value) => value.trim().parse::<f64>().ok().filter(|v| *v > 0.0),
        };
        let factor = match arguments.get("-edges").map(split) {
            Some(edges) => {
                let edges: Vec<f64> = edges.iter().filter_map(|edge| edge.parse().ok()).collect();
                edges
                    .first()
                    .zip(edges.get(2))
                    .map(|(first, last)| (last - first) / 2.0)
            }
            None => number("-divide_by")
                .zip(number("-multiply_by"))
                .map(|(d, m)| d / m),
        };
        let period_ns = of_master.and_then(|clock| clock.period_ns);
        let period_ns = period_ns
            .zip(factor)
            .map(|(period, factor)| rounded(period * factor));
        self.add_clock(line, &arguments, sources, period_ns, master, true);
    }

    fn add_clock(
        &mut self,
        line: u32,
        arguments: &Arguments,
        sources: Vec<String>,
        period_ns: Option<f64>,
        master: Option<String>,
        is_generated: bool,
    ) {
        let name = arguments.get("-name").map(plain);
        let name = name
            .filter(|name| !is_unknown(name))
            .or_else(|| sources.first().cloned());
        let is_named = name.is_some();
        let name = name.unwrap_or_else(|| "?".into());
        // A clock replaces those that were at the same place.
        let is_added = arguments.get("-add").is_some();
        let is_kept = |clock: &Clock| {
            let is_same = clock.sources.iter().any(|source| sources.contains(source));
            clock.name != name && (is_added || !is_same)
        };
        for clock in self
            .clocks
            .iter()
            .filter(|clock| is_named && !is_kept(clock))
        {
            let place = match clock.name == name {
                true => format!("{name} in line {line}"),
                false => format!("{} by {name} in line {line}", clock.name),
            };
            let hazard = Hazard::OverwrittenClock;
            self.hazards.add(hazard, Some(&clock.name), place);
        }
        self.clocks.retain(is_kept);
        self.clocks.push(Clock {
            name,
            period_ns,
            sources,
            master,
            is_generated,
        });
    }

    fn io_delay(&mut self, line: u32, name: &str, words: &[String]) {
        let with_value = ["-clock", "-reference_pin"];
        let arguments = Arguments::new(words, &with_value);
        let clock = arguments.get("-clock").filter(|clock| !is_unknown(clock));
        if let Some(clock) = clock
            && self.clocks_in(clock).is_empty()
        {
            // OpenSTA stops at this command.
            self.missing(line, format!("clock {}", plain(clock)));
            return;
        }
        let [delay, lists @ ..] = &arguments.others[..] else {
            return;
        };
        let delay = delay.trim().parse::<f64>().ok();
        let delay = delay.map(|delay| rounded(delay * self.unit_ns));
        let clocks = clock.map(|clock| self.clocks_in(clock));
        let clocks = clocks.iter().flatten();
        let periods = clocks.filter_map(|name| {
            let clock = self.clocks.iter().find(|clock| clock.name == *name);
            Some((clock?.period_ns?, name))
        });
        if let Some(delay) = delay
            && let Some((period, clock)) = periods.min_by(|(a, _), (b, _)| a.total_cmp(b))
            && delay.abs() > period
        {
            let ports = lists.iter().flat_map(|list| split(&plain(list)));
            let ports: Vec<String> = ports.filter(|port| !is_unknown(port)).collect();
            let place = format!(
                "{name} of {delay} ns for {} in line {line}, where the period of {clock} is {period} ns",
                shortened(&ports)
            );
            let port = ports.first().filter(|_| ports.len() == 1);
            let hazard = Hazard::LongPortDelay;
            self.hazards.add(hazard, port.map(String::as_str), place);
        }
        let are_inputs = name == "set_input_delay";
        self.cover(line, name, lists, are_inputs);
        let wrong = match are_inputs {
            true => Direction::Output,
            false => Direction::Input,
        };
        for list in lists {
            for object in split(list) {
                for found in self.find_ports(&object) {
                    let base = found.split('[').next().unwrap_or(&found);
                    let mut ports = self.ports.iter();
                    if ports.any(|port| port.name == base && port.direction == wrong) {
                        let command = self.misplaced.entry((name.into(), !are_inputs));
                        command.or_default().entry(found).or_insert(line);
                    }
                }
            }
        }
    }

    /// Notes that ports are constrained, as inputs or as outputs.
    fn cover(&mut self, line: u32, name: &str, lists: &[&str], are_inputs: bool) {
        for list in lists {
            if is_unknown(list) {
                self.skip(line, name);
            }
            for port in self.ports_in(line, list) {
                match are_inputs {
                    true => self.inputs.add(&port),
                    false => self.outputs.add(&port),
                }
            }
        }
    }

    /// `set_false_path` and `set_max_delay`: whoever writes them has thought about these ports, and
    /// about the relationship of these clocks.
    fn exception(&mut self, line: u32, name: &str, words: &[String]) {
        let arguments = Arguments::new(words, &with_comment());
        let (from, to) = (arguments.all(&FROM), arguments.all(&TO));
        let through = arguments.all(&THROUGH);
        let start = self.end(&from, Direction::Input);
        let end = self.end(&to, Direction::Output);
        if name == "set_max_delay" {
            let delay = arguments.others.first().and_then(|d| d.trim().parse().ok());
            if let Some(delay) = delay.filter(|delay: &f64| *delay <= 0.0) {
                let place = format!("{delay} in line {line}");
                self.hazards.add(Hazard::NoMaxDelay, None, place);
            }
        } else if !self.is_narrowed(&through) {
            self.judge_false_path(line, &start, &end, &through);
        }
        let (from_clocks, to_clocks) = (start.clocks, end.clocks);
        let is_between = from_clocks
            .iter()
            .any(|clock| to_clocks.iter().any(|to| to != clock));
        // From a clock to everything else.
        let is_open = from_clocks.is_empty() != to_clocks.is_empty()
            && (from.is_empty() || to.is_empty())
            && through.is_empty();
        self.has_groups |= is_between || is_open;
        self.cover_if_ports(line, name, &from, true);
        self.cover_if_ports(line, name, &to, false);
    }

    fn multicycle_path(&mut self, line: u32, name: &str, words: &[String]) {
        let arguments = Arguments::new(words, &with_comment());
        let (from, to) = (arguments.all(&FROM), arguments.all(&TO));
        let through = arguments.all(&THROUGH);
        let cycles = arguments.others.first();
        let cycles = cycles.and_then(|cycles| cycles.trim().parse::<f64>().ok());
        let lists = [&from[..], &to, &through].concat();
        let Some(cycles) = cycles.filter(|_| !lists.iter().any(|list| is_unknown(list))) else {
            return self.doubt(line, name);
        };
        let is_hold = arguments.get("-hold").is_some();
        let is_setup = arguments.get("-setup").is_some() || !is_hold;
        let mut scope = Scope::new();
        for (option, list) in &arguments.options {
            if ![&FROM[..], &TO, &THROUGH].concat().contains(option) {
                continue;
            }
            let names = split(list).into_iter().flat_map(|object| {
                let clocks = object.starts_with(CLOCK).then(|| self.clocks_in(&object));
                match clocks.filter(|clocks| !clocks.is_empty()) {
                    Some(clocks) => clocks.iter().map(|name| format!("{CLOCK}{name}")).collect(),
                    // Pins have the same name without `get_pins`.
                    None => vec![object.trim_start_matches(PIN).to_string()],
                }
            });
            let names: Vec<String> = names.collect();
            scope.entry(option.to_string()).or_default().extend(names);
        }
        self.multicycle(line, cycles, (is_setup, is_hold), scope);
        if is_setup && cycles > 1.0 && !self.is_narrowed(&through) {
            let start = self.end(&from, Direction::Input);
            let end = self.end(&to, Direction::Output);
            self.judge_multicycle(line, &start, &end);
        }
    }

    fn disable_timing(&mut self, line: u32, words: &[String]) {
        let arguments = Arguments::new(words, &["-from", "-to"]);
        let objects = arguments.others.iter().flat_map(|list| split(&plain(list)));
        let objects = objects.map(|object| match is_unknown(&object) {
            true => "something that the flow names".into(),
            false => object,
        });
        let objects: Vec<String> = objects.collect();
        let arc =
            ["-from", "-to"].map(|name| Some(format!(" {name} {}", plain(arguments.get(name)?))));
        let arc: String = arc.into_iter().flatten().collect();
        let place = format!("{}{arc} in line {line}", shortened(&objects));
        let name = objects.first().filter(|_| objects.len() == 1);
        let hazard = Hazard::DisabledArc;
        self.hazards.add(hazard, name.map(String::as_str), place);
    }

    fn case_analysis(&mut self, line: u32, words: &[String]) {
        let [value, lists @ ..] = words else {
            return;
        };
        let mut names = Vec::new();
        for object in lists.iter().flat_map(|list| split(list)) {
            let ports = match object.starts_with(PIN) {
                true => vec![],
                false => self.find_ports(&object),
            };
            for port in &ports {
                self.inputs.add(port);
                self.constants.add(port);
            }
            match ports.is_empty() || is_unknown(&object) {
                true => names.push(plain(&object).replace(UNKNOWN, "?")),
                false => names.extend(ports),
            }
        }
        self.hazards.fix(line, value, names.into_iter());
    }

    fn clock_groups(&mut self, line: u32, name: &str, words: &[String]) {
        let words = with_full_options(words, &GROUP_OPTIONS);
        let arguments = Arguments::new(&words, &GROUP_OPTIONS[..3]);
        let has_relation = GROUP_OPTIONS[3..6]
            .iter()
            .any(|option| arguments.get(option).is_some());
        let groups = arguments.all(&["-group"]);
        // One group is apart from all other clocks.
        let has_group = groups.iter().any(|group| !group.trim().is_empty());
        self.has_groups |= has_relation && has_group;
        // Otherwise only the noise between them is left out.
        if has_relation && arguments.get("-allow_paths").is_none() {
            self.judge_groups(line, &groups);
        }
        if !has_relation {
            self.break_at(line, name, Broken::NoRelation);
        } else if !has_group {
            self.break_at(line, name, Broken::NoGroups);
        }
    }

    /// The first problem of a line counts.
    fn break_at(&mut self, line: u32, name: &str, broken: Broken) {
        if self.broken.len() < MAX_NOTES {
            self.broken.entry((line, name.into())).or_insert(broken);
        }
    }

    /// Names without `get_ports` may be those of clocks or pins here.
    fn cover_if_ports(&mut self, line: u32, name: &str, lists: &[&str], are_inputs: bool) {
        let known = self.unknown_objects.clone();
        self.cover(line, name, lists, are_inputs);
        self.unknown_objects = known;
    }
}

/// `direction == in`, the usual filter for ports.
fn direction_in(filter: &str) -> Option<Direction> {
    let filter: String = filter.chars().filter(|c| !c.is_whitespace()).collect();
    let value = ["direction==", "port_direction==", "direction=~"];
    let value = value.iter().find_map(|start| filter.strip_prefix(start))?;
    match value.trim_matches(['"', '*']) {
        "in" | "input" => Some(Direction::Input),
        "out" | "output" => Some(Direction::Output),
        _ => None,
    }
}

fn rounded(ns: f64) -> f64 {
    (ns * 1e6).round() / 1e6
}

impl Commands for Constraints<'_> {
    fn call(&mut self, line: u32, name: &str, words: &[String]) -> Option<String> {
        let arguments = Arguments::new(words, &["-filter", "-of_objects"]);
        let is_filtered = arguments.options.iter().any(|(_, value)| !value.is_empty());
        let patterns = arguments.others.join(" ");
        let marked = |mark: char| {
            let names = split(&patterns).into_iter();
            join(
                &names
                    .map(|name| format!("{mark}{}", plain(&name)))
                    .collect::<Vec<_>>(),
            )
        };
        let mut result = String::new();
        match name {
            "create_clock" => self.create_clock(line, words),
            "create_generated_clock" => self.create_generated_clock(line, words),
            "set_input_delay" | "set_output_delay" => self.io_delay(line, name, words),
            "set_false_path" | "set_max_delay" => self.exception(line, name, words),
            "set_clock_groups" => self.clock_groups(line, name, words),
            // The port has a fixed value, and no timing.
            "set_case_analysis" => self.case_analysis(line, words),
            "set_disable_timing" => self.disable_timing(line, words),
            "set_multicycle_path" => self.multicycle_path(line, name, words),
            "set_cmd_units" => {
                let arguments = Arguments::new(words, &["-time"]);
                let unit = arguments
                    .get("-time")
                    .map(|unit| unit.trim_start_matches('1'));
                match unit {
                    Some("ns") => self.unit_ns = 1.0,
                    Some("ps") => self.unit_ns = 1e-3,
                    _ => {}
                }
            }
            "get_ports" | "get_port" => result = self.get_ports(line, words),
            "all_inputs" | "all_outputs" => {
                let other = match name {
                    "all_inputs" => Direction::Output,
                    _ => Direction::Input,
                };
                result = self.all_ports(other, words);
                self.recent_ports.extend(split(&result));
            }
            "all_clocks" => {
                let clocks = self.clocks.iter();
                let clocks = clocks.map(|clock| format!("{CLOCK}{}", clock.name));
                let clocks: Vec<String> = clocks.collect();
                if !clocks.is_empty() {
                    result = all_of(&clocks);
                }
            }
            // Nobody knows which ones are left.
            "get_clocks" | "get_clock" if is_filtered => result = UNKNOWN.into(),
            "get_clocks" | "get_clock" => {
                let known = |name: &String| {
                    let name = plain(name);
                    is_unknown(&name) || !self.clocks_in(&name).is_empty()
                };
                let asked = split(&marked(CLOCK));
                let unknown = asked
                    .iter()
                    .find(|name| !known(name))
                    .map(|name| plain(name));
                if let Some(name) = unknown {
                    self.missing(line, format!("clock {name}"));
                }
                result = match is_everything(&patterns) {
                    true => all_of(&asked),
                    false => join(&asked),
                };
            }
            "get_pins" | "get_pin" | "get_cells" | "get_cell" | "get_nets" | "get_net"
                if is_filtered =>
            {
                // Not all that fit to the pattern.
                let query = format!("[{name} {}]", plain(&words.join(" ")));
                result = join(&[format!("{PIN}{}", query.replace(UNKNOWN, "?"))]);
            }
            "get_pins" | "get_pin" | "get_cells" | "get_cell" | "get_nets" | "get_net" => {
                result = marked(PIN);
            }
            "all_registers" => {
                let with_value = ["-clock", "-rise_clock", "-fall_clock"];
                let arguments = Arguments::new(words, &with_value);
                let of = arguments.all(&with_value);
                let clocks = of.iter().flat_map(|list| self.clocks_in(list));
                let clocks: Vec<String> = clocks.map(|name| format!("{CLOCK}{name}")).collect();
                result = match of.is_empty() {
                    true => format!("{PIN}*"),
                    false if clocks.is_empty() => UNKNOWN.into(),
                    // Paths of these registers are those of their clock.
                    false => join(&clocks),
                };
            }
            "get_object_name" | "get_full_name" | "get_name" | "get_property" | "get_attribute" => {
                result = plain(words.iter().find(|word| !word.starts_with('-'))?);
                let is_name = |word: &String| ["full_name", "name"].contains(&word.as_str());
                if name.starts_with("get_prop") || name.starts_with("get_attr") {
                    result = words.iter().any(is_name).then_some(result)?;
                }
            }
            "add_to_collection" | "remove_from_collection" => {
                let [collection, others, ..] = words else {
                    return None;
                };
                let is_whole = has_all(collection) || name.starts_with("add") && has_all(others);
                let (mut all, others) = (split(collection), split(others));
                match name {
                    "add_to_collection" => all.extend(others),
                    // Those may be patterns.
                    _ => {
                        let others =
                            others
                                .iter()
                                .flat_map(|other| match other.starts_with(CLOCK) {
                                    true => vec![other.clone()],
                                    false => self.find_ports(other),
                                });
                        let others: Vec<String> = others.collect();
                        all.retain(|object| !others.contains(object));
                    }
                }
                result = match is_whole && !all.is_empty() {
                    true => all_of(&all),
                    false => join(&all),
                };
            }
            "current_design" | "sizeof_collection" => return None,
            // Loads, transitions and the like do not matter here.
            _ if name.starts_with("set_") => {}
            _ => {
                let is_option = |c: char| c.is_ascii_lowercase() || c == '_';
                let option = name.strip_prefix('-');
                if option.is_some_and(|o| !o.is_empty() && o.chars().all(is_option)) {
                    self.break_at(line, name, Broken::Option);
                }
                return None;
            }
        }
        if name.starts_with("set_") || name.starts_with("create_") {
            self.recent_ports.clear();
        }
        Some(result)
    }

    fn commented(&mut self, line: u32, name: &str, arguments: &[String]) {
        let has = |options: &[&str]| {
            let mut words = arguments.iter();
            words.any(|word| options.iter().any(|option| word.starts_with(option)))
        };
        let is_complete = match name {
            "set_clock_groups" => has(&["-g"]),
            "set_false_path" => has(&["-from", "-to", "-through", "-rise", "-fall"]),
            _ => false,
        };
        let broken = match is_complete {
            true => Broken::TolerableComment,
            false => Broken::Comment,
        };
        self.break_at(line, name, broken);
    }

    fn read(&mut self, path: &str) -> Option<String> {
        self.reader.and_then(|read| read(path))
    }

    fn skipped(&mut self, line: u32, name: &str, script: &str) {
        // A condition in front of loads or messages makes no difference.
        let relevant = [
            "create_clock",
            "create_generated_clock",
            "set_input_delay",
            "set_output_delay",
            "set_clock_groups",
            "set_false_path",
            "set_max_delay",
        ];
        let hiding = [
            "set_disable_timing",
            "set_multicycle_path",
            "set_case_analysis",
        ];
        if name == "source" || name == "loop" || relevant.iter().any(|name| script.contains(name)) {
            self.skip(line, name);
        } else if hiding.iter().any(|name| script.contains(name)) {
            self.doubt(line, name);
        }
    }
}

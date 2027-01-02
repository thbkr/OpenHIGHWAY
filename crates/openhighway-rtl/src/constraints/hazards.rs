//! Constraints that hide paths from the timing analysis. The tools accept all of them, and the slack looks better
//! afterwards.

use openhighway_core::{DiagnosticSeverity, SdcAuditIssue};
use std::collections::{BTreeMap, BTreeSet};

use super::commands::{CLOCK, Clock, Constraints, Coverage, Direction, PIN, Port, flat, plain};
use super::listed;
use super::tcl::{has_all, is_unknown};

/// Pins that every register has. `*/D` is as good as all registers.
const REGISTER_PINS: [&str; 6] = ["D", "Q", "QN", "CK", "CLK", "CP"];
const MAX_NOTES: usize = 100;

/// What a constraint does, in the order of the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Hazard {
    /// A false path without any end.
    FalseEverywhere,
    /// ... with all clocks, all registers or `*` at one end, and nothing narrow at the other one.
    FalseWildcard,
    /// ... from a clock to itself.
    FalseWithinClock,
    /// ... with a clock at one end, and nothing at the other one.
    FalseOpenClock,
    /// ... of all inputs or outputs.
    FalsePorts,
    DisabledArc,
    ClockInTwoGroups,
    GeneratedApartFromMaster,
    OverwrittenClock,
    MulticycleWithoutHold,
    MulticycleWildcard,
    LongPortDelay,
    NoMaxDelay,
}

impl Hazard {
    /// Severity, code and title.
    fn kind(self) -> (DiagnosticSeverity, &'static str, &'static str) {
        use DiagnosticSeverity::{Error, Warning};
        match self {
            Self::FalseEverywhere
            | Self::FalseWildcard
            | Self::FalseWithinClock
            | Self::FalseOpenClock
            | Self::FalsePorts => (Error, "overbroad_false_path", "False path is too broad"),
            Self::DisabledArc => (Error, "disabled_timing_arc", "Timing arc is disabled"),
            Self::ClockInTwoGroups | Self::GeneratedApartFromMaster => (
                Error,
                "self_exclusive_clock_group",
                "Clock is exclusive with itself",
            ),
            Self::OverwrittenClock => (Warning, "clock_overwritten", "Clock is overwritten"),
            Self::MulticycleWithoutHold | Self::MulticycleWildcard => (
                Warning,
                "unbalanced_multicycle",
                match self {
                    Self::MulticycleWildcard => "Multicycle path is too broad",
                    _ => "Multicycle path has no matching hold",
                },
            ),
            Self::LongPortDelay | Self::NoMaxDelay => {
                (Warning, "suspicious_delay_value", "Delay is suspicious")
            }
        }
    }

    fn detail(self, places: &str) -> String {
        match self {
            Self::FalseEverywhere => format!(
                "set_false_path without -from, -to or -through: {places}. That stands for all paths of the design. OpenSTA ignores it with a warning, other tools may not. Name the paths whose timing does not matter."
            ),
            Self::FalseWildcard => format!(
                "set_false_path between everything of a kind: {places}. That also hides the paths that have to meet the timing. Name the two ends that do not matter to each other."
            ),
            Self::FalseWithinClock => format!(
                "set_false_path from a clock to itself: {places}. None of the paths between registers of this clock is checked any more."
            ),
            Self::FalseOpenClock => format!(
                "set_false_path with a clock at only one end: {places}. That also hides the paths within this clock. Name the other clock, or use set_clock_groups."
            ),
            Self::FalsePorts => format!(
                "set_false_path for all ports: {places}. None of their paths is checked any more. Name the ports whose timing does not matter."
            ),
            Self::DisabledArc => format!(
                "set_disable_timing: {places}. All paths through there are gone from the analysis and its reports. Use set_false_path for the paths that do not matter."
            ),
            Self::ClockInTwoGroups => format!(
                "The same clock is in several groups of set_clock_groups: {places}. Which of its paths are still checked depends on the tool. Put each clock into only one of them."
            ),
            Self::GeneratedApartFromMaster => format!(
                "set_clock_groups separates generated clocks from the clock that they are made from: {places}. Paths between them are synchronous, but not checked any more. Put them into the same group."
            ),
            Self::OverwrittenClock => format!(
                "A later clock replaces an earlier one: {places}. The constraints of the earlier one are lost. Use -add with another name if both are meant to exist."
            ),
            Self::MulticycleWithoutHold => format!(
                "set_multicycle_path moves the check of setup, but not that of hold for the same paths: {places}. Without that, the hold check moves along to a later cycle. Add set_multicycle_path -hold with one cycle less."
            ),
            Self::MulticycleWildcard => format!(
                "set_multicycle_path between everything of a kind: {places}. Paths that have to be done within one cycle are checked too late. Name those that have more time."
            ),
            Self::LongPortDelay => format!(
                "The delay at a port is longer than the period of its clock: {places}. Check the unit and the clock."
            ),
            Self::NoMaxDelay => format!(
                "set_max_delay without any time: {places}. No path can be that fast. Use set_false_path for paths that do not matter."
            ),
        }
    }
}

/// One end of a path exception, which is all lists of `-from` or `-to`.
#[derive(Debug, Default)]
pub(super) struct End {
    is_given: bool,
    pub(super) clocks: BTreeSet<String>,
    /// What it has everything of, such as `all clocks`.
    wildcard: Option<&'static str>,
    /// Whether it has all ports with data that go this way.
    has_all_ports: bool,
}

impl End {
    /// Whether it does not limit the other end.
    fn is_open(&self) -> bool {
        !self.is_given || self.wildcard.is_some() || self.has_all_ports
    }
}

/// Where a multicycle path counts: its options with what they name.
pub(super) type Scope = BTreeMap<String, BTreeSet<String>>;

/// The cycles of a scope for one of the checks, and the line.
type Cycles = Option<(f64, u32)>;

/// What was found while the commands were run.
#[derive(Debug, Default)]
pub(super) struct Hazards {
    /// The names at fault, with their place.
    found: BTreeMap<Hazard, Vec<(Option<String>, String)>>,
    /// Setup and hold.
    multicycles: BTreeMap<Scope, (Cycles, Cycles)>,
    /// Ports and pins with a fixed value, and the line.
    cases: Vec<(String, String, u32)>,
}

impl Hazards {
    pub(super) fn add(&mut self, hazard: Hazard, name: Option<&str>, place: String) {
        let found = self.found.entry(hazard).or_default();
        if found.len() < MAX_NOTES {
            found.push((name.map(str::to_string), place));
        }
    }

    pub(super) fn fix(&mut self, line: u32, value: &str, names: impl Iterator<Item = String>) {
        let value = match is_unknown(value) {
            true => "a value of the flow",
            false => value.trim(),
        };
        let free = MAX_NOTES.saturating_sub(self.cases.len());
        let cases = names.map(|name| (name, value.to_string(), line));
        self.cases.extend(cases.take(free));
    }

    /// `is_clock` tells whether registers use a port as their clock.
    pub(super) fn issues(mut self, is_clock: impl Fn(&str) -> bool) -> Vec<SdcAuditIssue> {
        for (scope, (setup, hold)) in std::mem::take(&mut self.multicycles) {
            let Some((cycles, line)) = setup.filter(|(cycles, _)| *cycles > 1.0) else {
                continue;
            };
            if hold.map(|(hold, _)| hold) == Some(cycles - 1.0) {
                continue;
            }
            let ends = scope.iter().map(|(option, names)| {
                let names: Vec<String> = names.iter().map(|name| plain(name)).collect();
                format!("{option} {} ", shortened(&names))
            });
            let hold = match hold {
                None => "no hold".to_string(),
                Some((hold, line)) => format!("a hold of {hold} in line {line}"),
            };
            let ends: String = ends.collect();
            let place = format!("{ends}in line {line} has {cycles} cycles and {hold}");
            self.add(Hazard::MulticycleWithoutHold, None, place);
        }
        let issue = |(severity, code, title): (_, &str, &str), detail, names: BTreeSet<&str>| {
            let mut names = names.into_iter();
            SdcAuditIssue {
                severity,
                code: code.into(),
                title: title.into(),
                detail,
                port_or_pin: match (names.next(), names.next()) {
                    (Some(name), None) => Some(name.into()),
                    _ => None,
                },
            }
        };
        let found = self.found.iter().map(|(hazard, found)| {
            let places: Vec<String> = found.iter().map(|(_, place)| place.clone()).collect();
            let names = found.iter().filter_map(|(name, _)| name.as_deref());
            issue(
                hazard.kind(),
                hazard.detail(&listed(&places)),
                names.collect(),
            )
        });
        let mut issues: Vec<SdcAuditIssue> = found.collect();
        if !self.cases.is_empty() {
            let cases = self.cases.iter();
            let places =
                cases.map(|(name, value, line)| format!("{name} is {value} in line {line}"));
            let mut detail = format!(
                "set_case_analysis: {}. Paths that only exist with another value are not checked.",
                listed(&places.collect::<Vec<_>>())
            );
            let names: BTreeSet<&str> = self.cases.iter().map(|(name, ..)| name.as_str()).collect();
            let clocks = names.iter().filter(|name| is_clock(name));
            let clocks: Vec<String> = clocks.map(|name| name.to_string()).collect();
            if !clocks.is_empty() {
                detail += &format!(
                    " Attention: {} is a clock. None of the paths of its registers is checked.",
                    listed(&clocks)
                );
            }
            let title = match clocks.is_empty() {
                true => "Ports or pins have a fixed value",
                false => "Clock has a fixed value",
            };
            let kind = (DiagnosticSeverity::Warning, "case_analysis_present", title);
            let position = issues
                .iter()
                .position(|issue| issue.code == "suspicious_delay_value");
            issues.insert(position.unwrap_or(issues.len()), issue(kind, detail, names));
        }
        issues
    }
}

/// Names in front of a place, or their number if there are many.
pub(super) fn shortened(names: &[String]) -> String {
    match names.len() {
        0..=3 => names.join(" "),
        count => format!("{} and {} more", names[0], count - 1),
    }
}

/// Whether a pattern fits to all cells, or to one of the pins that all registers have.
fn is_all_pins(pattern: &str) -> bool {
    let is_any = |part: &str| !part.is_empty() && part.chars().all(|c| c == '*');
    match pattern.rsplit_once('/') {
        None => is_any(pattern),
        Some((cells, pin)) => {
            cells.split('/').all(is_any) && (is_any(pin) || REGISTER_PINS.contains(&pin))
        }
    }
}

impl Constraints<'_> {
    /// What the lists of `-from` or `-to` stand for.
    pub(super) fn end(&self, lists: &[&str], direction: Direction) -> End {
        let mut end = End {
            is_given: !lists.is_empty(),
            ..End::default()
        };
        let mut ports = Coverage::default();
        let has_all = lists.iter().any(|list| has_all(list));
        for object in lists.iter().flat_map(|list| flat(list)) {
            let is_marked = object.starts_with([CLOCK, PIN]);
            let name = object.trim_start_matches([CLOCK, PIN]);
            if object.starts_with(CLOCK) {
                end.clocks.extend(self.clocks_in(name));
            } else if is_all_pins(name) {
                // Every kind of object fits to a lone `*`.
                end.wildcard = Some(if is_marked { "all registers" } else { "*" });
            } else if !is_marked {
                // OpenSTA looks for clocks first if only a name is given.
                if !has_all && !self.recent_ports.contains(name) {
                    end.clocks.extend(self.clocks_in(name));
                }
                self.find_ports(name)
                    .iter()
                    .for_each(|port| ports.add(port));
            }
        }
        if has_all && !end.clocks.is_empty() && self.are_all_clocks(&end.clocks) {
            end.wildcard = Some("all clocks");
        }
        let mut data = self.data_ports(direction).peekable();
        end.has_all_ports = has_all
            && end.clocks.is_empty()
            && (self.ports.is_empty() || data.peek().is_some() && data.all(|port| ports.has(port)));
        end
    }

    /// Without those that only stand for something outside, unless there are no others.
    fn are_all_clocks(&self, clocks: &BTreeSet<String>) -> bool {
        let is_in = |clock: &Clock| clocks.contains(&clock.name);
        let mut real = self
            .clocks
            .iter()
            .filter(|c| !c.sources.is_empty())
            .peekable();
        match real.peek() {
            Some(_) => real.all(is_in),
            None => self.clocks.iter().all(is_in),
        }
    }

    fn data_ports(&self, direction: Direction) -> impl Iterator<Item = &Port> {
        let other = match direction {
            Direction::Output => Direction::Input,
            _ => Direction::Output,
        };
        let is_control = move |port: &Port| {
            let mut sources = self.clocks.iter().flat_map(|clock| &clock.sources);
            direction != Direction::Output
                && (self.controls.contains(&port.name) || sources.any(|name| *name == port.name))
        };
        let ports = self
            .ports
            .iter()
            .filter(move |port| port.direction != other);
        ports.filter(move |port| !is_control(port))
    }

    /// Whether a path exception only counts for paths through certain places.
    pub(super) fn is_narrowed(&self, through: &[&str]) -> bool {
        let is_narrow = |list: &&str| {
            let objects = flat(list);
            let is_all = |object: &String| is_all_pins(object.trim_start_matches(PIN));
            !has_all(list) && !objects.iter().any(is_all)
        };
        through.iter().any(is_narrow)
    }

    /// `through` is what `-through` names if that does not limit the paths.
    pub(super) fn judge_false_path(&mut self, line: u32, from: &End, to: &End, through: &[&str]) {
        let all_clocks = |end: &End| !end.clocks.is_empty() && self.are_all_clocks(&end.clocks);
        // All ports against a clock that is not the only one are still a choice.
        let is_open = |end: &End| end.is_open() || all_clocks(end);
        let shared: Vec<String> = from.clocks.intersection(&to.clocks).cloned().collect();
        let wildcards = [("-from", from), ("-to", to)];
        let wildcards = wildcards.map(|(name, end)| Some(format!("{name} {}", end.wildcard?)));
        let wildcards: Vec<String> = wildcards.into_iter().flatten().collect();
        let is_wildcard = !wildcards.is_empty()
            && [from, to]
                .iter()
                .all(|end| is_open(end) || !end.clocks.is_empty());
        let (hazard, names, what) = if !from.is_given && !to.is_given {
            let place = format!("line {line}");
            match through.is_empty() {
                true => return self.hazards.add(Hazard::FalseEverywhere, None, place),
                false => (Hazard::FalseWildcard, vec![], "-through *".to_string()),
            }
        } else if is_wildcard {
            (Hazard::FalseWildcard, vec![], wildcards.join(" "))
        } else if !shared.is_empty() {
            let what = shared.join(" ");
            (Hazard::FalseWithinClock, shared, what)
        } else if (from.has_all_ports || to.has_all_ports) && is_open(from) && is_open(to) {
            let ends = [(from, "all inputs"), (to, "all outputs")];
            let ends = ends.iter().filter(|(end, _)| end.has_all_ports);
            let ends: Vec<&str> = ends.map(|(_, name)| *name).collect();
            (Hazard::FalsePorts, vec![], ends.join(" to "))
        } else if from.is_given != to.is_given && !(from.clocks.is_empty() && to.clocks.is_empty())
        {
            let clocks: Vec<String> = from.clocks.union(&to.clocks).cloned().collect();
            let option = if from.is_given { "-from" } else { "-to" };
            let what = format!("{option} {}", clocks.join(" "));
            (Hazard::FalseOpenClock, clocks, what)
        } else {
            return;
        };
        let name = match &names[..] {
            [name] => Some(name.as_str()),
            _ => None,
        };
        self.hazards
            .add(hazard, name, format!("{what} in line {line}"));
    }

    pub(super) fn judge_groups(&mut self, line: u32, groups: &[&str]) {
        let mut groups: Vec<BTreeSet<String>> = groups.iter().map(|g| self.clocks_in(g)).collect();
        // A single group is apart from all other clocks.
        if let [group] = &groups[..] {
            let others = self
                .clocks
                .iter()
                .filter(|clock| !group.contains(&clock.name));
            let others = others.map(|clock| clock.name.clone()).collect();
            groups.push(others);
        }
        let position = |name: &str| groups.iter().position(|group| group.contains(name));
        for clock in &self.clocks {
            let name = clock.name.as_str();
            let Some(own) = position(name) else {
                continue;
            };
            if groups[own + 1..].iter().any(|group| group.contains(name)) {
                let place = format!("{name} in line {line}");
                self.hazards
                    .add(Hazard::ClockInTwoGroups, Some(name), place);
                continue;
            }
            // The clock that it is made from may be made from another one.
            let master = |name: &str| {
                let clock = self.clocks.iter().find(|clock| clock.name == name);
                clock.and_then(|clock| clock.master.as_deref())
            };
            let masters = std::iter::successors(master(name), |name| master(name));
            let mut masters = masters.take(self.clocks.len());
            let apart =
                masters.find(|master| !groups[own].contains(*master) && position(master).is_some());
            if let Some(master) = apart {
                let place = format!("{name} and {master} in line {line}");
                self.hazards
                    .add(Hazard::GeneratedApartFromMaster, Some(name), place);
            }
        }
    }

    /// The last command of a scope counts.
    pub(super) fn multicycle(
        &mut self,
        line: u32,
        cycles: f64,
        (is_setup, is_hold): (bool, bool),
        scope: Scope,
    ) {
        let scopes = self.hazards.multicycles.len();
        if scopes >= MAX_NOTES && !self.hazards.multicycles.contains_key(&scope) {
            return;
        }
        let (setup, hold) = self.hazards.multicycles.entry(scope).or_default();
        if is_setup {
            *setup = Some((cycles, line));
        }
        if is_hold {
            *hold = Some((cycles, line));
        }
    }

    pub(super) fn judge_multicycle(&mut self, line: u32, from: &End, to: &End) {
        let is_wide = |end: &End| end.is_open() || !end.clocks.is_empty();
        let wildcards = [from.wildcard, to.wildcard].into_iter().flatten();
        let mut wildcards: Vec<&str> = wildcards.collect();
        wildcards.dedup();
        let what = match &wildcards[..] {
            _ if !from.is_given && !to.is_given => "no -from, -to or -through".to_string(),
            [] => return,
            _ if !(is_wide(from) && is_wide(to)) => return,
            wildcards => wildcards.join(" and "),
        };
        let place = format!("{what} in line {line}");
        self.hazards.add(Hazard::MulticycleWildcard, None, place);
    }
}

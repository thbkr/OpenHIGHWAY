//! Finds the `.dc` directive that a nested sweep comes from, in the netlists and logs next to its raw file.
//!
//! Raw files neither name the source that was stepped from one curve to the next, nor do they have its values if it is
//! the temperature or a current source. The directive has both. It is only believed if it fits to what the raw file
//! has, because the netlist may have been changed since, and others may be in the same directory.

use openhighway_workspace::{Workspace, included_path, is_circuit};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::ops::Range;
use std::path::Path;

use crate::steps::{Notation, named};

/// More netlists are not looked at. Those with the name of the raw file come first.
const MAX_DECKS: usize = 64;
/// How much is read altogether. Netlists with parasitics can be large, and models as well.
const MAX_BYTES: u64 = 64 << 20;
/// How deep files include others.
const MAX_DEPTH: usize = 8;
/// How exactly raw files have the values of the directive. Those of some tools only have six digits.
const TOLERANCE: f64 = 1e-5;

/// Commands of a `.control` section that make a new plot, which `write` saves then.
const ANALYSES: [&str; 11] = [
    "run", "tran", "ac", "op", "noise", "tf", "sens", "pz", "disto", "sp", "pss",
];

/// What a raw file tells about a nested sweep.
pub(crate) struct Nested<'a> {
    /// The first line of the netlist.
    pub(crate) title: &'a str,
    /// What was swept: `voltage`, `current`, `temp-sweep`, ...
    pub(crate) axis: &'a str,
    pub(crate) x: &'a [f64],
    pub(crate) runs: &'a [Range<usize>],
}

/// The directives next to a raw file, which are read when they are needed.
pub(crate) struct Directives<'a> {
    workspace: &'a Workspace,
    /// Path of the raw file in the workspace.
    raw: &'a str,
    decks: OnceCell<Vec<Deck>>,
}

/// A netlist with everything that it includes, or a log.
#[derive(Debug, Default)]
struct Deck {
    title: String,
    /// Whether it is called like the raw file.
    has_its_name: bool,
    is_log: bool,
    sweeps: Vec<Sweep>,
}

/// A directive with two sources, such as `.dc vin 0 1.8 0.01 temp -40 120 80`.
#[derive(Debug, PartialEq)]
struct Sweep {
    /// Swept for each value of the other one.
    inner: Stepped,
    outer: Stepped,
    /// Whether the netlist writes the result into the raw file, or into others. None if it does not tell.
    is_written: Option<bool>,
}

#[derive(Debug, PartialEq)]
struct Stepped {
    /// In lower case.
    source: String,
    /// None if they are calculated by the simulator.
    start: Option<f64>,
    stop: Option<f64>,
    step: Option<f64>,
}

impl<'a> Directives<'a> {
    pub(crate) fn new(workspace: &'a Workspace, raw: &'a str) -> Self {
        Self {
            workspace,
            raw,
            decks: OnceCell::new(),
        }
    }

    /// What tells the runs of a sweep apart, such as `temp=-40C` and `temp=40C`. None if there is no directive that fits,
    /// or if there are several that do not agree.
    pub(crate) fn labels(&self, nested: &Nested) -> Option<Vec<String>> {
        let decks = self.decks.get_or_init(|| self.read());
        let title = nested.title.trim();
        let likeness = |deck: &Deck| {
            let has_title = !title.is_empty() && deck.title.eq_ignore_ascii_case(title);
            u8::from(deck.has_its_name) + u8::from(has_title)
        };
        // If the netlist of the raw file is there, no other matters, even if it does not fit any more.
        let is_known = decks.iter().any(|deck| !deck.is_log && likeness(deck) > 0);
        let decks = decks
            .iter()
            .filter(|deck| deck.is_log || !is_known || likeness(deck) > 0);
        let fitting = decks.flat_map(|deck| {
            let sweeps = deck.sweeps.iter();
            let sweeps = sweeps.filter(|sweep| sweep.is_written != Some(false));
            sweeps.filter_map(move |sweep| {
                let rank = (sweep.is_written.is_some(), likeness(deck));
                Some((rank, sweep.labels(nested)?))
            })
        });
        let fitting: Vec<_> = fitting.collect();
        let best = fitting.iter().map(|(rank, _)| rank).max()?;
        let mut labels = fitting.iter().filter(|(rank, _)| rank == best);
        let (_, first) = labels.next()?;
        labels
            .all(|(_, labels)| labels == first)
            .then(|| first.clone())
    }

    fn read(&self) -> Vec<Deck> {
        let (dir, name) = self.raw.rsplit_once('/').unwrap_or(("", self.raw));
        let stem = |name: &str| {
            let name = name.rsplit('/').next().unwrap_or(name);
            let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            stem.to_ascii_lowercase()
        };
        let extension = |path: &str| {
            let extension = path.rsplit_once('.').map(|(_, extension)| extension);
            extension.unwrap_or_default().to_ascii_lowercase()
        };
        let files = self.workspace.files_in(dir).unwrap_or_default().into_iter();
        let mut files: Vec<(String, bool)> = files
            .filter_map(|path| match extension(&path).as_str() {
                "log" => Some((path, true)),
                // Of schematics, only the netlists matter.
                "sch" | "sym" => None,
                _ => is_circuit(&path).then_some((path, false)),
            })
            .collect();
        files.sort_by_cached_key(|(path, _)| stem(path) != stem(name));
        files.truncate(MAX_DECKS);
        let mut left = MAX_BYTES;
        let decks = files.into_iter().map(|(path, is_log)| {
            let mut reader = DeckReader {
                workspace: self.workspace,
                left: &mut left,
                known: HashSet::new(),
                is_log,
                in_control: is_log,
                title: None,
                statements: vec![],
            };
            reader.read(&path, 0);
            Deck {
                title: reader.title.unwrap_or_default(),
                has_its_name: stem(&path) == stem(name),
                is_log,
                sweeps: sweeps(&reader.statements, name),
            }
        });
        decks.collect()
    }
}

/// A card or a command that matters here.
struct Statement {
    /// Without comments.
    text: String,
    /// Whether it is a command of a `.control` section.
    is_command: bool,
}

struct DeckReader<'a> {
    workspace: &'a Workspace,
    /// How many bytes may still be read.
    left: &'a mut u64,
    known: HashSet<String>,
    is_log: bool,
    in_control: bool,
    /// The first line.
    title: Option<String>,
    statements: Vec<Statement>,
}

impl DeckReader<'_> {
    /// Adds what a file has, and the files that it includes. Those that cannot be read are left out: they may be
    /// outside of the workspace, like the models of a PDK.
    fn read(&mut self, path: &str, depth: usize) {
        if depth > MAX_DEPTH || !self.known.insert(path.into()) {
            return;
        }
        let Ok(file) = self.workspace.open_file(path) else {
            return;
        };
        let mut file = BufReader::new(file.take(*self.left));
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut bytes = Vec::new();
        // Whether a line that begins with `+` goes on with the last statement.
        let mut is_open = false;
        loop {
            bytes.clear();
            match file.read_until(b'\n', &mut bytes) {
                Ok(1..) => *self.left = self.left.saturating_sub(bytes.len() as u64),
                Ok(0) | Err(_) => return,
            }
            let line = String::from_utf8_lossy(&bytes);
            let line = line.trim();
            self.title.get_or_insert_with(|| line.into());
            let line = match self.is_log {
                true => without_line_number(line),
                false => line,
            };
            if line.is_empty() || line.starts_with('*') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('+') {
                if let (true, Some(last)) = (is_open, self.statements.last_mut()) {
                    last.text += " ";
                    last.text += without_comment(rest, last.is_command);
                }
                continue;
            }
            let line = without_comment(line, self.in_control);
            let first = line.split_whitespace().next().unwrap_or_default();
            is_open = false;
            match first.to_ascii_lowercase().as_str() {
                ".control" => self.in_control = true,
                ".endc" => self.in_control = self.is_log,
                ".end" if !self.is_log => return,
                ".include" | ".inc" if !self.is_log => {
                    let name = line[first.len()..].trim().replace('\\', "/");
                    let name = name.trim_matches(['"', '\'']);
                    let path = match Path::new(name).has_root() {
                        true => self.workspace.relative_path(name).ok(),
                        false => included_path(dir, name),
                    };
                    if let Some(path) = path {
                        self.read(&path, depth + 1);
                    }
                }
                ".dc" if self.is_log || !self.in_control => {
                    is_open = true;
                    self.add(line, false);
                }
                _ if self.in_control => {
                    is_open = true;
                    self.add(line, true);
                }
                _ => {}
            }
        }
    }

    fn add(&mut self, line: &str, is_command: bool) {
        // Everything in a log looks like a command.
        const MAX_STATEMENTS: usize = 100_000;
        if self.statements.len() < MAX_STATEMENTS {
            self.statements.push(Statement {
                text: line.into(),
                is_command,
            });
        }
    }
}

/// Logs may list the lines of a netlist with their numbers, such as `12 : .dc vin 0 1.8 0.1`.
fn without_line_number(line: &str) -> &str {
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    match rest.trim_start().strip_prefix(':') {
        Some(text) if rest.len() < line.len() => text.trim_start(),
        _ => line,
    }
}

/// Commands use `$` for variables as well.
fn without_comment(line: &str, is_command: bool) -> &str {
    let line = line.split(';').next().unwrap_or_default();
    let mut dollars = line.match_indices('$').map(|(i, _)| i);
    let start = dollars.find(|i| {
        let (before, after) = (&line[..*i], &line[i + 1..]);
        let is_word = before.is_empty() || before.ends_with(char::is_whitespace);
        is_word && (!is_command || after.is_empty() || after.starts_with(char::is_whitespace))
    });
    line[..start.unwrap_or(line.len())].trim_end()
}

/// The sweeps with two sources of a netlist, and whether it writes them into the raw file with this name.
fn sweeps(statements: &[Statement], raw: &str) -> Vec<Sweep> {
    enum Last {
        /// Another analysis, or one that is not understood.
        Other,
        /// That of the cards.
        Run,
        Command(usize),
    }
    let mut cards: Vec<Sweep> = Vec::new();
    // With the files that are written after them.
    let mut commands: Vec<(Sweep, Vec<&str>)> = Vec::new();
    let mut of_cards: Vec<&str> = Vec::new();
    let mut last = Last::Other;
    for Statement { text, is_command } in statements {
        let (command, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let command = command.to_ascii_lowercase();
        match command.as_str() {
            ".dc" if !is_command => cards.extend(Sweep::parse(rest)),
            _ if !is_command => {}
            "dc" => {
                last = match Sweep::parse(rest) {
                    Some(sweep) => {
                        commands.push((sweep, vec![]));
                        Last::Command(commands.len() - 1)
                    }
                    None => Last::Other,
                }
            }
            "run" => last = Last::Run,
            "write" => {
                let file = rest.split_whitespace().next();
                let file = file.map(|file| file.trim_matches(['"', '\'']));
                match last {
                    Last::Command(i) => commands[i].1.extend(file),
                    Last::Run => of_cards.extend(file),
                    Last::Other => {}
                }
            }
            command if ANALYSES.contains(&command) => last = Last::Other,
            _ => {}
        }
    }
    let is_written = |files: &[&str]| {
        let name = |file: &&str| {
            let name = file.rsplit('/').next().unwrap_or(file);
            name.eq_ignore_ascii_case(raw)
        };
        match files.iter().any(name) {
            true => Some(true),
            // The value of a variable may be anything.
            false if files.is_empty() || files.iter().any(|file| file.contains('$')) => None,
            false => Some(false),
        }
    };
    commands.extend(cards.into_iter().map(|sweep| (sweep, of_cards.clone())));
    let all = commands.into_iter().map(|(sweep, files)| Sweep {
        is_written: is_written(&files),
        ..sweep
    });
    all.collect()
}

impl Sweep {
    /// What follows `.dc`. None if it has not exactly two sources.
    fn parse(text: &str) -> Option<Self> {
        let words = text.split(|c: char| c.is_whitespace() || ",()=".contains(c));
        let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
        let &[_, _, _, _, _, _, _, _] = &words[..] else {
            return None;
        };
        let [inner, outer] = [&words[..4], &words[4..]].map(|words| Stepped {
            source: words[0].to_ascii_lowercase(),
            start: number(words[1]),
            stop: number(words[2]),
            step: number(words[3]),
        });
        Some(Self {
            inner,
            outer,
            is_written: None,
        })
    }

    /// The names of the runs, if this can be the sweep that has made them.
    fn labels(&self, nested: &Nested) -> Option<Vec<String>> {
        let values = self.outer.values()?;
        if values.len() != nested.runs.len() || !self.inner.fits(nested) {
            return None;
        }
        let labels = self.outer.labels(&values);
        // They become parts of the ids of signals.
        let distinct: BTreeSet<&String> = labels.iter().collect();
        (distinct.len() == labels.len()).then_some(labels)
    }
}

/// What a source sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quantity {
    Voltage,
    Current,
    Temperature,
    Resistance,
}

impl Stepped {
    fn quantity(&self) -> Option<Quantity> {
        match self.source.as_str() {
            "temp" => Some(Quantity::Temperature),
            source if source.starts_with('v') => Some(Quantity::Voltage),
            source if source.starts_with('i') => Some(Quantity::Current),
            source if source.starts_with('r') => Some(Quantity::Resistance),
            _ => None,
        }
    }

    /// All values, from the first one to the last one that is not behind the end.
    fn values(&self) -> Option<Vec<f64>> {
        const MAX_VALUES: f64 = 1e4;
        let (start, stop, step) = (self.start?, self.stop?, self.step?);
        // Sums of steps are not exact.
        let steps = ((stop - start) / step + 1e-6).floor();
        let values = (0.0..MAX_VALUES)
            .contains(&steps)
            .then(|| (0..=steps as u32).map(|i| start + step * f64::from(i)));
        values.map(Iterator::collect)
    }

    fn labels(&self, values: &[f64]) -> Vec<String> {
        let source = &self.source;
        let (name, unit) = match self.quantity() {
            Some(Quantity::Voltage) => (format!("v({source})"), "V"),
            Some(Quantity::Current) => (format!("i({source})"), "A"),
            Some(Quantity::Resistance) => (source.clone(), "Ω"),
            Some(Quantity::Temperature) => (source.clone(), "C"),
            None => (source.clone(), ""),
        };
        let size = values.iter().fold(0.0, |size: f64, v| size.max(v.abs()));
        let notation = Notation {
            // Nobody writes 0.4kC.
            has_prefix: self.quantity() != Some(Quantity::Temperature),
            // As exact as they were typed.
            digits: 12,
        };
        named(&name, values, unit, size, notation)
    }

    /// Whether the axis of all runs is that of this source.
    fn fits(&self, nested: &Nested) -> bool {
        let axis = match nested.axis {
            "voltage" => Some(Quantity::Voltage),
            "current" => Some(Quantity::Current),
            axis if axis.contains("temp") => Some(Quantity::Temperature),
            "time" | "frequency" => return false,
            _ => None,
        };
        if let (Some(axis), Some(own)) = (axis, self.quantity())
            && axis != own
        {
            return false;
        }
        nested.runs.iter().all(|run| {
            let (first, last) = (nested.x[run.start], nested.x[run.end - 1]);
            let is_start = self.start.is_none_or(|start| {
                let size = [start, self.stop.unwrap_or(start)].map(f64::abs);
                (first - start).abs() <= size[0].max(size[1]) * TOLERANCE
            });
            // The last value is less than a step before the end.
            let is_end = match (self.start, self.stop, self.step) {
                (Some(start), Some(stop), Some(step)) if step != 0.0 => {
                    let tolerance = ((stop - start) / step).abs().max(1.0) * TOLERANCE;
                    let left = (stop - last) / step;
                    (-tolerance..1.0 + tolerance).contains(&left)
                }
                _ => true,
            };
            is_start && is_end
        })
    }
}

/// A number like ngspice reads it: `10u`, `1.5meg`, `-40`, `1.8V`. None for expressions.
fn number(word: &str) -> Option<f64> {
    let word = word.to_ascii_lowercase();
    let bare = word.trim_matches(['{', '}', '\'', '"']);
    let is_exponent = |i: usize| {
        let sign = bare[i + 1..].strip_prefix(['+', '-']);
        let digits = sign.unwrap_or(&bare[i + 1..]);
        digits.starts_with(|c: char| c.is_ascii_digit())
    };
    let mantissa = bare.trim_start_matches(['+', '-']);
    let digits = mantissa.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let end = bare.len() - digits.len();
    let mut exponent = 0;
    let mut rest = digits;
    if rest.starts_with(['e', 'd']) && is_exponent(end) {
        let after = &rest[1..];
        let is_part = |(i, c): (usize, char)| c.is_ascii_digit() || (i == 0 && "+-".contains(c));
        let length = after.char_indices().take_while(|c| is_part(*c)).count();
        exponent = after[..length].parse().ok()?;
        rest = &after[length..];
    }
    // Whatever follows is the unit.
    if !rest.chars().all(char::is_alphabetic) {
        return None;
    }
    let is_mil = rest.starts_with("mil");
    exponent += match rest.chars().next() {
        _ if is_mil => 0,
        _ if rest.starts_with("meg") => 6,
        Some('t') => 12,
        Some('g') => 9,
        Some('k') => 3,
        Some('m') => -3,
        Some('u' | 'µ' | 'μ') => -6,
        Some('n') => -9,
        Some('p') => -12,
        Some('f') => -15,
        Some('a') => -18,
        _ => 0,
    };
    // One number, which is closer to the true one than a product.
    let value: f64 = format!("{}e{exponent}", &bare[..end]).parse().ok()?;
    let value = if is_mil { value * 25.4 / 1e6 } else { value };
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TestWorkspace;

    #[test]
    fn numbers_are_read_like_ngspice_does() {
        for (word, value) in [
            ("1.8", 1.8),
            ("-40", -40.0),
            ("+.5", 0.5),
            ("10u", 1e-5),
            ("10uA", 1e-5),
            ("2.5f", 2.5e-15),
            ("3p", 3e-12),
            ("-4n", -4e-9),
            ("25m", 0.025),
            ("25mV", 0.025),
            ("1k", 1e3),
            ("1.5MEG", 1.5e6),
            ("1megohm", 1e6),
            ("2g", 2e9),
            ("1T", 1e12),
            ("2mil", 5.08e-5),
            ("1e-6", 1e-6),
            ("1.5E3", 1.5e3),
            ("1d1", 10.0),
            ("3e3k", 3e6),
            ("1.8V", 1.8),
            ("125C", 125.0),
            ("{1.8}", 1.8),
            ("'-40'", -40.0),
        ] {
            let found = number(word).unwrap();
            assert!(
                (found - value).abs() <= value.abs() * 1e-15,
                "{word}: {found}"
            );
        }
        for word in [
            "", "-", "vdd", "{vdd*2}", "$&vdd", "1-2", "1.2.3", "u", "1/3",
        ] {
            assert_eq!(number(word), None, "{word}");
        }
    }

    #[test]
    fn steps_are_counted_like_ngspice_does() {
        let values = |text: &str| {
            let sweep = Sweep::parse(&format!("vin 0 1 1 {text}")).unwrap();
            sweep.outer.values().map(|v| sweep.outer.labels(&v))
        };
        let labels = |text: &str| values(text).unwrap().join(" ");
        assert_eq!(labels("temp -40 120 80"), "temp=-40C temp=40C temp=120C");
        // The last step may end before the stop.
        assert_eq!(
            labels("TEMP -40 125 55"),
            "temp=-40C temp=15C temp=70C temp=125C"
        );
        assert_eq!(labels("temp 0 100 40"), "temp=0C temp=40C temp=80C");
        assert_eq!(
            labels("Ibias 10u 30u 10u"),
            "i(ibias)=10uA i(ibias)=20uA i(ibias)=30uA"
        );
        assert_eq!(labels("ib -1m 1m 1m"), "i(ib)=-1mA i(ib)=0mA i(ib)=1mA");
        assert_eq!(
            labels("Vdd 2 1.6 -0.2"),
            "v(vdd)=2V v(vdd)=1.8V v(vdd)=1.6V"
        );
        assert_eq!(
            labels("vdd 0.1 0.3 0.1"),
            "v(vdd)=0.1V v(vdd)=0.2V v(vdd)=0.3V"
        );
        assert_eq!(labels("Rl 1k 3k 1k"), "rl=1kΩ rl=2kΩ rl=3kΩ");
        // All digits that were typed.
        assert_eq!(
            labels("vdd 1.2345678 1.2345679 1e-7"),
            "v(vdd)=1.2345678V v(vdd)=1.2345679V"
        );
        assert_eq!(values("temp -40 120 -80"), None);
        assert_eq!(values("temp -40 120 0"), None);
        assert_eq!(values("temp {cold} 120 80"), None);
        for text in [
            "vin 0 1 1",
            "vin 0 1 1 temp 0 100",
            "a 0 1 1 b 0 1 1 c 0 1 1",
        ] {
            assert!(Sweep::parse(text).is_none(), "{text}");
        }
    }

    /// The outer source of each directive, and whether it writes `dc.raw`.
    fn found(ws: &TestWorkspace, path: &str) -> Vec<(String, Option<bool>)> {
        let workspace = ws.workspace();
        let directives = Directives::new(&workspace, "sim/dc.raw");
        let decks = directives.read();
        let mut left = MAX_BYTES;
        assert!(!decks.is_empty());
        let mut reader = DeckReader {
            workspace: &workspace,
            left: &mut left,
            known: HashSet::new(),
            is_log: path.ends_with(".log"),
            in_control: path.ends_with(".log"),
            title: None,
            statements: vec![],
        };
        reader.read(path, 0);
        let sweeps = sweeps(&reader.statements, "dc.raw").into_iter();
        sweeps.map(|s| (s.outer.source, s.is_written)).collect()
    }

    #[test]
    fn netlists_are_read_with_what_they_include() {
        let ws = TestWorkspace::new("decks");
        ws.write(
            "sim/deck.spice",
            "a title\n.include \"../tb.spice\"\n.lib \"models.lib\" tt\n.include gone.spice\n.end\n.dc v1 0 1 1 after_end 0 1 1\n",
        );
        ws.write(
            "tb.spice",
            "* .dc v1 0 1 1 comment 0 1 1\nR1 a 0 1k\n+ .dc v1 0 1 1 part 0 1 1\n\
             .DC V1 0 1.8 0.1 ; inner\n* in between\n+ Vcard 0 1 1 $outer\n.dc v1 0 1 1\n\
             .control\ndc v1 0 1 1 vfirst 0 1 1 $ a comment\nset filetype=binary\nwrite first.raw\n\
             dc v1 0 1 1 vsecond 0 1 1\nwrite \"../sim/DC.raw\" v(out)\n\
             dc v1 0 $&vdd 1 vthird 0 1 1\nwrite $name\ndc v1 0 1 1 vfourth 0 1 1\ntran 1n 1u\nwrite dc.raw\n.endc\n\
             dc v1 0 1 1 outside 0 1 1\n.include sim/deck.spice\n",
        );
        let expected = [
            ("vfirst", Some(false)),
            ("vsecond", Some(true)),
            ("vthird", None),
            ("vfourth", None),
            ("vcard", None),
        ];
        let expected = expected.map(|(source, is_written)| (source.to_string(), is_written));
        assert_eq!(found(&ws, "sim/deck.spice"), expected);

        // `run` executes the cards.
        ws.write(
            "sim/run.cir",
            "x\n.dc v1 0 1 1 temp 0 100 50\n.control\nrun\nwrite dc.raw\n.endc\n.end\n",
        );
        assert_eq!(
            found(&ws, "sim/run.cir"),
            [("temp".to_string(), Some(true))]
        );
        ws.write(
            "sim/ngspice.log",
            "Circuit: x\n\n    2 : .dc v1 0 1 1 temp 0 100 50\ndc v1 0 1 1 ib 0 1u 1u\nNo. of Data Rows : 6\n",
        );
        assert_eq!(
            found(&ws, "sim/ngspice.log"),
            [("ib".to_string(), None), ("temp".to_string(), None)]
        );
    }
}

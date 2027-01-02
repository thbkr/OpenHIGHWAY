//! Looks into a file with switching activity: the scopes that it has, which of them is the design, and how long
//! the simulation was.

use openhighway_core::{ActivityFormat, CoreError, Result};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// The last time of a VCD is this close to its end, unless millions of signals change at once.
const END_BYTES: u64 = 4 << 20;
const MAX_WORD: usize = 64 * 1024;
/// Names of instances of the design in testbenches.
const USUAL_NAMES: [&str; 6] = ["dut", "uut", "u_dut", "i_dut", "dut_i", "u_top"];

/// An instance in the hierarchy of a simulation.
#[derive(Debug, Default, PartialEq)]
struct Scope {
    /// From the root, with `/` in between.
    path: String,
    depth: usize,
    /// Of the module, which only some programs tell.
    module: Option<String>,
    /// Ports of the design that it has a signal for.
    ports: usize,
}

impl Scope {
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }
}

/// What a file is about.
#[derive(Debug, Default)]
pub(super) struct Activity {
    /// In the order of the file, so that the instances of a scope follow it.
    scopes: Vec<Scope>,
    /// Number of the ports that were looked for.
    ports: usize,
    /// Of the numbers in a VCD.
    pub(super) unit_ns: Option<f64>,
    /// The last time in a VCD, in that unit.
    end: Option<u64>,
}

/// A part of a simulation.
#[derive(Debug, PartialEq)]
pub(super) struct Window {
    /// The numbers in the VCD.
    pub(super) ticks: [u64; 2],
    /// The time that they stand for, which may not be exactly what was asked for.
    pub(super) ns: [f64; 2],
}

/// The scope of a design.
#[derive(Debug, PartialEq)]
pub(super) struct Found {
    pub(super) path: String,
    pub(super) warning: Option<String>,
}

impl Activity {
    /// `ports` are the names of those of the design.
    pub(super) fn read(path: &Path, format: ActivityFormat, ports: &[String]) -> Result<Self> {
        let ports: HashSet<&str> = ports.iter().map(String::as_str).collect();
        let mut words = Words::new(BufReader::new(File::open(path)?));
        let mut activity = match format {
            ActivityFormat::Vcd => vcd(&mut words, &ports)?,
            ActivityFormat::Saif => saif(&mut words, &ports)?,
        };
        activity.ports = ports.len();
        if format == ActivityFormat::Vcd {
            activity.end = last_time(path)?;
        }
        Ok(activity)
    }

    /// The scope of a design by the name of its module, or else by its ports. None if there are no scopes.
    pub(super) fn find(&self, top: &str) -> Option<Found> {
        let is_top = |scope: &Scope| scope.module.as_deref() == Some(top) || scope.name() == top;
        let is_usual = |scope: &Scope| {
            let name = scope.name().to_ascii_lowercase();
            USUAL_NAMES.contains(&name.as_str()) || name.contains(&top.to_ascii_lowercase())
        };
        // A testbench often has signals with the names of the ports, too.
        let rank = |scope: &&Scope| {
            (
                is_top(scope) && scope.ports * 2 >= self.ports,
                scope.ports,
                scope.depth > 1,
                is_usual(scope),
                Reverse(scope.depth),
            )
        };
        let best = self.scopes.iter().map(|scope| rank(&scope)).max()?;
        let mut found = self.scopes.iter().filter(|scope| rank(scope) == best);
        let scope = found.next()?;
        let others = found.count();
        let (path, ports) = (&scope.path, scope.ports);
        let warning = if !best.0 && ports * 2 < self.ports.max(1) {
            let reason = match self.ports {
                0 => "because of its place".into(),
                all => format!("which has {ports} of its {all} ports"),
            };
            Some(format!(
                "It is not clear which scope of the activity file is '{top}'. '{path}' was used, {reason}. Set the scope if that is wrong: {}",
                self.examples()
            ))
        } else if others > 0 {
            Some(format!(
                "The activity file has {} instances that may be '{top}'. '{path}' was used. Set the scope for another one: {}",
                others + 1,
                self.examples()
            ))
        } else {
            None
        };
        Some(Found {
            path: path.clone(),
            warning,
        })
    }

    /// The path of a scope that someone gave, perhaps with `.` in between. As it is if there is none.
    pub(super) fn given(&self, scope: &str) -> String {
        let scope = scope.trim().trim_matches('/');
        let has = |path: &str| self.scopes.iter().any(|scope| scope.path == path);
        let path = scope.replace('.', "/");
        match !has(scope) && has(&path) {
            true => path,
            false => scope.into(),
        }
    }

    /// Some scopes to choose from, those at the top first.
    pub(super) fn examples(&self) -> String {
        const MOST: usize = 8;
        let mut scopes: Vec<&Scope> = self.scopes.iter().collect();
        scopes.sort_by_key(|scope| scope.depth);
        let names = scopes.iter().take(MOST).map(|scope| scope.path.as_str());
        let names = names.collect::<Vec<_>>().join(", ");
        match scopes.len().saturating_sub(MOST) {
            0 if names.is_empty() => "it has none".into(),
            0 => names,
            more => format!("{names} and {more} more"),
        }
    }

    /// Converts a time window to the numbers in a VCD. It must not end after the simulation: the rest would count
    /// as time without any activity.
    pub(super) fn window(&self, [start, end]: [f64; 2]) -> Result<Window> {
        let unit = self.unit_ns.ok_or_else(|| {
            CoreError::Config("the activity file does not tell its time scale".into())
        })?;
        let [first, mut last] = [start, end].map(|ns| (ns / unit).round() as u64);
        if let Some(end) = self.end {
            if first >= end {
                return Err(CoreError::Config(format!(
                    "the time window starts at {start} ns, but the activity file ends at {} ns",
                    in_ns(end, unit)
                )));
            }
            last = last.min(end);
        }
        if first >= last {
            return Err(CoreError::Config(format!(
                "the time window is shorter than the time scale of the activity file, which is {unit} ns"
            )));
        }
        Ok(Window {
            ticks: [first, last],
            ns: [first, last].map(|time| in_ns(time, unit)),
        })
    }
}

/// Words that are separated by spaces, in files that may be larger than the memory. Words of SAIF also end at
/// brackets, which are words themselves, and have quotes around them.
struct Words<R> {
    input: R,
}

impl<R: BufRead> Words<R> {
    fn new(input: R) -> Self {
        Self { input }
    }

    fn peek(&mut self) -> Result<Option<u8>> {
        Ok(self.input.fill_buf()?.first().copied())
    }

    fn skip_spaces(&mut self) -> Result<()> {
        while self.peek()?.is_some_and(|c| c.is_ascii_whitespace()) {
            self.input.consume(1);
        }
        Ok(())
    }

    fn next(&mut self, is_end: impl Fn(u8) -> bool) -> Result<Option<String>> {
        self.skip_spaces()?;
        let mut word = Vec::new();
        while let Some(c) = self.peek()? {
            if is_end(c) {
                break;
            }
            // Nothing has such long names, but other files may have no spaces at all.
            if word.len() < MAX_WORD {
                word.push(c);
            }
            self.input.consume(1);
        }
        Ok((!word.is_empty()).then(|| String::from_utf8_lossy(&word).into_owned()))
    }

    fn vcd(&mut self) -> Result<Option<String>> {
        self.next(|c| c.is_ascii_whitespace())
    }

    fn saif(&mut self) -> Result<Option<String>> {
        loop {
            let word = self.saif_word()?;
            // Verilator starts with a comment.
            if !word.as_ref().is_some_and(|word| word.starts_with("//")) {
                return Ok(word);
            }
            while self.peek()?.is_some_and(|c| c != b'\n') {
                self.input.consume(1);
            }
        }
    }

    fn saif_word(&mut self) -> Result<Option<String>> {
        self.skip_spaces()?;
        match self.peek()? {
            Some(c @ (b'(' | b')')) => {
                self.input.consume(1);
                Ok(Some(char::from(c).into()))
            }
            Some(b'"') => {
                self.input.consume(1);
                let word = self.next(|c| c == b'"')?;
                self.input.consume(1);
                Ok(Some(word.unwrap_or_default()))
            }
            _ => {
                let mut word = String::new();
                loop {
                    let end = |c: u8| c.is_ascii_whitespace() || b"()\\".contains(&c);
                    let part = match self.peek()? {
                        Some(c) if !end(c) => self.next(end)?,
                        // Brackets of a bus: `count\[3\]`
                        Some(b'\\') => {
                            self.input.consume(1);
                            let next = self.peek()?;
                            self.input.consume(usize::from(next.is_some()));
                            next.map(|c| char::from(c).into())
                        }
                        _ => None,
                    };
                    let Some(part) = part else { break };
                    word += &part;
                }
                Ok((!word.is_empty()).then_some(word))
            }
        }
    }
}

/// The scopes that are open, and the ports that each one has already.
struct Stack<'a> {
    ports: &'a HashSet<&'a str>,
    open: Vec<Open>,
    scopes: Vec<Scope>,
}

struct Open {
    /// None if it is no instance, such as a function.
    scope: Option<usize>,
    path: String,
    seen: HashSet<String>,
}

impl<'a> Stack<'a> {
    fn new(ports: &'a HashSet<&'a str>) -> Self {
        Self {
            ports,
            open: vec![],
            scopes: vec![],
        }
    }

    fn enter(&mut self, name: &str, module: Option<String>, is_instance: bool) {
        let path = match self.open.last() {
            Some(outer) => format!("{}/{name}", outer.path),
            None => name.into(),
        };
        let scope = is_instance.then_some(self.scopes.len());
        self.open.push(Open {
            scope,
            path: path.clone(),
            seen: HashSet::new(),
        });
        if is_instance {
            self.scopes.push(Scope {
                path,
                depth: self.open.len(),
                module,
                ports: 0,
            });
        }
    }

    fn leave(&mut self) {
        self.open.pop();
    }

    /// A signal of the innermost scope, or a bit of one.
    fn signal(&mut self, name: &str) {
        let name = name.trim_start_matches('\\');
        let name = name.split('[').next().unwrap_or(name);
        if let Some(open) = self.open.last_mut()
            && let Some(scope) = open.scope
            && self.ports.contains(name)
            && open.seen.insert(name.into())
        {
            self.scopes[scope].ports += 1;
        }
    }
}

/// Reads the part of a VCD before the first change.
fn vcd(words: &mut Words<impl BufRead>, ports: &HashSet<&str>) -> Result<Activity> {
    let invalid = || CoreError::Config("the activity file is not a VCD file".into());
    let mut stack = Stack::new(ports);
    let mut unit_ns = None;
    loop {
        let keyword = words.vcd()?.ok_or_else(invalid)?;
        if !keyword.starts_with('$') {
            return Err(invalid());
        }
        let mut arguments = Vec::new();
        loop {
            match words.vcd()?.ok_or_else(invalid)? {
                word if word == "$end" => break,
                // A comment may be long.
                word if arguments.len() < 8 => arguments.push(word),
                _ => {}
            }
        }
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        match (keyword.as_str(), &arguments[..]) {
            ("$timescale", scale) => unit_ns = time_unit_ns(&scale.concat()),
            ("$scope", [kind, name, ..]) => stack.enter(name, None, *kind == "module"),
            ("$upscope", _) => stack.leave(),
            ("$var", [_, _, _, name, ..]) => stack.signal(name),
            ("$enddefinitions", _) => break,
            _ => {}
        }
    }
    Ok(Activity {
        scopes: stack.scopes,
        unit_ns,
        ..Activity::default()
    })
}

/// `1ps`, `10ns`
fn time_unit_ns(scale: &str) -> Option<f64> {
    let digits = scale.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = scale.split_at(digits);
    let unit = match unit {
        "s" => 1e9,
        "ms" => 1e6,
        "us" => 1e3,
        "ns" => 1.0,
        "ps" => 1e-3,
        "fs" => 1e-6,
        _ => return None,
    };
    let number: f64 = number.parse().ok()?;
    Some(number * unit).filter(|unit| *unit > 0.0)
}

/// A number of a VCD as a time. 3 times 0.1 would not be 0.3, but 3 divided by 10 is.
fn in_ns(time: u64, unit_ns: f64) -> f64 {
    match unit_ns < 1.0 {
        true => time as f64 / (1.0 / unit_ns).round(),
        false => time as f64 * unit_ns,
    }
}

/// The last `#123` of a VCD.
fn last_time(path: &Path) -> Result<Option<u64>> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(END_BYTES)))?;
    let mut end = Vec::new();
    file.read_to_end(&mut end)?;
    let mut lines = end.split(|c| *c == b'\n').rev();
    Ok(lines.find_map(|line| {
        let line = std::str::from_utf8(line).ok()?;
        line.trim().strip_prefix('#')?.parse().ok()
    }))
}

/// What is between two brackets of a SAIF file.
#[derive(Default)]
struct Group {
    keyword: Option<String>,
    /// Of an instance: its name, which may follow after the one of its module.
    names: Vec<String>,
    is_entered: bool,
}

impl Group {
    fn is(&self, keyword: &str) -> bool {
        self.keyword.as_deref() == Some(keyword)
    }
}

/// Reads a whole SAIF file:
/// `(SAIFILE … (INSTANCE tb (NET (clk (T0 5) …) …) (INSTANCE "counter" dut …)))`
fn saif(words: &mut Words<impl BufRead>, ports: &HashSet<&str>) -> Result<Activity> {
    let mut stack = Stack::new(ports);
    let mut open: Vec<Group> = Vec::new();
    let mut is_saif = false;
    while let Some(word) = words.saif()? {
        if word == "(" || word == ")" {
            // Now all names of an instance are known.
            if let Some(group) = open.last_mut()
                && group.is("INSTANCE")
                && !group.is_entered
            {
                let name = group.names.pop().unwrap_or_default();
                stack.enter(&name, group.names.pop(), true);
                group.is_entered = true;
            }
            if word == "(" {
                open.push(Group::default());
            } else if open.pop().is_some_and(|group| group.is("INSTANCE")) {
                stack.leave();
            }
            continue;
        }
        let is_signal = match &open[..] {
            [.., outer, _] => outer.is("NET") || outer.is("PORT"),
            _ => false,
        };
        match open.last_mut() {
            Some(group) if group.keyword.is_none() => {
                if is_signal {
                    stack.signal(&word);
                }
                is_saif |= word == "SAIFILE";
                group.keyword = Some(word);
            }
            Some(group) if group.is("INSTANCE") => group.names.push(word),
            _ => {}
        }
        if !is_saif {
            break;
        }
    }
    if !is_saif {
        return Err(CoreError::Config(
            "the activity file is not a SAIF file".into(),
        ));
    }
    Ok(Activity {
        scopes: stack.scopes,
        ..Activity::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VCD: &str = "$date today $end\n$version Icarus $end\n$timescale\n\t10ps\n$end\n\
        $scope module tb $end\n$var wire 1 ! clk $end\n$var reg 8 # a [7:0] $end\n\
        $var wire 4 % sum [3:0] $end\n\
        $scope module u_dut $end\n$var wire 1 ! clk $end\n$var wire 1 # a[0] $end\n\
        $var wire 1 $ a[1] $end\n$var wire 4 % sum [3:0] $end\n\
        $scope module u_add $end\n$var wire 1 ! clk $end\n$upscope $end\n$upscope $end\n\
        $scope task check $end\n$var reg 8 & a [7:0] $end\n$upscope $end\n\
        $upscope $end\n$enddefinitions $end\n#0\n$dumpvars\n0!\n$end\n#500\n1!\n#2000\n0!\n";
    const SAIF: &str = "//\n// Generated by (a tool)\n(SAIFILE\n(DIVIDER / )\n(SAIFVERSION \"2.0\")\n(TIMESCALE 1 ps)\n(DURATION 2000)\n\
        (INSTANCE tb\n (NET\n  (clk (T0 5) (T1 5) (TC 4))\n )\n\
        (INSTANCE \"adder\" u1\n (PORT\n (clk (T0 5)) (a\\[0\\] (T0 5)) (a\\[1\\] (T0 5)) (sum (T0 1)))\n\
        (INSTANCE u2 (NET (x (T0 5)))))))\n";

    fn read(text: &str, format: ActivityFormat, ports: &[&str]) -> Result<Activity> {
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("openhighway-activity-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, text).unwrap();
        let ports: Vec<String> = ports.iter().map(|port| port.to_string()).collect();
        let activity = Activity::read(&path, format, &ports);
        std::fs::remove_file(path).unwrap();
        activity
    }

    fn scopes(activity: &Activity) -> Vec<(&str, usize)> {
        let scopes = activity.scopes.iter();
        scopes.map(|s| (s.path.as_str(), s.ports)).collect()
    }

    #[test]
    fn a_vcd_tells_its_scopes_and_times() {
        let activity = read(VCD, ActivityFormat::Vcd, &["clk", "a", "sum"]).unwrap();
        let expected = [("tb", 3), ("tb/u_dut", 3), ("tb/u_dut/u_add", 1)];
        assert_eq!(scopes(&activity), expected);
        assert_eq!(activity.unit_ns, Some(0.01));
        assert_eq!(activity.end, Some(2000));
        assert_eq!(activity.examples(), "tb, tb/u_dut, tb/u_dut/u_add");

        for (window, ticks, ns) in [
            ([5.0, 10.0], [500, 1000], [5.0, 10.0]),
            // Longer than the simulation
            ([5.0, 1e6], [500, 2000], [5.0, 20.0]),
            // More exact than the file
            ([0.0304, 0.0749], [3, 7], [0.03, 0.07]),
        ] {
            assert_eq!(activity.window(window).unwrap(), Window { ticks, ns });
        }
        for (window, message) in [
            ([20.0, 30.0], "ends at 20 ns"),
            ([5.0, 5.001], "shorter than the time scale"),
        ] {
            let error = activity.window(window).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn a_saif_tells_its_scopes_and_modules() {
        let activity = read(SAIF, ActivityFormat::Saif, &["clk", "a", "sum"]).unwrap();
        assert_eq!(
            scopes(&activity),
            [("tb", 1), ("tb/u1", 3), ("tb/u1/u2", 0)]
        );
        // Neither its name nor its ports would be needed.
        let found = activity.find("adder").unwrap();
        assert_eq!((found.path.as_str(), found.warning), ("tb/u1", None));
    }

    #[test]
    fn other_files_are_refused() {
        for (text, format) in [
            ("", ActivityFormat::Vcd),
            ("(SAIFILE)", ActivityFormat::Vcd),
            ("$date $end $scope module tb $end", ActivityFormat::Vcd),
            ("", ActivityFormat::Saif),
            (VCD, ActivityFormat::Saif),
            ("(VERSION 1)", ActivityFormat::Saif),
        ] {
            let error = read(text, format, &[]).unwrap_err().to_string();
            assert!(error.contains("is not a "), "{text}: {error}");
        }
    }

    #[test]
    fn the_design_is_found_by_its_name_or_its_ports() {
        let find = |text: &str, top: &str, ports: &[&str]| {
            let found = read(text, ActivityFormat::Vcd, ports).unwrap().find(top);
            let found = found.unwrap();
            (found.path, found.warning.is_some())
        };
        let vcd = |scopes: &str| {
            let mut text = String::new();
            for word in scopes.split(' ') {
                text += &match word {
                    "<" => "$upscope $end\n".into(),
                    word => match word.strip_prefix('.') {
                        Some(signal) => format!("$var wire 1 ! {signal} $end\n"),
                        None => format!("$scope module {word} $end\n"),
                    },
                };
            }
            text + "$enddefinitions $end\n"
        };
        // The testbench has signals with the same names.
        assert_eq!(
            find(VCD, "counter", &["clk", "a", "sum"]),
            ("tb/u_dut".into(), false)
        );
        // The names of the ports are not known.
        assert_eq!(find(VCD, "counter", &[]), ("tb/u_dut".into(), true));
        let by_name = vcd("tb .a .b other .a .b < counter .a < <");
        assert_eq!(
            find(&by_name, "counter", &["a", "b"]),
            ("tb/counter".into(), false)
        );
        // Verilator and cocotb have the design at the top.
        let at_top = vcd("TOP .a counter .a .b core .a .b < < <");
        assert_eq!(
            find(&at_top, "counter", &["a", "b"]),
            ("TOP/counter".into(), false)
        );
        let only = vcd("counter .a .b sub .a < <");
        assert_eq!(
            find(&only, "counter", &["a", "b"]),
            ("counter".into(), false)
        );
        // Only the signals of the testbench were recorded.
        let testbench = vcd("tb .a .b <");
        assert_eq!(
            find(&testbench, "counter", &["a", "b"]),
            ("tb".into(), false)
        );
        let two = vcd("tb x .a .b < y .a .b < <");
        assert_eq!(find(&two, "counter", &["a", "b"]), ("tb/x".into(), true));
        let none = vcd("tb x .p < y .a < <");
        assert_eq!(
            find(&none, "counter", &["a", "b", "c", "d"]),
            ("tb/y".into(), true)
        );
        let empty = read("$enddefinitions $end", ActivityFormat::Vcd, &[]).unwrap();
        assert_eq!(empty.find("counter"), None);
    }

    #[test]
    fn a_given_scope_may_have_dots() {
        let activity = read(VCD, ActivityFormat::Vcd, &[]).unwrap();
        assert_eq!(activity.given(" tb.u_dut "), "tb/u_dut");
        assert_eq!(activity.given("/tb/u_dut/"), "tb/u_dut");
        assert_eq!(activity.given("tb.other"), "tb.other");
    }

    #[test]
    fn time_scales_have_units() {
        for (text, unit) in [("1ps", 1e-3), ("100fs", 1e-4), ("10ns", 10.0), ("1us", 1e3)] {
            let found = time_unit_ns(text).unwrap();
            assert!((found / unit - 1.0).abs() < 1e-9, "{text}: {found}");
        }
        for text in ["", "ns", "0ns", "1x"] {
            assert_eq!(time_unit_ns(text), None, "{text}");
        }
    }
}

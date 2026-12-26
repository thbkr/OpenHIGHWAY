//! Reads and edits SPICE netlists, as far as it takes to compare and replace subcircuits.

use openhighway_core::ProjectManifest;
use std::ops::Range;

/// Longest line that is written. Netgen and older simulators cannot read much longer ones.
const LINE_WIDTH: usize = 100;

/// Name of the analog circuit that the project sets apart from the top module of its RTL.
pub fn top_cell(project: &ProjectManifest) -> Option<&str> {
    let name = project.analog_setup.as_ref()?.top_cell.as_deref()?.trim();
    Some(name).filter(|name| !name.is_empty())
}

/// Name of the analog circuit of a project.
pub fn analog_top(project: &ProjectManifest) -> &str {
    top_cell(project).unwrap_or(project.top_module.trim())
}

/// A statement with its continuation lines, without comments.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub text: String,
    /// Where it is in the netlist.
    pub lines: Range<usize>,
}

impl Statement {
    /// Its words, of which `W = 1u` is one. The first one is in lower case.
    fn words(&self) -> (String, Vec<String>) {
        let parts: Vec<&str> = self.text.split('=').map(str::trim).collect();
        let text = parts.join("=");
        let mut words = text.split_whitespace();
        let first = words.next().unwrap_or_default().to_ascii_lowercase();
        (first, words.map(String::from).collect())
    }

    /// Name of the subcircuit that it is an instance of, in lower case.
    pub fn instance_of(&self) -> Option<String> {
        let (card, words) = self.words();
        let nodes = words.iter().take_while(|word| !is_parameter(word));
        let name = nodes.last().filter(|_| card.starts_with('x'))?;
        Some(name.to_ascii_lowercase())
    }
}

/// Joins `+` continuation lines, and drops comments and empty lines.
pub fn statements(netlist: &str) -> Vec<Statement> {
    let mut statements: Vec<Statement> = Vec::new();
    for (number, line) in netlist.lines().enumerate() {
        let code = line.split(" $ ").next().unwrap_or_default();
        let code = code.split(';').next().unwrap_or_default().trim();
        if code.is_empty() || code.starts_with('*') {
            continue;
        }
        match (code.strip_prefix('+'), statements.last_mut()) {
            (Some(more), Some(last)) => {
                last.text.push(' ');
                last.text.push_str(more.trim());
                last.lines.end = number + 1;
            }
            (Some(_), None) => {}
            (None, _) => statements.push(Statement {
                text: code.into(),
                lines: number..number + 1,
            }),
        }
    }
    statements
}

fn is_parameter(word: &str) -> bool {
    word.contains('=') || word.eq_ignore_ascii_case("params:")
}

/// A subcircuit that is not inside of another one.
#[derive(Debug, Clone, PartialEq)]
pub struct Subcircuit {
    pub name: String,
    pub ports: Vec<String>,
    /// With their default values, such as `w=1u`.
    pub parameters: Vec<String>,
    /// Names of the subcircuits that it has instances of, in lower case. Not those that are defined
    /// inside of it.
    pub uses: Vec<String>,
    /// Lines of the `.subckt` statement.
    pub header: Range<usize>,
    /// All lines, from `.subckt` to `.ends`.
    pub lines: Range<usize>,
}

/// The subcircuits of a netlist, without those of files that it includes.
pub fn subcircuits(netlist: &str) -> Vec<Subcircuit> {
    let mut found: Vec<Subcircuit> = Vec::new();
    let mut depth = 0u32;
    let mut inner: Vec<String> = Vec::new();
    let mut in_control = false;
    for statement in statements(netlist) {
        let (card, words) = statement.words();
        match card.as_str() {
            ".control" => in_control = true,
            ".endc" => in_control = false,
            _ if in_control => {}
            ".subckt" if words.is_empty() => {}
            ".subckt" => {
                depth += 1;
                if depth > 1 {
                    inner.push(words[0].to_ascii_lowercase());
                    continue;
                }
                let ports = words[1..].iter().take_while(|word| !is_parameter(word));
                let ports: Vec<String> = ports.cloned().collect();
                found.push(Subcircuit {
                    name: words[0].clone(),
                    parameters: words[1 + ports.len()..].to_vec(),
                    ports,
                    uses: vec![],
                    header: statement.lines.clone(),
                    lines: statement.lines,
                });
            }
            ".ends" if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && let Some(subcircuit) = found.last_mut()
                {
                    subcircuit.lines.end = statement.lines.end;
                    subcircuit.uses.retain(|name| !inner.contains(name));
                    inner.clear();
                }
            }
            _ if depth > 0 => {
                if let (Some(name), Some(subcircuit)) = (statement.instance_of(), found.last_mut())
                    && !subcircuit.uses.contains(&name)
                {
                    subcircuit.uses.push(name);
                }
            }
            _ => {}
        }
    }
    // The last one has no end.
    if depth > 0
        && let Some(subcircuit) = found.last_mut()
    {
        subcircuit.lines.end = netlist.lines().count();
    }
    found
}

/// Files that a statement includes: `.include "devices.spice"`. Not libraries of models, which have
/// sections.
pub fn included_file(statement: &str) -> Option<&str> {
    let (card, file) = statement.split_once(char::is_whitespace)?;
    let is_include = [".include", ".inc"]
        .iter()
        .any(|name| card.eq_ignore_ascii_case(name));
    let file = file.trim().trim_matches(['"', '\'']);
    (is_include && !file.is_empty()).then_some(file)
}

/// Path of an included file, relative to the same directory as that of the file with the statement.
/// `..` is only left in front, if it leads out of that directory.
pub fn resolve_include(from: &str, file: &str) -> String {
    if file.starts_with('/') {
        return file.into();
    }
    let (dir, _) = from.rsplit_once('/').unwrap_or_default();
    let mut parts: Vec<&str> = Vec::new();
    for part in dir.split('/').chain(file.split('/')) {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => _ = parts.pop(),
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// Whether a file is one of those with the models of a PDK, or a copy of one that was reduced to a single
/// corner, such as `sky130.lib.spice.tt.red`. PDKs do not come with these copies.
pub fn is_model_file<S: AsRef<str>>(path: &str, models: &[S]) -> bool {
    let name = full_library(path.rsplit('/').next().unwrap_or(path));
    models
        .iter()
        .any(|model| model.as_ref().eq_ignore_ascii_case(name))
}

/// The library that a reduced copy was made from: `sky130.lib.spice` for `sky130.lib.spice.tt.red`
fn full_library(file: &str) -> &str {
    let library = file.strip_suffix(".red").and_then(|f| f.rsplit_once('.'));
    library.map_or(file, |(library, _)| library)
}

/// Variables that the settings of Xschem define for PDKs, and what they stand for behind the name of a
/// link to the PDK. Next to it, there is another link `<link>-models` to the models of sky130, which are
/// not in the same directory in all versions of the PDK.
const PDK_VARIABLES: [(&str, &str); 4] = [
    ("SKYWATER_MODELS", "-models"),
    ("SKYWATER_STDCELLS", "/libs.ref/sky130_fd_sc_hd/spice"),
    ("180MCU_MODELS", "/libs.tech/ngspice"),
    ("SG13G2_MODELS", "/libs.tech/ngspice/models"),
];

/// Path of a file that an exported netlist names with a variable of Xschem, which ngspice does not know:
/// `$::SKYWATER_MODELS/sky130.lib.spice`. `link` is the path of the link to the PDK.
pub fn pdk_file(file: &str, link: &str) -> Option<String> {
    let (variable, rest) = file.strip_prefix("$::")?.split_once('/')?;
    let (_, place) = PDK_VARIABLES.iter().find(|(name, _)| *name == variable)?;
    Some(format!("{link}{place}/{}", full_library(rest)))
}

/// A `.subckt` statement in lines of a reasonable length.
pub fn subcircuit_header(name: &str, ports: &[String], parameters: &[String]) -> String {
    let mut text = String::from(".subckt");
    let mut width = text.len();
    for word in std::iter::once(name)
        .chain(ports.iter().map(String::as_str))
        .chain(parameters.iter().map(String::as_str))
    {
        if width + 1 + word.len() > LINE_WIDTH {
            text.push_str("\n+");
            width = 1;
        }
        text.push(' ');
        text.push_str(word);
        width += 1 + word.len();
    }
    text
}

/// How the ports of the same subcircuit in two netlists relate. SPICE ignores the case of names.
#[derive(Debug, Default, PartialEq)]
pub struct PortMatch {
    /// The ports in the order of the reference, with their own spelling. Empty if they differ.
    pub ordered: Vec<String>,
    /// Ports that only the reference has.
    pub missing: Vec<String>,
    /// Ports that the reference does not have.
    pub extra: Vec<String>,
}

impl PortMatch {
    pub fn of(reference: &[String], ports: &[String]) -> Self {
        let mut rest: Vec<Option<&String>> = ports.iter().map(Some).collect();
        let mut found = Self::default();
        for wanted in reference {
            let port = rest
                .iter_mut()
                .find(|port| port.is_some_and(|port| port.eq_ignore_ascii_case(wanted)));
            match port.and_then(Option::take) {
                Some(port) => found.ordered.push(port.clone()),
                None => found.missing.push(wanted.clone()),
            }
        }
        found.extra = rest.into_iter().flatten().cloned().collect();
        if !found.is_complete() {
            found.ordered.clear();
        }
        found
    }

    /// Whether both have the same ports, in any order.
    pub fn is_complete(&self) -> bool {
        self.missing.is_empty() && self.extra.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETLIST: &str = "\
* A netlist
.include 'models.spice'
.subckt stage in out
+ vdd vss w = 2u l=1u
* comment
X1 out in vss vss nch W = 'w * 2' L=1u
xload out vdd load ; the load
.subckt load a b
R1 a b 1k
.ends load
.ends

.SUBCKT Top A B PARAMS: x=1
Xa A B V S stage w=1u
.ends
.control
.subckt fake a
.endc
V1 a 0 1
";

    #[test]
    fn models_are_known_by_their_name() {
        let models = ["sky130.lib.spice"];
        for path in [
            "/pdk/combined/sky130.lib.spice",
            "$::SKYWATER_MODELS/sky130.lib.spice.tt.red",
            "SKY130.lib.spice",
        ] {
            assert!(is_model_file(path, &models), "{path}");
        }
        for path in [
            "my_sky130.lib.spice",
            "sky130.lib.spice.tt",
            "a.red",
            ".red",
            "",
        ] {
            assert!(!is_model_file(path, &models), "{path}");
        }
        let file = |path| pdk_file(path, "pdk");
        assert_eq!(
            file("$::180MCU_MODELS/sm141064.ngspice").unwrap(),
            "pdk/libs.tech/ngspice/sm141064.ngspice"
        );
        assert_eq!(
            file("$::SKYWATER_MODELS/sky130.lib.spice.ss.red").unwrap(),
            "pdk-models/sky130.lib.spice"
        );
        for path in [
            "$::OTHER/a.spice",
            "$::SKYWATER_MODELS",
            "a.spice",
            "/a/b.spice",
        ] {
            assert_eq!(file(path), None, "{path}");
        }
    }

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn finds_subcircuits_and_what_they_use() {
        let found = subcircuits(NETLIST);
        assert_eq!(found.len(), 2);
        let stage = &found[0];
        assert_eq!(stage.name, "stage");
        assert_eq!(stage.ports, words("in out vdd vss"));
        assert_eq!(stage.parameters, words("w=2u l=1u"));
        // `load` is its own.
        assert_eq!(stage.uses, ["nch"]);
        assert_eq!((stage.header.clone(), stage.lines.clone()), (2..4, 2..11));
        let top = &found[1];
        assert_eq!((top.name.as_str(), &top.ports), ("Top", &words("A B")));
        assert_eq!(top.parameters, words("PARAMS: x=1"));
        assert_eq!(top.uses, ["stage"]);
        assert_eq!(top.lines, 12..15);

        assert!(subcircuits("").is_empty());
        let open = subcircuits(".subckt a b\nR1 b 0 1");
        assert_eq!(open[0].lines, 0..2);
    }

    #[test]
    fn finds_included_files() {
        assert_eq!(included_file(".include 'a b.spice'"), Some("a b.spice"));
        assert_eq!(included_file(".INC \"x.spice\""), Some("x.spice"));
        for other in [".lib x tt", ".include", ".include ''", "R1 a b 1"] {
            assert_eq!(included_file(other), None, "{other}");
        }
        assert_eq!(resolve_include("a/b/c.spice", "../d.spice"), "a/d.spice");
        assert_eq!(resolve_include("c.spice", "./x/d.spice"), "x/d.spice");
        assert_eq!(resolve_include("a/c.spice", "../../d.spice"), "../d.spice");
        assert_eq!(resolve_include("a/c.spice", "/pdk/d.spice"), "/pdk/d.spice");
    }

    #[test]
    fn ports_match_in_any_order() {
        let found = PortMatch::of(&words("vdd vi vo vss"), &words("VO vss VDD vi"));
        assert!(found.is_complete());
        assert_eq!(found.ordered, words("VDD vi VO vss"));

        let found = PortMatch::of(&words("a b c"), &words("a c VSUBS"));
        assert!(!found.is_complete());
        assert!(found.ordered.is_empty());
        assert_eq!(found.missing, ["b"]);
        assert_eq!(found.extra, ["VSUBS"]);

        // A port that is there twice is not the same as one that is there once.
        let found = PortMatch::of(&words("a b"), &words("a a b"));
        assert_eq!(found.extra, ["a"]);
    }

    #[test]
    fn long_headers_are_wrapped() {
        let ports: Vec<String> = (0..60).map(|i| format!("port_{i}")).collect();
        let header = subcircuit_header("cell", &ports, &["w=1".into()]);
        assert!(header.lines().count() > 1);
        assert!(header.lines().all(|line| line.len() <= LINE_WIDTH));
        let read = subcircuits(&format!("{header}\n.ends\n"));
        assert_eq!(
            (&read[0].ports, &read[0].parameters[0]),
            (&ports, &"w=1".into())
        );
    }
}

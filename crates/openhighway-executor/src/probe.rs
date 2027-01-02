//! Asks `slang` for what matters about a design. Its whole syntax tree has every expression of every
//! instance, which can be gigabytes, so only a few symbols are written: parameters of the top module,
//! black boxes, and a small module that is bound to the top module and gets the sizes of its ports. What there is to ask
//! for, the text of the sources tells.

use openhighway_core::{RtlMacroInstance, RtlParameterInfo, RtlPortInfo};
use openhighway_rtl::{Outline, clock_names};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufReader, Read};

use crate::ast::{Design, plain_number};

const MODULE: &str = "openhighway_probe";
const INSTANCE: &str = "openhighway_probe_i";
/// A signal of the module. It comes after the answer for each black box, since nothing is written for
/// those that do not exist.
const MARK: &str = "openhighway_probe_mark";
/// More black boxes are not checked, since every question takes time.
const MAX_BOXES: usize = 4000;

/// The questions about a design.
pub(crate) struct Probe {
    top: String,
    outline: Outline,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Answer {
    Symbol(Symbol),
    /// Types are only named.
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Symbol {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    /// Not text for some kinds of symbols.
    value: Option<Value>,
    #[serde(default)]
    is_local: bool,
    #[serde(default)]
    is_port: bool,
    body: Option<Body>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Body {
    Members { members: Vec<Member> },
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct Member {
    #[serde(default)]
    name: String,
    value: Option<Value>,
}

impl Probe {
    /// `outline` is what the text of the design tells.
    pub(crate) fn new(top: &str, outline: Outline) -> Self {
        Self {
            top: top.into(),
            outline,
        }
    }

    /// Whether another outline leads to the same questions.
    pub(crate) fn is_for(&self, outline: &Outline) -> bool {
        let ports = |outline: &Outline| -> Vec<(String, String)> {
            let ports = outline.ports.iter();
            ports
                .map(|port| (port.name.clone(), port.direction.clone()))
                .collect()
        };
        let own = &self.outline;
        ports(own) == ports(outline)
            && own.interfaces == outline.interfaces
            && own.parameters == outline.parameters
            && own.instances.instances == outline.instances.instances
    }

    /// The black boxes that can be asked for. Blocks without a name have none in the compiler either.
    fn boxes(&self) -> impl Iterator<Item = &RtlMacroInstance> {
        let modules: HashSet<&String> = self.outline.modules.iter().collect();
        let instances = self.outline.instances.instances.iter();
        let is_plain = |name: &str| !name.contains("genblk") && !name.contains('$');
        instances
            .filter(move |i| !modules.contains(&i.module_name) && is_plain(&i.instance_name))
            .take(MAX_BOXES)
    }

    /// A source file for the compiler.
    pub(crate) fn code(&self) -> String {
        let (mut parameters, mut values) = (Vec::new(), Vec::new());
        for (i, port) in self.outline.ports.iter().enumerate() {
            let name = &port.name;
            parameters.push(format!("int W{i} = -1, int D{i} = -1"));
            values.push(format!(".W{i}($bits({name})), .D{i}($dimensions({name}))"));
        }
        let list = |items: Vec<String>| match items.is_empty() {
            true => String::new(),
            false => format!(" #(\n  {}\n)", items.join(",\n  ")),
        };
        format!(
            "module {MODULE}{};\n  wire {MARK};\nendmodule\nbind {} {MODULE}{} {INSTANCE} ();\n",
            list(parameters),
            self.top,
            list(values)
        )
    }

    /// A file with options for the compiler.
    pub(crate) fn options(&self) -> String {
        let top = &self.top;
        let parameters = self.outline.parameters.iter();
        let mut scopes: Vec<String> = parameters.map(|name| format!("{top}.{name}")).collect();
        scopes.push(format!("{top}.{INSTANCE}"));
        for instance in self.boxes() {
            scopes.push(format!("{top}.{}", instance.instance_name));
            scopes.push(format!("{top}.{INSTANCE}.{MARK}"));
        }
        let lines = scopes.iter();
        lines
            .map(|scope| format!("--ast-json-scope {scope}\n"))
            .collect()
    }

    /// Reads what the compiler wrote. None if it did not answer everything.
    pub(crate) fn read(&self, json: impl Read) -> serde_json::Result<Option<Design>> {
        // The symbols are only separated by commas.
        let json = b"[".chain(BufReader::new(json)).chain(&b"]"[..]);
        let answers: Vec<Answer> = serde_json::from_reader(json)?;
        let mut answers = answers.into_iter().map(|answer| match answer {
            Answer::Symbol(symbol) => Some(symbol),
            Answer::Other(_) => None,
        });

        let mut parameters = Vec::new();
        let sizes = loop {
            let Some(symbol) = answers.next() else {
                return Ok(None);
            };
            let Some(symbol) = symbol else { continue };
            if symbol.name == INSTANCE {
                break symbol.body;
            }
            if symbol.kind == "Parameter" && symbol.is_port && !symbol.is_local {
                parameters.push(RtlParameterInfo {
                    name: symbol.name,
                    default_value: text(symbol.value.as_ref()),
                });
            }
        };
        let Some(Body::Members { members: sizes }) = sizes else {
            return Ok(None);
        };
        let size = |name: String| {
            let member = sizes.iter().find(|member| member.name == name)?;
            text(member.value.as_ref()).parse::<u32>().ok()
        };
        let mut ports = Vec::new();
        let mut bits = Vec::new();
        for (i, port) in self.outline.ports.iter().enumerate() {
            let Some((width, dimensions)) = size(format!("W{i}")).zip(size(format!("D{i}"))) else {
                return Ok(None);
            };
            if port.direction == "input" && (width, dimensions) == (1, 0) {
                bits.push(port.name.as_str());
            }
            ports.push(RtlPortInfo {
                width,
                ..port.clone()
            });
        }
        let mut clocks = clock_names(bits.into_iter());
        clocks.retain(|clock| !self.outline.sampled.contains(clock));

        let mut missing: HashSet<&String> = HashSet::new();
        for instance in self.boxes() {
            let mut is_there = false;
            loop {
                match answers.next() {
                    None => return Ok(None),
                    Some(Some(symbol)) if symbol.name == MARK => break,
                    Some(_) => is_there = true,
                }
            }
            if !is_there {
                missing.insert(&instance.instance_name);
            }
        }
        let instances = self.outline.instances.instances.iter();
        let instances = instances.filter(|i| !missing.contains(&i.instance_name));
        let pins: u64 = ports.iter().map(|port| u64::from(port.width)).sum();
        Ok(Some(Design {
            top: self.top.clone(),
            pins: Some(u32::try_from(pins).unwrap_or(u32::MAX)),
            ports,
            parameters,
            modules: self.outline.modules.clone(),
            clocks,
            interfaces: self.outline.interfaces.clone(),
            instances: Some(instances.cloned().collect()),
        }))
    }
}

/// A value without the size of its number.
fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => plain_number(text),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

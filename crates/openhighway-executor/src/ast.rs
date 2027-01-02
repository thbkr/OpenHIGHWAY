//! Reads the syntax tree that `slang --ast-json --ast-json-detailed-types` writes. It has every
//! expression of the design, up to gigabytes, so that everything else is skipped. It is only needed if a
//! [`crate::probe`] does not work.

use openhighway_core::{RtlMacroInstance, RtlParameterInfo, RtlPortInfo};
use openhighway_rtl::clock_names;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufReader, Read};

/// What is of interest about a design.
#[derive(Debug)]
pub(crate) struct Design {
    pub(crate) top: String,
    /// None if the size of a port is unknown.
    pub(crate) pins: Option<u32>,
    /// Those with a size.
    pub(crate) ports: Vec<RtlPortInfo>,
    /// Those that can be set from outside, with their values.
    pub(crate) parameters: Vec<RtlParameterInfo>,
    /// All modules of the sources, also unused ones.
    pub(crate) modules: Vec<String>,
    pub(crate) clocks: Vec<String>,
    /// Ports that are interfaces.
    pub(crate) interfaces: Vec<String>,
    /// Those in the top module, and black boxes below it. None if they were not looked for.
    pub(crate) instances: Option<Vec<RtlMacroInstance>>,
}

#[derive(Deserialize)]
struct Tree {
    design: Root,
    #[serde(default)]
    definitions: Vec<Definition>,
}

#[derive(Deserialize)]
struct Root {
    #[serde(default)]
    members: Vec<Scope>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definition {
    name: String,
    #[serde(default)]
    definition_kind: String,
}

/// A file, a package, or something in it. The top module is an instance.
#[derive(Deserialize)]
struct Scope {
    #[serde(default)]
    name: String,
    #[serde(default)]
    members: Vec<Scope>,
    body: Option<Body>,
    #[serde(default)]
    kind: String,
    addr: Option<u64>,
    target: Option<Type>,
    #[serde(rename = "baseType")]
    base_type: Option<Type>,
}

/// What is in the top module. Everything below that is skipped.
#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    members: Vec<Member>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    addr: Option<u64>,
    target: Option<Type>,
    base_type: Option<Type>,
    r#type: Option<Type>,
    #[serde(default)]
    direction: String,
    /// Not text for some kinds of members.
    value: Option<Value>,
    #[serde(default)]
    is_local: bool,
    #[serde(default)]
    is_port: bool,
}

/// A type, or the address and the name of one that is declared elsewhere: `94547036102352 pkg::req_t`
#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Type {
    Declared(String),
    Inline(Box<InlineType>),
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InlineType {
    #[serde(default)]
    name: String,
    kind: String,
    /// Fields of structures.
    #[serde(default)]
    members: Vec<Field>,
    element_type: Option<Type>,
    /// `[7:0]`
    range: Option<String>,
    base_type: Option<Type>,
    target: Option<Type>,
}

#[derive(Clone, Deserialize)]
struct Field {
    r#type: Option<Type>,
}

/// Declared types by address, or by name.
type Types = HashMap<String, Type>;

/// Reads the design from JSON. None if the top module, which may have any name if it is not given, is not in it.
pub(crate) fn read(json: impl Read, top: Option<&str>) -> serde_json::Result<Option<Design>> {
    let tree: Tree = serde_json::from_reader(BufReader::with_capacity(1 << 20, json))?;
    let mut types = Types::new();
    let mut instance = None;
    for scope in tree.design.members {
        if scope.kind != "Instance" {
            declare(scope, &mut types);
        } else if instance.is_none() && top.is_none_or(|top| scope.name == top) {
            instance = scope.body.map(|body| (scope.name, body.members));
        }
    }
    let Some((top, members)) = instance else {
        return Ok(None);
    };
    for member in &members {
        let (target, base_type) = (&member.target, &member.base_type);
        add_type(&member.kind, member.addr, target, base_type, &mut types);
        // Ports refer to another address for these, but with the same name: `99 top.T`
        if let ("TypeParameter", Some(declared)) = (member.kind.as_str(), &member.r#type) {
            types.insert(format!("{top}.{}", member.name), declared.clone());
        }
    }
    let of_kind = |kind: &'static str| members.iter().filter(move |m| m.kind == kind);
    // `.name({a, b})` is a port that consists of several.
    let ports = || of_kind("Port").chain(of_kind("MultiPort"));
    let widths = ports().map(|port| Some((port, width(port.r#type.as_ref()?, &types, 0)?)));
    let widths: Vec<Option<(&Member, u64)>> = widths.collect();
    let pins: Option<u64> = widths.iter().map(|port| Some(port.as_ref()?.1)).sum();
    let known = widths.into_iter().flatten();
    let known = known.map(|(port, width)| RtlPortInfo {
        name: port.name.clone(),
        direction: match port.direction.as_str() {
            "In" => "input",
            "Out" => "output",
            _ => "inout",
        }
        .into(),
        width: u32::try_from(width).unwrap_or(u32::MAX),
    });
    let clocks = ports().filter(|port| {
        port.direction == "In" && port.r#type.as_ref().is_some_and(|t| is_bit(t, &types, 0))
    });
    let clocks = clock_names(clocks.map(|port| port.name.as_str()));
    let parameters = of_kind("Parameter").filter(|p| p.is_port && !p.is_local);
    let parameters = parameters.map(|parameter| RtlParameterInfo {
        name: parameter.name.clone(),
        default_value: match &parameter.value {
            Some(Value::String(text)) => plain_number(text),
            Some(other) => other.to_string(),
            None => String::new(),
        },
    });
    let interfaces = of_kind("InterfacePort").map(|port| port.name.clone());
    let modules = tree.definitions.into_iter();
    let modules = modules.filter(|definition| definition.definition_kind == "Module");
    Ok(Some(Design {
        pins: pins.map(|pins| u32::try_from(pins).unwrap_or(u32::MAX)),
        ports: known.collect(),
        parameters: parameters.collect(),
        modules: modules.map(|definition| definition.name).collect(),
        clocks,
        interfaces: interfaces.collect(),
        instances: None,
        top,
    }))
}

/// Remembers the types of a scope and everything in it.
fn declare(scope: Scope, types: &mut Types) {
    let (target, base_type) = (&scope.target, &scope.base_type);
    add_type(&scope.kind, scope.addr, target, base_type, types);
    for member in scope.members {
        declare(member, types);
    }
}

fn add_type(
    kind: &str,
    addr: Option<u64>,
    target: &Option<Type>,
    base_type: &Option<Type>,
    types: &mut Types,
) {
    let declared = match kind {
        "TypeAlias" => target,
        "EnumType" => base_type,
        _ => &None,
    };
    if let (Some(addr), Some(declared)) = (addr, declared) {
        types.insert(addr.to_string(), declared.clone());
    }
}

/// No type is that deep. Protects against types that refer to themselves.
const MAX_DEPTH: usize = 64;

fn declared_type<'a>(reference: &str, types: &'a Types) -> Option<&'a Type> {
    let (addr, name) = reference.split_once(' ').unwrap_or((reference, ""));
    types.get(addr).or_else(|| types.get(name))
}

/// Number of bits. None for what has no size, such as `string`, and for unknown types.
fn width(r#type: &Type, types: &Types, depth: usize) -> Option<u64> {
    if depth > MAX_DEPTH {
        return None;
    }
    let of = |inner: &Option<Type>| width(inner.as_ref()?, types, depth + 1);
    let inline = match r#type {
        Type::Declared(reference) => {
            return width(declared_type(reference, types)?, types, depth + 1);
        }
        Type::Inline(inline) => inline,
    };
    match inline.kind.as_str() {
        "ScalarType" => Some(1),
        "PredefinedIntegerType" => match inline.name.trim_end_matches(" unsigned") {
            "byte" => Some(8),
            "shortint" => Some(16),
            "int" | "integer" => Some(32),
            "longint" | "time" => Some(64),
            _ => None,
        },
        "PackedArrayType" | "FixedSizeUnpackedArrayType" => {
            of(&inline.element_type)?.checked_mul(size(inline.range.as_deref()?)?)
        }
        "PackedStructType" | "UnpackedStructType" => {
            let mut fields = inline.members.iter().map(|field| of(&field.r#type));
            fields.try_fold(0u64, |sum, width| sum.checked_add(width?))
        }
        "PackedUnionType" | "UnpackedUnionType" => {
            let mut fields = inline.members.iter().map(|field| of(&field.r#type));
            fields.try_fold(0u64, |largest, width| Some(largest.max(width?)))
        }
        "EnumType" => of(&inline.base_type),
        "TypeAlias" => of(&inline.target),
        _ => None,
    }
}

/// Whether it is a single bit, and not a vector of one.
fn is_bit(r#type: &Type, types: &Types, depth: usize) -> bool {
    let inner = match r#type {
        _ if depth > MAX_DEPTH => return false,
        Type::Declared(reference) => declared_type(reference, types),
        Type::Inline(inline) => match inline.kind.as_str() {
            "ScalarType" => return true,
            "TypeAlias" => inline.target.as_ref(),
            _ => None,
        },
    };
    inner.is_some_and(|inner| is_bit(inner, types, depth + 1))
}

/// Number of elements of `[7:0]`.
fn size(range: &str) -> Option<u64> {
    let range = range.strip_prefix('[')?.strip_suffix(']')?;
    let (left, right) = range.split_once(':')?;
    let (left, right): (i64, i64) = (left.trim().parse().ok()?, right.trim().parse().ok()?);
    left.abs_diff(right).checked_add(1)
}

/// `32'd8` as `8`. Other values stay as they are.
pub(crate) fn plain_number(text: &str) -> String {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let digits = rest.split_once('\'').and_then(|(_, rest)| {
        let digits = rest.strip_prefix('s').unwrap_or(rest).strip_prefix('d')?;
        let is_number = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit());
        is_number.then_some(digits)
    });
    digits.map_or_else(|| text.into(), |digits| format!("{sign}{digits}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by slang 12.2 for the module `dma` in `fixtures/slang.sv`.
    const AST: &str = include_str!("fixtures/slang_ast.json");

    #[test]
    fn resolves_the_types_of_ports() {
        let design = read(AST.as_bytes(), Some("dma")).unwrap().unwrap();
        assert_eq!(design.top, "dma");
        // See the comments in the source.
        assert_eq!(design.pins, Some(1 + 1 + 82 + 32 + 8 + 6 + 32 + 8 + 1 + 5));
        assert_eq!(design.clocks, ["clk_i", "spi_clk"]);
        assert_eq!(design.interfaces, ["bus"]);
        let parameters = design.parameters.iter();
        let parameters: Vec<_> = parameters
            .map(|p| (p.name.as_str(), p.default_value.as_str()))
            .collect();
        assert_eq!(parameters, [("CHANNELS", "2"), ("DEPTH", "64")]);
        assert_eq!(design.modules, ["dma", "fifo"]);
    }

    #[test]
    fn needs_the_top_module() {
        assert!(read(AST.as_bytes(), Some("other")).unwrap().is_none());
        assert!(read(AST.as_bytes(), None).unwrap().is_some());
        assert!(read("{\"design\": {}}".as_bytes(), None).unwrap().is_none());
        assert!(read(&AST.as_bytes()[..AST.len() / 2], None).is_err());
    }

    #[test]
    fn unknown_types_have_no_size() {
        let width = |json: &str| width(&serde_json::from_str(json).unwrap(), &Types::new(), 0);
        let bit = r#"{"kind": "ScalarType", "name": "logic"}"#;
        let array = |range: &str| {
            format!(r#"{{"kind": "PackedArrayType", "elementType": {bit}, "range": "{range}"}}"#)
        };
        assert_eq!(width(bit), Some(1));
        assert_eq!(width(&array("[-1:-4]")), Some(4));
        assert_eq!(width(&array("[$]")), None);
        assert_eq!(width(r#"{"kind": "ErrorType", "name": "<error>"}"#), None);
        assert_eq!(width(r#""12 missing_t""#), None);
    }

    #[test]
    fn numbers_are_shown_without_their_size() {
        for (text, shown) in [
            ("32'd32", "32"),
            ("8'sd5", "5"),
            ("-8'sd5", "-5"),
            ("4'b1010", "4'b1010"),
            ("7", "7"),
            ("\"a'd1b\"", "\"a'd1b\""),
        ] {
            assert_eq!(plain_number(text), shown);
        }
    }
}

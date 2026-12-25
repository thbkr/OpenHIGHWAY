//! Where the parts of a signal are among its bits.

use super::graph::Bits;
use crate::expr::Scope;
use crate::lexer::{after_group, is_identifier, split};
use crate::source::{inside, name_of};

/// The type of a signal.
#[derive(Debug, Clone, Default)]
pub(super) struct Shape<'a> {
    /// First and last index, the outermost dimension first.
    dimensions: Vec<Option<[i64; 2]>>,
    /// Those after the name are the elements of a memory.
    pub(super) is_array: bool,
    element: Element<'a>,
}

#[derive(Debug, Clone, Default)]
enum Element<'a> {
    #[default]
    Bit,
    Unknown,
    Struct {
        width: Option<u32>,
        members: Vec<Member<'a>>,
    },
}

#[derive(Debug, Clone)]
struct Member<'a> {
    name: &'a str,
    /// From the right.
    start: Option<u32>,
    shape: Shape<'a>,
}

/// References of types to each other.
const MAX_DEPTH: u32 = 20;

impl<'a> Shape<'a> {
    pub(super) fn new(scope: &Scope<'_, 'a>, data_type: &[&'a str], unpacked: &[&'a str]) -> Self {
        let mut shape = Self::of_type(scope, data_type, 0);
        let dimensions = dimensions(scope, unpacked);
        shape.is_array |= !dimensions.is_empty();
        shape.dimensions.splice(0..0, dimensions);
        shape
    }

    fn of_type(scope: &Scope<'_, 'a>, tokens: &[&'a str], depth: u32) -> Self {
        const MODIFIERS: [&str; 15] = [
            "var",
            "wire",
            "tri",
            "tri0",
            "tri1",
            "wand",
            "wor",
            "uwire",
            "signed",
            "unsigned",
            "const",
            "packed",
            "automatic",
            "static",
            "tagged",
        ];
        let skipped = tokens.iter().take_while(|t| MODIFIERS.contains(t)).count();
        let tokens = &tokens[skipped..];
        let integer = |size: i64, rest: &[&'a str]| {
            let mut shape = Self::default();
            shape.dimensions = dimensions(scope, rest);
            shape.dimensions.push(Some([size - 1, 0]));
            shape
        };
        match tokens {
            _ if depth > MAX_DEPTH => Self::unknown(),
            [] | ["[", ..] => Self {
                dimensions: dimensions(scope, tokens),
                ..Self::default()
            },
            ["logic" | "reg" | "bit", rest @ ..] => Self {
                dimensions: dimensions(scope, rest),
                ..Self::default()
            },
            ["byte", rest @ ..] => integer(8, rest),
            ["shortint", rest @ ..] => integer(16, rest),
            ["int" | "integer", rest @ ..] => integer(32, rest),
            ["longint" | "time", rest @ ..] => integer(64, rest),
            ["enum", rest @ ..] => {
                let list = rest.iter().position(|t| *t == "{").unwrap_or(rest.len());
                let base = if list == 0 {
                    &["int"][..]
                } else {
                    &rest[..list]
                };
                let mut shape = Self::of_type(scope, base, depth + 1);
                let after = rest.get(list..).map_or(0, |group| after_group(group, 0)) + list;
                let outer = dimensions(scope, rest.get(after..).unwrap_or_default());
                shape.dimensions.splice(0..0, outer);
                shape
            }
            ["struct", rest @ ..] => Self::of_struct(scope, rest, depth),
            [package, "::", name, rest @ ..] => {
                Self::of_name(scope, Some(package), name, rest, depth)
            }
            [name, rest @ ..] if is_identifier(name) => {
                Self::of_name(scope, None, name, rest, depth)
            }
            _ => Self::unknown(),
        }
    }

    fn unknown() -> Self {
        Self {
            element: Element::Unknown,
            ..Self::default()
        }
    }

    fn of_name(
        scope: &Scope<'_, 'a>,
        package: Option<&str>,
        name: &str,
        rest: &[&'a str],
        depth: u32,
    ) -> Self {
        let Some(tokens) = scope.named_type(package, name) else {
            return Self::unknown();
        };
        let mut shape = Self::of_type(scope, tokens, depth + 1);
        shape.dimensions.splice(0..0, dimensions(scope, rest));
        shape
    }

    /// `packed { logic a; logic [7:0] b; } [3:0]`
    fn of_struct(scope: &Scope<'_, 'a>, tokens: &[&'a str], depth: u32) -> Self {
        let Some(open) = tokens.iter().position(|t| *t == "{") else {
            return Self::unknown();
        };
        let end = after_group(tokens, open);
        let mut members: Vec<Member> = Vec::new();
        for line in split(inside(&tokens[open..end]), ";") {
            let names = split(line, ",");
            let Some((_, at)) = names.first().and_then(|first| name_of(first)) else {
                continue;
            };
            let data_type = &line[..at];
            for (i, declared) in names.into_iter().enumerate() {
                let declared = if i == 0 { &declared[at..] } else { declared };
                let Some((name, unpacked)) = declared.split_first() else {
                    continue;
                };
                let mut shape = Self::of_type(scope, data_type, depth + 1);
                shape.dimensions.splice(0..0, dimensions(scope, unpacked));
                members.push(Member {
                    name,
                    start: None,
                    shape,
                });
            }
        }
        // The last one is on the right.
        let mut width = Some(0u32);
        for member in members.iter_mut().rev() {
            member.start = width;
            let size = member.shape.width();
            width = width.and_then(|width| width.checked_add(size?));
        }
        Self {
            dimensions: dimensions(scope, &tokens[end..]),
            is_array: false,
            element: Element::Struct { width, members },
        }
    }

    pub(super) fn width(&self) -> Option<u32> {
        let mut width = match &self.element {
            Element::Bit => 1,
            Element::Unknown => return None,
            Element::Struct { width, .. } => (*width)?,
        };
        for dimension in &self.dimensions {
            width = width.checked_mul(size((*dimension)?)?)?;
        }
        Some(width)
    }

    /// Takes away the outermost dimension. Gives its first and last index.
    fn outermost(&mut self) -> Option<[i64; 2]> {
        match self.dimensions.is_empty() {
            true => None,
            false => {
                self.is_array = false;
                self.dimensions.remove(0)
            }
        }
    }

    /// `[index]` or a range such as `[7:0]` and `[i +: 8]`. Gives the bits, or None if the place
    /// depends on something that is not constant.
    pub(super) fn select(&mut self, scope: &Scope<'_, 'a>, index: &[&str]) -> Option<Bits> {
        let range = self.outermost();
        let element = self.width();
        // Ranges keep the dimension.
        let parts = split(index, ":");
        let is_part = parts.len() == 2;
        if let [low_or_high, length] = parts[..] {
            let up = low_or_high.strip_suffix(&["+"]);
            let down = low_or_high.strip_suffix(&["-"]);
            let limits = match (up.or(down), scope.evaluate(length)) {
                (Some(start), Some(length)) => {
                    let limits = scope.evaluate(start).map(|start| match up.is_some() {
                        true => [start + length - 1, start],
                        false => [start, start - length + 1],
                    });
                    self.dimensions.insert(0, Some([length - 1, 0]));
                    limits
                }
                (None, Some(low)) => {
                    let high = scope.evaluate(low_or_high);
                    self.dimensions.insert(0, high.map(|high| [high, low]));
                    high.map(|high| [high, low])
                }
                _ => {
                    self.dimensions.insert(0, None);
                    None
                }
            };
            let ([first, last], range) = (limits?, range?);
            let ends = [place(range, first)?, place(range, last)?];
            let start = ends[0].min(ends[1]).checked_mul(element?)?;
            return Some(Bits::new(
                start,
                size([first, last])?.checked_mul(element?)?,
            ));
        }
        debug_assert!(!is_part);
        let start = place(range?, scope.evaluate(index)?)?;
        Some(Bits::new(start.checked_mul(element?)?, element?))
    }

    /// `.name`. Gives its bits if they are known. None if there is no such member.
    pub(super) fn member(&mut self, name: &str) -> Option<Option<Bits>> {
        let Element::Struct { members, .. } = &self.element else {
            return None;
        };
        let member = members.iter().find(|member| member.name == name)?;
        let start = member.start;
        *self = member.shape.clone();
        let bits = start.zip(self.width());
        Some(bits.map(|(start, width)| Bits::new(start, width)))
    }
}

fn size([first, last]: [i64; 2]) -> Option<u32> {
    let distance = first.checked_sub(last)?.checked_abs()?.checked_add(1)?;
    u32::try_from(distance).ok()
}

/// Position of an index, counted from the right.
fn place([first, last]: [i64; 2], index: i64) -> Option<u32> {
    let is_inside = (first.min(last)..=first.max(last)).contains(&index);
    let place = index.checked_sub(last)?.checked_abs()?;
    u32::try_from(place).ok().filter(|_| is_inside)
}

/// `[7:0][3]`. None in place of what is not known.
fn dimensions(scope: &Scope, tokens: &[&str]) -> Vec<Option<[i64; 2]>> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] != "[" {
            i += 1;
            continue;
        }
        let end = after_group(tokens, i);
        let range = inside(&tokens[i..end]);
        found.push(match split(range, ":")[..] {
            // Counted from 0, so that the last one is on the right.
            [size] => scope.evaluate(size).map(|size| [0, size - 1]),
            [first, last] => scope
                .evaluate(first)
                .zip(scope.evaluate(last))
                .map(<[i64; 2]>::from),
            _ => None,
        });
        i = end;
    }
    found
}

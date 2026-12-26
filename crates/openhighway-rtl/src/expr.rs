//! Values of constant expressions and sizes of types, as far as they are needed to count pins.

use std::cell::Cell;
use std::collections::HashMap;

use crate::lexer::{after_group, is_identifier, split};
use crate::source::{Declarations, Tokens};

/// Everything that code can refer to.
pub(crate) struct Scope<'s, 'a> {
    /// Of the module first, then of everything outside.
    pub(crate) declarations: Vec<&'s Declarations<'a>>,
    pub(crate) packages: &'s HashMap<&'a str, &'s Declarations<'a>>,
    pub(crate) defines: &'s HashMap<&'a str, &'s Tokens<'a>>,
    /// Values given from outside.
    pub(crate) overrides: &'s HashMap<String, i64>,
    /// Declarations may refer to each other without an end.
    budget: Cell<u32>,
}

const BUDGET: u32 = 20_000;
/// Nesting of brackets and references.
const MAX_DEPTH: u32 = 60;

/// Words in front of a type that do not change its size.
const MODIFIERS: [&str; 16] = [
    "var",
    "wire",
    "tri",
    "tri0",
    "tri1",
    "wand",
    "wor",
    "supply0",
    "supply1",
    "uwire",
    "signed",
    "unsigned",
    "const",
    "packed",
    "automatic",
    "static",
];
/// Types that have a size of their own.
const BIT_TYPES: [&str; 10] = [
    "logic", "reg", "bit", "byte", "shortint", "int", "integer", "longint", "time", "enum",
];

impl<'s, 'a> Scope<'s, 'a> {
    pub(crate) fn new(
        module: &'s Declarations<'a>,
        file: &'s Declarations<'a>,
        packages: &'s HashMap<&'a str, &'s Declarations<'a>>,
        defines: &'s HashMap<&'a str, &'s Tokens<'a>>,
        overrides: &'s HashMap<String, i64>,
    ) -> Self {
        Self {
            declarations: vec![module, file],
            packages,
            defines,
            overrides,
            budget: Cell::new(BUDGET),
        }
    }

    /// Number of bits of a type. None if it is not known.
    pub(crate) fn width(&self, data_type: &[&str], unpacked: &[&str]) -> Option<u64> {
        self.budget.set(BUDGET);
        let width = self.type_width(data_type, 0)?;
        width.checked_mul(self.dimensions(unpacked, 0)?)
    }

    /// Number of bits of a port that a vector of wires can be connected to.
    pub(crate) fn vector_width(&self, data_type: &[&str], unpacked: &[&str]) -> Option<u64> {
        self.budget.set(BUDGET);
        let is_vector = unpacked.is_empty() && self.is_vector(data_type, 0)?;
        is_vector.then(|| self.width(data_type, &[]))?
    }

    /// Whether a type is made of bits in a row, unlike real numbers and unpacked arrays or structures.
    fn is_vector(&self, tokens: &[&str], depth: u32) -> Option<bool> {
        self.spend(depth)?;
        let modifiers = tokens.iter().take_while(|t| MODIFIERS.contains(t)).count();
        let named = |declarations: &Declarations<'a>, name: &str| {
            let is_array = declarations.arrays.contains(name);
            let data_type = declarations.types.get(name)?;
            Some(!is_array && self.is_vector(data_type, depth + 1)?)
        };
        match &tokens[modifiers..] {
            ["real" | "realtime" | "shortreal", ..] => Some(false),
            ["struct" | "union", rest @ ..] => {
                let open = rest.iter().position(|t| *t == "{")?;
                Some(rest[..open].contains(&"packed"))
            }
            [package, "::", name, ..] => named(self.packages.get(package)?, name),
            [name, ..] if is_identifier(name) && !BIT_TYPES.contains(name) => {
                let place = self.find(|d| d.types.contains_key(name).then_some(d))?;
                named(place, name)
            }
            _ => Some(true),
        }
    }

    fn spend(&self, depth: u32) -> Option<()> {
        let left = self.budget.get().checked_sub(1)?;
        self.budget.set(left);
        (depth < MAX_DEPTH).then_some(())
    }

    /// Product of `[7:0][3]`.
    fn dimensions(&self, tokens: &[&str], depth: u32) -> Option<u64> {
        let mut size = 1u64;
        let mut i = 0;
        while i < tokens.len() {
            if tokens[i] != "[" {
                return None;
            }
            let end = after_group(tokens, i);
            let range = &tokens[i + 1..end.saturating_sub(1).max(i + 1)];
            let parts = split(range, ":");
            let length = match parts[..] {
                [size] => self.value(size, depth)?,
                [high, low] => {
                    let distance = self
                        .value(high, depth)?
                        .checked_sub(self.value(low, depth)?)?;
                    distance.checked_abs()?.checked_add(1)?
                }
                _ => return None,
            };
            size = size.checked_mul(u64::try_from(length).ok()?)?;
            i = end;
        }
        Some(size)
    }

    fn type_width(&self, tokens: &[&str], depth: u32) -> Option<u64> {
        self.spend(depth)?;
        let modifiers = tokens.iter().take_while(|t| MODIFIERS.contains(t)).count();
        let tokens = &tokens[modifiers..];
        let (base, rest) = match tokens {
            [] | ["[", ..] => (1, tokens),
            ["logic" | "reg" | "bit", rest @ ..] => (1, rest),
            ["byte", rest @ ..] => (8, rest),
            ["shortint", rest @ ..] => (16, rest),
            ["int" | "integer", rest @ ..] => (32, rest),
            ["longint" | "time" | "real" | "realtime", rest @ ..] => (64, rest),
            ["enum", rest @ ..] => {
                let list = rest.iter().position(|t| *t == "{")?;
                let base = &rest[..list];
                let base = if base.is_empty() { &["int"][..] } else { base };
                (
                    self.type_width(base, depth + 1)?,
                    &rest[after_group(rest, list)..],
                )
            }
            [kind @ ("struct" | "union"), rest @ ..] => {
                let open = rest.iter().position(|t| *t == "{")?;
                let end = after_group(rest, open);
                let mut size = 0u64;
                for member in split(&rest[open + 1..end - 1], ";") {
                    let member = self.member_width(member, depth + 1)?;
                    size = match *kind {
                        "struct" => size.checked_add(member)?,
                        _ => size.max(member),
                    };
                }
                (size, &rest[end..])
            }
            [package, "::", name, rest @ ..] => {
                let declarations = self.packages.get(package)?;
                let data_type = declarations.types.get(name)?;
                (self.type_width(data_type, depth + 1)?, rest)
            }
            [name, rest @ ..] if is_identifier(name) => {
                let data_type = self.find(|d| d.types.get(name))?;
                (self.type_width(data_type, depth + 1)?, rest)
            }
            _ => return None,
        };
        let rest = match rest {
            ["signed" | "unsigned", rest @ ..] => rest,
            _ => rest,
        };
        base.checked_mul(self.dimensions(rest, depth + 1)?)
    }

    /// `logic [7:0] a, b`
    fn member_width(&self, tokens: &[&str], depth: u32) -> Option<u64> {
        let names = split(tokens, ",");
        let first = names.first()?;
        let mut i = 0;
        let mut name = 0;
        while i < first.len() {
            match first[i] {
                "[" | "{" | "(" => i = after_group(first, i),
                token => {
                    if is_identifier(token) {
                        name = i;
                    }
                    i += 1;
                }
            }
        }
        let base = self.type_width(&first[..name], depth)?;
        let mut size = self.dimensions(&first[name + 1..], depth)?;
        for other in &names[1..] {
            size = size.checked_add(self.dimensions(&other[1..], depth)?)?;
        }
        base.checked_mul(size)
    }

    /// What a type of this name stands for, in a package if one is given.
    pub(crate) fn named_type(&self, package: Option<&str>, name: &str) -> Option<&'s Tokens<'a>> {
        match package {
            Some(package) => self.packages.get(package)?.types.get(name),
            None => self.find(|d| d.types.get(name)),
        }
    }

    /// Looks for a declaration where the language does, then in all packages.
    fn find<T>(&self, get: impl Fn(&'s Declarations<'a>) -> Option<&'s T>) -> Option<&'s T> {
        let own = self.declarations.iter().find_map(|d| get(d));
        let imported = || {
            let imports = self.declarations.iter().flat_map(|d| &d.imports);
            let packages = imports.filter_map(|name| self.packages.get(name));
            packages.into_iter().find_map(|d| get(d))
        };
        // The constants of a package are looked up here as well, without its name.
        own.or_else(imported)
            .or_else(|| self.packages.values().find_map(|d| get(d)))
    }

    fn constant(&self, name: &str, depth: u32) -> Option<i64> {
        if let Some(value) = self.overrides.get(name) {
            return Some(*value);
        }
        self.value(self.find(|d| d.constants.get(name))?, depth + 1)
    }

    fn value(&self, tokens: &[&str], depth: u32) -> Option<i64> {
        self.spend(depth)?;
        let mut expression = Expression {
            scope: self,
            tokens,
            at: 0,
            depth,
        };
        let value = expression.ternary()?;
        (expression.at == tokens.len()).then_some(value)
    }

    /// Value of a constant expression. None if it depends on something else.
    pub(crate) fn evaluate(&self, tokens: &[&str]) -> Option<i64> {
        self.budget.set(BUDGET);
        self.value(tokens, 0)
    }
}

/// Operators with two operands, by how strongly they bind. Longer ones come first.
const OPERATORS: [&[&str]; 10] = [
    &["||"],
    &["&&"],
    &["|"],
    &["^"],
    &["&"],
    &["==", "!="],
    &["<=", ">=", "<", ">"],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

struct Expression<'e, 's, 'a, 't> {
    scope: &'e Scope<'s, 'a>,
    tokens: &'t [&'t str],
    at: usize,
    depth: u32,
}

impl Expression<'_, '_, '_, '_> {
    /// Operators are split into characters.
    fn eat(&mut self, text: &str) -> bool {
        let length = text.len();
        let next = self.tokens.get(self.at..self.at + length);
        let matches = next.is_some_and(|next| next.concat() == text);
        if matches {
            self.at += length;
        }
        matches
    }

    fn ternary(&mut self) -> Option<i64> {
        let condition = self.binary(0)?;
        if !self.eat("?") {
            return Some(condition);
        }
        self.scope.spend(self.depth)?;
        let yes = self.ternary();
        if !self.eat(":") {
            return None;
        }
        let no = self.ternary();
        if condition != 0 { yes } else { no }
    }

    fn binary(&mut self, level: usize) -> Option<i64> {
        let Some(operators) = OPERATORS.get(level) else {
            return self.power();
        };
        let mut left = self.binary(level + 1)?;
        'next: loop {
            for operator in *operators {
                let start = self.at;
                if !self.eat(operator) {
                    continue;
                }
                // `|` is also the beginning of `||`, and `<` that of `<<`.
                let is_longer = matches!(*operator, "|" | "&" | "<" | ">")
                    && self.tokens.get(self.at) == Some(operator);
                if is_longer {
                    self.at = start;
                    break 'next;
                }
                let right = self.binary(level + 1)?;
                left = apply(operator, left, right)?;
                continue 'next;
            }
            break;
        }
        Some(left)
    }

    fn power(&mut self) -> Option<i64> {
        let base = self.unary()?;
        if !self.eat("**") {
            return Some(base);
        }
        let exponent = u32::try_from(self.power()?).ok()?;
        base.checked_pow(exponent)
    }

    fn unary(&mut self) -> Option<i64> {
        self.scope.spend(self.depth)?;
        match self.tokens.get(self.at)? {
            &"-" => {
                self.at += 1;
                self.unary()?.checked_neg()
            }
            &"+" => {
                self.at += 1;
                self.unary()
            }
            &"!" => {
                self.at += 1;
                Some(i64::from(self.unary()? == 0))
            }
            &"~" => {
                self.at += 1;
                Some(!self.unary()?)
            }
            _ => self.primary(),
        }
    }

    /// Contents of the brackets that begin here.
    fn group(&mut self) -> &'_ [&'_ str] {
        let start = self.at;
        self.at = after_group(self.tokens, start);
        self.tokens.get(start + 1..self.at - 1).unwrap_or_default()
    }

    fn primary(&mut self) -> Option<i64> {
        let depth = self.depth + 1;
        let scope = self.scope;
        let token = *self.tokens.get(self.at)?;
        if token == "(" {
            let value = scope.value(self.group(), depth)?;
            return self.cast_or(value);
        }
        self.at += 1;
        match token {
            "'" => return self.based_number(),
            "`" => {
                let name = *self.tokens.get(self.at)?;
                self.at += 1;
                return scope.value(scope.defines.get(name)?, depth);
            }
            "$clog2" => {
                let value = scope.value(self.group(), depth)?;
                let value = u64::try_from(value).ok()?;
                return Some(i64::from(
                    value.saturating_sub(1).checked_ilog2().map_or(0, |n| n + 1),
                ));
            }
            "$bits" => {
                let group = self.group();
                return i64::try_from(scope.type_width(group, depth)?).ok();
            }
            "$unsigned" | "$signed" => return scope.value(self.group(), depth),
            _ => {}
        }
        if token.starts_with(|c: char| c.is_ascii_digit()) {
            if self.tokens.get(self.at) == Some(&"'") && self.tokens.get(self.at + 1) != Some(&"(")
            {
                self.at += 1;
                return self.based_number();
            }
            let value = token.replace('_', "").parse().ok()?;
            return self.cast_or(value);
        }
        if !is_identifier(token) {
            return None;
        }
        if self.tokens.get(self.at) == Some(&"::") {
            self.at += 1;
            let name = *self.tokens.get(self.at)?;
            self.at += 1;
            let declarations = scope.packages.get(token)?;
            return scope.value(declarations.constants.get(name)?, depth);
        }
        // `int'(x)`, where the size of the number is of no interest here.
        if self.tokens.get(self.at..self.at + 2) == Some(&["'", "("]) {
            self.at += 1;
            return scope.value(self.group(), depth);
        }
        scope.constant(token, depth)
    }

    /// `8'(x)` is x.
    fn cast_or(&mut self, value: i64) -> Option<i64> {
        if self.tokens.get(self.at..self.at + 2) != Some(&["'", "("]) {
            return Some(value);
        }
        self.at += 1;
        let depth = self.depth + 1;
        let scope = self.scope;
        scope.value(self.group(), depth)
    }

    /// The part of `8'hFF` after the apostrophe.
    fn based_number(&mut self) -> Option<i64> {
        let digits = self
            .tokens
            .get(self.at)?
            .to_ascii_lowercase()
            .replace('_', "");
        self.at += 1;
        let digits = digits.strip_prefix('s').unwrap_or(&digits);
        let radix = match digits.chars().next()? {
            'h' => 16,
            'd' => 10,
            'o' => 8,
            'b' => 2,
            // `'0` and `'1`
            _ => return digits.parse().ok(),
        };
        i64::from_str_radix(&digits[1..], radix).ok()
    }
}

fn apply(operator: &str, left: i64, right: i64) -> Option<i64> {
    Some(match operator {
        "||" => i64::from(left != 0 || right != 0),
        "&&" => i64::from(left != 0 && right != 0),
        "|" => left | right,
        "^" => left ^ right,
        "&" => left & right,
        "==" => i64::from(left == right),
        "!=" => i64::from(left != right),
        "<=" => i64::from(left <= right),
        ">=" => i64::from(left >= right),
        "<" => i64::from(left < right),
        ">" => i64::from(left > right),
        "<<" => left.checked_mul(1i64.checked_shl(u32::try_from(right).ok()?)?)?,
        ">>" => left.checked_shr(u32::try_from(right).ok()?)?,
        "+" => left.checked_add(right)?,
        "-" => left.checked_sub(right)?,
        "*" => left.checked_mul(right)?,
        "/" => left.checked_div(right)?,
        "%" => left.checked_rem(right)?,
        _ => return None,
    })
}

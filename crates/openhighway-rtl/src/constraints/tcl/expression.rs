//! Conditions and calculations.

use super::{Commands, Cursor, Interpreter, MAX_DEPTH, UNKNOWN, is_unknown, split};

/// Operators by how strongly they bind. Longer ones come first.
const OPERATORS: [(&str, u8); 22] = [
    ("||", 1),
    ("&&", 2),
    ("==", 4),
    ("!=", 4),
    ("<=", 5),
    (">=", 5),
    ("**", 9),
    ("<<", 6),
    (">>", 6),
    ("eq", 4),
    ("ne", 4),
    ("in", 4),
    ("ni", 4),
    ("|", 3),
    ("^", 3),
    ("&", 3),
    ("<", 5),
    (">", 5),
    ("+", 7),
    ("-", 7),
    ("*", 8),
    ("/", 8),
];

impl<C: Commands> Interpreter<'_, C> {
    /// The value of an expression. Unknown if it is wrong.
    pub(super) fn expression(&mut self, text: &str, line: u32) -> String {
        let mut cursor = Cursor { text, line };
        let value = self.binary(&mut cursor, 0);
        cursor.take_while(char::is_whitespace);
        if cursor.peek() == Some('?') {
            cursor.next();
            let yes = self.binary(&mut cursor, 0);
            cursor.take_while(|c| c.is_whitespace() || c == ':');
            let no = self.binary(&mut cursor, 0);
            return match truth(&value) {
                Some(true) => yes,
                Some(false) => no,
                None => UNKNOWN.into(),
            };
        }
        match cursor.text.trim().is_empty() {
            true => value,
            false => UNKNOWN.into(),
        }
    }

    pub(super) fn condition(&mut self, text: &str, line: u32) -> Option<bool> {
        truth(&self.expression(text, line))
    }

    fn binary(&mut self, cursor: &mut Cursor, above: u8) -> String {
        let mut left = self.unary(cursor);
        loop {
            cursor.skip_blanks();
            cursor.take_while(char::is_whitespace);
            let is_operator = |(name, _): &&(&str, u8)| {
                let after = cursor.text.strip_prefix(name);
                let is_word = name.starts_with(char::is_alphabetic);
                // `eq` is one, but not the start of `equal`.
                after.is_some_and(|after| !is_word || !after.starts_with(char::is_alphanumeric))
            };
            let found = OPERATORS.iter().find(is_operator);
            let Some((name, strength)) = found.filter(|(_, strength)| *strength > above) else {
                return left;
            };
            cursor.skip(name.len());
            let right = self.binary(cursor, *strength);
            left = calculate(name, &left, &right);
        }
    }

    fn unary(&mut self, cursor: &mut Cursor) -> String {
        cursor.skip_blanks();
        cursor.take_while(char::is_whitespace);
        self.depth += 1;
        let value = match cursor.peek() {
            None => UNKNOWN.into(),
            _ if self.depth > MAX_DEPTH => {
                cursor.skip(cursor.text.len());
                UNKNOWN.into()
            }
            Some('!') => {
                cursor.next();
                let value = truth(&self.unary(cursor));
                value.map_or(UNKNOWN.into(), |value| shown(f64::from(u8::from(!value))))
            }
            Some('-') => {
                cursor.next();
                let value = self.unary(cursor);
                number(&value).map_or(UNKNOWN.into(), |value| shown(-value))
            }
            Some('+') => {
                cursor.next();
                self.unary(cursor)
            }
            Some('(') => {
                cursor.next();
                let value = self.binary(cursor, 0);
                cursor.take_while(char::is_whitespace);
                match cursor.next() {
                    Some(')') => value,
                    _ => UNKNOWN.into(),
                }
            }
            Some('$') => self.variable(cursor),
            Some('[') => {
                cursor.next();
                self.commands_of(cursor, true)
            }
            Some('{') => cursor.braces().into(),
            Some('"') => {
                cursor.next();
                self.text_until(cursor, |c| c == '"', true)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => {
                let digits = cursor.take_while(|c| c.is_ascii_alphanumeric() || c == '.');
                let mut digits = digits.to_string();
                // `1e-3`
                let is_exponent = digits.ends_with(['e', 'E']) && !digits.starts_with("0x");
                if is_exponent && cursor.text.starts_with(['+', '-']) {
                    digits += cursor.skip(1);
                    digits += cursor.take_while(|c| c.is_ascii_digit());
                }
                digits
            }
            Some(_) => self.word(cursor),
        };
        self.depth -= 1;
        value
    }

    /// The name of a function, or text without quotes.
    fn word(&mut self, cursor: &mut Cursor) -> String {
        let is_part = |c: char| c.is_alphanumeric() || "_.:/".contains(c) || UNKNOWN.contains(c);
        let word = cursor.take_while(is_part);
        if word.is_empty() {
            cursor.next();
            return UNKNOWN.into();
        }
        if cursor.peek() != Some('(') {
            return word.into();
        }
        let argument = self.unary(cursor);
        let function: fn(f64) -> f64 = match word {
            "int" => f64::trunc,
            "round" => f64::round,
            "double" => |value| value,
            "abs" => f64::abs,
            "ceil" => f64::ceil,
            "floor" => f64::floor,
            "sqrt" => f64::sqrt,
            _ => return UNKNOWN.into(),
        };
        number(&argument).map_or(UNKNOWN.into(), |value| shown(function(value)))
    }
}

fn number(text: &str) -> Option<f64> {
    let value: f64 = text.trim().parse().ok()?;
    value.is_finite().then_some(value)
}

fn shown(value: f64) -> String {
    value.to_string()
}

fn truth(text: &str) -> Option<bool> {
    match text.trim().to_lowercase().as_str() {
        "true" | "yes" | "on" => Some(true),
        "false" | "no" | "off" => Some(false),
        text => number(text).map(|value| value != 0.0),
    }
}

fn calculate(operator: &str, a: &str, b: &str) -> String {
    let logical = |value: bool| shown(f64::from(u8::from(value)));
    // One of them may be enough.
    match (operator, truth(a), truth(b)) {
        ("&&", Some(false), _) | ("&&", _, Some(false)) => return logical(false),
        ("||", Some(true), _) | ("||", _, Some(true)) => return logical(true),
        ("&&", Some(true), Some(true)) => return logical(true),
        ("||", Some(false), Some(false)) => return logical(false),
        _ => {}
    }
    if is_unknown(a) || is_unknown(b) {
        return UNKNOWN.into();
    }
    match operator {
        "eq" => return logical(a == b),
        "ne" => return logical(a != b),
        "in" => return logical(split(b).iter().any(|element| element == a)),
        "ni" => return logical(!split(b).iter().any(|element| element == a)),
        _ => {}
    }
    let (Some(x), Some(y)) = (number(a), number(b)) else {
        return match operator {
            "==" => logical(a == b),
            "!=" => logical(a != b),
            _ => UNKNOWN.into(),
        };
    };
    let is_whole = |text: &str| text.trim().parse::<i64>().is_ok();
    let value = match operator {
        "==" => return logical(x == y),
        "!=" => return logical(x != y),
        "<" => return logical(x < y),
        ">" => return logical(x > y),
        "<=" => return logical(x <= y),
        ">=" => return logical(x >= y),
        "+" => x + y,
        "-" => x - y,
        "*" => x * y,
        "/" if is_whole(a) && is_whole(b) => (x / y).floor(),
        "/" => x / y,
        "**" => x.powf(y),
        _ => return UNKNOWN.into(),
    };
    match value.is_finite() {
        true => shown(value),
        false => UNKNOWN.into(),
    }
}

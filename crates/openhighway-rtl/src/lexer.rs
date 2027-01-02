//! Splits Verilog and SystemVerilog code into tokens.

/// Whether a text can be the name of a module or signal.
pub fn is_identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(is_identifier_char)
}

fn is_identifier_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// Replaces comments by spaces. Those with several lines leave their line breaks, which end
/// directives of the preprocessor.
pub fn without_comments(code: &str) -> String {
    let mut clean = String::with_capacity(code.len());
    let mut rest = code;
    // Everything of interest begins with one of these.
    while let Some(at) = rest.find(['/', '"']) {
        clean.push_str(&rest[..at]);
        rest = &rest[at..];
        let skipped = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest[2..].find("*/").map_or(rest.len(), |end| end + 4)
        } else {
            let end = if rest.starts_with('"') {
                string_end(rest)
            } else {
                1
            };
            clean.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        };
        clean.push(' ');
        clean.extend(rest[..skipped].chars().filter(|c| *c == '\n'));
        rest = &rest[skipped..];
    }
    clean.push_str(rest);
    clean
}

/// Words, strings, `::` and other characters of code without comments.
pub fn tokens(code: &str) -> Vec<&str> {
    let mut tokens: Vec<&str> = Vec::new();
    let mut rest = code;
    while let Some(c) = rest.chars().next() {
        let end = if is_identifier_char(c) {
            rest.find(|c| !is_identifier_char(c)).unwrap_or(rest.len())
        } else if c == '"' {
            string_end(rest)
        } else if rest.starts_with("::") {
            2
        } else {
            c.len_utf8()
        };
        if !c.is_whitespace() {
            tokens.push(&rest[..end]);
        }
        rest = &rest[end..];
    }
    tokens
}

/// Length of the string that the code begins with. Its end is a quotation mark that is not escaped.
pub(crate) fn string_end(code: &str) -> usize {
    let mut escaped = false;
    let end = code[1..].find(|c| {
        let ends = (c == '"' || c == '\n') && !escaped;
        escaped = c == '\\' && !escaped;
        ends
    });
    end.map_or(code.len(), |end| end + 2)
}

/// Puts tokens together again, with spaces only where they are needed.
pub(crate) fn join(tokens: &[&str]) -> String {
    let mut text = String::new();
    for token in tokens {
        let touches = text.ends_with(is_identifier_char) && token.starts_with(is_identifier_char);
        if touches {
            text.push(' ');
        }
        text.push_str(token);
    }
    text
}

/// Position after the bracket that closes the one at `open`, or the end of the code.
pub(crate) fn after_group(tokens: &[&str], open: usize) -> usize {
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(open) {
        match *token {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

/// Splits at a separator that is not inside of brackets.
pub(crate) fn split<'t, 'a>(tokens: &'t [&'a str], separator: &str) -> Vec<&'t [&'a str]> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0usize, 0);
    for (i, token) in tokens.iter().enumerate() {
        match *token {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            token if token == separator && depth == 0 => {
                parts.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

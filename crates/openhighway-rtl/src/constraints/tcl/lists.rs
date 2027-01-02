//! Lists, which are text in Tcl, and the commands for them.

use super::{ALL, UNKNOWN, is_unknown};

/// Elements of a list.
pub(crate) fn split(list: &str) -> Vec<String> {
    let mut elements = Vec::new();
    let mut rest = list.trim_start();
    while let Some(first) = rest.chars().next() {
        let mut element = String::new();
        let mut chars = rest.char_indices();
        let mut depth = 0;
        let mut end = rest.len();
        if first == '{' || first == '"' {
            chars.next();
        }
        while let Some((i, c)) = chars.next() {
            match (first, c) {
                ('{', '}') if depth == 0 => end = i + 1,
                ('{', _) => {
                    depth += i32::from(c == '{') - i32::from(c == '}');
                    element.push(c);
                    continue;
                }
                ('"', '"') => end = i + 1,
                (_, '\\') => {
                    element.extend(chars.next().map(|(_, c)| c));
                    continue;
                }
                ('"', _) => {
                    element.push(c);
                    continue;
                }
                (_, c) if c.is_whitespace() => end = i,
                _ => {
                    element.push(c);
                    continue;
                }
            }
            break;
        }
        if element != ALL {
            elements.push(element);
        }
        rest = rest[end..].trim_start();
    }
    elements
}

/// The list with these elements.
pub(crate) fn join<S: AsRef<str>>(elements: &[S]) -> String {
    let is_special = |c: char| c.is_whitespace() || "{}\"\\;$".contains(c);
    let quoted = elements.iter().map(|element| {
        let element = element.as_ref();
        match element.is_empty() || element.contains(is_special) {
            true => format!("{{{element}}}"),
            false => element.into(),
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

/// The list with everything of its kind. None of the commands for lists notices that, and those that only change the
/// list keep it in mind.
pub(crate) fn all_of<S: AsRef<str>>(elements: &[S]) -> String {
    format!("{} {ALL}", join(elements)).trim_start().into()
}

/// Whether everything of some kind was in this list. Some of that may have been removed.
pub(crate) fn has_all(list: &str) -> bool {
    list.contains(ALL)
}

/// A list that was made from another one.
pub(super) fn changed<S: AsRef<str>>(from: &str, elements: &[S]) -> String {
    match has_all(from) && !elements.is_empty() {
        true => all_of(elements),
        false => join(elements),
    }
}

/// Whether a text fits to a pattern with `*` and `?`.
pub(crate) fn is_match(pattern: &str, text: &str) -> bool {
    let (pattern, text): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), text.chars().collect());
    let (mut p, mut t) = (0, 0);
    // Where to go on if the last `*` has to cover one more character.
    let mut retry = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                p += 1;
                retry = Some((p, t));
            }
            Some(c) if *c == '?' || *c == text[t] => (p, t) = (p + 1, t + 1),
            _ => match retry {
                Some((after, covered)) => {
                    retry = Some((after, covered + 1));
                    (p, t) = (after, covered + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// `3`, `end` or `end-1`. None is before the first one.
fn index(text: &str, count: usize) -> Option<usize> {
    let number = |text: &str| text.parse::<isize>().ok();
    let index = match text.strip_prefix("end") {
        Some("") => count as isize - 1,
        Some(offset) => count as isize - 1 + number(offset)?,
        None => number(text)?,
    };
    usize::try_from(index).ok()
}

/// Commands of Tcl that only work with their arguments.
pub(super) fn call(name: &str, arguments: &[String]) -> Option<String> {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    // What is not known cannot be counted or looked for.
    let has_unknown = arguments.iter().any(|argument| is_unknown(argument));
    let truth = |value: bool| if value { "1" } else { "0" }.to_string();
    Some(match (name, &words[..]) {
        ("list", _) => join(arguments),
        ("concat", _) => {
            let lists = words.iter().map(|list| list.trim());
            let lists = lists.filter(|list| !list.is_empty());
            lists.collect::<Vec<_>>().join(" ")
        }
        ("llength" | "lindex" | "lsearch" | "lreplace" | "lrange" | "split" | "string", _)
            if has_unknown =>
        {
            UNKNOWN.into()
        }
        ("llength", [list]) => split(list).len().to_string(),
        ("lindex", [list]) => list.to_string(),
        ("lindex", [list, at]) => {
            let list = split(list);
            let element = index(at, list.len()).and_then(|i| list.get(i));
            element.cloned().unwrap_or_default()
        }
        ("lrange", [list, first, last]) => {
            let elements = split(list);
            let count = elements.len();
            let start = index(first, count).unwrap_or(0).min(count);
            let end = index(last, count).map_or(0, |last| last + 1);
            changed(list, &elements[start..end.clamp(start, count)])
        }
        ("lreplace", [list, first, last, ..]) => {
            let mut elements = split(list);
            // Nothing is replaced where `lsearch` has found nothing.
            let count = elements.len();
            let start = index(first, count).unwrap_or(0).min(count);
            let end = index(last, count).map_or(0, |last| last + 1);
            let new = arguments[3..].iter().filter(|element| !element.is_empty());
            elements.splice(start..end.clamp(start, count), new.cloned());
            changed(list, &elements)
        }
        ("lsearch", [options @ .., list, pattern]) => {
            let is_exact = options.contains(&"-exact");
            let fits = |element: &String| match is_exact {
                true => element == pattern,
                // A bus is no set of characters.
                false => is_match(pattern, element),
            };
            if options.contains(&"-regexp") {
                return Some(UNKNOWN.into());
            }
            let list = split(list);
            let found = list.iter().enumerate().filter(|(_, element)| fits(element));
            let is_inline = options.contains(&"-inline");
            let mut found = found.map(|(i, element)| match is_inline {
                true => element.clone(),
                false => i.to_string(),
            });
            if options.contains(&"-all") {
                return Some(join(&found.collect::<Vec<_>>()));
            }
            let nothing = if is_inline { "" } else { "-1" };
            found.next().unwrap_or_else(|| nothing.into())
        }
        ("lsort", [options @ .., list]) => {
            let mut elements = split(list);
            elements.sort();
            if options.contains(&"-unique") {
                elements.dedup();
            }
            changed(list, &elements)
        }
        ("join", [list, separator @ ..]) => {
            split(list).join(separator.first().copied().unwrap_or(" "))
        }
        ("split", [text, separators @ ..]) => {
            let separators = separators.first().copied().unwrap_or(" \t\n");
            let parts = text.split(|c| separators.contains(c));
            join(&parts.collect::<Vec<_>>())
        }
        ("string", ["match", options @ .., pattern, text]) => {
            if options.contains(&"-nocase") {
                return Some(truth(is_match(
                    &pattern.to_lowercase(),
                    &text.to_lowercase(),
                )));
            }
            truth(is_match(pattern, text))
        }
        ("string", ["equal", a, b]) => truth(a == b),
        ("string", ["length", text]) => text.chars().count().to_string(),
        ("string", ["tolower", text]) => text.to_lowercase(),
        ("string", ["toupper", text]) => text.to_uppercase(),
        ("string", ["trim", text]) => text.trim().into(),
        _ => return None,
    })
}

//! Splits a DEF into statements and tokens.

use openhighway_core::Result;
use std::io::BufRead;

/// Reads one statement at a time: everything up to a `;`, or an `END <section>`.
pub(super) struct Statements<R> {
    input: R,
    line_number: u64,
    line: Vec<u8>,
    /// The current line, split up to `position`.
    current: String,
    position: usize,
    text: String,
    /// End of each token in `text`.
    ends: Vec<usize>,
}

impl<R: BufRead> Statements<R> {
    pub(super) fn new(input: R) -> Self {
        Self {
            input,
            line_number: 0,
            line: Vec::new(),
            current: String::new(),
            position: 0,
            text: String::new(),
            ends: Vec::new(),
        }
    }

    /// Number of lines read so far.
    pub(super) fn line(&self) -> u64 {
        self.line_number
    }

    pub(super) fn next(&mut self) -> Result<Option<Tokens<'_>>> {
        self.text.clear();
        self.ends.clear();
        let mut in_extension = false;
        loop {
            let Some((token, rest)) = split_token(&self.current[self.position..]) else {
                self.line.clear();
                if self.input.read_until(b'\n', &mut self.line)? == 0 {
                    // Anything left is not a complete statement.
                    return Ok(None);
                }
                self.line_number += 1;
                self.current.clear();
                self.current.push_str(&String::from_utf8_lossy(&self.line));
                self.position = 0;
                continue;
            };
            self.position = self.current.len() - rest.len();
            // Extensions of other tools have a syntax of their own.
            if in_extension || token == "BEGINEXT" {
                in_extension = token != "ENDEXT";
                continue;
            }
            let ends_here = token == ";";
            if !ends_here {
                self.text.push_str(token);
                self.ends.push(self.text.len());
            }
            // `END NETS` and `END DESIGN` have no semicolon.
            if ends_here || (self.ends.len() == 2 && self.text[..self.ends[0]] == *"END") {
                return Ok(Some(Tokens {
                    text: &self.text,
                    ends: &self.ends,
                    start: 0,
                }));
            }
        }
    }
}

/// First token of a line, and what follows it. None at its end or before a comment.
fn split_token(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = match line.strip_prefix('"') {
        Some(quoted) => quoted.find('"').map_or(line.len(), |i| i + 2),
        None => line.find(char::is_whitespace).unwrap_or(line.len()),
    };
    Some(line.split_at(end))
}

/// The tokens of a statement.
#[derive(Clone)]
pub(super) struct Tokens<'a> {
    text: &'a str,
    ends: &'a [usize],
    start: usize,
}

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let (end, ends) = self.ends.split_first()?;
        let token = &self.text[self.start..*end];
        (self.start, self.ends) = (*end, ends);
        Some(token)
    }
}

type Parsed<T> = std::result::Result<T, String>;

impl<'a> Tokens<'a> {
    pub(super) fn peek(&self) -> Option<&'a str> {
        self.clone().next()
    }

    pub(super) fn word(&mut self) -> Parsed<&'a str> {
        self.next().ok_or_else(|| "incomplete statement".into())
    }

    pub(super) fn number(&mut self) -> Parsed<f64> {
        parse_number(self.word()?)
    }

    pub(super) fn numbers<const N: usize>(&mut self) -> Parsed<[f64; N]> {
        let mut numbers = [0.0; N];
        for number in &mut numbers {
            *number = self.number()?;
        }
        Ok(numbers)
    }

    fn expect(&mut self, token: &str) -> Parsed<()> {
        match self.word()? {
            found if found == token => Ok(()),
            found => Err(format!("expected '{token}', found '{found}'")),
        }
    }

    /// `( x y )`
    pub(super) fn point(&mut self) -> Parsed<[i32; 2]> {
        self.expect("(")?;
        let point = self.numbers()?.map(super::to_dbu);
        self.expect(")")?;
        Ok(point)
    }

    /// All points that follow directly. `*` repeats a coordinate.
    pub(super) fn points(&mut self) -> Parsed<Vec<[i32; 2]>> {
        self.up_to(usize::MAX)
    }

    fn up_to(&mut self, limit: usize) -> Parsed<Vec<[i32; 2]>> {
        let mut points: Vec<[i32; 2]> = Vec::new();
        while points.len() < limit && self.peek() == Some("(") {
            self.next();
            let last = points.last().map(|p| p.map(f64::from));
            points.push(self.path_point(last)?.0.map(super::to_dbu));
        }
        Ok(points)
    }

    /// Points after a layer name, with options such as `+ MASK 1` or `SPACING 100` in between.
    pub(super) fn points_after_mask(&mut self, limit: usize) -> Parsed<Vec<[i32; 2]>> {
        loop {
            match self.peek() {
                Some("(") => return self.up_to(limit),
                Some("+" | "MASK" | "SPACING" | "DESIGNRULEWIDTH") => {}
                Some(word) if parse_number(word).is_ok() => {}
                _ => return Err("expected coordinates".into()),
            }
            self.next();
        }
    }

    /// Rest of `( x y [extension] )` after the parenthesis. `*` repeats a coordinate of `last`.
    pub(super) fn path_point(&mut self, last: Option<[f64; 2]>) -> Parsed<([f64; 2], Option<f64>)> {
        let mut point = [0.0; 2];
        for (i, value) in point.iter_mut().enumerate() {
            *value = match (self.word()?, last) {
                ("*", Some(last)) => last[i],
                (word, _) => parse_number(word)?,
            };
        }
        let extension = match self.word()? {
            ")" => return Ok((point, None)),
            word => parse_number(word)?,
        };
        self.expect(")")?;
        Ok((point, Some(extension)))
    }

    /// `( dx0 dy0 dx1 dy1 )`
    pub(super) fn offsets(&mut self) -> Parsed<[f64; 4]> {
        self.expect("(")?;
        let offsets = self.numbers()?;
        self.expect(")")?;
        Ok(offsets)
    }
}

fn parse_number(word: &str) -> Parsed<f64> {
    word.parse()
        .ok()
        .filter(|n: &f64| n.is_finite())
        .ok_or_else(|| format!("expected a number, found '{word}'"))
}

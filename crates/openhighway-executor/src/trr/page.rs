//! Writes HTML. Every text goes through [`escape`], because names in a design can be anything.

use openhighway_core::DiagnosticSeverity;

const STYLE: &str = include_str!("style.css");
/// Longer tables are for the tools that made them.
const MAX_ROWS: usize = 200;
/// Longer names would leave no room for the other columns on paper.
const MAX_UNBROKEN: usize = 17;

/// Text that stays text wherever it is in a page.
pub(super) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped += "&amp;",
            '<' => escaped += "&lt;",
            '>' => escaped += "&gt;",
            '"' => escaped += "&quot;",
            '\'' => escaped += "&#39;",
            // Not allowed in HTML.
            c if c.is_control() && !c.is_whitespace() => escaped.push('\u{fffd}'),
            c => escaped.push(c),
        }
    }
    escaped
}

/// A cell of a table.
pub(super) struct Cell {
    text: String,
    class: &'static str,
}

impl Cell {
    /// `3 / 4`
    pub(super) fn from_counts(hit: u32, total: u32) -> Self {
        Self {
            text: format!("{hit} / {total}"),
            class: "number",
        }
    }

    /// A number of any size, in the unit that it was measured in.
    pub(super) fn from_measurement(value: f64) -> Self {
        let is_usual = value == 0.0 || (1e-2..1e6).contains(&value.abs());
        Self {
            text: match is_usual {
                true => shown(Some(value), 3),
                false if value.is_finite() => format!("{value:.3e}"),
                false => shown(None, 0),
            },
            class: "number",
        }
    }
}

/// Text to read.
pub(super) fn text(text: impl Into<String>) -> Cell {
    Cell {
        text: text.into(),
        class: "",
    }
}

/// A name in the design, or a path. Short ones stay in one line.
pub(super) fn code(name: impl Into<String>) -> Cell {
    let text = name.into();
    let is_short = text.chars().count() <= MAX_UNBROKEN;
    Cell {
        class: if is_short { "code short" } else { "code" },
        text,
    }
}

pub(super) fn number(value: Option<f64>, digits: usize) -> Cell {
    Cell {
        text: shown(value, digits),
        class: "number",
    }
}

pub(super) fn count(value: Option<u64>) -> Cell {
    number(value.map(|value| value as f64), 0)
}

/// A number that has its unit with it.
pub(super) fn quantity(text: impl Into<String>) -> Cell {
    Cell {
        text: text.into(),
        class: "number",
    }
}

/// A result that is not to be relied on.
pub(super) fn caution(text: impl Into<String>) -> Cell {
    Cell {
        text: text.into(),
        class: "warn",
    }
}

/// A slack or a margin, which must not be negative.
pub(super) fn margin(value: Option<f64>, digits: usize) -> Cell {
    let is_violated = value.is_some_and(|value| value < 0.0);
    Cell {
        class: if is_violated { "number fail" } else { "number" },
        ..number(value, digits)
    }
}

pub(super) fn severity(severity: DiagnosticSeverity) -> Cell {
    let (text, class) = match severity {
        DiagnosticSeverity::Error => ("Error", "fail"),
        DiagnosticSeverity::Warning => ("Warning", "warn"),
        DiagnosticSeverity::Info => ("Info", ""),
    };
    Cell {
        text: text.into(),
        class,
    }
}

/// One of `pass`, `warn`, `fail` and `missing`.
pub(super) fn status(name: &str) -> Cell {
    let (text, class) = match name {
        "pass" => ("Pass", "pass"),
        "warn" => ("Warning", "warn"),
        "fail" => ("Fail", "fail"),
        _ => ("Missing", "missing"),
    };
    Cell {
        text: text.into(),
        class,
    }
}

pub(super) fn verdict(passed: bool) -> Cell {
    status(if passed { "pass" } else { "fail" })
}

/// `12,345.6`
pub(super) fn shown(value: Option<f64>, digits: usize) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return "–".into();
    };
    let text = format!("{value:.digits$}");
    let (sign, text) = match text.strip_prefix('-') {
        // Not `-0.00`.
        Some(text) if text.contains(|c| ('1'..='9').contains(&c)) => ("-", text.to_string()),
        Some(text) => ("", text.to_string()),
        None => ("", text),
    };
    let (whole, rest) = text
        .split_once('.')
        .map_or((&text[..], None), |(w, r)| (w, Some(r)));
    let mut grouped = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let rest = rest.map(|rest| format!(".{rest}")).unwrap_or_default();
    format!("{sign}{grouped}{rest}")
}

/// A word that stands out from the text around it.
pub(super) struct Badge(&'static str);

impl Badge {
    pub(super) fn warning(text: &'static str) -> Self {
        Self(text)
    }

    fn html(&self) -> String {
        format!("<span class=\"badge warn\">{}</span>", escape(self.0))
    }
}

/// The sections of a report.
#[derive(Default)]
pub(super) struct Page {
    body: String,
    pub(super) sections: Vec<String>,
}

impl Page {
    pub(super) fn section(&mut self, title: &str) {
        self.sections.push(title.into());
        let number = self.sections.len();
        self.body += &format!("<h2 id=\"s{number}\">{}</h2>\n", escape(title));
    }

    pub(super) fn heading(&mut self, title: &str) {
        self.body += &format!("<h3>{}</h3>\n", escape(title));
    }

    pub(super) fn paragraph(&mut self, text: &str) {
        self.body += &format!("<p>{}</p>\n", escape(text));
    }

    /// Something that is not a result.
    pub(super) fn note(&mut self, text: &str) {
        self.body += &format!("<p class=\"note\">{}</p>\n", escape(text));
    }

    /// Text that belongs to a badge.
    pub(super) fn flagged(&mut self, badge: &Badge, text: &str) {
        self.body += &format!("<p>{} {}</p>\n", badge.html(), escape(text));
    }

    pub(super) fn list(&mut self, items: &[String]) {
        let items = items.iter();
        let items = items.map(|item| format!("<li>{}</li>", escape(item)));
        self.body += &format!("<ul>{}</ul>\n", items.collect::<String>());
    }

    /// Names with their values.
    pub(super) fn facts(&mut self, facts: &[(&str, String)]) {
        let facts = facts
            .iter()
            .map(|(name, value)| (*name, value.clone(), None));
        self.badged_facts(&facts.collect::<Vec<_>>());
    }

    /// Names with their values, some of which have a badge.
    pub(super) fn badged_facts(&mut self, facts: &[(&str, String, Option<Badge>)]) {
        let facts = facts.iter().filter(|(_, value, _)| !value.is_empty());
        let facts = facts.map(|(name, value, badge)| {
            let badge = badge.as_ref().map(|badge| format!(" {}", badge.html()));
            let (name, value) = (escape(name), escape(value));
            format!(
                "<dt>{name}</dt><dd>{value}{}</dd>",
                badge.unwrap_or_default()
            )
        });
        let facts: String = facts.collect();
        self.body += &format!("<dl class=\"facts\">{facts}</dl>\n");
    }

    /// The most important numbers, with their units. Those that are not known are left out.
    pub(super) fn figures(&mut self, figures: &[(&str, Option<f64>, usize, &str)]) {
        let known = figures.iter().filter(|(_, value, ..)| value.is_some());
        let figures = known.map(|(name, value, digits, unit)| {
            let (name, value) = (escape(name), escape(&shown(*value, *digits)));
            format!(
                "<div><span>{name}</span><strong>{value}</strong> {}</div>",
                escape(unit)
            )
        });
        let figures: String = figures.collect();
        if !figures.is_empty() {
            self.body += &format!("<div class=\"figures\">{figures}</div>\n");
        }
    }

    /// Titles of numbers start with `#`, and are aligned like them.
    pub(super) fn table(&mut self, titles: &[&str], rows: Vec<Vec<Cell>>) {
        let titles = titles.iter().map(|title| match title.strip_prefix('#') {
            Some(title) => format!("<th class=\"number\">{}</th>", escape(title)),
            None => format!("<th>{}</th>", escape(title)),
        });
        let total = rows.len();
        let mut text = String::new();
        for row in rows.iter().take(MAX_ROWS) {
            text += "<tr>";
            for Cell { text: cell, class } in row {
                let class = match *class {
                    "" => String::new(),
                    class => format!(" class=\"{class}\""),
                };
                text += &format!("<td{class}>{}</td>", escape(cell));
            }
            text += "</tr>\n";
        }
        self.body += &format!(
            "<div class=\"wide\"><table><thead><tr>{}</tr></thead><tbody>\n{text}</tbody></table></div>\n",
            titles.collect::<String>()
        );
        if total > MAX_ROWS {
            self.note(&format!("{} more are not shown.", total - MAX_ROWS));
        }
    }

    /// A picture that is part of the page.
    pub(super) fn picture(&mut self, png_base64: &str, title: &str, caption: &str) {
        self.body += &format!(
            "<figure><img alt=\"{}\" src=\"data:image/png;base64,{png_base64}\">\
             <figcaption>{}</figcaption></figure>\n",
            escape(title),
            escape(caption)
        );
    }

    /// The whole document. Nothing in it can run or load anything, even if some text were not escaped.
    pub(super) fn finish(&self, head: &Head) -> String {
        let links = (1..)
            .zip(&self.sections)
            .map(|(number, title)| format!("<a href=\"#s{number}\">{}</a>", escape(title)));
        let class = if head.is_ready { "pass" } else { "fail" };
        format!(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
             <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
             {markers}\n\
             <title>{top} tapeout readiness review</title>\n<style>\n{STYLE}</style>\n</head>\n<body>\n<main>\n\
             <header>\n<p class=\"kind\">Tapeout Readiness Review</p>\n<h1>{top}</h1>\n\
             <p class=\"verdict {class}\">{verdict}</p>\n<nav>{links}</nav>\n</header>\n\
             {body}<footer>{footer}</footer>\n</main>\n</body>\n</html>\n",
            markers = head.markers.join("\n"),
            top = escape(head.top),
            verdict = escape(&head.verdict),
            links = links.collect::<String>(),
            body = self.body,
            footer = escape(&head.footer),
        )
    }
}

/// What is above and below the sections.
pub(super) struct Head<'a> {
    pub(super) top: &'a str,
    /// Elements that programs can find.
    pub(super) markers: [String; 2],
    pub(super) is_ready: bool,
    pub(super) verdict: String,
    pub(super) footer: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_cannot_become_html() {
        let text = "<img src=x onerror='alert(1)'> & \"q\"\u{0}";
        let expected = "&lt;img src=x onerror=&#39;alert(1)&#39;&gt; &amp; &quot;q&quot;\u{fffd}";
        assert_eq!(escape(text), expected);

        let mut page = Page::default();
        let bad = "<b>\"'&";
        page.section(bad);
        page.heading(bad);
        page.paragraph(bad);
        page.note(bad);
        page.list(&[bad.into()]);
        page.facts(&[(bad, bad.into())]);
        page.flagged(&Badge::warning("<b>"), bad);
        page.badged_facts(&[(bad, bad.into(), Some(Badge::warning("<b>")))]);
        page.figures(&[(bad, Some(1.0), 0, bad)]);
        page.table(
            &[bad, "#<b>"],
            vec![
                vec![code(bad), quantity(bad)],
                vec![caution(bad), status(bad)],
            ],
        );
        page.picture("", bad, bad);
        let html = page.finish(&Head {
            top: bad,
            markers: Default::default(),
            is_ready: false,
            verdict: bad.into(),
            footer: bad.into(),
        });
        assert!(!html.contains("<b>") && !html.contains("\"'&\""));
    }

    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!(shown(Some(1234567.891), 1), "1,234,567.9");
        assert_eq!(shown(Some(-1000.0), 0), "-1,000");
        assert_eq!(shown(Some(-0.0001), 3), "0.000");
        assert_eq!(shown(Some(999.0), 0), "999");
        assert_eq!(shown(None, 2), "–");
        assert_eq!(shown(Some(f64::NAN), 2), "–");
    }

    #[test]
    fn long_tables_end() {
        let mut page = Page::default();
        let rows = (0..MAX_ROWS + 5).map(|_| vec![text("x")]);
        page.table(&["Name"], rows.collect());
        assert!(page.body.contains("5 more are not shown."));
        assert_eq!(page.body.matches("<tr><td>").count(), MAX_ROWS);
    }
}

//! Reduces an SVG to what a drawing needs, so that it can be shown inside of a page.
//!
//! The result is written anew from the elements and attributes that are known to be harmless.
//! Whatever is not understood is left out, instead of looking for everything that is dangerous.

/// Anything else is dropped together with its content, such as `script`, `foreignObject` and
/// animations, which can change attributes later.
const ELEMENTS: &[&str] = &[
    "circle", "clipPath", "defs", "desc", "ellipse", "g", "image", "line", "path", "polygon",
    "polyline", "rect", "style", "svg", "symbol", "text", "title", "tspan", "use",
];

const ATTRIBUTES: &[&str] = &[
    "class",
    "clip-path",
    "clip-rule",
    "cx",
    "cy",
    "d",
    "dominant-baseline",
    "dx",
    "dy",
    "fill",
    "fill-opacity",
    "fill-rule",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "height",
    "id",
    "letter-spacing",
    "opacity",
    "points",
    "preserveAspectRatio",
    "r",
    "rotate",
    "rx",
    "ry",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "style",
    "text-anchor",
    "textLength",
    "transform",
    "version",
    "viewBox",
    "visibility",
    "width",
    "x",
    "x1",
    "x2",
    "xml:space",
    "y",
    "y1",
    "y2",
];

/// Elements that are visible by themselves.
const SHAPES: &[&str] = &[
    "circle", "ellipse", "image", "line", "path", "polygon", "polyline", "text",
];

/// Drawings are a few levels deep.
const MAX_DEPTH: usize = 200;

pub(crate) struct Drawing {
    pub(crate) svg: String,
    /// Lines, texts and so on.
    pub(crate) shapes: usize,
}

/// A piece of XML. Comments, processing instructions and declarations have none.
enum Token<'a> {
    Text(&'a str),
    CData(&'a str),
    Open {
        name: &'a str,
        attributes: Vec<(&'a str, String)>,
        is_closed: bool,
    },
    Close(&'a str),
}

/// None if there is no `<svg>` in it.
pub(crate) fn sanitize(source: &str) -> Option<Drawing> {
    let mut drawing = Drawing {
        svg: String::with_capacity(source.len() + 100),
        shapes: 0,
    };
    // What is open in the result, ...
    let mut open: Vec<&str> = Vec::new();
    // ... and in an element that is dropped.
    let mut dropped: Vec<&str> = Vec::new();
    let mut css = String::new();
    let mut rest = source;
    while let Some((token, after)) = next_token(rest) {
        rest = after;
        match token {
            Token::Open {
                name,
                attributes,
                is_closed,
            } => {
                let is_root = open.is_empty();
                let is_allowed = ELEMENTS.contains(&name)
                    && (name == "svg") == is_root
                    && open.last() != Some(&"style")
                    && open.len() < MAX_DEPTH;
                if !dropped.is_empty() || !is_allowed {
                    // Text before the root is no reason to drop the root.
                    if !is_closed && !is_root {
                        dropped.push(name);
                    }
                    continue;
                }
                drawing.shapes += usize::from(SHAPES.contains(&name));
                drawing.svg += &format!("<{name}");
                if is_root {
                    drawing.svg += " xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"";
                }
                let attributes = harmless(name, attributes);
                for (name, value) in &attributes {
                    drawing.svg += &format!(" {name}=\"{}\"", escaped(value));
                }
                if is_root && let Some(view_box) = missing_view_box(&attributes) {
                    drawing.svg += &format!(" viewBox=\"{view_box}\"");
                }
                if is_closed {
                    drawing.svg += "/>";
                    if is_root {
                        return Some(drawing);
                    }
                } else {
                    drawing.svg.push('>');
                    open.push(name);
                }
            }
            Token::Close(name) => {
                if !dropped.is_empty() {
                    if let Some(i) = dropped.iter().rposition(|open| *open == name) {
                        dropped.truncate(i);
                    }
                    continue;
                }
                let Some(i) = open.iter().rposition(|open| *open == name) else {
                    continue;
                };
                for name in open.drain(i..).rev() {
                    if name == "style" {
                        drawing.svg += &harmless_css(&std::mem::take(&mut css));
                    }
                    drawing.svg += &format!("</{name}>");
                }
                if open.is_empty() {
                    return Some(drawing);
                }
            }
            Token::Text(_) | Token::CData(_) if open.is_empty() || !dropped.is_empty() => {}
            Token::Text(text) if open.last() == Some(&"style") => css += &decoded(text),
            Token::CData(text) if open.last() == Some(&"style") => css += text,
            Token::Text(text) => drawing.svg += &escaped(&decoded(text)),
            Token::CData(text) => drawing.svg += &escaped(text),
        }
    }
    if open.is_empty() {
        return None;
    }
    // It was cut off.
    for name in open.iter().rev() {
        drawing.svg += &format!("</{name}>");
    }
    Some(drawing)
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_:-.".contains(c)
}

/// Text up to a marker, and what comes after the marker. Everything if there is none.
fn until<'a>(text: &'a str, end: &str) -> (&'a str, &'a str) {
    text.split_once(end).unwrap_or((text, ""))
}

fn next_token(text: &str) -> Option<(Token<'_>, &str)> {
    if text.is_empty() {
        return None;
    }
    let Some(tag) = text.strip_prefix('<') else {
        let end = text.find('<').unwrap_or(text.len());
        return Some((Token::Text(&text[..end]), &text[end..]));
    };
    if let Some(data) = tag.strip_prefix("![CDATA[") {
        let (data, rest) = until(data, "]]>");
        return Some((Token::CData(data), rest));
    }
    if let Some(comment) = tag.strip_prefix("!--") {
        return Some((Token::Text(""), until(comment, "-->").1));
    }
    if let Some(instruction) = tag.strip_prefix('?') {
        return Some((Token::Text(""), until(instruction, "?>").1));
    }
    if tag.starts_with('!') {
        // `<!DOCTYPE svg [ <!ENTITY a "b"> ]>`
        let start = tag.find(['[', '>']).unwrap_or(tag.len());
        let rest = match tag[start..].strip_prefix('[') {
            Some(subset) => until(subset, "]").1,
            None => &tag[start..],
        };
        return Some((Token::Text(""), until(rest, ">").1));
    }
    let name_of = |tag: &'_ str| tag.find(|c| !is_name_char(c)).unwrap_or(tag.len());
    if let Some(tag) = tag.strip_prefix('/') {
        let end = name_of(tag);
        return Some((Token::Close(&tag[..end]), until(&tag[end..], ">").1));
    }
    if !tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        // Not a tag, but a character that should have been escaped.
        return Some((Token::Text(&text[..1]), tag));
    }
    let end = name_of(tag);
    let (name, mut rest) = tag.split_at(end);
    let mut attributes = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("/>") {
            let is_closed = true;
            return Some((
                Token::Open {
                    name,
                    attributes,
                    is_closed,
                },
                after,
            ));
        }
        if rest.is_empty() || rest.starts_with('>') {
            let after = rest.get(1..).unwrap_or_default();
            let is_closed = false;
            return Some((
                Token::Open {
                    name,
                    attributes,
                    is_closed,
                },
                after,
            ));
        }
        let end = name_of(rest);
        if end == 0 {
            // Garbage
            let mut chars = rest.chars();
            chars.next();
            rest = chars.as_str();
            continue;
        }
        let (attribute, after) = rest.split_at(end);
        rest = after.trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        rest = value;
        if let Some(quote) = value.chars().next().filter(|c| ['"', '\''].contains(c)) {
            let (value, after) = until(&value[1..], if quote == '"' { "\"" } else { "'" });
            attributes.push((attribute, decoded(value)));
            rest = after;
        }
    }
}

/// Replaces character references.
fn decoded(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        decoded.push_str(before);
        let reference = after.split_once(';').and_then(|(name, after)| {
            let number = |digits: &str, radix| {
                let code = u32::from_str_radix(digits, radix).ok();
                code.and_then(char::from_u32)
            };
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => match name.strip_prefix('#')? {
                    hex if hex.starts_with(['x', 'X']) => number(&hex[1..], 16)?,
                    digits => number(digits, 10)?,
                },
            };
            Some((c, after))
        });
        let (c, after) = reference.unwrap_or(('&', after));
        decoded.push(c);
        rest = after;
    }
    decoded + rest
}

fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped += "&amp;",
            '<' => escaped += "&lt;",
            '>' => escaped += "&gt;",
            '"' => escaped += "&quot;",
            '\t' | '\n' | '\r' => escaped.push(c),
            // XML has no others.
            c if c.is_control() || "\u{fffe}\u{ffff}".contains(c) => {}
            c => escaped.push(c),
        }
    }
    escaped
}

/// Whether CSS neither loads anything nor hides something behind an escape.
fn is_harmless_css(css: &str) -> bool {
    let css = css.to_ascii_lowercase();
    let suspicious = [
        "url",
        "image",
        "@",
        "\\",
        "<",
        "&",
        "/*",
        "expression",
        "script",
        "behavior",
        "binding",
    ];
    !suspicious.iter().any(|word| css.contains(word))
}

fn harmless_css(css: &str) -> String {
    if is_harmless_css(css) {
        escaped(css)
    } else {
        String::new()
    }
}

/// The attributes to keep, each at most once.
fn harmless<'a>(element: &str, attributes: Vec<(&'a str, String)>) -> Vec<(&'a str, String)> {
    let mut kept: Vec<(&str, String)> = Vec::new();
    for (name, value) in attributes {
        let is_harmless = match name {
            "href" | "xlink:href" => is_harmless_link(element, &value),
            // `url(#clip)`
            "clip-path" => value
                .strip_prefix("url(#")
                .and_then(|value| value.strip_suffix(')'))
                .is_some_and(|id| id.chars().all(is_name_char)),
            name => ATTRIBUTES.contains(&name) && is_harmless_css(&value),
        };
        if is_harmless && !kept.iter().any(|(other, _)| *other == name) {
            kept.push((name, value));
        }
    }
    kept
}

/// Links lead to another part of the drawing. Pictures can be a part of it.
fn is_harmless_link(element: &str, value: &str) -> bool {
    match element {
        "use" => value.starts_with('#'),
        "image" => ["png", "jpeg", "gif", "webp"].iter().any(|format| {
            let data = value.strip_prefix(&format!("data:image/{format};base64,"));
            let is_base64 = |c: char| c.is_ascii_alphanumeric() || "+/=".contains(c);
            data.is_some_and(|data| data.chars().all(|c| is_base64(c) || c.is_whitespace()))
        }),
        _ => false,
    }
}

/// Without it, a drawing is cut off instead of scaled if it is shown in another size.
fn missing_view_box(attributes: &[(&str, String)]) -> Option<String> {
    let value = |name| {
        let (_, value) = attributes.iter().find(|(n, _)| *n == name)?;
        Some(value.trim().trim_end_matches("px"))
    };
    if value("viewBox").is_some() {
        return None;
    }
    let (width, height) = (value("width")?, value("height")?);
    let is_size = |size: &str| {
        size.parse::<f64>()
            .is_ok_and(|size| size > 0.0 && size < 1e9)
    };
    (is_size(width) && is_size(height)).then(|| format!("0 0 {width} {height}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str =
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"";

    /// What becomes of the content of an SVG.
    fn content(text: &str) -> String {
        let svg = sanitize(&format!("<svg>{text}</svg>")).unwrap().svg;
        let content = svg.strip_prefix(&format!("{ROOT}>"));
        content.unwrap().strip_suffix("</svg>").unwrap().into()
    }

    #[test]
    fn drawings_of_xschem_stay_the_same() {
        let body = "<style type=\"text/css\">\n.l0{\n  fill: #000000; fill-opacity: 0.2;\n}\n\
            text {font-family: Sans-Serif;}\n</style>\n\
            <rect class=\"l0\" x=\"0\" y=\"0\" width=\"1000\" height=\"700\"/>\n\
            <path class=\"l4\" d=\"M282.71 329.761L282.71 402.621\"/>\n\
            <circle class=\"l5\" cx=\"1\" cy=\"2\" r=\"3\"/>\n\
            <text fill=\"#00ddff\" xml:space=\"preserve\" font-size=\"27.784\" \
            transform=\"translate(170.826, 377.252)\" style=\"font-weight:bold;\">Vp &lt;1&gt; µ</text>\n";
        let source = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1000\" height=\"700\" version=\"1.1\">\n{body}</svg>\n"
        );
        let drawing = sanitize(&source).unwrap();
        assert_eq!(drawing.shapes, 3);
        let body = body.replace(" type=\"text/css\"", "");
        let expected = format!(
            "{ROOT} width=\"1000\" height=\"700\" version=\"1.1\" viewBox=\"0 0 1000 700\">\n{body}</svg>"
        );
        assert_eq!(drawing.svg, expected);
        // Again, nothing changes.
        assert_eq!(sanitize(&expected).unwrap().svg, expected);
    }

    #[test]
    fn active_content_is_removed() {
        let cases = [
            ("<script>alert(1)</script><g/>", "<g/>"),
            ("<SCRIPT>alert(1)</SCRIPT><g/>", "<g/>"),
            ("<script>if (a<b) { x('</g>') }</script><g/>", "<g/>"),
            ("<script/><g/>", "<g/>"),
            ("<g><script href=\"x.js\"/></g>", "<g></g>"),
            (
                "<foreignObject><body onload=\"x()\"><g/></body></foreignObject>",
                "",
            ),
            ("<a href=\"javascript:x()\"><text>a</text></a>", ""),
            (
                "<g onload=\"x()\" ONCLICK='x()' id=\"a\"/>",
                "<g id=\"a\"/>",
            ),
            ("<g onload=x() id=\"a\"/>", "<g id=\"a\"/>"),
            ("<set attributeName=\"href\" to=\"javascript:x()\"/>", ""),
            (
                "<animate/><handler>x</handler><iframe src=\"x\"></iframe>",
                "",
            ),
            (
                "<use xlink:href=\"https://example.com/a.svg#b\"/>",
                "<use/>",
            ),
            ("<use href=\"#b\"/>", "<use href=\"#b\"/>"),
            ("<image href=\"https://example.com/a.png\"/>", "<image/>"),
            (
                "<image href=\"data:image/svg+xml;base64,AAAA\"/>",
                "<image/>",
            ),
            (
                "<image xlink:href=\"data:image/png;base64,AA+/=\"/>",
                "<image xlink:href=\"data:image/png;base64,AA+/=\"/>",
            ),
            (
                "<path fill=\"url(https://example.com)\" d=\"M0 0\"/>",
                "<path d=\"M0 0\"/>",
            ),
            ("<g style=\"background:u\\72l(x)\"/>", "<g/>"),
            ("<g style=\"background:&#117;rl(x)\"/>", "<g/>"),
            ("<style>@import 'x.css';</style>", "<style></style>"),
            (
                "<style><![CDATA[a{fill:url(x)}]]></style>",
                "<style></style>",
            ),
            (
                "<style>a{}</style><style><script>x</script></style>",
                "<style>a{}</style><style></style>",
            ),
            (
                "<!-- <script>x</script> --><?xml-stylesheet href=\"x\"?><g/>",
                "<g/>",
            ),
            (
                "<![CDATA[<script>x</script>]]>",
                "&lt;script&gt;x&lt;/script&gt;",
            ),
            ("<svg onload=\"x()\"><g/></svg><g/>", "<g/>"),
            (
                "&lt;script&gt;x&lt;/script&gt;",
                "&lt;script&gt;x&lt;/script&gt;",
            ),
            ("<g id='\"><b>x</b>'/>", "<g/>"),
        ];
        for (text, expected) in cases {
            assert_eq!(content(text), expected, "{text}");
        }
    }

    #[test]
    fn damaged_drawings_become_well_formed() {
        assert_eq!(
            content("<text>a < b & c &nbsp;</text>"),
            "<text>a &lt; b &amp; c &amp;nbsp;</text>"
        );
        assert_eq!(content("<g><text>a</g>"), "<g><text>a</text></g>");
        assert_eq!(content("</g><g/>"), "<g/>");
        assert_eq!(content("a\u{1}\u{fffe}b"), "ab");
        for cut in [
            "<svg><g><path d=\"M0",
            "<svg><g><path",
            "<svg><g><!-- a",
            "<svg><g>&#x",
        ] {
            let svg = sanitize(cut).unwrap().svg;
            assert!(svg.ends_with("</g></svg>"), "{svg}");
        }
        let deep = "<g>".repeat(100_000);
        assert!(sanitize(&format!("<svg>{deep}")).unwrap().svg.len() < 10_000);
        for text in ["", "no drawing", "<html><body/></html>", "<!-- <svg/> -->"] {
            assert!(sanitize(text).is_none(), "{text}");
        }
        let doctype =
            "<?xml version=\"1.0\"?>\n<!DOCTYPE svg [ <!ENTITY a \"<script/>\"> ]>\n<svg>&a;</svg>";
        assert!(sanitize(doctype).unwrap().svg.ends_with(">&amp;a;</svg>"));
    }
}

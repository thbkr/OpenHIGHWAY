//! Keeps the obstructions of a packaged block off its pins.
//!
//! The abstract of a finished layout has obstructions over all of each layer that the block uses, also over its
//! pins. Magic reads both as metal that touches, so the LVS of a chip would find all pins of the block shorted.

use std::collections::BTreeMap;
use std::ops::Range;

/// Units per µm of the coordinates, so that they can be compared exactly.
const SCALE: f64 = 1e6;

/// Left, bottom, right, top.
type Rect = [i64; 4];

/// The room in µm without an obstruction around a pin on the given layer: the least spacing of its wires. Less
/// would be a violation in the eyes of a router, and Magic takes metal that only abuts for connected. More is not
/// needed: no wire of another net fits in between.
pub(crate) fn pin_clearance_um(pdk: &str, layer: &str) -> f64 {
    match pdk.trim().to_ascii_lowercase().as_str() {
        "nangate45" => match layer {
            "metal1" => 0.065,
            "metal4" | "metal5" | "metal6" => 0.14,
            "metal7" | "metal8" => 0.4,
            "metal9" | "metal10" => 0.8,
            _ => 0.07,
        },
        "asap7" => match layer {
            "M4" | "M5" => 0.024,
            "M6" | "M7" => 0.032,
            "M8" | "M9" => 0.04,
            _ => 0.018,
        },
        pdk if pdk.starts_with("sky130") => match layer {
            "li1" => 0.17,
            "met3" | "met4" => 0.3,
            "met5" => 1.6,
            _ => 0.14,
        },
        pdk if pdk.starts_with("gf180") => match layer {
            "Metal2" | "Metal3" | "Metal4" => 0.28,
            "Metal5" => 0.46,
            _ => 0.23,
        },
        pdk if pdk.starts_with("ihp-") => match layer {
            "Metal2" | "Metal3" | "Metal4" | "Metal5" => 0.21,
            "TopMetal1" => 1.64,
            "TopMetal2" => 2.0,
            _ => 0.18,
        },
        _ => 0.05,
    }
}

/// Cuts the pins of each macro out of its obstructions on the same layer, with the given room in µm around them.
/// Layers whose obstructions stay clear of the pins are left as they are.
///
/// What is left also gets the room as its `SPACING`. An obstruction counts as a single wide wire otherwise, which
/// has to be further away from others than most wires, also from those that lead to the pins.
pub(crate) fn clear_pins(lef: &str, clearance_um: impl Fn(&str) -> f64) -> String {
    let mut text = String::with_capacity(lef.len());
    let mut copied = 0;
    for Macro { pins, blocks } in read_macros(lef) {
        for block in blocks {
            let carved: Vec<Option<Vec<Rect>>> = block
                .groups
                .iter()
                .map(|group| {
                    let clearance = scaled(clearance_um(group.layer));
                    let pins = pins.get(group.layer).into_iter().flatten();
                    let cuts = pins.map(|&[x0, y0, x1, y1]| {
                        [
                            x0 - clearance,
                            y0 - clearance,
                            x1 + clearance,
                            y1 + clearance,
                        ]
                    });
                    let cuts: Vec<Rect> = cuts.collect();
                    let is_met = |shape: &Rect| cuts.iter().any(|cut| overlaps(shape, cut));
                    let is_met = group.shapes.iter().any(is_met);
                    is_met.then(|| subtract(&group.shapes, &cuts))
                })
                .collect();
            let is_gone = |(group, carved): (&Group, &Option<Vec<Rect>>)| {
                group.others.is_empty() && carved.as_ref().is_some_and(Vec::is_empty)
            };
            if !block.groups.is_empty() && block.groups.iter().zip(&carved).all(is_gone) {
                text += &lef[copied..block.span.start];
                copied = block.span.end;
                continue;
            }
            for (group, carved) in block.groups.iter().zip(&carved) {
                let Some(shapes) = carved else { continue };
                text += &lef[copied..group.span.start];
                copied = group.span.end;
                if is_gone((group, carved)) {
                    continue;
                }
                text += &match group.has_rule {
                    true => format!("{}\n", &lef[group.header.clone()]),
                    false => format!(
                        "LAYER {} SPACING {} ;\n",
                        group.layer,
                        clearance_um(group.layer)
                    ),
                };
                for other in &group.others {
                    text += &format!("        {}\n", &lef[other.clone()]);
                }
                for shape in shapes {
                    let [x0, y0, x1, y1] = shape.map(|side| side as f64 / SCALE);
                    text += &format!("        RECT {x0} {y0} {x1} {y1} ;\n");
                }
                // The space in front of what comes next.
                text += "    ";
            }
        }
    }
    text + &lef[copied..]
}

fn scaled(um: f64) -> i64 {
    (um * SCALE).round() as i64
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// What the shapes cover without the cuts, as rectangles that do not overlap.
fn subtract(shapes: &[Rect], cuts: &[Rect]) -> Vec<Rect> {
    let is_solid = |rect: &&Rect| rect[0] < rect[2] && rect[1] < rect[3];
    // The lowest one last.
    let sorted = |rects: &[Rect]| {
        let mut rects: Vec<Rect> = rects.iter().filter(is_solid).copied().collect();
        rects.sort_unstable_by_key(|rect| std::cmp::Reverse(rect[1]));
        rects
    };
    let (mut shapes, mut cuts) = (sorted(shapes), sorted(cuts));
    let edges = shapes.iter().chain(&cuts).flat_map(|r| [r[1], r[3]]);
    let mut edges: Vec<i64> = edges.collect();
    edges.sort_unstable();
    edges.dedup();

    /// Takes what begins at the height, and drops what ends there.
    fn advance(active: &mut Vec<Rect>, waiting: &mut Vec<Rect>, y: i64) {
        active.retain(|rect| rect[3] > y);
        while let Some(rect) = waiting.pop_if(|rect| rect[1] <= y) {
            active.push(rect);
        }
    }
    let (mut active_shapes, mut active_cuts) = (Vec::new(), Vec::new());
    let mut found = Vec::new();
    // By their sides, where the rectangles begin that go on upwards.
    let mut open: BTreeMap<(i64, i64), i64> = BTreeMap::new();
    for y in edges {
        advance(&mut active_shapes, &mut shapes, y);
        advance(&mut active_cuts, &mut cuts, y);
        let covered = without(union(&active_shapes), &union(&active_cuts));
        let mut next = BTreeMap::new();
        for sides in covered {
            next.insert(sides, open.remove(&sides).unwrap_or(y));
        }
        for ((x0, x1), y0) in std::mem::replace(&mut open, next) {
            found.push([x0, y0, x1, y]);
        }
    }
    found.sort_unstable_by_key(|&[x0, y0, ..]| (y0, x0));
    found
}

/// The parts of a horizontal line that rectangles cover, from left to right.
fn union(rects: &[Rect]) -> Vec<(i64, i64)> {
    let mut sides: Vec<(i64, i64)> = rects.iter().map(|rect| (rect[0], rect[2])).collect();
    sides.sort_unstable();
    let mut joined: Vec<(i64, i64)> = Vec::new();
    for (x0, x1) in sides {
        match joined.last_mut() {
            Some((_, end)) if x0 <= *end => *end = x1.max(*end),
            _ => joined.push((x0, x1)),
        }
    }
    joined
}

fn without(covered: Vec<(i64, i64)>, cuts: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut left = Vec::new();
    for (mut x0, x1) in covered {
        let first = cuts.partition_point(|cut| cut.1 <= x0);
        for &(start, end) in &cuts[first..] {
            if start >= x1 {
                break;
            }
            if start > x0 {
                left.push((x0, start));
            }
            x0 = end;
        }
        if x0 < x1 {
            left.push((x0, x1));
        }
    }
    left
}

#[derive(Default)]
struct Macro<'a> {
    /// The shapes of all pins on each layer.
    pins: BTreeMap<&'a str, Vec<Rect>>,
    blocks: Vec<Block<'a>>,
}

/// The obstructions of a macro.
struct Block<'a> {
    /// From its keyword to after its `END`.
    span: Range<usize>,
    groups: Vec<Group<'a>>,
}

/// The shapes on a layer.
struct Group<'a> {
    layer: &'a str,
    /// The statement that names the layer.
    header: Range<usize>,
    /// Whether the statement already has a spacing, or a width that decides about it.
    has_rule: bool,
    /// From there to the next layer or the end of the block.
    span: Range<usize>,
    shapes: Vec<Rect>,
    /// Statements that are no plain shapes, such as paths.
    others: Vec<Range<usize>>,
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

/// What stands between semicolons: where, and its words.
type Statement<'a> = (Range<usize>, Vec<&'a str>);

impl<'a> Reader<'a> {
    /// The next word, or a semicolon, and where it is. Skips comments.
    fn word(&mut self) -> Option<(usize, &'a str)> {
        loop {
            let rest = self.text[self.at..].trim_start();
            let start = self.text.len() - rest.len();
            let length = match rest.chars().next()? {
                '#' => {
                    self.at = start + rest.find('\n').unwrap_or(rest.len());
                    continue;
                }
                '"' => rest[1..].find('"').map_or(rest.len(), |end| end + 2),
                ';' => 1,
                _ => {
                    let ends = |c: char| c.is_whitespace() || c == ';';
                    rest.find(ends).unwrap_or(rest.len())
                }
            };
            self.at = start + length;
            return Some((start, &rest[..length]));
        }
    }

    /// The words up to the next semicolon, after the first one, which begins at `start`.
    fn statement(&mut self, start: usize, first: &'a str) -> Statement<'a> {
        let mut words = vec![first];
        while let Some((_, word)) = self.word().filter(|(_, word)| *word != ";") {
            words.push(word);
        }
        (start..self.at, words)
    }

    /// The statements of a block up to its `END`.
    fn block(&mut self) -> Vec<Statement<'a>> {
        let mut statements = Vec::new();
        while let Some((start, word)) = self.word().filter(|(_, word)| !is(word, "END")) {
            statements.push(self.statement(start, word));
        }
        statements
    }

    fn read_macro(&mut self) -> Macro<'a> {
        let mut found = Macro::default();
        let name = self.word();
        while let Some((start, word)) = self.word() {
            if is(word, "PIN") {
                self.read_pin(&mut found.pins);
            } else if is(word, "OBS") {
                let statements = self.block();
                let span = start..self.at;
                // The `END` stays with the block if only a layer goes.
                let end = span.end - "END".len();
                let groups = groups(statements, end);
                found.blocks.push(Block { span, groups });
            } else if is(word, "DENSITY") {
                self.block();
            } else if is(word, "END") {
                let end = self.word();
                if end.map(|end| end.1) == name.map(|name| name.1) {
                    break;
                }
            } else {
                self.statement(start, word);
            }
        }
        found
    }

    fn read_pin(&mut self, pins: &mut BTreeMap<&'a str, Vec<Rect>>) {
        self.word();
        while let Some((start, word)) = self.word() {
            if is(word, "PORT") {
                for group in groups(self.block(), 0) {
                    pins.entry(group.layer).or_default().extend(group.shapes);
                }
            } else if is(word, "END") {
                self.word();
                break;
            } else {
                self.statement(start, word);
            }
        }
    }
}

fn is(word: &str, keyword: &str) -> bool {
    word.eq_ignore_ascii_case(keyword)
}

fn read_macros(text: &str) -> Vec<Macro<'_>> {
    let mut reader = Reader { text, at: 0 };
    let mut macros = Vec::new();
    while let Some((start, word)) = reader.word() {
        if is(word, "MACRO") {
            macros.push(reader.read_macro());
        } else if is(word, "END") {
            reader.word();
        } else {
            reader.statement(start, word);
        }
    }
    macros
}

/// Sorts the statements of a block that ends at `end` by their layers.
fn groups(statements: Vec<Statement>, end: usize) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (span, words) in statements {
        if is(words[0], "LAYER") {
            if let Some(before) = groups.last_mut() {
                before.span.end = span.start;
            }
            groups.push(Group {
                layer: words.get(1).copied().unwrap_or_default(),
                header: span.clone(),
                has_rule: words.len() > 2,
                span: span.start..end,
                shapes: vec![],
                others: vec![],
            });
            continue;
        }
        let Some(group) = groups.last_mut() else {
            continue;
        };
        match shapes(&words) {
            Some(shapes) => group.shapes.extend(shapes),
            None => group.others.push(span),
        }
    }
    groups
}

/// The rectangles of a statement. A mask makes no difference, since an obstruction without one is for all.
fn shapes(words: &[&str]) -> Option<Vec<Rect>> {
    let (kind, mut rest) = words.split_first()?;
    if let [mask, _, more @ ..] = rest
        && is(mask, "MASK")
    {
        rest = more;
    }
    let is_repeated = rest.first().is_some_and(|word| is(word, "ITERATE"));
    let rest = &rest[usize::from(is_repeated)..];
    let numbers = |words: &[&str]| -> Option<Vec<i64>> {
        let numbers = words.iter().map(|word| word.parse::<f64>().ok());
        let numbers = numbers.map(|number| number.filter(|n| n.is_finite()).map(scaled));
        numbers.collect()
    };
    let count = rest.iter().take_while(|word| !is(word, "DO")).count();
    let (corners, pattern) = rest.split_at(count);
    let corners = numbers(corners)?;
    let one = match (is(kind, "RECT"), is(kind, "POLYGON")) {
        (true, _) => {
            let [x0, y0, x1, y1] = corners[..] else {
                return None;
            };
            vec![[x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]]
        }
        (_, true) => polygon(&corners)?,
        _ => return None,
    };
    if !is_repeated {
        return pattern.is_empty().then_some(one);
    }
    // `DO columns BY rows STEP dx dy`
    let [_, columns, _, rows, _, dx, dy] = pattern[..] else {
        return None;
    };
    let (columns, rows): (i64, i64) = (columns.parse().ok()?, rows.parse().ok()?);
    let [dx, dy] = numbers(&[dx, dy])?.try_into().ok()?;
    let steps = (0..rows).flat_map(|row| (0..columns).map(move |column| (column * dx, row * dy)));
    let moved = steps.flat_map(|(dx, dy)| {
        let shapes = one.iter();
        shapes.map(move |[x0, y0, x1, y1]| [x0 + dx, y0 + dy, x1 + dx, y1 + dy])
    });
    Some(moved.collect())
}

/// Rectangles that cover a polygon: exactly, unless it has slanted sides.
fn polygon(corners: &[i64]) -> Option<Vec<Rect>> {
    if corners.len() < 6 || !corners.len().is_multiple_of(2) {
        return None;
    }
    let points: Vec<[i64; 2]> = corners.chunks(2).map(|p| [p[0], p[1]]).collect();
    let next = points.iter().cycle().skip(1);
    let sides: Vec<_> = points.iter().zip(next).map(|(a, b)| (*a, *b)).collect();
    let mut heights: Vec<i64> = points.iter().map(|point| point[1]).collect();
    heights.sort_unstable();
    heights.dedup();
    let mut found = Vec::new();
    for slab in heights.windows(2) {
        let (y0, y1) = (slab[0], slab[1]);
        let crossing = sides.iter().filter_map(|(a, b)| {
            let (low, high) = if a[1] < b[1] { (a, b) } else { (b, a) };
            if low[1] > y0 || high[1] < y1 {
                return None;
            }
            let (width, height) = ((high[0] - low[0]) as f64, (high[1] - low[1]) as f64);
            let at = |y: i64| low[0] as f64 + width * (y - low[1]) as f64 / height;
            Some([at(y0), at(y1)])
        });
        let mut crossing: Vec<[f64; 2]> = crossing.collect();
        crossing.sort_by(|a, b| (a[0] + a[1]).total_cmp(&(b[0] + b[1])));
        for pair in crossing.chunks_exact(2) {
            let left = pair[0][0].min(pair[0][1]).floor() as i64;
            let right = pair[1][0].max(pair[1][1]).ceil() as i64;
            found.push([left, y0, right, y1]);
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A macro of 10 x 10 µm with these shapes of a pin, and these obstructions.
    fn lef(pin: &str, obstructions: &str) -> String {
        format!(
            "MACRO blk\n  SIZE 10 BY 10 ;\n  PIN a\n    DIRECTION INPUT ;\n    PORT\n{pin}    END\n  END a\n  OBS\n{obstructions}  END\nEND blk\nEND LIBRARY\n"
        )
    }

    /// The obstructions on a layer, in µm.
    fn obstructions(lef: &str, layer: &str) -> Vec<[f64; 4]> {
        let macros = read_macros(lef);
        let groups = macros[0].blocks.iter().flat_map(|block| &block.groups);
        let shapes = groups
            .filter(|group| group.layer == layer)
            .flat_map(|group| &group.shapes);
        let shapes = shapes.map(|shape| shape.map(|side| side as f64 / SCALE));
        shapes.collect()
    }

    #[test]
    fn pins_get_room_in_the_obstruction() {
        let before = lef(
            "      LAYER met2 ;\n        RECT 4 0 5 1 ;\n",
            "    LAYER met1 ;\n     RECT 0 0 10 10 ;\n    LAYER met2 ;\n     RECT 0 0 10 10 ;\n",
        );
        let after = clear_pins(&before, |_| 0.5);
        assert_eq!(obstructions(&after, "met1"), [[0.0, 0.0, 10.0, 10.0]]);
        assert_eq!(
            obstructions(&after, "met2"),
            [
                [0.0, 0.0, 3.5, 1.5],
                [5.5, 0.0, 10.0, 1.5],
                [0.0, 1.5, 10.0, 10.0]
            ]
        );
        assert!(after.contains("    LAYER met2 SPACING 0.5 ;\n"), "{after}");
        // Nothing else has changed, and there is nothing left to do.
        let start = before.find("    LAYER met2 ;\n     RECT 0").unwrap();
        assert_eq!(after[..start], before[..start]);
        assert!(
            after.ends_with("10 10 ;\n    END\nEND blk\nEND LIBRARY\n"),
            "{after}"
        );
        assert_eq!(clear_pins(&after, |_| 0.5), after);
    }

    #[test]
    fn room_depends_on_the_layer() {
        for (pdk, layer, expected) in [
            ("sky130hd", "met2", 0.14),
            ("sky130A", "met3", 0.3),
            ("gf180", "Metal1", 0.23),
            ("gf180mcuD", "Metal4", 0.28),
            ("ihp-sg13g2", "Metal1", 0.18),
            ("ihp-sg13g2", "TopMetal1", 1.64),
            ("nangate45", "metal3", 0.07),
            ("nangate45", "metal6", 0.14),
            ("asap7", "M2", 0.018),
            ("asap7", "M5", 0.024),
            ("own", "M1", 0.05),
        ] {
            assert_eq!(pin_clearance_um(pdk, layer), expected, "{pdk} {layer}");
        }
        let both = |shape: &str| format!("LAYER met2 ; {shape}\nLAYER met3 ; {shape}\n");
        let text = lef(&both("RECT 4 4 6 6 ;"), &both("RECT 0 0 10 10 ;"));
        let carved = clear_pins(&text, |layer| pin_clearance_um("sky130hd", layer));
        assert_eq!(obstructions(&carved, "met2")[1], [0.0, 3.86, 3.86, 6.14]);
        assert_eq!(obstructions(&carved, "met3")[1], [0.0, 3.7, 3.7, 6.3]);
    }

    #[test]
    fn all_shapes_of_pins_count() {
        let everywhere = "    LAYER m ;\n     RECT 0 0 10 10 ;\n";
        for (pin, expected) in [
            // Columns of vias, in two rows.
            (
                "RECT MASK 1 ITERATE 1 1 2 2 DO 3 BY 2 STEP 3 5 ;",
                100.0 - 6.0 * 4.0,
            ),
            // An L with its inner corner at 4 4. The room around it covers a part of the corner.
            (
                "POLYGON 1 1 8 1 8 4 4 4 4 8 1 8 ;",
                100.0 - (8.0 * 4.0 + 4.0 * 4.0),
            ),
            // A triangle is cut out with the height of its slabs.
            ("POLYGON 2 2 6 2 6 4 ;", 100.0 - 5.0 * 3.0),
            ("RECT 9 9 3 5 ;", 100.0 - 7.0 * 5.0),
        ] {
            let carved = clear_pins(&lef(&format!("LAYER m ; {pin}\n"), everywhere), |_| 0.5);
            let shapes = obstructions(&carved, "m");
            let area: f64 = shapes.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum();
            assert!((area - expected).abs() < 1e-6, "{pin}: {area}\n{carved}");
        }
    }

    #[test]
    fn layers_without_a_conflict_stay_as_they_are() {
        let pin = "      LAYER met2 ;\n        RECT 4 0 5 1 ;\n";
        for shapes in [
            // Another layer
            "    LAYER met3 ;\n     RECT 0 0 10 10 ;\n",
            // Far enough away, and with a syntax of their own
            "    LAYER met2 SPACING 0.1 ; RECT MASK 2 0 1.5 10 10 ;\n     PATH 1 1 1 5 ;\n",
            "",
        ] {
            let text = lef(pin, shapes);
            assert_eq!(clear_pins(&text, |_| 0.5), text);
        }
        // Technology files have other statements with these names.
        let technology = "LAYER met2\n  TYPE ROUTING ;\nEND met2\n# MACRO x\nEND LIBRARY\n";
        assert_eq!(clear_pins(technology, |_| 0.5), technology);
    }

    #[test]
    fn layers_without_anything_left_are_gone() {
        let pin = "      LAYER met2 ;\n        RECT 0 0 10 10 ;\n";
        let whole = "    LAYER met2 ;\n     RECT 0 0 10 10 ;\n";
        let other = "    LAYER met1 ;\n     RECT 0 0 10 10 ;\n";
        let text = clear_pins(&lef(pin, &format!("{whole}{other}")), |_| 0.1);
        assert!(text.contains("OBS\n    LAYER met1 ;"), "{text}");
        assert_eq!(text.matches("met2").count(), 1, "{text}");
        let text = clear_pins(&lef(pin, whole), |_| 0.1);
        assert!(!text.contains("OBS") && text.contains("END blk"), "{text}");
        // What cannot be cut stays, and so does its layer with its settings.
        let path =
            "    LAYER met2 DESIGNRULEWIDTH 0.2 ;\n     RECT 1 1 9 9 ;\n     PATH 1 1 1 5 ;\n";
        let text = clear_pins(&lef(pin, path), |_| 0.1);
        assert!(
            text.contains("LAYER met2 DESIGNRULEWIDTH 0.2 ;\n        PATH 1 1 1 5 ;\n"),
            "{text}"
        );
        assert!(!text.contains("RECT 1 1"), "{text}");
    }

    /// Compares with a grid, on which each square is either covered or not.
    #[test]
    fn many_shapes_are_cut_exactly() {
        const SIZE: i64 = 24;
        let mut state = 7_u32;
        let mut random = |limit: i64| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            i64::from(state >> 16) % limit
        };
        for _ in 0..200 {
            let mut rects = |count: i64| -> Vec<Rect> {
                let rects = (0..count).map(|_| {
                    let (x, y) = (random(SIZE), random(SIZE));
                    [x, y, x + random(9), y + random(9)]
                });
                rects.collect()
            };
            let (shapes, cuts) = (rects(6), rects(8));
            let count = |rects: &[Rect], x, y| {
                let covers = |r: &&Rect| r[0] <= x && x < r[2] && r[1] <= y && y < r[3];
                rects.iter().filter(covers).count()
            };
            let left = subtract(&shapes, &cuts);
            for (x, y) in (0..2 * SIZE).flat_map(|x| (0..2 * SIZE).map(move |y| (x, y))) {
                let expected = count(&shapes, x, y) > 0 && count(&cuts, x, y) == 0;
                assert_eq!(count(&left, x, y), usize::from(expected), "{x} {y}");
            }
        }
    }
}

//! Reads the size and the pins of macros from their LEF files.

use openhighway_core::{CoreError, MacroLefInfo, MacroPinGeometry, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::iter::Peekable;

use crate::Workspace;
use crate::supply::{is_bulk, is_main_ground, is_main_power, is_metal_layer, sort_supply_pins};

/// Lower-left and upper-right corner in µm.
type Area = [f64; 4];

/// Size, class and pins of the macro in a LEF file of the workspace. If there are several, it is the
/// one that has the name of the file, or else the first one.
pub fn inspect_macro_lef(workspace: &Workspace, lef_path: &str) -> Result<MacroLefInfo> {
    let path = workspace.relative_path(lef_path)?;
    let (stem, extension) = path.rsplit_once('.').unwrap_or((&path, ""));
    if !extension.eq_ignore_ascii_case("lef") {
        return Err(CoreError::Config(format!("'{path}' is not a .lef file")));
    }
    let name = stem.rsplit('/').next().unwrap_or(stem);
    macro_info(workspace, &path, name)
}

/// Reads the macro with a name from a LEF file. None if the file only has others.
pub fn named_macro(
    workspace: &Workspace,
    lef_path: &str,
    name: &str,
) -> Result<Option<MacroLefInfo>> {
    let info = macro_info(workspace, &workspace.relative_path(lef_path)?, name)?;
    Ok(Some(info).filter(|info| info.macro_name == name))
}

fn macro_info(workspace: &Workspace, path: &str, name: &str) -> Result<MacroLefInfo> {
    find_macro(&read(workspace, path)?, path, name)
}

/// Memories have a shape for every wire, so their files can have many megabytes.
const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Has the size of the first macro, unless there is an unusual amount of text before it.
const START_BYTES: u64 = 64 * 1024;

fn read(workspace: &Workspace, path: &str) -> Result<String> {
    let bytes = workspace.read_start(path, MAX_BYTES + 1)?;
    if bytes.len() as u64 > MAX_BYTES {
        let limit = MAX_BYTES / (1024 * 1024);
        return Err(CoreError::Config(format!(
            "'{path}' has more than {limit} MiB"
        )));
    }
    Ok(text(bytes))
}

/// Comments in other encodings do not matter.
fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// The macro with a name in the text of a LEF file, or else the first one. `path` is only told in messages.
pub fn find_macro(text: &str, path: &str, name: &str) -> Result<MacroLefInfo> {
    let invalid = |problem| CoreError::Config(format!("'{path}' {problem}"));
    let mut reader = Reader::new(text);
    let mut first = None;
    while let Some(found) = reader.next_macro().map_err(invalid)? {
        if found.macro_name == name {
            first = Some(found);
            break;
        }
        first.get_or_insert(found);
    }
    let mut found =
        first.ok_or_else(|| invalid("has no MACRO, so it is not the LEF of one".into()))?;
    found.lef_path = path.into();
    Ok(found)
}

/// The hard macros in the text of a LEF file, as opposed to the cells of a library. Ends at the first
/// mistake.
pub(crate) fn block_macros(text: &str) -> Vec<MacroLefInfo> {
    let mut reader = Reader::new(text);
    let macros = std::iter::from_fn(|| reader.next_macro().ok().flatten());
    let is_block = |info: &MacroLefInfo| {
        let class = info.class_name.as_deref().unwrap_or("BLOCK");
        class.to_ascii_uppercase().starts_with("BLOCK")
    };
    macros.filter(is_block).collect()
}

/// Name, width and height of the macro in a file that has a name, or else of the first one. Reads
/// only the start of the file if that is enough.
pub fn macro_size(workspace: &Workspace, path: &str, name: &str) -> Result<(String, [f64; 2])> {
    let mut start = workspace.read_start(path, START_BYTES)?;
    // The last line may be incomplete.
    start.truncate(start.iter().rposition(|b| *b == b'\n').unwrap_or(0));
    if let Ok(Some((found, size))) = Reader::new(&text(start)).first_size()
        && found == name
    {
        return Ok((name.into(), size));
    }
    let found = find_macro(&read(workspace, path)?, path, name)?;
    Ok((found.macro_name, [found.width_um, found.height_um]))
}

/// How far the shapes of some pins of a macro reach along x and y on each layer, in µm: a wire along x
/// only counts for x, and one that is as wide as long for neither. `pins` has groups of pins, and the
/// result has the layers of each. They are empty if the file has no such macro.
pub fn pin_extents<const N: usize>(
    workspace: &Workspace,
    path: &str,
    name: &str,
    pins: [&[&str]; N],
) -> Result<[BTreeMap<String, [f64; 2]>; N]> {
    let mut extents = [(); N].map(|()| BTreeMap::new());
    for (pin, layer, [x0, y0, x1, y1]) in pin_shapes(workspace, path, name)? {
        let mut groups = pins.iter();
        let Some(group) = groups.position(|pins| pins.contains(&pin.as_str())) else {
            continue;
        };
        let along: &mut [f64; 2] = extents[group].entry(layer).or_default();
        let excess = (x1 - x0) - (y1 - y0);
        along[0] += excess.max(0.0);
        along[1] += (-excess).max(0.0);
    }
    Ok(extents)
}

/// Pin, layer and area of the shapes of the pins of a macro, relative to its origin. Empty if the file has
/// no such macro.
pub fn pin_shapes(
    workspace: &Workspace,
    path: &str,
    name: &str,
) -> Result<Vec<(String, String, Area)>> {
    let text = read(workspace, &workspace.relative_path(path)?)?;
    let mut reader = Reader::new(&text);
    reader.is_collecting = true;
    while let Ok(Some(found)) = reader.next_macro() {
        let shapes = std::mem::take(&mut reader.collected);
        if found.macro_name == name {
            let shapes = shapes.into_iter();
            let shapes = shapes.map(|(pin, layer, area)| (pin.into(), layer.into(), area));
            return Ok(shapes.collect());
        }
    }
    Ok(vec![])
}

/// The layers that the pins and obstructions of a macro have shapes on. Of several macros in the file, it is
/// the one with the name, or else the first one.
pub fn macro_layers(workspace: &Workspace, path: &str, name: &str) -> Result<BTreeSet<String>> {
    let path = workspace.relative_path(path)?;
    let text = read(workspace, &path)?;
    let mut reader = Reader::new(&text);
    let mut first = None;
    loop {
        let found = reader.next_macro();
        let found = found.map_err(|problem| CoreError::Config(format!("'{path}' {problem}")))?;
        let Some(found) = found else { break };
        let layers = std::mem::take(&mut reader.layers);
        if found.macro_name == name {
            first = Some(layers);
            break;
        }
        first.get_or_insert(layers);
    }
    let layers = first.unwrap_or_default().into_iter();
    Ok(layers.map(String::from).collect())
}

type Parsed<T> = std::result::Result<T, String>;

/// What a pin is for, as far as it matters for the power grid.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PinUse {
    Power,
    Ground,
    Other,
}

/// What a macro has at a pin.
struct Supply {
    pin_use: PinUse,
    /// Whether it has a shape on a layer for wires.
    has_metal: bool,
}

/// The pins with a use, the best one for a power grid first. If there are none, or only connections of
/// wells, also those with a usual name.
fn supply_pins(
    pins: &[(&str, Supply)],
    wanted: PinUse,
    is_main: impl Fn(&str) -> bool,
) -> Vec<String> {
    let names = |pin_use: PinUse| {
        let pins = pins.iter().filter(move |(_, pin)| pin.pin_use == pin_use);
        pins.map(|(name, _)| name.to_string())
    };
    let mut found: Vec<String> = names(wanted).collect();
    if found.iter().all(|name| is_bulk(name)) {
        found.extend(names(PinUse::Other).filter(|name| is_main(name)));
    }
    sort_supply_pins(&mut found, |name| {
        let pin = pins.iter().find(|(pin, _)| *pin == name);
        pin.is_some_and(|(_, pin)| pin.has_metal)
    });
    found
}

/// Words and semicolons, without comments, and the line of each.
struct Tokens<'a> {
    lines: std::iter::Enumerate<std::str::Lines<'a>>,
    rest: &'a str,
    line: usize,
}

impl<'a> Iterator for Tokens<'a> {
    type Item = (usize, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            self.rest = self.rest.trim_start();
            if self.rest.is_empty() || self.rest.starts_with('#') {
                let (index, line) = self.lines.next()?;
                (self.line, self.rest) = (index + 1, line);
                continue;
            }
            let end = match self.rest.strip_prefix('"') {
                Some(quoted) => quoted.find('"').map_or(self.rest.len(), |i| i + 2),
                None if self.rest.starts_with(';') => 1,
                // Some generators leave out the space in front of it.
                None => {
                    let ends = |c: char| c.is_whitespace() || c == ';';
                    self.rest.find(ends).unwrap_or(self.rest.len())
                }
            };
            let (token, rest) = self.rest.split_at(end);
            self.rest = rest;
            return Some((self.line, token));
        }
    }
}

struct Reader<'a> {
    tokens: Peekable<Tokens<'a>>,
    /// Whether to keep the shapes of pins, which most callers do not need.
    is_collecting: bool,
    /// Pin, layer and area of shapes, relative to the origin of the macro.
    collected: Vec<(&'a str, &'a str, Area)>,
    /// Whether the current pin has a shape on a layer for wires.
    has_metal: bool,
    /// Those with a shape of the current macro.
    layers: BTreeSet<&'a str>,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        let tokens = Tokens {
            lines: text.lines().enumerate(),
            rest: "",
            line: 0,
        };
        Self {
            tokens: tokens.peekable(),
            is_collecting: false,
            collected: vec![],
            has_metal: false,
            layers: BTreeSet::new(),
        }
    }

    /// The first word of a statement or block.
    fn keyword(&mut self) -> Option<(usize, String)> {
        let (line, word) = self.tokens.next()?;
        Some((line, word.to_ascii_uppercase()))
    }

    fn word(&mut self, line: usize) -> Parsed<&'a str> {
        match self.tokens.next() {
            Some((_, word)) if word != ";" => Ok(word),
            _ => Err(format!("has an incomplete statement in line {line}")),
        }
    }

    /// The rest of a statement, up to its semicolon.
    fn statement(&mut self) -> Vec<&'a str> {
        let words = self.tokens.by_ref().map(|(_, word)| word);
        words.take_while(|word| *word != ";").collect()
    }

    fn next_macro(&mut self) -> Parsed<Option<MacroLefInfo>> {
        let line = self.skip_to_macro();
        line.map(|line| self.read_macro(line)).transpose()
    }

    /// Name and size of the first macro. None if the size does not come before the pins.
    fn first_size(&mut self) -> Parsed<Option<(&'a str, [f64; 2])>> {
        let Some(line) = self.skip_to_macro() else {
            return Ok(None);
        };
        let name = self.word(line)?;
        while let Some((line, keyword)) = self.keyword() {
            match keyword.as_str() {
                "SIZE" => return self.size(line).map(|size| Some((name, size))),
                "PIN" | "OBS" | "DENSITY" | "END" => break,
                _ => _ = self.statement(),
            }
        }
        Ok(None)
    }

    /// Returns the line of the next macro, after its keyword.
    fn skip_to_macro(&mut self) -> Option<usize> {
        while let Some((line, keyword)) = self.keyword() {
            match keyword.as_str() {
                "MACRO" => return Some(line),
                // Blocks with a syntax of their own, in which `MACRO` means something else.
                "PROPERTYDEFINITIONS" => {
                    while let Some((_, word)) = self.tokens.next() {
                        if word == "END" {
                            self.tokens.next();
                            break;
                        }
                    }
                }
                "BEGINEXT" => {
                    self.tokens.by_ref().find(|(_, word)| *word == "ENDEXT");
                }
                // The name of a layer, via, site or library, or nothing.
                "END" => {
                    self.tokens.next();
                }
                // Blocks such as `LAYER met1` begin without a semicolon, so this takes their first
                // statement as well.
                _ => {
                    self.tokens.by_ref().find(|(_, word)| *word == ";");
                }
            }
        }
        None
    }

    /// `width BY height ;`
    fn size(&mut self, line: usize) -> Parsed<[f64; 2]> {
        let words = self.statement();
        let sides = match words[..] {
            [width, by, height] if by.eq_ignore_ascii_case("BY") => {
                numbers(&[width, height], line)?
            }
            _ => return Err(format!("needs 'SIZE width BY height ;' in line {line}")),
        };
        if sides.iter().all(|side| *side > 0.0) {
            Ok(sides)
        } else {
            Err(format!("has a macro without an area in line {line}"))
        }
    }

    fn read_macro(&mut self, line: usize) -> Parsed<MacroLefInfo> {
        let name = self.word(line)?;
        let (mut size, mut origin, mut class_name) = (None, [0.0; 2], None);
        let mut pins: Vec<MacroPinGeometry> = Vec::new();
        let mut supplies = Vec::new();
        loop {
            let (line, keyword) = self
                .keyword()
                .ok_or_else(|| format!("ends within the macro '{name}'"))?;
            match keyword.as_str() {
                "END" => {
                    let end = self.word(line)?;
                    if end != name {
                        return Err(format!(
                            "has 'END {end}' instead of 'END {name}' in line {line}"
                        ));
                    }
                    break;
                }
                "CLASS" => class_name = Some(self.statement().join(" ")),
                "ORIGIN" => origin = numbers(&self.statement(), line)?,
                "SIZE" => size = Some(self.size(line)?),
                "PIN" => {
                    let (pin, supply) = self.read_pin(line)?;
                    pins.push(pin);
                    supplies.push(supply);
                }
                // They end with a plain `END`.
                "OBS" | "DENSITY" => {
                    self.shapes(&keyword, "")?;
                }
                _ => {
                    self.statement();
                }
            }
        }
        let [width_um, height_um]: [f64; 2] =
            size.ok_or_else(|| format!("does not tell the SIZE of the macro '{name}'"))?;
        // Shapes are relative to the origin, which is not always the lower-left corner.
        for bounds in pins.iter_mut().filter_map(|pin| pin.bounds_um.as_mut()) {
            for (i, side) in bounds.iter_mut().enumerate() {
                *side = rounded(*side + origin[i % 2]);
            }
        }
        let names = pins.iter().map(|pin| pin.name.as_str());
        let supplies: Vec<(&str, Supply)> = names.zip(supplies).collect();
        let power_pins = supply_pins(&supplies, PinUse::Power, is_main_power);
        let ground_pins = supply_pins(&supplies, PinUse::Ground, is_main_ground);
        Ok(MacroLefInfo {
            lef_path: String::new(),
            macro_name: name.into(),
            width_um,
            height_um,
            class_name: class_name.filter(|class: &String| !class.is_empty()),
            pins,
            power_pins,
            ground_pins,
        })
    }

    fn read_pin(&mut self, line: usize) -> Parsed<(MacroPinGeometry, Supply)> {
        let mut pin_use = PinUse::Other;
        self.has_metal = false;
        let name = self.word(line)?;
        let mut pin = MacroPinGeometry {
            name: name.into(),
            direction: None,
            layer: None,
            bounds_um: None,
        };
        loop {
            let (line, keyword) = self
                .keyword()
                .ok_or_else(|| format!("ends within the pin '{}'", pin.name))?;
            match keyword.as_str() {
                "END" => {
                    let end = self.word(line)?;
                    if end != pin.name {
                        return Err(format!(
                            "has 'END {end}' instead of 'END {}' in line {line}",
                            pin.name
                        ));
                    }
                    let has_metal = self.has_metal;
                    return Ok((pin, Supply { pin_use, has_metal }));
                }
                // `OUTPUT TRISTATE` has two words.
                "DIRECTION" => pin.direction = Some(self.statement().join(" ").to_uppercase()),
                "USE" => {
                    let word = self.statement().first().map(|word| word.to_uppercase());
                    pin_use = match word.as_deref() {
                        Some("POWER") => PinUse::Power,
                        Some("GROUND") => PinUse::Ground,
                        _ => PinUse::Other,
                    };
                }
                "PORT" => {
                    let (layer, bounds) = self.shapes(&keyword, name)?;
                    pin.layer = pin.layer.or(layer);
                    pin.bounds_um = join(pin.bounds_um, bounds);
                }
                _ => {
                    self.statement();
                }
            }
        }
    }

    /// Reads a block of shapes, maybe of a pin: the first layer that has some, and the bounds of all.
    fn shapes(&mut self, block: &str, pin: &'a str) -> Parsed<(Option<String>, Option<Area>)> {
        let (mut current, mut layer, mut bounds) = (None, None, None);
        loop {
            let (line, keyword) = self
                .keyword()
                .ok_or_else(|| format!("ends within {block}"))?;
            let shape = match keyword.as_str() {
                "END" => return Ok((layer, bounds)),
                "LAYER" => {
                    current = self.statement().first().copied();
                    continue;
                }
                // `RECT` in these blocks has another meaning.
                _ if block != "PORT" => {
                    self.statement();
                    if block == "OBS" {
                        self.layers.extend(current);
                    }
                    continue;
                }
                "RECT" => rectangle(&self.statement(), line)?,
                "POLYGON" => polygon(&self.statement(), line)?,
                _ => {
                    self.statement();
                    continue;
                }
            };
            if layer.is_none() {
                layer = current.map(String::from);
            }
            self.has_metal |= current.is_some_and(is_metal_layer);
            self.layers.extend(current);
            if let Some(layer) = current.filter(|_| self.is_collecting) {
                self.collected.push((pin, layer, shape));
            }
            bounds = join(bounds, Some(shape));
        }
    }
}

/// `[MASK n] x0 y0 x1 y1`, or `ITERATE x0 y0 x1 y1 DO columns BY rows STEP dx dy`.
fn rectangle(words: &[&str], line: usize) -> Parsed<Area> {
    let words = without_mask(words);
    let (words, repeated) = match words {
        [first, rest @ ..] if first.eq_ignore_ascii_case("ITERATE") => (rest, true),
        _ => (words, false),
    };
    let corners: Vec<&str> = words.iter().copied().take(4).collect();
    let [x0, y0, x1, y1] = numbers(&corners, line)?;
    let mut area = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
    if repeated && let [_, columns, _, rows, _, dx, dy] = words[4..] {
        let [columns, rows, dx, dy] = numbers(&[columns, rows, dx, dy], line)?;
        area[2] += (columns - 1.0).max(0.0) * dx;
        area[3] += (rows - 1.0).max(0.0) * dy;
    }
    Ok(area)
}

fn polygon(words: &[&str], line: usize) -> Parsed<Area> {
    let words = without_mask(words);
    if words.len() < 6 || !words.len().is_multiple_of(2) {
        return Err(format!("has an incomplete polygon in line {line}"));
    }
    let mut bounds = None;
    for point in words.chunks(2) {
        let [x, y] = numbers(point, line)?;
        bounds = join(bounds, Some([x, y, x, y]));
    }
    Ok(bounds.expect("there are points"))
}

fn without_mask<'a, 'b>(words: &'a [&'b str]) -> &'a [&'b str] {
    match words {
        [mask, _, rest @ ..] if mask.eq_ignore_ascii_case("MASK") => rest,
        _ => words,
    }
}

fn numbers<const N: usize>(words: &[&str], line: usize) -> Parsed<[f64; N]> {
    let number = |word: &&str| word.parse().ok().filter(|n: &f64| n.is_finite());
    let numbers: Option<Vec<f64>> = words.iter().map(number).collect();
    let numbers = numbers.and_then(|numbers| numbers.try_into().ok());
    numbers.ok_or_else(|| {
        let words = words.join(" ");
        format!("needs {N} numbers instead of '{words}' in line {line}")
    })
}

fn join(a: Option<Area>, b: Option<Area>) -> Option<Area> {
    match (a, b) {
        (Some(a), Some(b)) => Some([
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]),
        (a, b) => a.or(b),
    }
}

/// Without the noise of floating point numbers.
fn rounded(number: f64) -> f64 {
    (number * 1e6).round() / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Fixture;

    #[test]
    fn layers_of_a_macro_are_those_with_its_shapes() {
        let fixture = Fixture::new();
        let block = |name: &str, pin: &str, obstruction: &str| {
            format!(
                "MACRO {name}\n CLASS BLOCK ;\n SIZE 10 BY 10 ;\n PIN a\n  PORT\n   LAYER {pin} ;\n    RECT 0 0 1 1 ;\n  END\n END a\n OBS\n  LAYER {obstruction} ;\n   RECT 2 2 9 9 ;\n END\nEND {name}\n"
            )
        };
        // The technology has all layers, which says nothing about the macros.
        let text = format!(
            "LAYER met5\n TYPE ROUTING ;\nEND met5\n{}{}",
            block("low", "met1", "met2"),
            block("high", "met4", "met5")
        );
        fixture.put("ip/two.lef", &text);
        fixture.put("ip/broken.lef", "MACRO low\n SIZE 10 BY ;\nEND low\n");
        let workspace = Workspace::open(&fixture.root).unwrap();
        let layers = |path: &str, name: &str| {
            let layers = macro_layers(&workspace, path, name)?;
            Result::Ok(layers.into_iter().collect::<Vec<_>>().join(" "))
        };
        assert_eq!(layers("ip/two.lef", "low").unwrap(), "met1 met2");
        assert_eq!(layers("ip/two.lef", "high").unwrap(), "met4 met5");
        // As if it had another name in the project.
        assert_eq!(layers("ip/two.lef", "other").unwrap(), "met1 met2");
        for path in ["ip/broken.lef", "ip/missing.lef", "../outside/secret.txt"] {
            assert!(layers(path, "low").is_err(), "{path}");
        }
    }
}

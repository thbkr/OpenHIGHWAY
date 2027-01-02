//! Where the devices and nets of a schematic are in its drawing, so that they can be selected there.
//!
//! The schematic tells which symbols are placed where. Xschem, which has read them, adds their types, names
//! in the netlist and sizes, and the part of the sheet that the drawing shows.

use openhighway_core::{SchematicProbeKind, SchematicProbeTarget};
use std::collections::HashMap;

/// Commands for Xschem after it has made the drawing: a marked line for the view, and one for each instance.
/// A problem with one of them is none of the drawing. There must be no single quotes.
///
/// The name of an instance in the netlist begins with whatever its format puts in front of it, such as the
/// `X` of transistors that are subcircuits.
pub(super) const REPORT: &str = r#"
catch {puts "$env(SCRIPT_MARK)view:[xschem get zoom] [xschem get xorigin] [xschem get yorigin]"}
for {set i 0} {$i < [xschem get instances]} {incr i} {
  catch {
    set device {}
    regexp {[A-Za-z0-9_@]*@name(?![A-Za-z0-9_])} [xschem getprop instance $i cell::format] device
    set fields [list $i [xschem getprop instance $i name] [xschem getprop instance $i cell::type]]
    lappend fields [xschem translate $i $device] [xschem translate $i {@lab}] [xschem instance_bbox $i]
    set line {}
    foreach field $fields { append line [string map {"\t" { } "\n" { } "\r" { }} $field] "\t" }
    puts "$env(SCRIPT_MARK)instance:$line"
  }
}
"#;

/// Symbols that give their net a name.
const LABELS: [&str; 4] = ["label", "ipin", "opin", "iopin"];
/// Symbols that are no part of the circuit, although some have a name in the netlist.
const HELPERS: [&str; 13] = [
    "netlist_commands",
    "netlist_options",
    "launcher",
    "logo",
    "missing",
    "noconn",
    "probe",
    "scope",
    "show_label",
    "bus_tap",
    "short",
    "raw_data_show",
    "crosshair",
];
/// Half of the size of a symbol if Xschem does not tell it, on the sheet.
const DEVICE: f64 = 30.0;
const LABEL: f64 = 10.0;
/// Smaller ones cannot be hit, in the drawing.
const MIN_SIZE: f64 = 6.0;

/// Corners of a rectangle: left, top, right, bottom.
type Corners = [f64; 4];

/// A symbol that is placed on the sheet.
#[derive(Debug, PartialEq)]
struct Instance {
    symbol: String,
    x: f64,
    y: f64,
    /// Clockwise, in quarters.
    rotation: u8,
    is_flipped: bool,
    attributes: HashMap<String, String>,
}

impl Instance {
    /// Text of a record without its `C`: `{sky130_fd_pr/nfet_01v8.sym} 220 -170 0 1 {name=M1 W=1}`
    fn parse(record: &str) -> Option<Self> {
        let (symbol, rest) = braced(record)?;
        let (placed, attributes) = match rest.find('{') {
            Some(start) => (&rest[..start], braced(&rest[start..])?.0),
            None => (rest, String::new()),
        };
        let mut numbers = placed.split_whitespace();
        let mut number = || {
            numbers
                .next()?
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
        };
        Some(Self {
            symbol,
            x: number()?,
            y: number()?,
            rotation: number()?.rem_euclid(4.0) as u8,
            is_flipped: number()? != 0.0,
            attributes: parse_attributes(&attributes),
        })
    }

    fn attribute(&self, name: &str) -> &str {
        self.attributes.get(name).map_or("", |value| value.trim())
    }

    /// Where a rectangle of the symbol is on the sheet.
    fn place(&self, [left, top, right, bottom]: Corners) -> Corners {
        let place = |x: f64, y: f64| {
            let x = if self.is_flipped { -x } else { x };
            let (x, y) = match self.rotation {
                0 => (x, y),
                1 => (-y, x),
                2 => (-x, -y),
                _ => (y, -x),
            };
            (self.x + x, self.y + y)
        };
        let ((x1, y1), (x2, y2)) = (place(left, top), place(right, bottom));
        [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)]
    }

    /// The type of the symbol as far as its name tells it.
    fn usual_type(&self) -> &str {
        let file = self.symbol.rsplit('/').next().unwrap_or_default();
        match file.strip_suffix(".sym").unwrap_or(file) {
            "lab_pin" | "lab_wire" | "vdd" | "gnd" => "label",
            pin @ ("ipin" | "opin" | "iopin" | "noconn" | "launcher") => pin,
            "title" => "logo",
            name if name.starts_with("code") || name.starts_with("netlist") => "netlist_commands",
            _ => "",
        }
    }
}

/// The text between a brace and the one that closes it, without its escapes, and what comes after that.
fn braced(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start().strip_prefix('{')?;
    let (mut content, mut depth, mut is_escaped) = (String::new(), 0, false);
    for (i, c) in text.char_indices() {
        match c {
            _ if is_escaped => is_escaped = false,
            '\\' => {
                is_escaped = true;
                continue;
            }
            '{' => depth += 1,
            '}' if depth == 0 => return Some((content, &text[i + 1..])),
            '}' => depth -= 1,
            _ => {}
        }
        content.push(c);
    }
    None
}

/// `name=M1 model="a b"`, over several lines.
fn parse_attributes(text: &str) -> HashMap<String, String> {
    let mut attributes = HashMap::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = rest.find(|c: char| c == '=' || c.is_whitespace());
        let (name, after) = rest.split_at(end.unwrap_or(rest.len()));
        let Some(value) = after.strip_prefix('=') else {
            rest = after.trim_start();
            continue;
        };
        let (mut content, mut is_quoted, mut is_escaped) = (String::new(), false, false);
        let mut end = value.len();
        for (i, c) in value.char_indices() {
            match c {
                _ if is_escaped => is_escaped = false,
                '\\' => {
                    is_escaped = true;
                    continue;
                }
                '"' => {
                    is_quoted = !is_quoted;
                    continue;
                }
                c if c.is_whitespace() && !is_quoted => {
                    end = i;
                    break;
                }
                _ => {}
            }
            content.push(c);
        }
        attributes.entry(name.to_string()).or_insert(content);
        rest = value[end..].trim_start();
    }
    attributes
}

/// The symbols of a schematic in the order of the file, which Xschem numbers them by.
fn instances(schematic: &str) -> Vec<Instance> {
    let mut instances = Vec::new();
    let mut rest = schematic;
    // Symbols can be a part of the file. They have records of their own.
    let mut depth = 0;
    while let Some(record) = next_record(&mut rest) {
        match record.trim() {
            "[" => depth += 1,
            "]" => depth -= 1,
            record if depth == 0 => {
                let instance = record.strip_prefix('C').map(Instance::parse);
                // If one was left out, the others would have the wrong numbers. This is no file of Xschem.
                match instance {
                    None => {}
                    Some(Some(instance)) => instances.push(instance),
                    Some(None) => return Vec::new(),
                }
            }
            _ => {}
        }
    }
    instances
}

/// Everything up to the end of a line that is not between braces.
fn next_record<'a>(rest: &mut &'a str) -> Option<&'a str> {
    if rest.is_empty() {
        return None;
    }
    let (mut depth, mut is_escaped) = (0, false);
    for (i, c) in rest.char_indices() {
        match c {
            _ if is_escaped => is_escaped = false,
            '\\' => is_escaped = true,
            '{' => depth += 1,
            '}' => depth -= 1,
            '\n' if depth <= 0 => {
                let record = &rest[..i];
                *rest = &rest[i + 1..];
                return Some(record);
            }
            _ => {}
        }
    }
    Some(std::mem::take(rest))
}

/// The part of the sheet that a drawing shows.
#[derive(Clone, Copy)]
struct View {
    zoom: f64,
    x: f64,
    y: f64,
}

impl View {
    /// `1.2164 8.2474 852.77`: the size of a unit of the drawing, and where the sheet begins.
    fn parse(text: &str) -> Option<Self> {
        let [zoom, x, y] = numbers(text)?;
        (zoom > 0.0).then_some(Self { zoom, x, y })
    }

    /// `[x, y, width, height]` in the drawing.
    fn show(self, [left, top, right, bottom]: Corners) -> [f64; 4] {
        let side = |start: f64, end: f64, origin: f64| {
            let (start, size) = ((start + origin) / self.zoom, (end - start) / self.zoom);
            let missing = (MIN_SIZE - size).max(0.0);
            (start - missing / 2.0, size + missing)
        };
        let (x, width) = side(left, right, self.x);
        let (y, height) = side(top, bottom, self.y);
        [x, y, width, height].map(|value| (value * 1000.0).round() / 1000.0)
    }
}

fn numbers<const N: usize>(text: &str) -> Option<[f64; N]> {
    let numbers: Option<Vec<f64>> = text.split_whitespace().map(|n| n.parse().ok()).collect();
    let numbers: [f64; N] = numbers?.try_into().ok()?;
    numbers.iter().all(|n| n.is_finite()).then_some(numbers)
}

/// What Xschem knows about an instance.
struct Known<'a> {
    name: &'a str,
    kind: &'a str,
    /// Empty if it is not a part of the netlist.
    spice_name: &'a str,
    label: &'a str,
    /// On the sheet, with its texts.
    outline: Option<Corners>,
    /// Of the symbol alone, before it is placed.
    symbol: Option<Corners>,
}

impl<'a> Known<'a> {
    /// The fields of [`REPORT`], and the number of the instance.
    fn parse(line: &'a str) -> Option<(usize, Self)> {
        let mut fields = line.split('\t').map(str::trim);
        let index = fields.next()?.parse().ok()?;
        let mut field = || fields.next();
        let mut known = Self {
            name: field()?,
            kind: field()?,
            spice_name: field()?,
            label: field()?,
            outline: None,
            symbol: None,
        };
        // `Instance: 1 2 3 4 Symbol: 1 2 3 4`
        let boxes = field()?.strip_prefix("Instance:").unwrap_or_default();
        if let Some((outline, symbol)) = boxes.split_once("Symbol:") {
            (known.outline, known.symbol) = (numbers(outline), numbers(symbol));
        }
        Some((index, known))
    }
}

/// The name of a device in the netlist, which has no upper case for ngspice. If a symbol stands for several
/// devices, it is the first one: `M1[3:0]` is `M1[3]` to `M1[0]`, and `M1[1..4]` is `M11` to `M14`.
fn device_name(name: &str) -> String {
    let first = name.split(',').next().unwrap_or(name);
    let range = first.split_once('[').and_then(|(base, range)| {
        let is_plain = range.contains("..");
        let (start, _) = range.split_once(if is_plain { ".." } else { ":" })?;
        Some(match is_plain {
            true => format!("{base}{start}"),
            false => format!("{base}[{start}]"),
        })
    });
    let first = range.unwrap_or_else(|| first.into());
    first.to_ascii_lowercase()
}

/// How ngspice calls the voltage of a net. Ground has none, and a bus has many.
fn voltage(net: &str) -> Option<String> {
    let name = net.to_ascii_lowercase();
    let is_ground = ["0", "gnd", "gnd!"].contains(&name.as_str());
    let is_one = !name.contains([':', ',', '*', ' ']) && !name.contains("..");
    (is_one && !is_ground).then(|| format!("v({name})"))
}

/// Devices first, so that the names of nets at their pins are on top. `view` and `reported` are the values
/// that [`REPORT`] gave. Without a view, nobody knows where anything is.
pub(super) fn probes<'a>(
    schematic: &str,
    view: Option<&str>,
    reported: impl Iterator<Item = &'a str>,
) -> Vec<SchematicProbeTarget> {
    let Some(view) = view.and_then(View::parse) else {
        return Vec::new();
    };
    let reported: HashMap<usize, Known> = reported.filter_map(Known::parse).collect();
    let (mut devices, mut nets) = (Vec::new(), Vec::new());
    for (index, instance) in instances(schematic).iter().enumerate() {
        let name = instance.attribute("name");
        let known = reported.get(&index).filter(|known| known.name == name);
        let kind = known.map_or_else(|| instance.usual_type(), |known| known.kind);
        if LABELS.contains(&kind) {
            let label = known.map_or_else(|| instance.attribute("lab"), |known| known.label);
            // Xschem marks names that it has made up.
            let label = label.strip_prefix('#').unwrap_or(label);
            if label.is_empty() {
                continue;
            }
            let outline = known.and_then(|known| known.outline);
            let usual = || instance.place([-LABEL, -LABEL, LABEL, LABEL]);
            nets.push(SchematicProbeTarget {
                kind: SchematicProbeKind::Net,
                name: label.into(),
                spice_name: voltage(label),
                bbox: view.show(outline.unwrap_or_else(usual)),
            });
            continue;
        }
        let prefix = instance.attribute("spiceprefix");
        let spice_name = known.map_or_else(
            || format!("{prefix}{name}"),
            |known| known.spice_name.to_string(),
        );
        let is_ignored = !["", "false"].contains(&instance.attribute("spice_ignore"));
        if name.is_empty() || spice_name.is_empty() || is_ignored || HELPERS.contains(&kind) {
            continue;
        }
        // Its texts are left out, since they can be on top of other devices.
        let symbol = known.and_then(|known| known.symbol);
        let symbol = symbol.unwrap_or([-DEVICE, -DEVICE, DEVICE, DEVICE]);
        devices.push(SchematicProbeTarget {
            kind: SchematicProbeKind::Device,
            name: name.into(),
            spice_name: Some(device_name(&spice_name)),
            bbox: view.show(instance.place(symbol)),
        });
    }
    devices.extend(nets);
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Has the symbols of `sky130A`, in all kinds of positions.
    const SCHEMATIC: &str = include_str!("../fixtures/probes.sch");
    /// What Xschem 3.4.8RC reports for it.
    const VIEW: &str = "1.216494845360825 18.24742268041234 672.7731958762886";
    const REPORTED: &str = include_str!("../fixtures/probes.txt");

    fn of(schematic: &str, view: Option<&str>, reported: &str) -> Vec<SchematicProbeTarget> {
        probes(schematic, view, reported.lines())
    }

    fn names(probes: &[SchematicProbeTarget]) -> Vec<(&str, &str)> {
        let names = probes.iter().map(|probe| {
            let spice_name = probe.spice_name.as_deref().unwrap_or("none");
            (probe.name.as_str(), spice_name)
        });
        names.collect()
    }

    #[test]
    fn devices_and_nets_have_the_names_of_the_netlist() {
        let probes = of(SCHEMATIC, Some(VIEW), REPORTED);
        let expected = [
            ("M1", "xm1"),
            ("M2", "xm2"),
            ("M3[3:0]", "xm3[3]"),
            ("R1", "r1"),
            ("C1", "c1"),
            ("V1", "v1"),
            ("in", "v(in)"),
            ("out", "v(out)"),
            ("VDD", "v(vdd)"),
            ("D[3:0]", "none"),
            ("xbias.fb", "v(xbias.fb)"),
            ("GND", "none"),
        ];
        assert_eq!(names(&probes), expected);
        let kinds = probes.iter().map(|probe| probe.kind);
        assert_eq!(
            kinds
                .filter(|kind| *kind == SchematicProbeKind::Device)
                .count(),
            6
        );
        assert_eq!(probes[6].kind, SchematicProbeKind::Net);
    }

    /// The squares of the pins in the drawing that Xschem has made of it, as left, top, right and bottom.
    /// Those on opposite sides of a symbol are its edges.
    #[test]
    fn devices_are_where_their_pins_are_drawn() {
        let probes = of(SCHEMATIC, Some(VIEW), REPORTED);
        let near = |a: f64, b: f64| (a - b).abs() < 0.002;
        let pins: [(&str, &[Corners]); 6] = [
            (
                "M1",
                &[
                    [193.792, 386.581, 197.903, 390.691],
                    [160.911, 411.242, 165.021, 415.352],
                    [193.792, 435.903, 197.903, 440.013],
                ],
            ),
            (
                "M2",
                &[
                    [325.318, 435.903, 329.428, 440.013],
                    [358.199, 411.242, 362.309, 415.352],
                    [325.318, 386.581, 329.428, 390.691],
                ],
            ),
            (
                "M3[3:0]",
                &[
                    [530.826, 427.682, 534.936, 431.792],
                    [506.165, 394.801, 510.275, 398.911],
                    [481.504, 427.682, 485.614, 431.792],
                ],
            ),
            (
                "R1",
                &[
                    [613.03, 304.377, 617.14, 308.487],
                    [563.708, 304.377, 567.818, 308.487],
                ],
            ),
            (
                "C1",
                &[
                    [645.911, 411.242, 650.021, 415.352],
                    [695.233, 411.242, 699.343, 415.352],
                ],
            ),
            (
                "V1",
                &[
                    [752.775, 435.903, 756.886, 440.013],
                    [752.775, 386.581, 756.886, 390.691],
                ],
            ),
        ];
        for (name, pins) in pins {
            let probe = probes.iter().find(|probe| probe.name == name).unwrap();
            let [x, y, width, height] = probe.bbox;
            let edge = |i: usize, choose: fn(f64, f64) -> f64| {
                let sides = pins.iter().map(|pin| pin[i]);
                sides.reduce(choose).unwrap()
            };
            let across = near(x, edge(0, f64::min)) && near(x + width, edge(2, f64::max));
            let along = near(y, edge(1, f64::min)) && near(y + height, edge(3, f64::max));
            // Transistors have pins on all sides, and others on two.
            assert_eq!(
                (across, along),
                (
                    name.starts_with(['M', 'R', 'C']),
                    !name.starts_with(['R', 'C'])
                ),
                "{name}: {probe:?}"
            );
        }
        // The square of the pin `in`, and the text next to it, which begins at 68.6.
        let input = probes.iter().find(|probe| probe.name == "in").unwrap();
        assert_eq!(input.bbox, [68.638, 406.104, 29.593, 16.441]);
        assert!(near(input.bbox[0] + input.bbox[2], 98.231));
    }

    #[test]
    fn older_versions_of_xschem_give_usual_sizes() {
        let probes = of(SCHEMATIC, Some("2 100 200"), "");
        let complete = of(SCHEMATIC, Some(VIEW), REPORTED);
        assert_eq!(names(&probes), names(&complete));
        // At 200, -170 on the sheet, and 60 wide.
        assert_eq!(probes[0].bbox, [135.0, 0.0, 30.0, 30.0]);
        for view in [None, Some(""), Some("1 2"), Some("0 1 2"), Some("nan 1 2")] {
            assert_eq!(of(SCHEMATIC, view, REPORTED), []);
        }
    }

    #[test]
    fn reports_of_other_instances_are_not_used() {
        let schematic = "C {a.sym} 0 0 0 0 {name=R7}\nC {a.sym} 0 0 0 0 {name=R8}\n";
        let reported = "0\tR9\tlabel\tR9\tx\t\t\n1\tR8\tresistor\tXR8\t\tbroken\t\nx\n9\n";
        let probes = of(schematic, Some("1 0 0"), reported);
        assert_eq!(names(&probes), [("R7", "r7"), ("R8", "xr8")]);
        assert_eq!(probes[1].bbox, [-30.0, -30.0, 60.0, 60.0]);
    }

    #[test]
    fn records_of_schematics_are_understood() {
        let schematic = "v {xschem version=3.4.7 file_version=1.2}\nT {a \\} b\nC \\{x.sym\\} 0 0 0 0} 1 2 0 0 0.4 0.4 {}\n\
            C {a b/x.sym} -10 2.5 3 1 {name=x1\nvalue=\"a \\\\\"b\\\\\" c\"  flag\nlab=n1 lab=n2}\n\
            [\nC {inner.sym} 0 0 0 0 {name=x9}\n]\nN 0 0 1 1 {lab=C}\nC {last.sym} 1 2 0 0 {}";
        let [first, last] = &instances(schematic)[..] else {
            panic!("{:?}", instances(schematic));
        };
        assert_eq!(first.symbol, "a b/x.sym");
        assert_eq!((first.x, first.y), (-10.0, 2.5));
        assert_eq!((first.rotation, first.is_flipped), (3, true));
        assert_eq!(first.attribute("name"), "x1");
        assert_eq!(first.attribute("value"), "a \"b\" c");
        assert_eq!(first.attribute("lab"), "n1");
        assert_eq!(
            (last.symbol.as_str(), last.attributes.len()),
            ("last.sym", 0)
        );
        for text in [
            "",
            "C {a.sym} 0 0",
            "C {a.sym",
            "no schematic",
            "C {a.sym} x 0 0 0 {}",
        ] {
            assert_eq!(instances(text), [], "{text}");
        }
    }

    #[test]
    fn names_of_several_devices_or_nets() {
        for (name, expected) in [
            ("XM1", "xm1"),
            ("M1[3:0]", "m1[3]"),
            ("R[1..7]", "r1"),
            ("x1[2]", "x1[2]"),
            ("a,b", "a"),
        ] {
            assert_eq!(device_name(name), expected);
        }
        for (net, expected) in [
            ("Out", Some("v(out)")),
            ("D[3]", Some("v(d[3])")),
            ("D[3:0]", None),
            ("D[3..0]", None),
            ("a,b", None),
            ("0", None),
            ("gnd", None),
        ] {
            assert_eq!(voltage(net).as_deref(), expected);
        }
    }
}

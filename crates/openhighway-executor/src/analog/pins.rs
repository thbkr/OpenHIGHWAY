//! What the pins of a macro are for.

use openhighway_core::{MacroLefInfo, MacroPinRole, MacroPinSpec};

/// Of an input that nobody has measured, in pF.
const DEFAULT_CAPACITANCE: f64 = 0.02;
const MAX_NAMED: usize = 10;

/// A pin, or a bus of several pins such as `data[0]`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Pin {
    pub(super) spec: MacroPinSpec,
    /// Lowest and highest index of a bus.
    pub(super) range: Option<(u32, u32)>,
}

impl Pin {
    pub(super) fn is_supply(&self) -> bool {
        is_supply(self.spec.role)
    }

    /// The names of the pins in the LEF.
    pub(super) fn bits(&self) -> Vec<String> {
        let name = &self.spec.name;
        match self.range {
            None => vec![name.clone()],
            Some((low, high)) => (low..=high).map(|i| format!("{name}[{i}]")).collect(),
        }
    }
}

pub(super) fn is_supply(role: MacroPinRole) -> bool {
    matches!(role, MacroPinRole::Power | MacroPinRole::Ground)
}

/// `data[3]`: name and index.
fn bus_bit(name: &str) -> Option<(&str, u32)> {
    let (bus, index) = name.strip_suffix(']')?.rsplit_once('[')?;
    // Larger ones are none that a design could connect.
    let index = index.parse().ok().filter(|index| *index < 1 << 16)?;
    (!bus.is_empty()).then_some((bus, index))
}

/// What the name of a supply pin tells: `VDD`, `avdd1`, `vccd1`, `VGND`.
fn role_of_name(name: &str) -> Option<MacroPinRole> {
    const POWER: [&str; 18] = [
        "vdd", "avdd", "dvdd", "pvdd", "vdda", "vddd", "vddio", "vddh", "vddl", "vcc", "avcc",
        "dvcc", "vcca", "vccio", "vpwr", "vpb", "vdde", "vddarray",
    ];
    const GROUND: [&str; 17] = [
        "vss", "avss", "dvss", "pvss", "vssa", "vssio", "vsse", "gnd", "agnd", "dgnd", "pgnd",
        "gnda", "gndd", "vgnd", "vnb", "vsub", "vsubs",
    ];
    let name = name.to_ascii_lowercase();
    let plain = name.trim_end_matches(|c: char| c.is_ascii_digit() || "_!".contains(c));
    if POWER.contains(&plain) || name.starts_with("vccd") {
        Some(MacroPinRole::Power)
    } else if GROUND.contains(&plain) || name.starts_with("vssd") {
        Some(MacroPinRole::Ground)
    } else {
        None
    }
}

/// Lists names in a message.
pub(super) fn listed<S: AsRef<str>>(names: &[S]) -> String {
    let shown: Vec<&str> = names.iter().take(MAX_NAMED).map(S::as_ref).collect();
    let mut text = shown.join(", ");
    if names.len() > MAX_NAMED {
        text += &format!(" and {} more", names.len() - MAX_NAMED);
    }
    text
}

/// The pins of a macro in the order of its LEF. The roles are the given ones, or else what the LEF
/// and the names tell. Also returns warnings.
pub(super) fn classify(info: &MacroLefInfo, given: &[MacroPinSpec]) -> (Vec<Pin>, Vec<String>) {
    let mut pins: Vec<Pin> = Vec::new();
    let mut warnings = Vec::new();
    let mut ambiguous = Vec::new();
    let mut is_used = vec![false; given.len()];
    let mut bits: Vec<usize> = Vec::new();
    for found in &info.pins {
        let bit = bus_bit(&found.name);
        let name = bit.map_or(found.name.as_str(), |(bus, _)| bus);
        if let Some((_, index)) = bit
            && let Some(i) = pins
                .iter()
                .position(|pin| pin.spec.name == name && pin.range.is_some())
        {
            let range = pins[i].range.get_or_insert((index, index));
            *range = (range.0.min(index), range.1.max(index));
            bits[i] += 1;
            continue;
        }
        let same = |spec: &MacroPinSpec| spec.name.trim() == name;
        let similar = |spec: &MacroPinSpec| spec.name.trim().eq_ignore_ascii_case(name);
        let spec = given.iter().position(same);
        let spec = spec.or_else(|| given.iter().position(similar));
        let role = match spec {
            Some(i) => {
                is_used[i] = true;
                given[i].role
            }
            None => {
                let has = |names: &[String]| names.contains(&found.name);
                let direction = found.direction.as_deref().unwrap_or_default();
                if has(&info.power_pins) {
                    MacroPinRole::Power
                } else if has(&info.ground_pins) {
                    MacroPinRole::Ground
                } else if let Some(role) = role_of_name(name) {
                    role
                } else if direction == "INPUT" {
                    MacroPinRole::DigitalIn
                } else if direction.starts_with("OUTPUT") {
                    MacroPinRole::DigitalOut
                } else {
                    ambiguous.push(name.to_string());
                    MacroPinRole::AnalogIo
                }
            }
        };
        let capacitance = spec.and_then(|i| given[i].capacitance_pf);
        let capacitance = capacitance.unwrap_or(DEFAULT_CAPACITANCE);
        pins.push(Pin {
            spec: MacroPinSpec {
                name: name.into(),
                role,
                bus_width: None,
                capacitance_pf: (!is_supply(role)).then_some(capacitance),
            },
            range: bit.map(|(_, index)| (index, index)),
        });
        bits.push(1);
    }
    for (pin, bits) in pins.iter_mut().zip(bits) {
        let Some((low, high)) = pin.range else {
            continue;
        };
        let (name, width) = (&pin.spec.name, high - low + 1);
        pin.spec.bus_width = Some(width);
        if bits != width as usize {
            warnings.push(format!(
                "The bus {name}[{high}:{low}] has {bits} pins in the layout instead of {width}. Check the labels."
            ));
        }
        let same = |spec: &&MacroPinSpec| spec.name.trim().eq_ignore_ascii_case(name);
        let wanted = given.iter().find(same).and_then(|spec| spec.bus_width);
        if let Some(wanted) = wanted.filter(|wanted| *wanted != width) {
            warnings.push(format!(
                "The bus {name} has {width} bits in the layout, not {wanted}."
            ));
        }
    }
    if !ambiguous.is_empty() {
        warnings.push(format!(
            "The layout does not tell what these pins are for, so they are analog pins now: {}. Check their roles.",
            listed(&ambiguous)
        ));
    }
    let unused = given.iter().zip(is_used).filter(|(_, is_used)| !is_used);
    let unused: Vec<&str> = unused.map(|(spec, _)| spec.name.trim()).collect();
    if !unused.is_empty() {
        warnings.push(format!(
            "The layout has no pins {}. Put labels with these names on it, or remove them from the list.",
            listed(&unused)
        ));
    }
    (pins, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::MacroPinGeometry;

    fn info(pins: &[(&str, Option<&str>)]) -> MacroLefInfo {
        let pins = pins.iter().map(|(name, direction)| MacroPinGeometry {
            name: name.to_string(),
            direction: direction.map(String::from),
            layer: None,
            bounds_um: None,
        });
        MacroLefInfo {
            lef_path: "m.lef".into(),
            macro_name: "m".into(),
            width_um: 1.0,
            height_um: 1.0,
            class_name: None,
            pins: pins.collect(),
            power_pins: vec!["supply".into()],
            ground_pins: vec![],
        }
    }

    fn spec(name: &str, role: MacroPinRole) -> MacroPinSpec {
        MacroPinSpec {
            name: name.into(),
            role,
            bus_width: None,
            capacitance_pf: None,
        }
    }

    #[test]
    fn roles_come_from_the_user_the_lef_and_the_names() {
        use MacroPinRole::*;
        let info = info(&[
            ("supply", None),
            ("AVDD1", None),
            ("vccd2", None),
            ("agnd", Some("INOUT")),
            ("VSS!", None),
            ("en", Some("INPUT")),
            ("ready", Some("OUTPUT TRISTATE")),
            ("vin", Some("INOUT")),
            ("Bias", None),
            ("vdd_ok", None),
        ]);
        let mut bias = spec("bias", DigitalInout);
        bias.capacitance_pf = Some(0.5);
        let (pins, warnings) = classify(&info, &[bias, spec("none", Power)]);
        let roles: Vec<MacroPinRole> = pins.iter().map(|pin| pin.spec.role).collect();
        let expected = [
            Power,
            Power,
            Power,
            Ground,
            Ground,
            DigitalIn,
            DigitalOut,
            AnalogIo,
            DigitalInout,
            AnalogIo,
        ];
        assert_eq!(roles, expected);
        // The spelling is that of the layout.
        assert_eq!(pins[8].spec.name, "Bias");
        assert_eq!(pins[8].spec.capacitance_pf, Some(0.5));
        assert_eq!(pins[5].spec.capacitance_pf, Some(DEFAULT_CAPACITANCE));
        assert_eq!(pins[0].spec.capacitance_pf, None);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains(": vin, vdd_ok."), "{warnings:?}");
        assert!(warnings[1].contains("no pins none."), "{warnings:?}");
    }

    #[test]
    fn pins_with_an_index_are_a_bus() {
        let info = info(&[
            ("d[1]", Some("INPUT")),
            ("en", Some("INPUT")),
            ("d[0]", None),
            ("q[5]", Some("OUTPUT")),
            ("q[7]", Some("OUTPUT")),
        ]);
        let mut wide = spec("d", MacroPinRole::DigitalOut);
        wide.bus_width = Some(4);
        let (pins, warnings) = classify(&info, &[wide]);
        let names: Vec<&str> = pins.iter().map(|pin| pin.spec.name.as_str()).collect();
        assert_eq!(names, ["d", "en", "q"]);
        assert_eq!(pins[0].range, Some((0, 1)));
        assert_eq!(pins[0].spec.bus_width, Some(2));
        assert_eq!(pins[0].spec.role, MacroPinRole::DigitalOut);
        assert_eq!(pins[0].bits(), ["d[0]", "d[1]"]);
        assert_eq!((pins[1].range, pins[1].spec.bus_width), (None, None));
        assert_eq!(pins[2].range, Some((5, 7)));
        assert!(warnings[0].contains("2 bits in the layout, not 4"));
        assert!(warnings[1].contains("q[7:5] has 2 pins in the layout instead of 3"));
        assert_eq!(warnings.len(), 2);
    }
}

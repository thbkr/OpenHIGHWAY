//! Writes what tools of the digital flow need to know of a macro: its LEF, a Verilog stub and a
//! Liberty file.

use openhighway_core::MacroPinRole;
use openhighway_rtl::lexer::is_identifier;

use super::pins::Pin;

/// Tells what the pins are for in a LEF of Magic, which does not know. Wells are left out: they are no
/// layers for wires, and not all PDKs define them for the router.
pub(super) fn annotate_lef(lef: &str, pins: &[Pin]) -> String {
    let role_of = |name: &str| {
        let own = pins
            .iter()
            .find(|pin| pin.bits().iter().any(|bit| bit == name));
        own.map(|pin| pin.spec.role)
    };
    let mut text = String::new();
    let mut is_pin = false;
    // A block of shapes, and whether it has any.
    let mut block: Option<(String, bool)> = None;
    let mut is_well = false;
    for line in lef.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let first = words.first().copied().unwrap_or_default();
        if let Some((shapes, has_shapes)) = &mut block {
            match first {
                "LAYER" => {
                    let layer = words.get(1).copied().unwrap_or_default();
                    is_well = layer.to_ascii_lowercase().ends_with("well");
                }
                "END" => is_well = false,
                _ => *has_shapes |= !is_well,
            }
            if !is_well {
                *shapes += line;
                *shapes += "\n";
            }
            if first == "END" {
                if let Some((shapes, true)) = block.take() {
                    text += &shapes;
                }
                block = None;
            }
            continue;
        }
        match first {
            "PORT" | "OBS" => {
                block = Some((format!("{line}\n"), false));
                continue;
            }
            "PIN" => is_pin = true,
            "END" => is_pin = false,
            "DIRECTION" | "USE" if is_pin => continue,
            _ => {}
        }
        text += line;
        text += "\n";
        if first == "PIN"
            && let Some(role) = words.get(1).and_then(|name| role_of(name))
        {
            let (direction, usage) = match role {
                MacroPinRole::DigitalIn => ("INPUT", "SIGNAL"),
                MacroPinRole::DigitalOut => ("OUTPUT", "SIGNAL"),
                MacroPinRole::DigitalInout => ("INOUT", "SIGNAL"),
                MacroPinRole::AnalogIo => ("INOUT", "ANALOG"),
                MacroPinRole::Power => ("INOUT", "POWER"),
                MacroPinRole::Ground => ("INOUT", "GROUND"),
            };
            text += &format!("    DIRECTION {direction} ;\n    USE {usage} ;\n");
        }
    }
    text
}

fn verilog_name(name: &str) -> String {
    match is_identifier(name) {
        true => name.into(),
        // The space ends it.
        false => format!("\\{name} "),
    }
}

/// An empty module with the pins of the macro.
pub(super) fn verilog(name: &str, pins: &[Pin]) -> String {
    let declare = |pin: &Pin| {
        let direction = match pin.spec.role {
            MacroPinRole::DigitalIn => "input",
            MacroPinRole::DigitalOut => "output",
            _ => "inout",
        };
        let range = match pin.range {
            Some((low, high)) => format!("[{high}:{low}] "),
            None => String::new(),
        };
        format!("    {direction} {range}{}", verilog_name(&pin.spec.name))
    };
    let (supplies, signals): (Vec<&Pin>, Vec<&Pin>) = pins.iter().partition(|pin| pin.is_supply());
    let signals: Vec<String> = signals.into_iter().map(declare).collect();
    let mut text = format!(
        "// The interface of the macro, without its contents.\n(* blackbox *)\nmodule {name} (\n"
    );
    if !supplies.is_empty() {
        let supplies: Vec<String> = supplies.into_iter().map(declare).collect();
        let end = if signals.is_empty() { "" } else { "," };
        text += &format!(
            "`ifdef USE_POWER_PINS\n{}{end}\n`endif\n",
            supplies.join(",\n")
        );
    }
    if !signals.is_empty() {
        text += &format!("{}\n", signals.join(",\n"));
    }
    text + ");\nendmodule\n"
}

/// What a Liberty file says besides the pins.
pub(super) struct Cell<'a> {
    pub(super) name: &'a str,
    pub(super) area_um2: f64,
    pub(super) leakage_mw: f64,
    pub(super) supply_v: f64,
}

/// A number without needless digits.
fn number(value: f64) -> String {
    let text = format!("{value:.6}");
    match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.').into(),
        false => text,
    }
}

/// A library with the macro as its only cell. Nobody knows its delays, so there are none.
pub(super) fn liberty(cell: &Cell, pins: &[Pin]) -> String {
    let name = cell.name;
    let supply = number(cell.supply_v);
    let mut text = format!(
        "/* A start: the capacitances and the leakage are estimates unless you gave them, and there are no
   timing arcs. Add those of digital pins after a characterization. */
library ({name}) {{
  technology (cmos);
  delay_model : table_lookup;
  time_unit : \"1ns\";
  voltage_unit : \"1V\";
  current_unit : \"1mA\";
  pulling_resistance_unit : \"1kohm\";
  leakage_power_unit : \"1mW\";
  capacitive_load_unit (1, pf);
  input_threshold_pct_rise : 50;
  input_threshold_pct_fall : 50;
  output_threshold_pct_rise : 50;
  output_threshold_pct_fall : 50;
  slew_lower_threshold_pct_rise : 20;
  slew_lower_threshold_pct_fall : 20;
  slew_upper_threshold_pct_rise : 80;
  slew_upper_threshold_pct_fall : 80;
  nom_process : 1;
  nom_temperature : 25;
  nom_voltage : {supply};
"
    );
    let supplies: Vec<(String, bool)> = pins
        .iter()
        .filter(|pin| pin.is_supply())
        .flat_map(|pin| {
            let is_power = pin.spec.role == MacroPinRole::Power;
            pin.bits().into_iter().map(move |name| (name, is_power))
        })
        .collect();
    for (pin, is_power) in &supplies {
        let volts = if *is_power { supply.as_str() } else { "0" };
        text += &format!("  voltage_map (\"{pin}\", {volts});\n");
    }
    text += &format!(
        "  operating_conditions (typical) {{
    process : 1;
    temperature : 25;
    voltage : {supply};
    tree_type : \"balanced_tree\";
  }}
  default_operating_conditions : typical;
"
    );
    let mut ranges: Vec<(u32, u32)> = pins
        .iter()
        .filter(|pin| !pin.is_supply())
        .filter_map(|pin| pin.range)
        .collect();
    ranges.sort_unstable();
    ranges.dedup();
    for (low, high) in ranges {
        text += &format!(
            "  type (bus_{high}_{low}) {{
    base_type : array;
    data_type : bit;
    bit_width : {};
    bit_from : {high};
    bit_to : {low};
    downto : true;
  }}
",
            high - low + 1
        );
    }
    text += &format!(
        "  cell ({name}) {{
    area : {};
    is_macro_cell : true;
    interface_timing : true;
    dont_touch : true;
    dont_use : true;
    cell_leakage_power : {};
",
        number(cell.area_um2),
        number(cell.leakage_mw)
    );
    for (pin, is_power) in &supplies {
        let kind = if *is_power { "power" } else { "ground" };
        text += &format!(
            "    pg_pin (\"{pin}\") {{
      voltage_name : \"{pin}\";
      pg_type : primary_{kind};
    }}
"
        );
    }
    let related = [("power", true), ("ground", false)].map(|(kind, wanted)| {
        let pin = supplies.iter().find(|(_, is_power)| *is_power == wanted);
        let line = pin.map(|(pin, _)| format!("      related_{kind}_pin : \"{pin}\";\n"));
        line.unwrap_or_default()
    });
    for pin in pins.iter().filter(|pin| !pin.is_supply()) {
        let name = &pin.spec.name;
        text += &match pin.range {
            Some((low, high)) => {
                format!("    bus (\"{name}\") {{\n      bus_type : bus_{high}_{low};\n")
            }
            None => format!("    pin (\"{name}\") {{\n"),
        };
        let direction = match pin.spec.role {
            MacroPinRole::DigitalIn => "input",
            MacroPinRole::DigitalOut => "output",
            _ => "inout",
        };
        text += &format!("      direction : {direction};\n");
        if pin.spec.role == MacroPinRole::AnalogIo {
            text += "      is_analog : true;\n";
        }
        let capacitance = number(pin.spec.capacitance_pf.unwrap_or_default());
        text += &format!("      capacitance : {capacitance};\n");
        text += &related.concat();
        text += "    }\n";
    }
    text + "  }\n}\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::MacroPinSpec;

    fn pin(name: &str, role: MacroPinRole, range: Option<(u32, u32)>) -> Pin {
        Pin {
            spec: MacroPinSpec {
                name: name.into(),
                role,
                bus_width: range.map(|(low, high)| high - low + 1),
                capacitance_pf: Some(0.02),
            },
            range,
        }
    }

    fn pins() -> Vec<Pin> {
        vec![
            pin("en", MacroPinRole::DigitalIn, None),
            pin("q", MacroPinRole::DigitalOut, Some((0, 1))),
            pin("vin", MacroPinRole::AnalogIo, None),
            pin("VDD!", MacroPinRole::Power, None),
            pin("vss", MacroPinRole::Ground, None),
        ]
    }

    #[test]
    fn stubs_have_all_pins() {
        let expected = "\
(* blackbox *)
module stage (
`ifdef USE_POWER_PINS
    inout \\VDD! ,
    inout vss,
`endif
    input en,
    output [1:0] q,
    inout vin
);
endmodule
";
        let text = verilog("stage", &pins());
        assert_eq!(text.split_once('\n').unwrap().1, expected);
        // No comma is left if there are only some of them.
        let text = verilog("stage", &pins()[3..]);
        assert!(text.contains("    inout vss\n`endif\n);"), "{text}");
        let text = verilog("stage", &pins()[..1]);
        assert!(text.contains("module stage (\n    input en\n);"), "{text}");
    }

    #[test]
    fn lefs_tell_what_pins_are_for() {
        let lef = "\
MACRO stage
  SIZE 3.690 BY 7.005 ;
  PIN q[1]
    DIRECTION INOUT ;
    ANTENNADIFFAREA 1.9 ;
    PORT
      LAYER Metal1 ;
        RECT 0 0 1 1 ;
    END
  END q[1]
  PIN VDD!
    PORT
      LAYER Nwell ;
        RECT 0 3 3 7 ;
      LAYER Metal1 ;
        RECT 1 4 3 6 ;
    END
    PORT
      LAYER Nwell ;
        RECT 0 3 3 7 ;
    END
  END VDD!
  OBS
      LAYER nwell ;
        RECT 0 3 3 7 ;
      LAYER Metal1 ;
        RECT 2 2 3 3 ;
      LAYER pwell ;
        RECT 0 0 3 3 ;
  END
END stage
END LIBRARY
";
        let expected = "\
MACRO stage
  SIZE 3.690 BY 7.005 ;
  PIN q[1]
    DIRECTION OUTPUT ;
    USE SIGNAL ;
    ANTENNADIFFAREA 1.9 ;
    PORT
      LAYER Metal1 ;
        RECT 0 0 1 1 ;
    END
  END q[1]
  PIN VDD!
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER Metal1 ;
        RECT 1 4 3 6 ;
    END
  END VDD!
  OBS
      LAYER Metal1 ;
        RECT 2 2 3 3 ;
  END
END stage
END LIBRARY
";
        assert_eq!(annotate_lef(lef, &pins()), expected);
    }

    #[test]
    fn libraries_describe_the_pins() {
        let cell = Cell {
            name: "stage",
            area_um2: 25.848450000000003,
            leakage_mw: 0.1,
            supply_v: 1.8,
        };
        let text = liberty(&cell, &pins());
        for expected in [
            "library (stage) {",
            "  capacitive_load_unit (1, pf);",
            "  voltage_map (\"VDD!\", 1.8);",
            "  voltage_map (\"vss\", 0);",
            "  type (bus_1_0) {",
            "    area : 25.84845;",
            "    cell_leakage_power : 0.1;",
            "    pg_pin (\"VDD!\") {\n      voltage_name : \"VDD!\";\n      pg_type : primary_power;",
            "    bus (\"q\") {\n      bus_type : bus_1_0;\n      direction : output;\n",
            "    pin (\"en\") {\n      direction : input;\n      capacitance : 0.02;\n      related_power_pin : \"VDD!\";\n      related_ground_pin : \"vss\";\n    }",
            "      is_analog : true;",
        ] {
            assert!(text.contains(expected), "{expected} is not in {text}");
        }
        assert_eq!(text.matches('{').count(), text.matches('}').count());
        assert_eq!(number(12000.0), "12000");
        assert_eq!(number(0.0), "0");
    }
}

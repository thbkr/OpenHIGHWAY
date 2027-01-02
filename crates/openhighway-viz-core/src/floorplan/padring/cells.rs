//! The I/O cells of the PDKs. Sizes and pins are those of their LEF and Verilog files.

use openhighway_core::PadRole;

/// What a pin of a cell is connected to. `Low` and `High` are levels of the core supply.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Pin {
    /// The bond pad, so a port of the chip.
    Pad,
    /// An input of the core.
    ToCore,
    /// An output of the core.
    FromCore,
    /// Turns the driver of the pad on, or off if it is negative.
    Enable,
    EnableN,
    Low,
    High,
    /// Any other constant.
    Value(&'static str),
    /// Levels of the I/O supply, which the cell itself provides.
    OwnLow,
    OwnHigh,
}

/// What a cell is able to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Input,
    Output,
    InOut,
    Analog,
    /// Provides a supply, given by its index in [`Library::rails`].
    Supply(usize),
    /// Has no signals.
    Passive,
}

/// Area of the opening for the bond wire in µm at the lower edge of the die: from the left end of the
/// cell, from its outer end, width, and depth.
type Opening = [f64; 4];

pub(super) struct Cell {
    pub(super) name: &'static str,
    pub(super) kind: Kind,
    /// Along the edge of the die, and towards the core.
    pub(super) size: [f64; 2],
    pub(super) opening: Opening,
    /// Those with signals or constants.
    pub(super) pins: &'static [(&'static str, Pin)],
    /// Pins of rails that the cell does not have.
    pub(super) without: &'static [&'static str],
}

/// A supply that goes around the chip.
pub(super) struct Rail {
    /// Of the net, unless the user names it.
    pub(super) net: &'static str,
    pub(super) is_ground: bool,
    pub(super) pins: &'static [&'static str],
    /// Which pads provide it.
    pub(super) roles: &'static [PadRole],
}

pub(super) struct Site {
    pub(super) name: &'static str,
    pub(super) size: [f64; 2],
}

/// A separate cell outside of the I/O cells.
pub(super) struct Bondpad {
    pub(super) cell: &'static str,
    /// Backends with a LEF file for it, unlike the PDK.
    pub(super) backends: &'static [&'static str],
    /// Relative to the lower left corner of an I/O cell at the lower edge.
    pub(super) offset: [f64; 2],
}

/// Connects rails to each other that would be apart otherwise.
pub(super) struct Bridge {
    pub(super) cell: &'static str,
    pub(super) instance: &'static str,
    pub(super) width: f64,
    pub(super) pins: &'static [&'static str],
    /// Not needed if there is a pad with one of these roles.
    pub(super) unless: &'static [PadRole],
    /// Rails that become a part of another one.
    pub(super) joins: &'static [(usize, usize)],
}

pub(super) struct Library {
    pub(super) name: &'static str,
    pub(super) cells: &'static [Cell],
    pub(super) rails: &'static [Rail],
    pub(super) corner: &'static str,
    /// The widest one first.
    pub(super) fillers: &'static [&'static str],
    pub(super) site: Site,
    pub(super) corner_site: Site,
    /// Whether LEF files have them.
    pub(super) has_sites: bool,
    /// How cells in the LEF files are turned if they are at the lower edge.
    pub(super) rotation: &'static str,
    /// Space between the edge of the die and the cells, for the seal ring and bond pads.
    pub(super) offset: f64,
    pub(super) bondpad: Option<Bondpad>,
    pub(super) bridges: &'static [Bridge],
}

use Kind::{Analog, InOut, Input, Output, Passive, Supply};
use Pin::{Enable, EnableN, FromCore, High, Low, OwnHigh, OwnLow, Pad, ToCore, Value};

/// A cell without signals that pads can be replaced by.
const fn passive(
    name: &'static str,
    width: f64,
    depth: f64,
    without: &'static [&'static str],
) -> Cell {
    Cell {
        name,
        kind: Passive,
        size: [width, depth],
        opening: [0.0; 4],
        pins: &[],
        without,
    }
}

/// The control pins of the GPIO of sky130 are the same in all modes, except for these three.
macro_rules! sky130_gpio {
    ($mode:literal, $in_disabled:expr, $out:expr, $disabled:expr) => {
        &[
            ("PAD", Pad),
            ("IN", ToCore),
            ("OUT", $out),
            ("OE_N", $disabled),
            ("INP_DIS", $in_disabled),
            ("DM", Value($mode)),
            ("HLD_H_N", OwnHigh),
            ("ENABLE_H", OwnHigh),
            ("ENABLE_INP_H", OwnLow),
            ("ENABLE_VDDA_H", OwnHigh),
            ("ENABLE_VSWITCH_H", OwnLow),
            ("ENABLE_VDDIO", High),
            ("IB_MODE_SEL", Low),
            ("VTRIP_SEL", Low),
            ("SLOW", Low),
            ("HLD_OVR", Low),
            ("ANALOG_EN", Low),
            ("ANALOG_SEL", Low),
            ("ANALOG_POL", Low),
        ]
    };
}

const SKY130_GPIO: &str = "sky130_ef_io__gpiov2_pad_wrapped";
const SKY130_GPIO_SIZE: [f64; 2] = [80.0, 210.965];
const SKY130_GPIO_OPENING: Opening = [6.2, 32.99, 62.6, 62.45];
const SKY130_SIZE: [f64; 2] = [75.0, 197.965];
const SKY130_HVC: Opening = [7.11, 34.055, 60.84, 60.825];
const SKY130_LVC: Opening = [10.33, 30.835, 54.4, 67.265];

const fn sky130_supply(
    name: &'static str,
    rail: usize,
    opening: Opening,
    pins: &'static [(&'static str, Pin)],
) -> Cell {
    Cell {
        name,
        kind: Supply(rail),
        size: SKY130_SIZE,
        opening,
        pins,
        without: &[],
    }
}

static SKY130: Library = Library {
    name: "sky130_ef_io",
    cells: &[
        Cell {
            name: SKY130_GPIO,
            kind: Input,
            size: SKY130_GPIO_SIZE,
            opening: SKY130_GPIO_OPENING,
            pins: sky130_gpio!("3'b001", Low, Low, High),
            without: &[],
        },
        Cell {
            name: SKY130_GPIO,
            kind: Output,
            size: SKY130_GPIO_SIZE,
            opening: SKY130_GPIO_OPENING,
            pins: sky130_gpio!("3'b110", High, FromCore, Low),
            without: &[],
        },
        Cell {
            name: SKY130_GPIO,
            kind: InOut,
            size: SKY130_GPIO_SIZE,
            opening: SKY130_GPIO_OPENING,
            pins: sky130_gpio!("3'b110", Low, FromCore, EnableN),
            without: &[],
        },
        Cell {
            name: "sky130_ef_io__analog_pad",
            kind: Analog,
            size: [75.0, 200.0],
            opening: [7.11, 34.055, 60.84, 60.825],
            pins: &[("P_PAD", Pad), ("P_CORE", ToCore)],
            without: &[],
        },
        sky130_supply(
            "sky130_ef_io__vccd_lvc_clamped_pad",
            0,
            SKY130_LVC,
            &[("VCCD_PAD", Pad)],
        ),
        sky130_supply(
            "sky130_ef_io__vssd_lvc_clamped_pad",
            1,
            SKY130_LVC,
            &[("VSSD_PAD", Pad)],
        ),
        sky130_supply(
            "sky130_ef_io__vddio_hvc_clamped_pad",
            2,
            SKY130_HVC,
            &[("VDDIO_PAD", Pad)],
        ),
        sky130_supply(
            "sky130_ef_io__vssio_hvc_clamped_pad",
            3,
            SKY130_HVC,
            &[("VSSIO_PAD", Pad)],
        ),
        sky130_supply(
            "sky130_ef_io__vdda_hvc_clamped_pad",
            4,
            SKY130_HVC,
            &[("VDDA_PAD", Pad)],
        ),
        sky130_supply(
            "sky130_ef_io__vssa_hvc_clamped_pad",
            5,
            SKY130_HVC,
            &[("VSSA_PAD", Pad)],
        ),
        passive("sky130_ef_io__com_bus_slice_20um", 20.0, 197.965, &[]),
        passive("sky130_ef_io__com_bus_slice_10um", 10.0, 197.965, &[]),
        passive("sky130_ef_io__com_bus_slice_5um", 5.0, 197.965, &[]),
        passive("sky130_ef_io__com_bus_slice_1um", 1.0, 197.965, &[]),
        passive(
            "sky130_ef_io__disconnect_vccd_slice_5um",
            5.0,
            197.965,
            &["VCCD"],
        ),
        passive(
            "sky130_ef_io__disconnect_vdda_slice_5um",
            5.0,
            197.965,
            &["VDDA"],
        ),
    ],
    rails: &[
        Rail {
            net: "VCCD",
            is_ground: false,
            pins: &["VCCD", "VCCHIB"],
            roles: &[PadRole::VddCore],
        },
        Rail {
            net: "VSSD",
            is_ground: true,
            pins: &["VSSD"],
            roles: &[PadRole::VssCore],
        },
        Rail {
            net: "VDDIO",
            is_ground: false,
            pins: &["VDDIO", "VDDIO_Q", "VSWITCH"],
            roles: &[PadRole::VddIo],
        },
        Rail {
            net: "VSSIO",
            is_ground: true,
            pins: &["VSSIO", "VSSIO_Q"],
            roles: &[PadRole::VssIo],
        },
        Rail {
            net: "VDDA",
            is_ground: false,
            pins: &["VDDA"],
            roles: &[PadRole::Avdd],
        },
        Rail {
            net: "VSSA",
            is_ground: true,
            pins: &["VSSA"],
            roles: &[PadRole::Avss],
        },
    ],
    corner: "sky130_ef_io__corner_pad",
    fillers: &[
        "sky130_ef_io__com_bus_slice_20um",
        "sky130_ef_io__com_bus_slice_10um",
        "sky130_ef_io__com_bus_slice_5um",
        "sky130_ef_io__com_bus_slice_1um",
    ],
    site: Site {
        name: "sky130_io",
        size: [1.0, 200.0],
    },
    corner_site: Site {
        name: "sky130_io_corner",
        size: [200.0, 204.0],
    },
    has_sites: false,
    rotation: "R180",
    offset: 0.0,
    bondpad: None,
    bridges: &[
        Bridge {
            cell: "sky130_ef_io__connect_vcchib_vccd_and_vswitch_vddio_slice_20um",
            instance: "ring_connect_vcchib_vswitch",
            width: 20.0,
            pins: &["VCCHIB", "VCCD", "VSWITCH", "VDDIO"],
            unless: &[],
            joins: &[],
        },
        Bridge {
            cell: "sky130_ef_io__connect_vdda_vddio_and_vssa_vssio_slice_20um",
            instance: "ring_connect_vdda_vssa",
            width: 20.0,
            pins: &["VDDA", "VDDIO", "VSSA", "VSSIO"],
            unless: &[PadRole::Avdd, PadRole::Avss],
            joins: &[(4, 2), (5, 3)],
        },
    ],
};

const GF180_SIZE: [f64; 2] = [75.0, 350.0];
const GF180_OPENING: Opening = [7.5, 2.0, 60.0, 60.0];

const fn gf180(
    name: &'static str,
    kind: Kind,
    pins: &'static [(&'static str, Pin)],
    without: &'static [&'static str],
) -> Cell {
    Cell {
        name,
        kind,
        size: GF180_SIZE,
        opening: GF180_OPENING,
        pins,
        without,
    }
}

macro_rules! gf180_bidirectional {
    ($enable:expr, $in_enabled:expr, $out:expr $(, $strength:literal)*) => {
        &[
            ("PAD", Pad),
            ("Y", ToCore),
            ("A", $out),
            ("OE", $enable),
            ("IE", $in_enabled),
            ("CS", Low),
            ("SL", Low),
            ("PU", Low),
            ("PD", Low),
            $(($strength, High),)*
        ]
    };
}

static GF180: Library = Library {
    name: "gf180mcu_fd_io",
    cells: &[
        gf180(
            "gf180mcu_fd_io__in_c",
            Input,
            &[("PAD", Pad), ("Y", ToCore), ("PU", Low), ("PD", Low)],
            &[],
        ),
        gf180(
            "gf180mcu_fd_io__in_s",
            Input,
            &[("PAD", Pad), ("Y", ToCore), ("PU", Low), ("PD", Low)],
            &[],
        ),
        gf180(
            "gf180mcu_fd_io__bi_t",
            Output,
            gf180_bidirectional!(High, Low, FromCore, "PDRV0", "PDRV1"),
            &[],
        ),
        gf180(
            "gf180mcu_fd_io__bi_t",
            InOut,
            gf180_bidirectional!(Enable, High, FromCore, "PDRV0", "PDRV1"),
            &[],
        ),
        gf180(
            "gf180mcu_fd_io__bi_t",
            Input,
            gf180_bidirectional!(Low, High, Low, "PDRV0", "PDRV1"),
            &[],
        ),
        gf180(
            "gf180mcu_fd_io__bi_24t",
            Output,
            gf180_bidirectional!(High, Low, FromCore),
            &[],
        ),
        gf180(
            "gf180mcu_fd_io__bi_24t",
            InOut,
            gf180_bidirectional!(Enable, High, FromCore),
            &[],
        ),
        gf180("gf180mcu_fd_io__asig_5p0", Analog, &[("ASIG5V", Pad)], &[]),
        gf180("gf180mcu_fd_io__dvdd", Supply(0), &[], &["VDD"]),
        gf180("gf180mcu_fd_io__dvss", Supply(1), &[], &["VSS"]),
        passive("gf180mcu_fd_io__fill10", 10.0, 350.0, &[]),
        passive("gf180mcu_fd_io__fill5", 5.0, 350.0, &[]),
        passive("gf180mcu_fd_io__fill1", 1.0, 350.0, &[]),
        passive("gf180mcu_fd_io__fillnc", 0.1, 350.0, &[]),
        passive("gf180mcu_fd_io__brk5", 5.0, 350.0, &["DVDD", "DVSS", "VDD"]),
        passive("gf180mcu_fd_io__brk2", 2.0, 350.0, &["DVDD", "DVSS", "VDD"]),
    ],
    // The pads feed the rails of the core and of the I/O cells with the same supply.
    rails: &[
        Rail {
            net: "VDD",
            is_ground: false,
            pins: &["DVDD", "VDD"],
            roles: &[PadRole::VddCore, PadRole::VddIo],
        },
        Rail {
            net: "VSS",
            is_ground: true,
            pins: &["DVSS", "VSS"],
            roles: &[PadRole::VssCore, PadRole::VssIo],
        },
    ],
    corner: "gf180mcu_fd_io__cor",
    fillers: &[
        "gf180mcu_fd_io__fill10",
        "gf180mcu_fd_io__fill5",
        "gf180mcu_fd_io__fill1",
        "gf180mcu_fd_io__fillnc",
    ],
    site: Site {
        name: "GF_IO_Site",
        size: [0.1, 355.0],
    },
    corner_site: Site {
        name: "GF_COR_Site",
        size: [355.0, 355.0],
    },
    has_sites: false,
    rotation: "R0",
    offset: 26.0,
    bondpad: None,
    bridges: &[],
};

const fn sg13g2(name: &'static str, kind: Kind, pins: &'static [(&'static str, Pin)]) -> Cell {
    Cell {
        name,
        kind,
        size: [80.0, 180.0],
        // That of the bond pad outside of the cell.
        opening: [5.0, -70.0, 70.0, 70.0],
        pins,
        without: &[],
    }
}

const SG13G2_OUT: &[(&str, Pin)] = &[("pad", Pad), ("c2p", FromCore)];
const SG13G2_TRI: &[(&str, Pin)] = &[("pad", Pad), ("c2p", FromCore), ("c2p_en", High)];
const SG13G2_INOUT: &[(&str, Pin)] = &[
    ("pad", Pad),
    ("c2p", FromCore),
    ("p2c", ToCore),
    ("c2p_en", Enable),
];

static SG13G2: Library = Library {
    name: "sg13g2_io",
    cells: &[
        sg13g2("sg13g2_IOPadIn", Input, &[("pad", Pad), ("p2c", ToCore)]),
        sg13g2("sg13g2_IOPadOut16mA", Output, SG13G2_OUT),
        sg13g2("sg13g2_IOPadOut4mA", Output, SG13G2_OUT),
        sg13g2("sg13g2_IOPadOut30mA", Output, SG13G2_OUT),
        sg13g2("sg13g2_IOPadTriOut4mA", Output, SG13G2_TRI),
        sg13g2("sg13g2_IOPadTriOut16mA", Output, SG13G2_TRI),
        sg13g2("sg13g2_IOPadTriOut30mA", Output, SG13G2_TRI),
        sg13g2("sg13g2_IOPadInOut16mA", InOut, SG13G2_INOUT),
        sg13g2("sg13g2_IOPadInOut4mA", InOut, SG13G2_INOUT),
        sg13g2("sg13g2_IOPadInOut30mA", InOut, SG13G2_INOUT),
        // Behind the resistor of the second ESD protection. `padbare` is without it.
        sg13g2(
            "sg13g2_IOPadAnalog",
            Analog,
            &[("pad", Pad), ("padres", ToCore)],
        ),
        sg13g2("sg13g2_IOPadVdd", Supply(0), &[]),
        sg13g2("sg13g2_IOPadVss", Supply(1), &[]),
        sg13g2("sg13g2_IOPadIOVdd", Supply(2), &[]),
        sg13g2("sg13g2_IOPadIOVss", Supply(3), &[]),
        passive("sg13g2_Filler10000", 50.0, 180.0, &[]),
        passive("sg13g2_Filler4000", 20.0, 180.0, &[]),
        passive("sg13g2_Filler2000", 10.0, 180.0, &[]),
        passive("sg13g2_Filler1000", 5.0, 180.0, &[]),
        passive("sg13g2_Filler400", 2.0, 180.0, &[]),
        passive("sg13g2_Filler200", 1.0, 180.0, &[]),
        passive("sg13g2_Powercut10000", 50.0, 180.0, &["vdd", "iovdd"]),
        passive("sg13g2_Powercut4000", 20.0, 180.0, &["vdd", "iovdd"]),
        passive("sg13g2_Powercut2000", 10.0, 180.0, &["vdd", "iovdd"]),
        passive("sg13g2_Powercut1000", 5.0, 180.0, &["vdd", "iovdd"]),
        passive("sg13g2_PowercutVdd10000", 50.0, 180.0, &["vdd"]),
        passive("sg13g2_PowercutVdd4000", 20.0, 180.0, &["vdd"]),
        passive("sg13g2_PowercutVdd2000", 10.0, 180.0, &["vdd"]),
        passive("sg13g2_PowercutVdd1000", 5.0, 180.0, &["vdd"]),
        passive("sg13g2_PowercutIOVdd10000", 50.0, 180.0, &["iovdd"]),
        passive("sg13g2_PowercutIOVdd4000", 20.0, 180.0, &["iovdd"]),
        passive("sg13g2_PowercutIOVdd2000", 10.0, 180.0, &["iovdd"]),
        passive("sg13g2_PowercutIOVdd1000", 5.0, 180.0, &["iovdd"]),
    ],
    rails: &[
        Rail {
            net: "VDD",
            is_ground: false,
            pins: &["vdd"],
            roles: &[PadRole::VddCore],
        },
        Rail {
            net: "VSS",
            is_ground: true,
            pins: &["vss"],
            roles: &[PadRole::VssCore],
        },
        Rail {
            net: "IOVDD",
            is_ground: false,
            pins: &["iovdd"],
            roles: &[PadRole::VddIo],
        },
        Rail {
            net: "IOVSS",
            is_ground: true,
            pins: &["iovss"],
            roles: &[PadRole::VssIo],
        },
    ],
    corner: "sg13g2_Corner",
    fillers: &[
        "sg13g2_Filler10000",
        "sg13g2_Filler4000",
        "sg13g2_Filler2000",
        "sg13g2_Filler1000",
        "sg13g2_Filler400",
        "sg13g2_Filler200",
    ],
    site: Site {
        name: "sg13g2_ioSite",
        size: [1.0, 180.0],
    },
    corner_site: Site {
        name: "sg13g2_cornerSite",
        size: [180.0, 180.0],
    },
    has_sites: true,
    rotation: "R0",
    offset: 140.0,
    bondpad: Some(Bondpad {
        cell: "bondpad_70x70",
        backends: &["orfs"],
        offset: [5.0, -70.0],
    }),
    bridges: &[],
};

const fn generic(name: &'static str, kind: Kind, pins: &'static [(&'static str, Pin)]) -> Cell {
    Cell {
        name,
        kind,
        size: [80.0, 200.0],
        opening: [10.0, 10.0, 60.0, 60.0],
        pins,
        without: &[],
    }
}

/// Stands in for the library of an unknown PDK.
static GENERIC: Library = Library {
    name: "generic_io",
    cells: &[
        generic("generic_io_in", Input, &[("PAD", Pad), ("Y", ToCore)]),
        generic("generic_io_out", Output, &[("PAD", Pad), ("A", FromCore)]),
        generic(
            "generic_io_inout",
            InOut,
            &[("PAD", Pad), ("A", FromCore), ("Y", ToCore), ("OE", Enable)],
        ),
        generic(
            "generic_io_analog",
            Analog,
            &[("PAD", Pad), ("CORE", ToCore)],
        ),
        generic("generic_io_vdd", Supply(0), &[]),
        generic("generic_io_vss", Supply(1), &[]),
        generic("generic_io_vddio", Supply(2), &[]),
        generic("generic_io_vssio", Supply(3), &[]),
        passive("generic_io_fill10", 10.0, 200.0, &[]),
        passive("generic_io_fill5", 5.0, 200.0, &[]),
        passive("generic_io_fill1", 1.0, 200.0, &[]),
    ],
    rails: &[
        Rail {
            net: "VDD",
            is_ground: false,
            pins: &["VDD"],
            roles: &[PadRole::VddCore],
        },
        Rail {
            net: "VSS",
            is_ground: true,
            pins: &["VSS"],
            roles: &[PadRole::VssCore],
        },
        Rail {
            net: "VDDIO",
            is_ground: false,
            pins: &["VDDIO"],
            roles: &[PadRole::VddIo],
        },
        Rail {
            net: "VSSIO",
            is_ground: true,
            pins: &["VSSIO"],
            roles: &[PadRole::VssIo],
        },
    ],
    corner: "generic_io_corner",
    fillers: &["generic_io_fill10", "generic_io_fill5", "generic_io_fill1"],
    site: Site {
        name: "generic_io_site",
        size: [1.0, 200.0],
    },
    corner_site: Site {
        name: "generic_io_corner_site",
        size: [200.0, 200.0],
    },
    has_sites: false,
    rotation: "R0",
    offset: 0.0,
    bondpad: None,
    bridges: &[],
};

impl Library {
    /// For the PDK or ORFS platform of a project. The second value tells whether it is a real one.
    pub(super) fn of(pdk: &str) -> (&'static Self, bool) {
        let pdk = pdk.trim().to_ascii_lowercase();
        match pdk.as_str() {
            pdk if pdk.starts_with("sky130") => (&SKY130, true),
            pdk if pdk.starts_with("gf180") => (&GF180, true),
            pdk if pdk.starts_with("ihp-sg13g2") || pdk.starts_with("sg13g2") => (&SG13G2, true),
            _ => (&GENERIC, false),
        }
    }

    /// The rail that pads with a role provide. None for the others, and if the library has no rail
    /// for them.
    pub(super) fn rail(&self, role: PadRole) -> Option<usize> {
        self.rails
            .iter()
            .position(|rail| rail.roles.contains(&role))
    }

    /// What a pad has to do. An analog supply without a rail is an analog signal.
    pub(super) fn kind(&self, role: PadRole) -> Kind {
        match role {
            PadRole::DigitalIn => Input,
            PadRole::DigitalOut => Output,
            PadRole::DigitalInout => InOut,
            PadRole::Corner | PadRole::Spacer => Passive,
            _ => self.rail(role).map_or(Analog, Supply),
        }
    }

    /// The first one is used by default.
    pub(super) fn cell(&self, kind: Kind) -> Option<&Cell> {
        self.cells.iter().find(|cell| cell.kind == kind)
    }

    pub(super) fn named(&self, name: &str) -> impl Iterator<Item = &Cell> {
        self.cells.iter().filter(move |cell| cell.name == name)
    }
}

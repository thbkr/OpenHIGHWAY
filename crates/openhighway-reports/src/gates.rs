//! Tells which symbol a cell has in a schematic, by its name.

use openhighway_core::GateSymbolKind;

use crate::yosys;

/// The symbol of a cell of SKY130, GF180MCU, IHP SG13G2, ASAP7, Nangate45, or the internal library of Yosys.
/// Names of other libraries count if they are as plain as `nand2`. Whatever is not known is `Combo`.
pub fn gate_symbol(cell: &str) -> GateSymbolKind {
    let cell = cell.trim_start_matches('\\');
    if let Some(internal) = cell.strip_prefix('$') {
        return internal_symbol(&internal.to_ascii_lowercase());
    }
    let Name { base, is_known } = Name::of(cell);
    // Modules and macros may have any name, such as `latency_counter`.
    if !is_known && base.contains('_') {
        return match yosys::category(cell) {
            "macro" => GateSymbolKind::Macro,
            _ => GateSymbolKind::Combo,
        };
    }
    let base = base.as_str();
    let begins = |parts: &[&str]| parts.iter().any(|part| base.starts_with(part));
    // Scan and enable flip-flops have letters in front.
    const FLIP_FLOPS: [&str; 6] = ["dff", "dfr", "dfs", "dfx", "sdff", "edff"];
    const LATCHES: [&str; 3] = ["dlx", "dlr", "latch"];
    let is_sequential = match is_known {
        // `TLAT_X1` is the only latch whose output can be turned off.
        true => yosys::is_sequential(cell) || base == "tlat",
        false => begins(&FLIP_FLOPS) || begins(&LATCHES),
    };
    if is_sequential {
        return match base.trim_start_matches(['s', 'e']).starts_with("df") {
            true => GateSymbolKind::Dff,
            false => GateSymbolKind::Latch,
        };
    }
    if let Some(symbol) = logic_symbol(base) {
        symbol
    } else if begins(&["inv", "clkinv", "ckinv", "bufinv", "einv", "tinv"]) {
        GateSymbolKind::Inv
    } else if begins(&[
        "buf", "clkbuf", "ebuf", "tbuf", "dly", "hb1", "hold", "sighold",
    ]) {
        GateSymbolKind::Buf
    } else if yosys::category(cell) == "macro" {
        GateSymbolKind::Macro
    } else {
        GateSymbolKind::Combo
    }
}

/// Whether a cell is from one of these libraries.
pub(crate) fn is_standard_cell(cell: &str) -> bool {
    let cell = cell.trim_start_matches('\\');
    let is_internal = cell.starts_with('$') && gate_symbol(cell) != GateSymbolKind::Macro;
    is_internal || Name::of(cell).is_known
}

/// Name of a cell in its library, in lower case and without its drive strength.
struct Name {
    base: String,
    /// Whether the name is that of a library which is supported.
    is_known: bool,
}

impl Name {
    fn of(cell: &str) -> Self {
        let cell = cell.to_ascii_lowercase();
        let is_digit = |c: char| c.is_ascii_digit();
        // `NAND2xp5_ASAP7_75t_R`, `CKINVDCx5p33_ASAP7_75t_R`
        if let Some((name, _)) = cell.split_once("_asap7_") {
            let drive = name.rfind('x').filter(|at| {
                let drive = &name[at + 1..];
                drive.starts_with(|c| is_digit(c) || c == 'p')
            });
            return Self {
                base: name[..drive.unwrap_or(name.len())].into(),
                is_known: true,
            };
        }
        // `sky130_fd_sc_hd__nand2_1`, `gf180mcu_fd_sc_mcu7t5v0__nand2_1`
        let library = cell.split_once("__").filter(|(l, _)| l.contains("_sc_"));
        let ihp = || cell.strip_prefix("sg13g2_");
        let name = library.map(|(_, name)| name).or_else(ihp);
        let mut is_known = name.is_some();
        let mut base = name.unwrap_or(&cell);
        base = base.strip_prefix("lpflow_").unwrap_or(base);
        if let Some((name, drive)) = base.rsplit_once('_') {
            // `NAND2_X1` of Nangate45
            let is_nangate = drive
                .strip_prefix('x')
                .is_some_and(|d| d.starts_with(is_digit));
            let is_drive =
                drive.starts_with(is_digit) || (is_known && ["m", "lp", "lp2"].contains(&drive));
            is_known |= is_nangate;
            if is_nangate || is_drive {
                base = name;
            }
        }
        Self {
            base: base.into(),
            is_known,
        }
    }
}

/// Gates with more than one input.
fn logic_symbol(base: &str) -> Option<GateSymbolKind> {
    use GateSymbolKind::*;
    // Full and half adders. Those of SKY130 for the critical path have a suffix.
    const ADDERS: [&str; 8] = ["fa", "ha", "add", "addf", "addh", "fah", "fahcin", "fahcon"];
    if ADDERS.contains(&base) {
        return Some(Adder);
    }
    // Number of inputs, and then whether some of them or the output are inverted: `nand4bb`, `mux2i`
    let is_gate = |name: &str| {
        let rest = base.strip_prefix(name);
        rest.is_some_and(|r| {
            r.trim_start_matches(|c: char| c.is_ascii_digit())
                .chars()
                .all(|c| ['b', 'i'].contains(&c))
        })
    };
    let simple = [
        ("xnor", Xnor),
        ("xor", Xor),
        ("mux", Mux),
        ("nand", Nand),
        ("and", And),
        ("nor", Nor),
        ("or", Or),
    ];
    if let Some((_, symbol)) = simple.iter().find(|(name, _)| is_gate(name)) {
        return Some(*symbol);
    }
    // `aoi21`, `ao21`, `oa211` and `a21oi`, `a2bb2o`, `o2a1o1i`
    let has_digit_after = |names: &[&str]| {
        let mut rests = names.iter().filter_map(|name| base.strip_prefix(name));
        rests.any(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    has_digit_after(&["aoi", "oai", "ao", "oa", "a", "o"]).then_some(AoiOai)
}

/// Cells of Yosys, such as `$_NAND_` and `$add`, without the first `$`.
fn internal_symbol(name: &str) -> GateSymbolKind {
    use GateSymbolKind::*;
    // `$paramod\fifo\DEPTH=…` is a module.
    if name.starts_with("paramod") || name.starts_with("mem") {
        return Macro;
    }
    let name = name.trim_matches('_');
    if name.contains("latch") || name == "sr" || name.starts_with("sr_") {
        return Latch;
    }
    if name.contains("dff") || name == "ff" {
        return Dff;
    }
    match name
        .trim_start_matches("reduce_")
        .trim_start_matches("logic_")
    {
        "not" => Inv,
        "buf" | "tbuf" | "pos" | "bool" => Buf,
        "and" | "andnot" => And,
        "nand" => Nand,
        "or" | "ornot" => Or,
        "nor" => Nor,
        "xor" => Xor,
        "xnor" => Xnor,
        "mux" | "nmux" | "pmux" | "bmux" | "mux4" | "mux8" | "mux16" => Mux,
        "aoi3" | "oai3" | "aoi4" | "oai4" => AoiOai,
        "add" | "sub" | "alu" | "fa" | "lcu" | "macc" => Adder,
        _ => Combo,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GateSymbolKind::*;

    #[test]
    fn cells_of_all_libraries_have_a_symbol() {
        let libraries: [(&str, &str, &[(&str, GateSymbolKind)]); 5] = [
            (
                "sky130_fd_sc_hd__",
                "",
                &[
                    ("dfrtp_2", Dff),
                    ("dfxtp_1", Dff),
                    ("dfstp_4", Dff),
                    ("sdfrtp_1", Dff),
                    ("edfxtp_1", Dff),
                    ("dlxtp_1", Latch),
                    ("dlrtn_1", Latch),
                    ("dlclkp_1", Combo),
                    ("sdlclkp_2", Combo),
                    ("buf_6", Buf),
                    ("clkbuf_16", Buf),
                    ("dlygate4sd3_1", Buf),
                    ("dlymetal6s2s_1", Buf),
                    ("ebufn_2", Buf),
                    ("lpflow_clkbufkapwr_1", Buf),
                    ("inv_1", Inv),
                    ("clkinv_2", Inv),
                    ("clkinvlp_4", Inv),
                    ("bufinv_16", Inv),
                    ("einvn_1", Inv),
                    ("and2_4", And),
                    ("and2b_1", And),
                    ("and4bb_1", And),
                    ("nand3_2", Nand),
                    ("nand2b_1", Nand),
                    ("or3b_1", Or),
                    ("or2_0", Or),
                    ("nor4bb_2", Nor),
                    ("xor2_1", Xor),
                    ("xnor3_1", Xnor),
                    ("mux2_4", Mux),
                    ("mux2i_1", Mux),
                    ("mux4_2", Mux),
                    ("a21oi_1", AoiOai),
                    ("a311o_2", AoiOai),
                    ("a2bb2oi_1", AoiOai),
                    ("o2111ai_2", AoiOai),
                    ("o21a_1", AoiOai),
                    ("o21ba_1", AoiOai),
                    ("fa_2", Adder),
                    ("fahcon_1", Adder),
                    ("ha_4", Adder),
                    ("maj3_1", Combo),
                    ("conb_1", Combo),
                ],
            ),
            (
                "sg13g2_",
                "",
                &[
                    ("dfrbp_1", Dff),
                    ("dfrbpq_2", Dff),
                    ("sdfbbp_1", Dff),
                    ("dlhq_1", Latch),
                    ("dllrq_1", Latch),
                    ("lgcp_1", Combo),
                    ("slgcp_1", Combo),
                    ("buf_8", Buf),
                    ("dlygate4sd1_1", Buf),
                    ("inv_16", Inv),
                    ("nand2b_1", Nand),
                    ("and3_1", And),
                    ("nor2_2", Nor),
                    ("or4_1", Or),
                    ("xor2_1", Xor),
                    ("xnor2_1", Xnor),
                    ("mux4_1", Mux),
                    ("a221oi_1", AoiOai),
                    ("o21ai_1", AoiOai),
                    ("tiehi", Combo),
                ],
            ),
            (
                "gf180mcu_fd_sc_mcu7t5v0__",
                "",
                &[
                    ("dffq_1", Dff),
                    ("dffrnq_2", Dff),
                    ("sdffq_1", Dff),
                    ("latq_1", Latch),
                    ("latrnq_1", Latch),
                    ("icgtp_1", Combo),
                    ("clkbuf_4", Buf),
                    ("dlya_1", Buf),
                    ("bufz_1", Buf),
                    ("clkinv_1", Inv),
                    ("invz_1", Inv),
                    ("nand4_1", Nand),
                    ("nor3_4", Nor),
                    ("xnor2_2", Xnor),
                    ("mux2_2", Mux),
                    ("aoi211_2", AoiOai),
                    ("oai31_1", AoiOai),
                    ("addf_1", Adder),
                    ("addh_4", Adder),
                ],
            ),
            (
                "",
                "_ASAP7_75t_R",
                &[
                    ("DFFHQNx1", Dff),
                    ("DFFASRHQNx1", Dff),
                    ("SDFHx1", Dff),
                    ("DHLx1", Latch),
                    ("DLLx3", Latch),
                    ("ICGx1", Combo),
                    ("BUFx12f", Buf),
                    ("HB1xp67", Buf),
                    ("INVxp33", Inv),
                    ("CKINVDCx5p33", Inv),
                    ("AND2x2", And),
                    ("NAND2x1p5", Nand),
                    ("NOR2xp33", Nor),
                    ("OR3x1", Or),
                    ("XOR2xp5", Xor),
                    ("XNOR2xp5", Xnor),
                    ("AO21x1", AoiOai),
                    ("AOI22xp5", AoiOai),
                    ("OA211x2", AoiOai),
                    ("OAI21xp33", AoiOai),
                    ("A2O1A1Ixp33", AoiOai),
                    ("O2A1O1Ixp33", AoiOai),
                    ("FAx1", Adder),
                    ("HAxp5", Adder),
                    ("MAJIxp5", Combo),
                    ("TIEHIx1", Combo),
                ],
            ),
            (
                "",
                "",
                &[
                    ("DFFR_X1", Dff),
                    ("SDFFRS_X2", Dff),
                    ("DLH_X1", Latch),
                    ("TLAT_X1", Latch),
                    ("CLKGATETST_X1", Combo),
                    ("CLKBUF_X3", Buf),
                    ("TBUF_X1", Buf),
                    ("INV_X32", Inv),
                    ("TINV_X1", Inv),
                    ("NAND3_X1", Nand),
                    ("AND2_X1", And),
                    ("NOR2_X4", Nor),
                    ("OR2_X1", Or),
                    ("XOR2_X1", Xor),
                    ("XNOR2_X1", Xnor),
                    ("MUX2_X1", Mux),
                    ("AOI221_X1", AoiOai),
                    ("OAI33_X1", AoiOai),
                    ("FA_X1", Adder),
                    ("HA_X1", Adder),
                    ("LOGIC0_X1", Combo),
                ],
            ),
        ];
        for (before, after, cells) in libraries {
            for (name, symbol) in cells {
                let cell = format!("{before}{name}{after}");
                assert_eq!(gate_symbol(&cell), *symbol, "{cell}");
            }
        }
    }

    #[test]
    fn cells_of_yosys_have_a_symbol() {
        for (cell, symbol) in [
            ("$_DFF_P_", Dff),
            ("$_SDFFCE_PN0P_", Dff),
            ("$adffe", Dff),
            ("$_FF_", Dff),
            ("$_DLATCH_N_", Latch),
            ("$_SR_PP_", Latch),
            ("$_NOT_", Inv),
            ("$logic_not", Inv),
            ("$_BUF_", Buf),
            ("$_AND_", And),
            ("$_ANDNOT_", And),
            ("$reduce_and", And),
            ("$_NAND_", Nand),
            ("$_ORNOT_", Or),
            ("$_NOR_", Nor),
            ("$_XOR_", Xor),
            ("$_XNOR_", Xnor),
            ("$_NMUX_", Mux),
            ("$pmux", Mux),
            ("$_AOI3_", AoiOai),
            ("$_OAI4_", AoiOai),
            ("$alu", Adder),
            ("$mem_v2", Macro),
            ("$paramod\\fifo\\DEPTH=s32'1", Macro),
            ("$eq", Combo),
        ] {
            assert_eq!(gate_symbol(cell), symbol, "{cell}");
        }
    }

    #[test]
    fn other_names_only_count_if_they_are_plain() {
        for (cell, symbol) in [
            ("inv", Inv),
            ("nand2", Nand),
            ("dffe", Dff),
            ("NOR2_1", Nor),
            ("sram_32x64", Macro),
            ("RM_IHPSG13_1P_256x48_c2_bm_bist", Macro),
            ("fakeram45_64x32", Macro),
            ("latency_counter", Combo),
            ("and_then", Combo),
            ("address", Combo),
            ("adc_top", Combo),
            ("", Combo),
            ("$", Combo),
        ] {
            assert_eq!(gate_symbol(cell), symbol, "{cell}");
        }
    }
}

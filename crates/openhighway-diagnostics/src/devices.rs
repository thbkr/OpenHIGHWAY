//! The devices that the PDKs have for circuits, to recognize misspelled ones.

/// More changes than these make another name.
const MAX_DISTANCE: usize = 3;

pub(crate) struct Family {
    pub(crate) name: &'static str,
    /// What the names of its PDKs start with.
    pdk: &'static str,
    /// What the names of its subcircuits start with. Schematics show them without it.
    prefix: &'static str,
    /// Without the prefix. Usual ones go first.
    devices: &'static [&'static str],
}

const FAMILIES: [Family; 3] = [
    Family {
        name: "SKY130",
        pdk: "sky130",
        prefix: "sky130_fd_pr__",
        devices: &[
            "nfet_01v8",
            "pfet_01v8",
            "nfet_01v8_lvt",
            "pfet_01v8_lvt",
            "pfet_01v8_hvt",
            "nfet_g5v0d10v5",
            "pfet_g5v0d10v5",
            "nfet_03v3_nvt",
            "nfet_05v0_nvt",
            "nfet_g5v0d16v0",
            "pfet_g5v0d16v0",
            "nfet_20v0",
            "nfet_20v0_iso",
            "nfet_20v0_nvt",
            "nfet_20v0_nvt_iso",
            "nfet_20v0_zvt",
            "pfet_20v0",
            "nfet_01v8_esd",
            "esd_nfet_01v8",
            "esd_nfet_05v0_nvt",
            "esd_nfet_g5v0d10v5",
            "esd_pfet_g5v0d10v5",
            "npn_05v5_w1p00l1p00",
            "npn_05v5_w1p00l2p00",
            "npn_11v0_w1p00l1p00",
            "pnp_05v5_w0p68l0p68",
            "pnp_05v5_w3p40l3p40",
            "cap_mim_m3_1",
            "cap_mim_m3_2",
            "cap_var_lvt",
            "cap_var_hvt",
            "res_high_po",
            "res_high_po_0p35",
            "res_high_po_0p69",
            "res_high_po_1p41",
            "res_high_po_2p85",
            "res_high_po_5p73",
            "res_xhigh_po",
            "res_xhigh_po_0p35",
            "res_xhigh_po_0p69",
            "res_xhigh_po_1p41",
            "res_xhigh_po_2p85",
            "res_xhigh_po_5p73",
            "res_generic_nd",
            "res_generic_pd",
            "res_generic_po",
            "res_iso_pw",
            "diode_pw2nd_05v5",
            "diode_pw2nd_05v5_lvt",
            "diode_pw2nd_05v5_nvt",
            "diode_pw2nd_11v0",
            "diode_pd2nw_05v5",
            "diode_pd2nw_05v5_hvt",
            "diode_pd2nw_05v5_lvt",
            "diode_pd2nw_11v0",
            "photodiode",
        ],
    },
    Family {
        name: "GF180MCU",
        pdk: "gf180",
        prefix: "",
        devices: &[
            "nfet_03v3",
            "pfet_03v3",
            "nfet_06v0",
            "pfet_06v0",
            "nfet_05v0",
            "pfet_05v0",
            "nfet_06v0_nvt",
            "nfet_03v3_dss",
            "pfet_03v3_dss",
            "nfet_06v0_dss",
            "pfet_06v0_dss",
            "nfet_10v0_asym",
            "pfet_10v0_asym",
            "npn_10p00x10p00",
            "npn_05p00x05p00",
            "npn_00p54x02p00",
            "npn_00p54x04p00",
            "npn_00p54x08p00",
            "npn_00p54x16p00",
            "pnp_10p00x10p00",
            "pnp_05p00x05p00",
            "pnp_10p00x00p42",
            "pnp_05p00x00p42",
            "cap_mim_1f0ff",
            "cap_mim_1f5ff",
            "cap_mim_2f0ff",
            "cap_mim_1f0_m2m3_noshield",
            "cap_mim_1f0_m3m4_noshield",
            "cap_mim_1f0_m4m5_noshield",
            "cap_mim_1f0_m5m6_noshield",
            "cap_mim_1f5_m2m3_noshield",
            "cap_mim_1f5_m3m4_noshield",
            "cap_mim_1f5_m4m5_noshield",
            "cap_mim_1f5_m5m6_noshield",
            "cap_mim_2f0_m2m3_noshield",
            "cap_mim_2f0_m3m4_noshield",
            "cap_mim_2f0_m4m5_noshield",
            "cap_mim_2f0_m5m6_noshield",
            "cap_nmos_03v3",
            "cap_pmos_03v3",
            "cap_nmos_06v0",
            "cap_pmos_06v0",
            "nplus_s",
            "nplus_u",
            "pplus_s",
            "pplus_u",
            "npolyf_s",
            "npolyf_u",
            "ppolyf_s",
            "ppolyf_u",
            "ppolyf_u_1k",
            "ppolyf_u_1k_6p0",
            "ppolyf_u_2k",
            "ppolyf_u_2k_6p0",
            "ppolyf_u_3k",
        ],
    },
    Family {
        name: "IHP SG13G2",
        pdk: "ihp-sg13",
        prefix: "",
        devices: &[
            "sg13_lv_nmos",
            "sg13_lv_pmos",
            "sg13_hv_nmos",
            "sg13_hv_pmos",
            "npn13g2",
            "npn13g2l",
            "npn13g2v",
            "npn13g2_5t",
            "npn13g2l_5t",
            "npn13g2v_5t",
            "pnpmpa",
            "cap_cmim",
            "cap_rfcmim",
            "sg13_hv_svaricap",
            "rsil",
            "rppd",
            "rhigh",
            "dantenna",
            "dpantenna",
            "schottky_nbl1",
            "ptap1",
            "ntap1",
            "nmoscl_2",
            "nmoscl_4",
            "diodevdd_2kv",
            "diodevdd_4kv",
            "diodevss_2kv",
            "diodevss_4kv",
        ],
    },
];

/// What the names of files with models and cells of the PDKs start with. ngspice finds them without a path
/// if it is set up for the PDK.
const LIBRARIES: [&str; 14] = [
    "sky130.lib.spice",
    "sky130_fd_",
    "sm141064",
    "smbb000149",
    "design.ngspice",
    "gf180mcu_",
    "sg13g2_",
    "cornermoslv.lib",
    "cornermoshv.lib",
    "cornermoscap.lib",
    "cornerhbt.lib",
    "cornerres.lib",
    "cornercap.lib",
    "cornerdio.lib",
];

/// How many characters have to be inserted, deleted or replaced to turn one name into the other.
pub fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let replaced = diagonal + usize::from(x != *y);
            diagonal = row[j + 1];
            row[j + 1] = replaced.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// The most similar one of some names, and how many characters differ. The first one of several. None if
/// all of them are too different.
pub(crate) fn closest<'a>(
    name: &str,
    known: impl Iterator<Item = &'a str>,
) -> Option<(usize, &'a str)> {
    let limit = (name.len() / 4).min(MAX_DISTANCE);
    let distances = known.map(|known| (distance(name, &known.to_ascii_lowercase()), known));
    let similar = distances.filter(|(distance, _)| (1..=limit).contains(distance));
    similar.min_by_key(|(distance, _)| *distance)
}

/// What a name in a netlist has to do with the devices of the PDKs.
pub(crate) enum Device {
    /// It is one of them.
    Known(&'static Family),
    /// It is almost one of them, which has this name, ...
    Similar {
        family: &'static Family,
        name: String,
        distance: usize,
    },
    /// ... or only lacks the prefix that netlists need.
    Short {
        family: &'static Family,
        name: String,
    },
}

impl Device {
    /// `name` is in lower case. Names of other PDKs only count if there is no doubt about them.
    pub(crate) fn find(name: &str, pdk: &str) -> Option<Self> {
        let pdk = pdk.to_ascii_lowercase();
        let own = FAMILIES.iter().find(|family| family.is_of(&pdk));
        let others = FAMILIES.iter().filter(|family| !family.is_of(&pdk));
        let find = |family: &'static Family| family.find(name);
        match own {
            Some(own) => {
                let found = own.find(name);
                let known = others.map(find).find(|found| {
                    let is_known = |found: &Self| matches!(found, Self::Known(_));
                    found.as_ref().is_some_and(is_known)
                });
                match found {
                    // Nothing is more similar than the same.
                    Some(Self::Similar { .. }) | None => known.flatten().or(found),
                    found => found,
                }
            }
            None => others.filter_map(find).next(),
        }
    }
}

impl Family {
    pub(crate) fn is_of(&self, pdk: &str) -> bool {
        pdk.to_ascii_lowercase().starts_with(self.pdk)
    }

    /// The name of a device in netlists, if it is another one.
    pub(crate) fn full_name(&self, name: &str) -> Option<String> {
        let is_short = !self.prefix.is_empty() && !name.starts_with(self.prefix);
        is_short.then(|| format!("{}{name}", self.prefix))
    }

    fn find(&'static self, name: &str) -> Option<Device> {
        let is_known = |name: &str| self.devices.contains(&name);
        if let Some(short) = name.strip_prefix(self.prefix).filter(|_| !name.is_empty()) {
            if is_known(short) {
                return Some(Device::Known(self));
            }
            let (distance, similar) = closest(short, self.devices.iter().copied())?;
            return Some(Device::Similar {
                family: self,
                name: format!("{}{similar}", self.prefix),
                distance,
            });
        }
        if is_known(name) {
            return Some(Device::Short {
                family: self,
                name: format!("{}{name}", self.prefix),
            });
        }
        // `sky130_fd_pr_nfet_01v8`
        let full: Vec<String> = self
            .devices
            .iter()
            .map(|d| self.prefix.to_string() + d)
            .collect();
        let full = full.iter().map(String::as_str);
        let short = self.devices.iter().copied();
        let (distance, similar) = match name.starts_with(self.pdk) {
            true => closest(name, full)?,
            false => closest(name, short)?,
        };
        Some(Device::Similar {
            family: self,
            name: similar.into(),
            distance,
        })
    }
}

/// Whether a file that a netlist loads belongs to a PDK, as far as its path tells.
pub fn is_pdk_file(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    path.contains("libs.tech")
        || path.contains("libs.ref")
        || path.contains("$::")
        || LIBRARIES.iter().any(|library| name.starts_with(library))
}

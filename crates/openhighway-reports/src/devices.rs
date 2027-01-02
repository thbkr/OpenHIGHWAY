//! Operating points of transistors, as printed by the command `show` of ngspice after `set altshow`.
//!
//! Quantities have the sign that they have in a device of the n type: they are positive if a
//! device operates the way it is meant to, also for PMOS and PNP. This is how the compact models
//! report them, too, with few exceptions. The source of a MOSFET is the terminal that acts as one, whatever
//! the netlist calls it: extracted netlists do not know which one was meant.

use openhighway_core::{
    AnalogDeviceType, AnalogOpReport, AnalogOpReportRequest, CoreError, DeviceOpEntry,
    OperatingRegion, Result,
};
use openhighway_workspace::work_dir;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

/// Name of the file in the directory of a corner. It starts with lines like `supply_v = 1.8`,
/// `temperature_c = 25`, `source_path = spice/ota.spice`, `top_cell = ota`, `model my_nch nmos`, and
/// `node x1.out = 1e12` for voltages that no circuit has, followed by the output of ngspice.
pub const DEVICE_TABLE: &str = "devices_op.txt";

/// What [`parse_device_table`] needs of the output of ngspice. Some models report hundreds of
/// parameters.
pub const DEVICE_PARAMETERS: [&str; 19] = [
    "model", "id", "ids", "vgs", "vds", "vth", "von", "vdsat", "vdss", "gm", "gds", "cgg", "ctype",
    "vbe", "vbc", "ic", "go", "vd", "p",
];

/// Directories of corners start with this, followed by their name.
const CORNER_PREFIX: &str = "sim_";
/// Preferred if the request does not name a corner.
const TYPICAL_CORNER: &str = "tt_25c";
/// Saturated transistors closer to the linear region than this are pointed out.
const LOW_HEADROOM_V: f64 = 0.05;
/// Terminals that are this close to each other are connected. Leakage alone does not bring them there.
const TIED_OFF_V: f64 = 1e-9;
/// Transistors that one warning names at most.
const MAX_NAMED: usize = 8;

/// Contents of a [`DEVICE_TABLE`].
#[derive(Debug, Default)]
pub struct DeviceTable {
    pub supply_v: Option<f64>,
    pub temperature_c: Option<f64>,
    /// Delivered by all voltage sources together. Ideal current sources do not count.
    pub total_power_mw: Option<f64>,
    /// The file and the name of the circuit. Versions before 0.9.7 have not written them.
    pub source_path: Option<String>,
    pub top_cell: Option<String>,
    /// Nodes with voltages that no circuit has.
    pub extreme_nodes: Vec<(String, f64)>,
    pub devices: Vec<DeviceOpEntry>,
}

/// The regions in which a MOSFET does not work as an amplifier or a current source.
const NON_SATURATED: [OperatingRegion; 3] = [
    OperatingRegion::Linear,
    OperatingRegion::Cutoff,
    OperatingRegion::Subthreshold,
];

impl DeviceTable {
    /// MOSFETs that are not in saturation, which are those that the warnings of the report name.
    pub fn non_saturated(&self) -> u32 {
        let outside =
            |device: &&DeviceOpEntry| is_mosfet(device) && NON_SATURATED.contains(&device.region);
        self.devices.iter().filter(outside).count() as u32
    }

    /// Tells that the solution of ngspice makes no sense, if that is so. It can still have converged.
    pub fn extreme_voltages(&self) -> Option<String> {
        let mut nodes: Vec<&(String, f64)> = self.extreme_nodes.iter().collect();
        nodes.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
        let some = nodes.iter().take(MAX_NAMED);
        let some: Vec<String> = some
            .map(|(name, volts)| format!("{name} at {volts:.2e} V"))
            .collect();
        let more = match nodes.len().saturating_sub(MAX_NAMED) {
            0 => String::new(),
            count => format!(", and {count} more"),
        };
        (!nodes.is_empty()).then(|| format!(
            "The operating point is impossible, although ngspice has converged: {}{more}. Such a node often has no DC path to ground, or is only driven by a current source. No result of this corner can be trusted.",
            some.join(", ")
        ))
    }
}

/// Whether all terminals of a MOSFET are connected to each other, like those of a dummy. It has no operating point.
fn is_tied_off(device: &DeviceOpEntry) -> bool {
    let is_zero = |voltage: Option<f64>| voltage.is_some_and(|v| v.abs() < TIED_OFF_V);
    is_mosfet(device) && is_zero(device.vgs_v) && is_zero(device.vds_v)
}

fn is_mosfet(device: &DeviceOpEntry) -> bool {
    matches!(
        device.device_type,
        AnalogDeviceType::Nmos | AnalogDeviceType::Pmos
    )
}

/// The parameters that ngspice printed for one device.
struct Parameters<'a> {
    instance: &'a str,
    model: String,
    values: BTreeMap<&'a str, f64>,
}

impl Parameters<'_> {
    fn get(&self, name: &str) -> Option<f64> {
        self.values.get(name).copied()
    }

    /// Type of the device by the letter that starts the name of an instance.
    fn letter(&self) -> char {
        let first = self.instance.chars().next().unwrap_or_default();
        first.to_ascii_lowercase()
    }
}

/// `x1.xm6:sky130_fd_pr__nfet_01v8__model.14` -> `sky130_fd_pr__nfet_01v8`
fn model_name(model: &str) -> &str {
    let name = model.rsplit(':').next().unwrap_or(model);
    // Number of the bin for the size of the device.
    let name = match name.rsplit_once('.') {
        Some((name, bin)) if bin.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => name,
    };
    name.strip_suffix("__model").unwrap_or(name)
}

pub fn parse_device_table(text: &str) -> DeviceTable {
    let mut table = DeviceTable::default();
    let mut known_types: BTreeMap<String, String> = BTreeMap::new();
    let mut found: Vec<Parameters> = Vec::new();
    for line in text.lines() {
        if let Some(instance) = line.strip_suffix(':').filter(|l| !l.contains(' ')) {
            found.push(Parameters {
                instance,
                model: String::new(),
                values: BTreeMap::new(),
            });
            continue;
        }
        if let ["model", name, kind] = line.split_whitespace().collect::<Vec<_>>()[..]
            && name != "="
        {
            known_types.insert(name.to_ascii_lowercase(), kind.to_ascii_lowercase());
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        let number = value.parse().ok().filter(|v: &f64| v.is_finite());
        match (found.last_mut(), name) {
            (Some(device), "model") => device.model = model_name(value).into(),
            (Some(device), _) => {
                device.values.extend(number.map(|number| (name, number)));
            }
            (None, "supply_v") => table.supply_v = number,
            (None, "temperature_c") => table.temperature_c = number,
            (None, "source_path") => table.source_path = Some(value.into()),
            (None, "top_cell") => table.top_cell = Some(value.into()),
            (None, _) if name.starts_with("node ") => {
                let node = name["node ".len()..].to_string();
                table
                    .extreme_nodes
                    .extend(number.map(|volts| (node, volts)));
            }
            (None, _) => {}
        }
    }
    table.total_power_mw = supply_power_mw(&found);
    table.devices = found
        .iter()
        .filter_map(|device| describe(device, &known_types))
        .collect();
    table
        .devices
        .sort_by(|a, b| natural(&a.instance).cmp(&natural(&b.instance)));
    table
}

/// What the voltage sources deliver. Those that absorb power do not make up for it, and neither do
/// ideal current sources, which take the place of a circuit that would need power as well. Unknown
/// without any voltage source.
fn supply_power_mw(found: &[Parameters]) -> Option<f64> {
    let sources = found.iter().filter(|device| device.letter() == 'v');
    // Positive if the source absorbs it.
    let powers: Vec<f64> = sources.filter_map(|source| source.get("p")).collect();
    let delivered = powers.iter().filter(|watts| **watts < 0.0);
    (!powers.is_empty()).then(|| delivered.fold(0.0, |sum, watts| sum - watts * 1e3))
}

/// For sorting: `xm10` comes after `xm9`.
fn natural(name: &str) -> Vec<(u64, &str)> {
    let mut parts = Vec::new();
    let mut rest = name;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (number, tail) = rest.split_at(digits);
        let text = tail
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(tail.len());
        let (text, tail) = tail.split_at(text);
        parts.push((number.parse().unwrap_or(0), text));
        rest = tail;
    }
    parts
}

fn describe(device: &Parameters, known_types: &BTreeMap<String, String>) -> Option<DeviceOpEntry> {
    let current = device.get("id").or(device.get("ids"));
    match device.letter() {
        // Devices of compiled Verilog-A models, which can also be resistors.
        'm' | 'n' if current.is_some() && device.get("vds").is_some() => {
            Some(mosfet(device, current?, known_types))
        }
        'q' | 'n' if device.get("ic").is_some() => Some(bipolar(device, known_types)),
        'd' => Some(entry(
            device,
            AnalogDeviceType::Diode,
            OperatingRegion::Unknown,
            Quantities {
                current,
                vds: device.get("vd"),
                ..Quantities::default()
            },
        )),
        _ => None,
    }
}

/// In V, A, S and F.
#[derive(Default)]
struct Quantities {
    current: Option<f64>,
    vgs: Option<f64>,
    vds: Option<f64>,
    vth: Option<f64>,
    vdsat: Option<f64>,
    overdrive: Option<f64>,
    gm: Option<f64>,
    gds: Option<f64>,
    cgg: Option<f64>,
}

fn entry(
    device: &Parameters,
    device_type: AnalogDeviceType,
    region: OperatingRegion,
    q: Quantities,
) -> DeviceOpEntry {
    let headroom = q.vds.zip(q.vdsat).map(|(vds, vdsat)| vds.abs() - vdsat);
    let efficiency = q.gm.zip(q.current).filter(|(_, id)| id.abs() > 1e-15);
    DeviceOpEntry {
        instance: device.instance.into(),
        model: device.model.clone(),
        device_type,
        region,
        id_ua: q.current.map(|id| id * 1e6),
        vgs_v: q.vgs,
        vds_v: q.vds,
        vth_v: q.vth,
        vdsat_v: q.vdsat,
        vov_v: q.overdrive,
        headroom_v: headroom,
        gm_us: q.gm.map(|gm| gm * 1e6),
        gds_us: q.gds.map(|gds| gds * 1e6),
        gm_id: efficiency.map(|(gm, id)| gm.abs() / id.abs()),
        ro_kohm: q.gds.filter(|gds| *gds > 0.0).map(|gds| 1e-3 / gds),
        cgg_ff: q.cgg.map(|cgg| cgg * 1e15),
    }
}

/// The type of a transistor. Compact models do not tell it, except for PSP. `types` are the names
/// for the n and the p type, the clearest ones first.
fn is_p_type(device: &Parameters, known: Option<&String>, names: [&[&str]; 2]) -> Option<bool> {
    if let Some(ctype) = device.get("ctype") {
        return Some(ctype < 0.0);
    }
    let texts = known
        .into_iter()
        .map(String::as_str)
        .chain([device.model.as_str(), device.instance]);
    for text in texts {
        let text = text.to_ascii_lowercase();
        for (n, p) in names[0].iter().zip(names[1]) {
            match (text.contains(n), text.contains(p)) {
                (true, false) => return Some(false),
                (false, true) => return Some(true),
                _ => {}
            }
        }
    }
    None
}

fn mosfet(device: &Parameters, id: f64, known_types: &BTreeMap<String, String>) -> DeviceOpEntry {
    let known = known_types.get(&device.model.to_ascii_lowercase());
    let names: [&[&str]; 2] = [
        &["nmos", "nfet", "nch", "mosn"],
        &["pmos", "pfet", "pch", "mosp"],
    ];
    let is_p = is_p_type(device, known, names).unwrap_or_else(|| {
        // Such as `p18` or `m.x1.mp1.m0`.
        device.model.to_ascii_lowercase().starts_with('p')
    });
    let device_type = if is_p {
        AnalogDeviceType::Pmos
    } else {
        AnalogDeviceType::Nmos
    };
    let (vgs, vds) = match (device.get("vgs"), device.get("vds")) {
        // The terminals have changed places.
        (vgs, Some(vds)) if vds < 0.0 => (vgs.map(|vgs| vgs - vds), Some(-vds)),
        voltages => voltages,
    };
    // The simple models have the sign of the terminal voltage here.
    let von = device.get("von").map(|von| if is_p { -von } else { von });
    let vth = device.get("vth").or(von);
    let vdsat = device.get("vdsat").or(device.get("vdss")).map(f64::abs);
    let overdrive = vgs.zip(vth).map(|(vgs, vth)| vgs - vth);
    let headroom = vds.zip(vdsat).map(|(vds, vdsat)| vds - vdsat);
    let is_on = overdrive.map(|overdrive| overdrive >= 0.0);
    let region = match (id.abs(), is_on, headroom) {
        (id, _, _) if id < 1e-12 => OperatingRegion::Cutoff,
        (id, Some(false), _) if id < 1e-10 => OperatingRegion::Cutoff,
        (_, Some(false), _) => OperatingRegion::Subthreshold,
        (_, Some(true), Some(headroom)) if headroom < 0.0 => OperatingRegion::Linear,
        (_, Some(true), Some(_)) => OperatingRegion::Saturation,
        _ => OperatingRegion::Unknown,
    };
    let quantities = Quantities {
        current: Some(id.abs()),
        vgs,
        vds,
        vth,
        vdsat,
        overdrive,
        gm: device.get("gm"),
        gds: device.get("gds"),
        cgg: device.get("cgg"),
    };
    let mut entry = entry(device, device_type, region, quantities);
    if is_tied_off(&entry) {
        entry.region = OperatingRegion::Unknown;
        entry.headroom_v = None;
    }
    entry
}

fn bipolar(device: &Parameters, known_types: &BTreeMap<String, String>) -> DeviceOpEntry {
    let known = known_types.get(&device.model.to_ascii_lowercase());
    let is_p = is_p_type(device, known, [&["npn"], &["pnp"]]).unwrap_or(false);
    let (vbe, vbc) = (device.get("vbe"), device.get("vbc"));
    let ic = device.get("ic").map(f64::abs);
    let vce = vbe.zip(vbc).map(|(vbe, vbc)| vbe - vbc);
    let region = match (ic, vbe, vbc, vce) {
        (Some(ic), _, _, _) if ic < 1e-12 => OperatingRegion::Cutoff,
        (_, Some(vbe), Some(vbc), _) if vbe <= 0.0 && vbc <= 0.0 => OperatingRegion::Cutoff,
        (_, _, _, Some(vce)) if vce < 0.0 => OperatingRegion::Reverse,
        // The base-collector junction starts to conduct noticeably.
        (_, _, Some(vbc), _) if vbc > 0.4 => OperatingRegion::Saturation,
        (_, Some(_), Some(_), _) => OperatingRegion::ForwardActive,
        _ => OperatingRegion::Unknown,
    };
    let is_reverse = vce.is_some_and(|vce| vce < 0.0);
    let quantities = Quantities {
        current: ic.map(|ic| if is_reverse { -ic } else { ic }),
        vgs: vbe,
        vds: vce,
        gm: device.get("gm"),
        gds: device.get("go"),
        ..Quantities::default()
    };
    let device_type = if is_p {
        AnalogDeviceType::Pnp
    } else {
        AnalogDeviceType::Npn
    };
    entry(device, device_type, region, quantities)
}

fn summarize(mut named: Vec<String>, what: &str) -> Option<String> {
    let count = named.len();
    if count > MAX_NAMED {
        named.truncate(MAX_NAMED);
        named.push(format!("and {} more", count - MAX_NAMED));
    }
    let subject = if count == 1 { "MOSFET" } else { "MOSFETs" };
    (count > 0).then(|| format!("{count} {subject} {what}: {}.", named.join(", ")))
}

/// What a designer should look at.
fn warnings(devices: &[DeviceOpEntry]) -> Vec<String> {
    let mosfets: Vec<&DeviceOpEntry> = devices.iter().filter(|d| is_mosfet(d)).collect();
    let mv = |device: &DeviceOpEntry| device.headroom_v.map(|v| format!("{:.0} mV", v * 1e3));
    let list = |region: OperatingRegion, limit: Option<f64>, what: &str| {
        let affected = mosfets.iter().filter(|d| {
            d.region == region
                && limit.is_none_or(|limit| d.headroom_v.is_some_and(|headroom| headroom < limit))
        });
        let named = affected
            .map(|device| match (region, mv(device)) {
                (OperatingRegion::Cutoff, _) | (_, None) => device.instance.clone(),
                (_, Some(headroom)) => format!("{} ({headroom})", device.instance),
            })
            .collect();
        summarize(named, what)
    };
    let tied_off = mosfets.iter().filter(|d| is_tied_off(d));
    let tied_off = summarize(
        tied_off.map(|device| device.instance.clone()).collect(),
        "with all terminals connected to each other, as dummies have, not counted",
    );
    let warnings = [
        list(
            OperatingRegion::Linear,
            None,
            "in the linear region, with the headroom to saturation",
        ),
        list(OperatingRegion::Cutoff, None, "switched off"),
        list(
            OperatingRegion::Subthreshold,
            None,
            "below the threshold voltage, with the headroom to saturation",
        ),
        list(
            OperatingRegion::Saturation,
            Some(LOW_HEADROOM_V),
            "saturated with a headroom of less than 50 mV",
        ),
        tied_off,
    ];
    warnings.into_iter().flatten().collect()
}

/// The operating point of a corner that was simulated last. Fails with `NotFound` if there is none.
pub fn analog_op_report(
    workspace_root: &Path,
    request: &AnalogOpReportRequest,
) -> Result<AnalogOpReport> {
    let work = workspace_root.join(work_dir(&request.project_id));
    let entries = match std::fs::read_dir(&work) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let names = entries.into_iter().flatten().flatten();
    let names = names.filter(|entry| entry.path().join(DEVICE_TABLE).is_file());
    let mut available_corners: Vec<String> = names
        .filter_map(|entry| {
            Some(
                entry
                    .file_name()
                    .to_str()?
                    .strip_prefix(CORNER_PREFIX)?
                    .into(),
            )
        })
        .collect();
    available_corners.sort();
    let is_available = |name: &&str| available_corners.iter().any(|corner| corner == name);
    let corner = match request.corner.as_deref() {
        Some(name) => Some(name).filter(is_available),
        None => Some(TYPICAL_CORNER)
            .filter(is_available)
            .or(available_corners.first().map(String::as_str)),
    };
    let Some(corner) = corner.map(String::from) else {
        let of_corner = request
            .corner
            .as_deref()
            .map(|name| format!(" of corner '{name}'"));
        return Err(CoreError::NotFound(format!(
            "operating point{}; run a simulation with an operating point analysis first",
            of_corner.unwrap_or_default()
        )));
    };
    let path = work
        .join(format!("{CORNER_PREFIX}{corner}"))
        .join(DEVICE_TABLE);
    let table = parse_device_table(&String::from_utf8_lossy(&std::fs::read(path)?));
    Ok(AnalogOpReport {
        project_id: request.project_id.clone(),
        corner,
        available_corners,
        supply_v: table.supply_v,
        temperature_c: table.temperature_c,
        total_power_mw: table.total_power_mw,
        warnings: table
            .extreme_voltages()
            .into_iter()
            .chain(warnings(&table.devices))
            .collect(),
        devices: table.devices,
        source_path: table.source_path,
        top_cell: table.top_cell,
    })
}

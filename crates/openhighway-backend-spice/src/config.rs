//! Validated project settings, PVT corners, and the ngspice deck generated for each of them.

use openhighway_backend_common::{
    Settings, check, is_identifier, is_name_char, is_plain_path, work_dir,
};
use openhighway_core::{
    ConfigSchema, CoreError, GeneratedConfigBundle, MonteCarloMode, ProjectManifest, Result,
};
use openhighway_executor::post_layout::extracted_netlist;
use openhighway_executor::spice::analog_top;
use openhighway_executor::{DeviceModels, spice};
use openhighway_workspace::usual_supply_v;
use std::collections::BTreeMap;

use crate::netlist::{Contents, EXPORTED, is_netlist, path_from, testbench};
use crate::post_layout::EXTRACTED;
use crate::setup::Setup;

pub(crate) const DECK: &str = "deck.spice";
/// Written by the netlist node: the design and its testbench, shared by all corners.
pub(crate) const TESTBENCH: &str = "testbench.spice";
/// Link to the PDK in the run directory. The PDK is somewhere else on every machine. `pdk-models` next to
/// it leads to the models of sky130.
pub(crate) const PDK_LINK: &str = "pdk";
const SKY130_MODELS: &str = "sky130.lib.spice";

/// One operating condition, e.g. `ss_125c`: slow devices, low supply, 125 °C.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Corner {
    pub(crate) name: String,
    /// `tt`, `ss`, `ff`, `sf` or `fs`.
    pub(crate) process: String,
    pub(crate) voltage_v: f64,
    pub(crate) temperature_c: f64,
}

impl Corner {
    /// Parses `<process>_<temperature>c[_<supply>]`, e.g. `ff_m40c` or `ss_125c_1v62`. Without a
    /// supply, slow corners get a low one and fast corners a high one.
    pub(crate) fn parse(name: &str, vdd_v: f64, tolerance_pct: f64) -> Result<Self> {
        let invalid = || {
            CoreError::Config(format!(
                "invalid corner '{name}': expected a process (tt, ss, ff, sf, fs) and a temperature, optionally a supply, e.g. 'tt_25c', 'ff_m40c' or 'ss_125c_1v62'"
            ))
        };
        let lower = name.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('_').collect();
        let (process, temperature, supply) = match parts[..] {
            [process, temperature] => (process, temperature, None),
            [process, temperature, supply] => (process, temperature, Some(supply)),
            _ => return Err(invalid()),
        };
        if !["tt", "ss", "ff", "sf", "fs"].contains(&process) {
            return Err(invalid());
        }
        let degrees = temperature.strip_suffix('c').ok_or_else(invalid)?;
        let temperature_c = match degrees.strip_prefix(['m', 'n']) {
            Some(below_zero) => unsigned(below_zero).map(|t| -t),
            None => unsigned(degrees),
        }
        .ok_or_else(invalid)?;
        let voltage_v = match supply {
            Some(text) => unsigned(&text.replacen('v', ".", 1)).ok_or_else(invalid)?,
            None => {
                let deviation = match process {
                    "ss" => -tolerance_pct,
                    "ff" => tolerance_pct,
                    _ => 0.0,
                };
                // Whole microvolts, without the noise of the calculation.
                (vdd_v * (100.0 + deviation) * 1e4).round() / 1e6
            }
        };
        Ok(Self {
            name: name.into(),
            process: process.into(),
            voltage_v,
            temperature_c,
        })
    }
}

/// Names of cells may have a hyphen, such as `ota-5t`, but nothing that means something else to a shell or
/// to ngspice.
fn is_cell_name(name: &str) -> bool {
    !name.starts_with('-') && name.chars().all(is_name_char)
}

/// Digits and a decimal point only. `f64::from_str` also accepts signs, exponents and `inf`.
fn unsigned(text: &str) -> Option<f64> {
    let plain = text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_digit() || c == '.');
    plain.then(|| text.parse().ok()).flatten()
}

/// What to write instead of a comparison that is not supported, such as `gain > 60`. None if the operator is not what
/// is wrong.
fn other_operator(text: &str) -> Option<String> {
    let is_operator = |c: char| "<>=!≥≤".contains(c);
    let (start, end) = (text.find(is_operator)?, text.rfind(is_operator)?);
    let (name, rest) = text.split_at(start);
    let after = end - start + text[end..].chars().next()?.len_utf8();
    let (operator, value) = rest.split_at(after);
    let meant = match operator {
        ">" | "=>" | "≥" => ">=",
        "<" | "=<" | "≤" => "<=",
        ">=" | "<=" => return None,
        _ => "",
    };
    let (name, value) = (name.trim(), value.trim());
    let is_complete = is_identifier(&name.to_ascii_lowercase()) && value.parse::<f64>().is_ok();
    let only = format!("only the operators '>=' and '<=' are supported, not '{operator}'");
    Some(match is_complete && !meant.is_empty() {
        true => format!("{only}; write '{name} {meant} {value}'"),
        false => format!("{only}, as in 'dc_gain_db >= 60' or 'power_mw <= 1.5'"),
    })
}

/// A specification such as `phase_margin_deg >= 60`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Limit {
    pub(crate) name: String,
    pub(crate) is_minimum: bool,
    pub(crate) value: f64,
}

impl Limit {
    fn parse(text: &str) -> Result<Self> {
        let sides = match (text.split_once(">="), text.split_once("<=")) {
            (Some(sides), None) => Some((sides, true)),
            (None, Some(sides)) => Some((sides, false)),
            _ => None,
        };
        sides
            .and_then(|((name, value), is_minimum)| {
                let name = name.trim().to_ascii_lowercase();
                let value: f64 = value.trim().parse().ok()?;
                (is_identifier(&name) && value.is_finite()).then_some(Self {
                    name,
                    is_minimum,
                    value,
                })
            })
            .ok_or_else(|| {
                let problem = match other_operator(text) {
                    Some(problem) => problem,
                    None => "expected e.g. 'dc_gain_db >= 60' or 'power_mw <= 1.5'".into(),
                };
                CoreError::Config(format!("invalid specification '{text}': {problem}"))
            })
    }

    pub(crate) fn is_met(&self, measured: f64) -> bool {
        if self.is_minimum {
            measured >= self.value
        } else {
            measured <= self.value
        }
    }
}

/// Everything configured for a sweep, checked.
#[derive(Debug)]
pub(crate) struct Sweep {
    pub(crate) corners: Vec<Corner>,
    pub(crate) vdd_v: f64,
    supply_tolerance_pct: f64,
    /// Analyses and measurements of the project. Empty if the netlists have them.
    pub(crate) setup: Setup,
    pub(crate) limits: Vec<Limit>,
    pub(crate) load_models: bool,
    pub(crate) output_node: String,
    pub(crate) load_cap_pf: f64,
    pub(crate) max_parallel: usize,
    pub(crate) ngspice_home: Option<String>,
    pub(crate) pdk_root: Option<String>,
    /// Netlist that takes the place of the schematic of the circuit, relative to the workspace.
    pub(crate) extracted: Option<String>,
}

impl Sweep {
    pub(crate) fn of(project: &ProjectManifest, schema: &ConfigSchema) -> Result<Self> {
        let settings = Settings::new(project, schema);
        check(&project.pdk, "PDK", |s| s.chars().all(is_name_char))?;
        // Without one, the netlists may still leave no doubt.
        let top = analog_top(project);
        if !top.is_empty() {
            check(top, "top cell", is_cell_name)?;
        }
        if project.source_files.is_empty() {
            return Err(CoreError::Config(
                "at least one SPICE netlist or Xschem schematic is required".into(),
            ));
        }
        for file in &project.source_files {
            check(file, "source file path", is_plain_path)?;
        }

        let (usual_vdd_v, usual_tolerance) = usual_supply(&project.pdk);
        let vdd_v = settings.optional_number("vdd_v")?.unwrap_or(usual_vdd_v);
        let tolerance = settings.optional_number("supply_tolerance_pct")?;
        let tolerance = tolerance.unwrap_or(if vdd_v == usual_vdd_v {
            usual_tolerance
        } else {
            DEFAULT_TOLERANCE_PCT
        });
        let mut corners: Vec<Corner> = Vec::new();
        for name in list(&settings.text("corners")?) {
            let corner = Corner::parse(name, vdd_v, tolerance)?;
            // Also for file systems that ignore case.
            if corners.iter().any(|c| c.name.eq_ignore_ascii_case(name)) {
                return Err(CoreError::Config(format!(
                    "corner '{name}' is listed twice"
                )));
            }
            corners.push(corner);
        }
        if corners.is_empty() {
            return Err(CoreError::Config("at least one corner is required".into()));
        }
        let setup = Setup::of(project)?;
        let output_node = match setup.output_node() {
            Some(node) => node,
            None => settings.text("output_node")?.to_ascii_lowercase(),
        };
        check(&output_node, "output node", |s| {
            s.chars().all(|c| is_name_char(c) || c == '.')
        })?;

        let load_models = settings.flag("load_pdk_models")?;
        if load_models && model_cards(&project.pdk, "tt", None).is_none() {
            return Err(CoreError::Config(format!(
                "no ngspice models are known for PDK '{}'; turn off 'Load PDK Models' if the netlist includes its own",
                project.pdk
            )));
        }
        Ok(Self {
            corners,
            vdd_v,
            supply_tolerance_pct: tolerance,
            setup,
            limits: list(&settings.optional_text("specs")?.unwrap_or_default())
                .map(Limit::parse)
                .collect::<Result<_>>()?,
            load_models,
            output_node,
            load_cap_pf: settings.number("load_cap_pf")?,
            max_parallel: settings.number("max_parallel")? as usize,
            ngspice_home: settings.optional_text("ngspice_home")?,
            pdk_root: settings.optional_text("pdk_root")?,
            extracted: extracted_netlist(project)?,
        })
    }

    /// The corner of the usual supply.
    pub(crate) fn nominal(&self) -> Result<Corner> {
        self.corner("tt_25c")
    }

    /// Any operating condition, whether it is one of the corners of the project or not.
    pub(crate) fn corner(&self, name: &str) -> Result<Corner> {
        Corner::parse(name.trim(), self.vdd_v, self.supply_tolerance_pct)
    }
}

const DEFAULT_TOLERANCE_PCT: f64 = 10.0;

/// The nominal supply in V, and how far the corners are from it in percent, unless the project tells.
fn usual_supply(pdk: &str) -> (f64, f64) {
    let volts = usual_supply_v(pdk);
    let tolerance = if pdk.starts_with("gf180mcu") {
        // The devices are characterized from 3.0 V to 3.6 V.
        100.0 * 0.3 / 3.3
    } else {
        DEFAULT_TOLERANCE_PCT
    };
    (volts, tolerance)
}

fn list(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
}

/// Name of the graph node, and of the directory for the files of the corner.
pub(crate) fn node_id(corner: &Corner) -> String {
    format!("sim_{}", corner.name)
}

/// A line that loads models, or that sets one of their parameters.
#[derive(Debug, PartialEq)]
enum ModelCard {
    /// A section of a file below `libs.tech/ngspice` of the PDK.
    Section(&'static str, String),
    /// A file that is included as a whole.
    File(&'static str),
    Parameters(&'static str),
}

/// What makes the models of the PDK vary from one trial of a Monte Carlo analysis to the next.
fn varies(variation: Option<MonteCarloMode>) -> (bool, bool) {
    match variation {
        None => (false, false),
        Some(MonteCarloMode::Process) => (true, false),
        Some(MonteCarloMode::Mismatch) => (false, true),
        Some(MonteCarloMode::Both) => (true, true),
    }
}

/// Loads the models of a PDK for a process. With a variation, their parameters are random. The
/// foundries describe the variation of the process around its typical point only, so that the
/// process does not matter then.
fn model_cards(
    pdk: &str,
    process: &str,
    variation: Option<MonteCarloMode>,
) -> Option<Vec<ModelCard>> {
    use ModelCard::{File, Parameters, Section};

    // Passive and bipolar devices only have slow and fast corners as a whole.
    let pick = |typical: &str, slow: &str, fast: &str| match process {
        "ss" => slow.to_string(),
        "ff" => fast.to_string(),
        _ => typical.to_string(),
    };
    let (process_varies, devices_vary) = varies(variation);
    if pdk.starts_with("sky130") {
        const FILE: &str = SKY130_MODELS;
        Some(match (process_varies, devices_vary) {
            (false, false) => vec![Section(FILE, process.into())],
            (false, true) => vec![Section(FILE, format!("{process}_mm"))],
            (true, false) => vec![Section(FILE, "mc".into())],
            (true, true) => vec![Section(FILE, "mc".into()), Parameters("mc_mm_switch=1")],
        })
    } else if pdk.starts_with("gf180mcu") {
        const FILE: &str = "sm141064.ngspice";
        let mut cards = vec![File("design.ngspice")];
        // They replace those of the file above, which switch everything off.
        cards.extend(match (process_varies, devices_vary) {
            (false, false) => None,
            (false, true) => Some(Parameters("sw_stat_global=0 sw_stat_mismatch=1")),
            (true, false) => Some(Parameters("sw_stat_global=1 sw_stat_mismatch=0")),
            (true, true) => Some(Parameters("sw_stat_global=1 sw_stat_mismatch=1")),
        });
        if process_varies {
            let sections = [
                "statistical",
                "bjt_statistical",
                "diode_typical",
                "res_statistical",
                "mimcap_statistical",
                "moscap_typical",
            ];
            cards.extend(sections.map(|section| Section(FILE, section.into())));
            return Some(cards);
        }
        let mos = if process == "tt" { "typical" } else { process };
        cards.push(Section(FILE, mos.into()));
        for device in ["bjt", "diode", "res", "mimcap", "moscap"] {
            let section = format!("{device}_{}", pick("typical", "ss", "ff"));
            cards.push(Section(FILE, section));
        }
        Some(cards)
    } else if pdk == "ihp-sg13g2" {
        let speed = pick("typ", "wcs", "bcs");
        let mismatch = if devices_vary { "_mismatch" } else { "" };
        let cornered = |suffix: &str| {
            vec![
                Section("models/cornerMOSlv.lib", format!("mos_{process}{suffix}")),
                Section("models/cornerMOShv.lib", format!("mos_{process}{suffix}")),
                Section("models/cornerHBT.lib", format!("hbt_{speed}{suffix}")),
                Section("models/cornerRES.lib", format!("res_{speed}{suffix}")),
                Section("models/cornerCAP.lib", format!("cap_{speed}{suffix}")),
            ]
        };
        if !process_varies {
            return Some(cornered(mismatch));
        }
        let mut cards = Vec::new();
        if devices_vary {
            // The sections for the process load devices that match perfectly. There are no others,
            // but of several definitions of a device, ngspice uses the first one.
            let devices = [
                "models/sg13g2_moslv_mismatch.lib",
                "models/sg13g2_moslv_mod_mismatch.lib",
                "models/sg13g2_moshv_mismatch.lib",
                "models/sg13g2_moshv_mod_mismatch.lib",
                "models/capacitors_mod_mismatch.lib",
            ];
            cards.extend(devices.map(File));
        }
        cards.extend([
            Section("models/cornerMOSlv.lib", "mos_tt_stat".into()),
            Section("models/cornerMOShv.lib", "mos_tt_stat".into()),
            Section("models/cornerHBT.lib", "hbt_typ_stat".into()),
            Section("models/cornerRES.lib", format!("res_stat{mismatch}")),
            Section("models/cornerCAP.lib", "cap_typ_stat".into()),
        ]);
        if devices_vary {
            // Those of the section `hbt_typ_mismatch`.
            cards.push(Parameters(
                "is_var_mm=0.038 ibei_var_mm=0.130 iben_var_mm=0.010 cje_var_mm=0.017 cjc_var_mm=0.010 cjcp_var_mm=0.028 re_var_mm=0.055 rcx_var_mm=0.010 rbx_var_mm=0.010 tf_var_mm=0.010",
            ));
        }
        Some(cards)
    } else {
        None
    }
}

impl ModelCard {
    /// The line of a netlist. `pdk` is the link to the PDK, seen from there.
    fn line(&self, pdk: &str) -> String {
        let path = |file: &str| match file {
            SKY130_MODELS => format!("{pdk}-models/{file}"),
            _ => format!("{pdk}/libs.tech/ngspice/{file}"),
        };
        match self {
            Self::Section(file, section) => format!(".lib \"{}\" {section}", path(file)),
            Self::File(file) => format!(".include \"{}\"", path(file)),
            Self::Parameters(parameters) => format!(".param {parameters}"),
        }
    }

    /// Name of the file that it loads.
    fn file(&self) -> Option<&'static str> {
        match self {
            Self::Section(file, _) | Self::File(file) => file.rsplit('/').next(),
            Self::Parameters(_) => None,
        }
    }
}

/// Whether a file is one of those that the decks load for the PDK.
pub(crate) fn is_model_file(pdk: &str, path: &str) -> bool {
    let cards = model_cards(pdk, "tt", None).into_iter().flatten();
    let files: Vec<&str> = cards.filter_map(|card| card.file()).collect();
    spice::is_model_file(path, &files)
}

/// The models of a PDK for netlists that are not generated here.
pub(crate) fn device_models(pdk: &str, corner: &str, dir: &str) -> Result<DeviceModels> {
    // The supply is only known if the corner tells it.
    let corner = Corner::parse(corner.trim(), f64::NAN, 0.0)?;
    let cards = model_cards(pdk, &corner.process, None).unwrap_or_default();
    let mut files: Vec<String> = cards
        .iter()
        .filter_map(ModelCard::file)
        .map(Into::into)
        .collect();
    files.dedup();
    Ok(DeviceModels {
        cards: cards.iter().map(|card| card.line(dir)).collect(),
        files,
        temperature_c: corner.temperature_c,
        supply_v: Some(corner.voltage_v).filter(|v| v.is_finite()),
    })
}

/// Makes the models and parameters of one trial of a Monte Carlo analysis random.
#[derive(Clone, Copy)]
pub(crate) struct Variation {
    pub(crate) mode: MonteCarloMode,
    pub(crate) seed: u64,
}

/// The file that ngspice runs in a directory next to the testbench. Decks differ in the operating
/// condition only.
pub(crate) fn deck(
    project: &ProjectManifest,
    sweep: &Sweep,
    corner: &Corner,
    variation: Option<Variation>,
) -> String {
    let top = match analog_top(project) {
        "" => "circuit",
        top => top,
    };
    let mut deck = format!(
        "* {top}, corner {name}\n\
         * Generated by OpenHIGHWAY (SPICE Adapter) — change it through the project settings\n",
        name = corner.name,
    );
    if let Some(Variation { seed, .. }) = variation {
        // The only way that also works for random parameters of the netlist, which are evaluated
        // before anything in a `.control` section. ngspice takes the first seed that it finds, so
        // this one replaces a seed in the design.
        deck += &format!(".options seed={seed}\n");
    }
    if sweep.load_models {
        let mode = variation.map(|v| v.mode);
        let cards = model_cards(&project.pdk, &corner.process, mode).expect("checked above");
        for card in cards {
            deck += &card.line(&format!("../{PDK_LINK}"));
            deck.push('\n');
        }
    }
    deck += &format!(
        "* Design and testbench, prepared by the netlist step\n\
         .include \"../{TESTBENCH}\"\n\
         * Last, because the last definition wins\n\
         .param VDD={voltage}\n\
         .temp {temperature}\n\
         .options temp={temperature}\n",
        voltage = corner.voltage_v,
        temperature = corner.temperature_c,
    );
    deck + ".end\n"
}

/// One deck per corner.
pub(crate) fn generate(
    project: &ProjectManifest,
    schema: &ConfigSchema,
) -> Result<GeneratedConfigBundle> {
    let sweep = Sweep::of(project, schema)?;
    let files = sweep.corners.iter().map(|corner| {
        let deck = deck(project, &sweep, corner, None);
        (format!("{}/{DECK}", node_id(corner)), deck)
    });
    let mut files: BTreeMap<String, String> = files.collect();
    if !sweep.setup.is_empty() {
        // Without looking into the netlists. The netlist step replaces it before it is used.
        let dir = work_dir(project);
        let sources = project.source_files.iter();
        let mut included: Vec<String> = sources
            .clone()
            .filter(|path| is_netlist(path))
            .map(|path| path_from(&dir, path))
            .collect();
        if sources.clone().any(|path| path.ends_with(".sch")) {
            included.push(EXPORTED.into());
        }
        if sweep.extracted.is_some() {
            included.insert(0, EXTRACTED.into());
        }
        let contents = Contents {
            has_devices: true,
            ..Contents::default()
        };
        let top = analog_top(project);
        let (text, _) = testbench(&included, &contents, top, sweep.load_cap_pf, &sweep.setup)?;
        files.insert(TESTBENCH.into(), text);
    }
    Ok(GeneratedConfigBundle { files })
}

//! Writes constraints for designs with several clocks, as a start for the engineer.

use openhighway_core::{
    CoreError, GenerateSdcRequest, GenerateSdcResponse, NetlistPortInfo, ProjectManifest, Result,
};
use openhighway_workspace::{ProjectDirs, Workspace, is_plain_path, is_verilog, is_verilog_header};

use crate::classify::File;
use crate::padring::ChipPorts;
use crate::preflight::text;
use crate::scan::read;
use crate::top::{self, module_ports};

/// If neither the request nor the project has a period.
pub(crate) const DEFAULT_PERIOD_NS: f64 = 10.0;

/// SDC files have no unit of their own. ASAP7 libraries use picoseconds, those of the other platforms
/// nanoseconds.
pub fn platform_time_unit_ns(platform: &str) -> f64 {
    if platform == "asap7" { 1e-3 } else { 1.0 }
}

/// Writes a constraint file with all clocks of a project. A file that is already there with other
/// content is kept under another name.
pub fn generate_starter_sdc(
    workspace: &Workspace,
    request: &GenerateSdcRequest,
) -> Result<GenerateSdcResponse> {
    let project = &request.project;
    let top = project.top_module.trim();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if top.is_empty() || !top.chars().all(is_word) {
        return invalid(format!("'{top}' is not the name of a top module"));
    }
    let given = request.output_path.as_deref().map(str::trim);
    let path = match given.filter(|path| !path.is_empty()) {
        Some(path) => workspace.relative_path(path)?,
        None => default_path(workspace, project, top)?,
    };
    let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
    if !extension.eq_ignore_ascii_case("sdc") || !is_plain_path(&path) {
        return invalid(format!(
            "'{path}' cannot be the constraint file: it needs the extension .sdc, and no spaces or special characters"
        ));
    }

    let mut clocks: Vec<String> = Vec::new();
    for port in &request.clock_ports {
        let port = port.trim();
        let is_allowed = |c: char| is_word(c) || "[].".contains(c);
        if port.is_empty() || !port.chars().all(is_allowed) {
            return invalid(format!("'{port}' is not the name of a clock port"));
        }
        if !clocks.iter().any(|clock| clock == port) {
            clocks.push(port.into());
        }
    }
    if clocks.is_empty() {
        clocks = find_clocks(workspace, project)?;
    }
    // The clocks of a chip come in through its pads. The design tells which way those go that could do both.
    let chip = ChipPorts::of(project, &core_ports(workspace, project));
    if let Some(chip) = &chip {
        for clock in &mut clocks {
            if let Some(port) = chip.port_of(clock) {
                *clock = port;
            }
        }
    }
    let design = chip.as_ref().map_or(top, |chip| chip.module.as_str());
    if clocks.is_empty() {
        return invalid(format!(
            "no clock inputs were found on the top module '{top}'. Name them in the request"
        ));
    }

    let period_ns = match request.default_period_ns {
        Some(period) => period,
        None => configured_period(project).unwrap_or(DEFAULT_PERIOD_NS),
    };
    if !(period_ns.is_finite() && period_ns > 0.0) {
        return invalid(format!(
            "the clock period must be above 0 ns, got {period_ns}"
        ));
    }

    let content = starter(design, chip.as_ref(), &clocks, period_ns, &project.pdk);
    match workspace.read_lossy(&path) {
        Ok(existing) if existing == content => {}
        Ok(_) => {
            workspace.keep(&path)?;
            workspace.write(&path, &content, true)?;
        }
        Err(CoreError::NotFound(_)) => _ = workspace.write(&path, &content, true)?,
        Err(e) => return Err(e),
    }
    Ok(GenerateSdcResponse {
        path,
        content,
        clock_ports: clocks,
    })
}

/// No two projects have the same one, also if their designs have the same name.
fn default_path(workspace: &Workspace, project: &ProjectManifest, top: &str) -> Result<String> {
    let dirs = ProjectDirs::find(workspace, &project.id, &project.source_files)?;
    // Where earlier versions put it. The project would have two of them otherwise.
    let earlier = format!("constraints/{top}.sdc");
    if project.source_files.contains(&earlier) && !dirs.is_listed_elsewhere(&earlier) {
        return Ok(earlier);
    }
    Ok(dirs.generated_file("constraints", &format!("{top}.sdc")))
}

fn invalid<T>(message: String) -> Result<T> {
    Err(CoreError::Config(message))
}

fn find_clocks(workspace: &Workspace, project: &ProjectManifest) -> Result<Vec<String>> {
    let is_source = |path: &&String| is_verilog(path) || is_verilog_header(path);
    let paths: Vec<&String> = project.source_files.iter().filter(is_source).collect();
    let texts = paths.iter().map(|path| read(workspace, path));
    let texts = texts.collect::<Result<Vec<String>>>()?;
    let files = paths.iter().zip(&texts);
    let files: Vec<File> = files.map(|(path, text)| File::new(path, text)).collect();
    let files: Vec<&File> = files.iter().collect();
    let found = top::find_module(&files, project.top_module.trim());
    Ok(found.map_or(vec![], |top| top::clock_ports(top, &files)))
}

/// Nothing if the sources cannot be read.
fn core_ports(workspace: &Workspace, project: &ProjectManifest) -> Vec<NetlistPortInfo> {
    let is_source = |path: &&String| is_verilog(path) || is_verilog_header(path);
    let paths = project.source_files.iter().filter(is_source);
    let texts = paths.filter_map(|path| Some((path.clone(), read(workspace, path).ok()?)));
    module_ports(&texts.collect::<Vec<_>>(), project.top_module.trim())
}

pub(crate) fn configured_period(project: &ProjectManifest) -> Option<f64> {
    let key = match project.backend_id.as_str() {
        "librelane" => "CLOCK_PERIOD",
        _ => "clock_period_ns",
    };
    let period: Option<f64> = text(project, key).parse().ok();
    period.filter(|period| period.is_finite() && *period > 0.0)
}

fn starter(
    top: &str,
    chip: Option<&ChipPorts>,
    clocks: &[String],
    period_ns: f64,
    pdk: &str,
) -> String {
    let unit_ns = platform_time_unit_ns(pdk);
    let time = |ns: f64| ((ns / unit_ns * 1e6).round() / 1e6).to_string();
    let unit = if unit_ns == 1.0 { "ns" } else { "ps" };
    // `clk[0]` is a port, but would be a pattern as the name of a clock.
    let name = |port: &str| {
        let name = port.replace(['[', '.'], "_");
        name.replace(']', "")
    };
    let (period, delay) = (time(period_ns), time(period_ns * 0.2));
    let definitions = clocks.iter().map(|port| {
        let name = name(port);
        format!("create_clock -name {name} -period {period} [get_ports {{{port}}}]\n")
    });
    let definitions: String = definitions.collect();
    let main = name(&clocks[0]);
    let delays = match chip {
        Some(chip) => {
            let clocks: Vec<&str> = clocks.iter().map(String::as_str).collect();
            let (inputs, outputs) = chip.sdc_ports(&clocks);
            let command = |name: &str, ports: Option<String>| {
                ports.map_or(String::new(), |ports| {
                    format!("{name} {delay} -clock {main} {ports}\n")
                })
            };
            format!(
                "# All pads are inout ports in Verilog, so [all_outputs] would have the inputs and clocks as well.\n\
                 # These are the directions of the padring.\n{}{}",
                command("set_input_delay", inputs),
                command("set_output_delay", outputs)
            )
        }
        None => format!(
            "set data_inputs [all_inputs -no_clocks]\n\
             set_input_delay {delay} -clock {main} $data_inputs\n\
             set_output_delay {delay} -clock {main} [all_outputs]\n"
        ),
    };
    let mut text = format!(
        "# Starter constraints for {top}, generated by OpenHIGHWAY. Edit them to match the design.\n\
         # All times are in {unit}, the unit of the {pdk} libraries.\n\n\
         # ---- Clocks ----\n\
         # Every clock starts with the same value. Set the real one for each.\n\
         {definitions}\n\
         # Margin for jitter and for what is not known yet.\n\
         # set_clock_uncertainty {uncertainty} [all_clocks]\n\n\
         # ---- Inputs and outputs ----\n\
         # Placeholders: a fifth of the cycle is used outside of the chip, and all ports belong to {main}.\n\
         # Give ports of other interfaces the clock that they are used with.\n\
         {delays}",
        uncertainty = time(period_ns * 0.02),
    );
    if clocks.len() > 1 {
        let groups = clocks.iter().map(|port| {
            let name = name(port);
            format!(" \\\n  -group [get_clocks {{{name}}}]")
        });
        let groups: String = groups.collect();
        text += &format!(
            "\n# ---- Clock domain crossings ----\n\
             # This counts all clocks as independent. Paths between the groups are not checked at all, so every\n\
             # crossing needs a synchronizer in the RTL.\n\
             # Clocks that are derived from each other belong into the same group: -group [get_clocks {{a b}}]\n\
             set_clock_groups -asynchronous{groups}\n"
        );
    }
    text
}

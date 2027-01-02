//! Files around the flows, for every front end (server, desktop app, CLI):
//!
//! - [`Workspace`]: the file manager, confined to the workspace directory.
//! - [`ProjectStore`]: opens, saves and creates `.ohw` projects, remembers recent ones, and
//!   imports files.
//! - [`load_runs`], [`append_run`], [`set_lvs_errors`]: the persistent run history of a project.
//! - [`load_sweeps`], [`save_sweep`]: the same for its parameter sweeps.
//! - [`load_monte_carlo`], [`save_monte_carlo`]: the same for its Monte Carlo analyses.
//! - [`load_regressions`], [`save_regression`]: the same for its regressions.
//! - [`load_auto_tunes`], [`save_auto_tune`]: the same for its auto-tuner.
//! - [`ProjectDirs`]: which files belong to a project, among several in a workspace.
//! - [`RunLog`], [`load_run_log`]: the logs of runs, which stay when the results are deleted.
//! - [`save_outputs`]: keeps the results of a run that people look for.
//! - [`save_layout_snapshot`]: keeps the layout of a run for as long as its history.
//! - [`sources_fingerprint`], [`fingerprint_now`]: tell whether the inputs of a run have changed.
//! - [`is_netlist_current`]: tells whether the last synthesis has read the sources as they are now.
//! - [`default_setting`]: what a backend takes for a setting that a project leaves out.
//! - [`stage_netlist`], [`newest_file`]: find what the flows left in the work directory of a project.
//! - [`stage_checkpoints`]: layouts left behind by the stages of a flow.
//! - [`lock_project`], [`require_unlocked`]: keep several windows from running the same project at a time.
//! - [`clean_work_dir`]: deletes the results of a project, and views of hard macros that nobody uses.
//! - [`inspect_macro_lef`]: the size and the pins of a hard macro.
//! - [`die_size`]: the size of a chip that the settings or the floorplan of a project give.
//! - [`chip_wrapper`]: the top module of a chip with a padring.
//! - [`map_setting`]: reads settings of projects that are maps.
//! - [`parse_python_json`]: reads what LibreLane writes, which is not always valid JSON.
//! - [`export_text`] and [`export_file`]: save a text or anything else anywhere on this computer.
//! - [`open_viewer`], [`reveal`]: start external viewers for results, and the file manager.
//! - [`external_viewers`]: which viewers are installed.
//! - [`WorkspaceWatcher`]: tells when files are changed by other programs.

mod activity_date;
mod area;
mod atomic;
mod auto_tunes;
mod checkpoints;
mod clean;
mod create;
mod defaults;
mod export;
mod files;
mod fingerprint;
mod history;
mod import;
mod latest;
mod lef;
mod locks;
mod logs;
mod macro_views;
mod macros;
mod maps;
mod monte_carlo;
mod netlist_inputs;
mod outputs;
mod paths;
mod pdk;
mod project_dirs;
mod projects;
mod python_json;
mod recent;
mod regressions;
mod results;
mod reveal;
mod seeds;
mod snapshots;
mod straps;
mod supply;
mod sweeps;
mod templates;
mod viewer;
mod watcher;

pub use area::{
    Area, DieSize, area_settings, check_area, chip_wrapper, contains_area, die_size, has_fixed_die,
    project_die_size, used_die_size,
};
pub use auto_tunes::{load_auto_tunes, save_auto_tune};
pub use checkpoints::stage_checkpoints;
pub use clean::clean_work_dir;
pub use create::RtlScanner;
pub use defaults::default_setting;
pub use export::{export_file, export_text};
pub use files::Workspace;
pub use fingerprint::{
    ANALOG_SETTINGS, FingerprintRequest, FingerprintResponse, SHARED_SETTINGS, analog_supply_v,
    analog_verify_fingerprint, cdc_fingerprint, cosim_fingerprint, dynamic_power_fingerprint,
    dynamic_power_fingerprint_for, fingerprint_now, lec_fingerprint, proof_fingerprint, rtl_inputs,
    sdc_fingerprint, sources_fingerprint,
};
pub use history::{append_run, load_runs, set_lvs_errors};
pub use latest::{
    dynamic_power_time, load_analog_pex, load_analog_verify, load_cdc_audit, load_cosim_result,
    load_dynamic_power, load_lvs_result, load_sdc_audit, save_analog_pex, save_analog_verify,
    save_cdc_audit, save_cosim_result, save_dynamic_power, save_lvs_result, save_sdc_audit,
};
pub use lef::{
    find_macro, inspect_macro_lef, macro_layers, macro_size, named_macro, pin_extents, pin_shapes,
};
pub use locks::{Exclusive, ProjectLock, lock_project, require_unlocked};
pub use logs::{LOGS_DIR, RunLog, load_run_log};
pub use maps::{map_setting, parse_map};
pub use monte_carlo::{load_monte_carlo, save_monte_carlo};
pub use netlist_inputs::{MadeNetlist, is_netlist_current, save_netlist_inputs};
pub use outputs::{OUTPUTS_DIR, save_outputs};
pub use paths::{
    include_dirs, included_path, is_circuit, is_filelist, is_legacy, is_plain_path,
    is_systemverilog, is_verilog, is_verilog_header, portable as portable_path, project_slug,
    result_path, work_dir,
};
pub use pdk::{foundry_name, pdk_names, usual_supply_v};
pub use project_dirs::ProjectDirs;
pub use projects::{ProjectScope, ProjectStore, parse_project, read_project};
pub use python_json::parse_python_json;
pub use regressions::{load_regressions, regression_dir, save_regression};
pub use results::{LIBRELANE_RUN, matching_files, netlist_patterns, newest_file, stage_netlist};
pub use reveal::reveal;
pub use seeds::{
    SEEDLESS_FINGERPRINT_KEY, seedless_fingerprint, seedless_fingerprint_of, seeds, without_seeds,
};
pub use snapshots::{
    load_report_snapshot, macro_sources, save_layout_snapshot, save_macro_sources,
    save_report_snapshot,
};
pub use straps::{BUILD_AS_MACRO, StrapLayers, is_built_as_macro, routing_layers, strap_layers};
pub use supply::{is_metal_layer, sort_supply_pins};
pub use sweeps::{load_sweeps, save_sweep};
pub use templates::templates;
pub use viewer::{external_viewers, open_viewer};
pub use watcher::WorkspaceWatcher;

#[cfg(test)]
mod fingerprint_tests;
#[cfg(test)]
mod snapshots_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod watcher_tests;

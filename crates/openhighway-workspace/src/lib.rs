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
//! - [`stage_checkpoints`]: layouts left behind by the stages of a flow.
//! - [`clean_work_dir`]: deletes the results of a project.
//! - [`inspect_macro_lef`]: the size and the pins of a hard macro.
//! - [`die_size`]: the size of a chip that the settings or the floorplan of a project give.
//! - [`map_setting`]: reads settings of projects that are maps.
//! - [`open_viewer`], [`reveal`]: start external viewers for results, and the file manager.
//! - [`external_viewers`]: which viewers are installed.

mod area;
mod atomic;
mod auto_tunes;
mod checkpoints;
mod clean;
mod create;
mod files;
mod fingerprint;
mod history;
mod import;
mod latest;
mod lef;
mod logs;
mod macros;
mod maps;
mod monte_carlo;
mod outputs;
mod paths;
mod pdk;
mod project_dirs;
mod projects;
mod recent;
mod regressions;
mod reveal;
mod snapshots;
mod supply;
mod sweeps;
mod templates;
mod viewer;

pub use area::{
    Area, DieSize, area_settings, check_area, contains_area, die_size, project_die_size,
};
pub use auto_tunes::{load_auto_tunes, save_auto_tune};
pub use checkpoints::stage_checkpoints;
pub use clean::clean_work_dir;
pub use create::RtlScanner;
pub use files::Workspace;
pub use fingerprint::{
    ANALOG_SETTINGS, FingerprintRequest, FingerprintResponse, SHARED_SETTINGS, analog_setting,
    analog_verify_fingerprint, cosim_fingerprint, fingerprint_now, rtl_inputs, sources_fingerprint,
};
pub use history::{append_run, load_runs, set_lvs_errors};
pub use latest::{load_analog_verify, load_cosim_result, save_analog_verify, save_cosim_result};
pub use lef::{find_macro, inspect_macro_lef, macro_size, pin_extents, pin_shapes};
pub use logs::{LOGS_DIR, RunLog, load_run_log};
pub use maps::{map_setting, parse_map};
pub use monte_carlo::{load_monte_carlo, save_monte_carlo};
pub use outputs::{OUTPUTS_DIR, save_outputs};
pub use paths::{
    include_dirs, is_circuit, is_legacy, is_plain_path, is_systemverilog, is_verilog,
    is_verilog_header, portable as portable_path, project_slug, work_dir,
};
pub use pdk::foundry_name;
pub use project_dirs::ProjectDirs;
pub use projects::{ProjectScope, ProjectStore, parse_project, read_project};
pub use regressions::{load_regressions, regression_dir, save_regression};
pub use reveal::reveal;
pub use snapshots::{load_report_snapshot, save_layout_snapshot, save_report_snapshot};
pub use supply::{is_metal_layer, sort_supply_pins};
pub use sweeps::{load_sweeps, save_sweep};
pub use templates::templates;
pub use viewer::{external_viewers, open_viewer};

#[cfg(test)]
mod fingerprint_tests;
#[cfg(test)]
mod snapshots_tests;
#[cfg(test)]
mod tests;

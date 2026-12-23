//! Files around the flows, for every front end (server, desktop app, CLI):
//!
//! - [`Workspace`]: the file manager, confined to the workspace directory.
//! - [`ProjectStore`]: opens, saves and creates `.ohw` projects, remembers recent ones, and
//!   imports files.
//! - [`load_runs`], [`append_run`]: the persistent run history of a project.
//! - [`load_sweeps`], [`save_sweep`]: the same for its parameter sweeps.
//! - [`stage_checkpoints`]: layouts left behind by the stages of a flow.
//! - [`clean_work_dir`]: deletes the results of a project.
//! - [`open_viewer`], [`reveal`]: start external viewers for results, and the file manager.

mod atomic;
mod checkpoints;
mod clean;
mod files;
mod history;
mod import;
mod paths;
mod projects;
mod recent;
mod reveal;
mod sweeps;
mod templates;
mod viewer;

pub use checkpoints::stage_checkpoints;
pub use clean::clean_work_dir;
pub use files::Workspace;
pub use history::{append_run, load_runs};
pub use paths::{
    is_plain_path, is_systemverilog, is_verilog, is_verilog_header, portable as portable_path,
    work_dir,
};
pub use projects::{ProjectScope, ProjectStore, parse_project, read_project};
pub use reveal::reveal;
pub use sweeps::{load_sweeps, save_sweep};
pub use templates::templates;
pub use viewer::open_viewer;

#[cfg(test)]
mod tests;

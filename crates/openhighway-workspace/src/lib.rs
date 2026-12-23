//! Files around the flows, for every front end (server, desktop app, CLI):
//!
//! - [`Workspace`]: the file manager, confined to the workspace directory.
//! - [`ProjectStore`]: opens, saves and creates `.ohw` projects, and remembers recent ones.
//! - [`load_runs`], [`append_run`]: the persistent run history of a project.
//! - [`load_sweeps`], [`save_sweep`]: the same for its parameter sweeps.
//! - [`stage_checkpoints`]: layouts left behind by the stages of a flow.
//! - [`open_viewer`]: starts external viewers for results.

mod atomic;
mod checkpoints;
mod files;
mod history;
mod paths;
mod projects;
mod recent;
mod sweeps;
mod templates;
mod viewer;

pub use checkpoints::stage_checkpoints;
pub use files::Workspace;
pub use history::{append_run, load_runs};
pub use paths::{
    is_plain_path, is_systemverilog, is_verilog, is_verilog_header, portable as portable_path,
    work_dir,
};
pub use projects::{ProjectScope, ProjectStore, parse_project, read_project};
pub use sweeps::{load_sweeps, save_sweep};
pub use templates::templates;
pub use viewer::open_viewer;

#[cfg(test)]
mod tests;

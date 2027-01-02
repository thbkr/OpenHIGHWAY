//! Asynchronous DAG executor.
//!
//! - [`ExecutableBackend`]: what a flow adapter implements on top of `FlowBackend` to be runnable.
//! - [`RunManager`]: starts, tracks and cancels runs; shared by the Axum server and the Tauri shell.
//! - [`EventStream`]: a per-client view of `AppEvent`s that stays consistent for late or slow clients.

mod analog;
mod artifacts;
mod ast;
mod auto_tune;
mod backend;
mod cosim;
mod deep_scan;
mod digital_macro;
mod doctor;
mod dynamic_power;
mod events;
mod failure;
mod install;
mod lec;
mod lint;
mod live_log;
mod lvs;
mod macro_files;
mod macro_obs;
mod macro_stubs;
mod manager;
mod monte_carlo;
mod netlist_age;
mod odb;
mod pareto;
mod pdk;
pub mod post_layout;
mod probe;
mod regression;
mod results;
mod resume;
mod rtl_sim;
mod run;
mod schematic;
mod scratch;
mod script;
mod script_file;
mod slurm;
pub mod spice;
mod svg;
mod sweep;
mod tapeout;
mod testbench_output;
mod trr;
mod watch;

pub use artifacts::ArtifactPattern;
pub use backend::{
    DeviceModels, ExecContext, ExecutableBackend, MacroSources, MacroViews, MonteCarloPlan,
    NodeOutcome, PowerDesign, RtlOptions, SpecLimits, ToolCheck, TopStraps, Trial, TrialOutcome,
};
pub use dynamic_power::{earlier_result_warning, incomplete_design};
pub use events::EventStream;
pub use failure::is_infrastructure_error;
pub use install::Install;
pub use macro_stubs::MacroModule;
pub use manager::{RunManager, default_workspace_root};
pub use odb::{FIND_OPENROAD, WRITE_DEF_TCL};
pub use openhighway_runtime::{remove_orphaned_containers, remove_own_containers};
pub use resume::Resume;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod v033_tests;
#[cfg(test)]
mod v040_tests;
#[cfg(test)]
mod v050_tests;

//! Asynchronous DAG executor.
//!
//! - [`ExecutableBackend`]: what a flow adapter implements on top of `FlowBackend` to be runnable.
//! - [`RunManager`]: starts, tracks and cancels runs; shared by the Axum server and the Tauri shell.
//! - [`EventStream`]: a per-client view of `AppEvent`s that stays consistent for late or slow clients.

mod analog;
mod ast;
mod auto_tune;
mod backend;
mod cosim;
mod deep_scan;
mod doctor;
mod events;
mod lec;
mod lint;
mod live_log;
mod lvs;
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
mod rtl_sim;
mod run;
mod schematic;
mod script;
mod script_file;
mod slurm;
pub mod spice;
mod svg;
mod sweep;
mod tapeout;
mod testbench_output;
mod trr;

pub use backend::{
    DeviceModels, ExecContext, ExecutableBackend, MonteCarloPlan, NodeOutcome, RtlOptions,
    SpecLimits, ToolCheck, Trial, TrialOutcome,
};
pub use events::EventStream;
pub use macro_stubs::MacroModule;
pub use manager::{RunManager, default_workspace_root};
pub use odb::WRITE_DEF_TCL;
pub use openhighway_runtime::remove_orphaned_containers;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod v033_tests;
#[cfg(test)]
mod v040_tests;
#[cfg(test)]
mod v050_tests;

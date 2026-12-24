//! Asynchronous DAG executor.
//!
//! - [`ExecutableBackend`]: what a flow adapter implements on top of `FlowBackend` to be runnable.
//! - [`RunManager`]: starts, tracks and cancels runs; shared by the Axum server and the Tauri shell.
//! - [`EventStream`]: a per-client view of `AppEvent`s that stays consistent for late or slow clients.

mod ast;
mod backend;
mod deep_scan;
mod doctor;
mod events;
mod lint;
mod live_log;
mod lvs;
mod manager;
mod odb;
mod pareto;
mod pdk;
mod rtl_sim;
mod run;
mod script;
mod sweep;

pub use backend::{ExecContext, ExecutableBackend, NodeOutcome, ToolCheck};
pub use events::EventStream;
pub use manager::{RunManager, default_workspace_root};
pub use odb::WRITE_DEF_TCL;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod v033_tests;
#[cfg(test)]
mod v040_tests;

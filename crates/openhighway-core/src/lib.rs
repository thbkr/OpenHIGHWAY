//! Core domain models, invariant traits, and IPC protocol contracts for OpenHIGHWAY.
//!
//! Architectural invariants enforced by this crate:
//! 1. Zero UI dependencies — GUI frameworks (Tauri/React, CLI, Axum server) depend on `core`, never the reverse.
//! 2. General DAG + Typed Artifact flow model — supports linear digital flows (ORFS, LibreLane),
//!    parallel analog PVT corner sweeps (ngspice), and mixed-signal hierarchical integration without rewrites.
//! 3. Backend-agnostic `FlowBackend` trait — tool-specific config generation, DAG planning, and metric parsing
//!    stay isolated inside backend adapter crates.

pub mod backend;
pub mod error;
pub mod flow;
pub mod metrics;
pub mod project;
pub mod protocol;
pub mod schema;
pub mod v03;
pub mod v032;
pub mod v033;
pub mod v034;
pub mod v035;
pub mod v040;
pub mod v041;
pub mod v050;
pub mod v051;
pub mod v060;
pub mod v070;
pub mod v080;
pub mod v090;
pub mod v092;
pub mod v110;
pub mod v120;
pub mod v130;
pub mod workspace;

pub use backend::*;
pub use error::*;
pub use flow::*;
pub use metrics::*;
pub use project::*;
pub use protocol::*;
pub use schema::*;
pub use v03::*;
pub use v032::*;
pub use v033::*;
pub use v034::*;
pub use v035::*;
pub use v040::*;
pub use v041::*;
pub use v050::*;
pub use v051::*;
pub use v060::*;
pub use v070::*;
pub use v080::*;
pub use v090::*;
pub use v092::*;
pub use v110::*;
pub use v120::*;
pub use v130::*;
pub use workspace::*;

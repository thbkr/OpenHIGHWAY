//! Looks at RTL sources without any tool, so that mistakes are found before a flow is started:
//!
//! - [`scan`]: sorts the files of a workspace into design and testbench, and finds the top module.
//! - [`import_filelist`]: reads the `.f` files that simulators and synthesis tools use.
//! - [`preflight`]: checks a project before its flow is run.
//!
//! This is no compiler. Code that it does not understand is skipped, and never an error.

mod classify;
mod expr;
mod filelist;
pub mod lexer;
mod preflight;
mod preprocess;
mod scan;
mod source;
mod top;

pub use filelist::import_filelist;
pub use preflight::preflight;
pub use scan::scan;

#[cfg(test)]
mod tests;

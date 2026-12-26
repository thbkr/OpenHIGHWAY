//! Looks at RTL sources without any tool, so that mistakes are found before a flow is started:
//!
//! - [`scan`]: sorts the files of a workspace into design and testbench, and finds the top module.
//! - [`import_filelist`]: reads the `.f` files that simulators and synthesis tools use.
//! - [`preflight`]: checks a project before its flow is run.
//! - [`generate_starter_sdc`]: writes constraints for all clocks of a project.
//! - [`create_project`]: creates a project from sources that it sorts itself.
//! - [`inspect_testbenches`]: finds testbenches, and the files needed to run them.
//! - [`gate_level_sources`]: finds what a testbench needs besides the netlist of its design.
//! - [`design_sources`]: finds the files that a module is made of.
//! - [`cdc_audit`]: finds signals that change their clock or reset domain without a synchronizer.
//! - [`audit_constraints`]: finds what the timing constraints of a project miss.
//! - [`module_ports`]: the ports of a module with their widths.
//! - [`output_widths`]: the outputs of a module that wires can be connected to.
//! - [`outline`]: ports, parameters and instances of a design, which hard macros are placed by.
//! - [`MacroRoom`]: how large the die has to be for the hard macros of a project.
//! - [`macro_pins::macro_stub`]: the empty module that stands for a hard macro.
//!
//! This is no compiler. Code that it does not understand is skipped, and never an error.

mod cdc;
mod changes;
mod classify;
mod code;
mod constraints;
mod create;
mod expr;
mod filelist;
mod inspect;
pub mod lexer;
mod macro_checks;
mod macro_origins;
pub mod macro_pins;
mod macro_room;
mod preflight;
mod preprocess;
mod scan;
mod sdc;
mod selection;
mod small_design;
mod source;
mod structure;
mod top;

pub use cdc::{ORFS_RTL_NETLIST, cdc_audit};
pub use changes::changed_since;
pub use constraints::{SetupChecks, audit_constraints};
pub use create::create_project;
pub use filelist::import_filelist;
pub use inspect::{inspect_testbenches, testbench_top};
pub use macro_checks::{
    MacroProblem, UsedMacros, has_own_connections, placement_problems, used_macros,
};
pub use macro_origins::place_origins;
pub use macro_room::MacroRoom;
pub use preflight::{is_simulated_circuit, padring_problem, preflight};
pub use scan::{scan, scan_files};
pub use sdc::{generate_starter_sdc, platform_time_unit_ns};
pub use selection::{defines_module, design_sources, gate_level_sources, packages_first};
pub use structure::{DesignInstances, Outline, outline};
pub use top::{clock_names, module_ports, output_widths};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod v033_tests;
#[cfg(test)]
mod v040_tests;
#[cfg(test)]
mod v051_tests;
#[cfg(test)]
mod v082_tests;
#[cfg(test)]
mod v083_tests;
#[cfg(test)]
mod v086_tests;
#[cfg(test)]
mod v087_tests;
#[cfg(test)]
mod v088_tests;

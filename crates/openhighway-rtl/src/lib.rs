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
//! - [`ChipPorts`]: the ports of a chip with a padring, and which way their signals go.
//! - [`output_widths`]: the outputs of a module that wires can be connected to.
//! - [`outline`]: ports, parameters and instances of a design, which hard macros are placed by.
//! - [`RtlIndex`]: finds the lines that instances and nets of a netlist come from.
//! - [`MacroRoom`]: how large the die has to be for the hard macros of a project.
//! - [`small_design_utilization`]: the core utilization for a design that is too small for a power grid.
//! - [`roles_in_design`]: what the pins of a hard macro are for, as far as its instances tell.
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
mod locate;
mod macro_channels;
mod macro_checks;
mod macro_origins;
pub mod macro_pins;
mod macro_roles;
mod macro_room;
mod padring;
mod preflight;
mod preprocess;
mod routing_layers;
mod scan;
mod sdc;
mod selection;
mod small_design;
mod source;
mod structure;
mod top;

pub use cdc::{ORFS_RTL_NETLIST, SynthesisInputs, cdc_audit, incomplete_reasons};
pub use changes::changed_since;
pub use constraints::{OwnLimit, OwnLimits, SetupChecks, audit_constraints};
pub use create::create_project;
pub use filelist::import_filelist;
pub use inspect::{inspect_testbenches, testbench_top};
pub use locate::{RtlIndex, RtlLocation};
pub use macro_channels::narrow_channel_problems;
pub use macro_checks::{
    BlockedStraps, MacroProblem, UsedMacros, blocked_strap_problems, blocked_straps,
    has_own_connections, is_pin_name, placement_problems, used_macros,
};
pub use macro_origins::place_origins;
pub use macro_roles::{instance_at, roles_in_design};
pub use macro_room::MacroRoom;
pub use padring::{CORE_INSTANCE, ChipPorts, PAD_INPUTS, PAD_OUTPUTS, PadPort};
pub use preflight::{
    is_simulated_circuit, padring_problem, preflight, refuse_filelists, unusable_constraints,
    unusable_sources,
};
pub use scan::{scan, scan_files};
pub use sdc::{generate_starter_sdc, platform_time_unit_ns};
pub use selection::{defines_module, design_sources, gate_level_sources, packages_first};
pub use small_design::{SmallDesign, small_design_utilization};
pub use structure::{DesignInstances, Outline, outline};
pub use top::{clock_names, module_parameters, module_ports, output_widths};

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
#[cfg(test)]
mod v091_tests;
#[cfg(test)]
mod v120_tests;

//! v0.4.1 shared contracts for automatic macro power-grid (PDN) connection generation.

use serde::{Deserialize, Serialize};

/// Power/ground pin mapping for a hard macro (SRAM, PLL, analog IP), used to generate
/// ORFS `pdn_macros.tcl` (`PDN_TCL`) and LibreLane `PDN_MACRO_CONNECTIONS` automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroPowerConfig {
    /// Macro power pin name in its LEF/Verilog (e.g. `"vccd1"`, `"VPWR"`, `"VDD"`).
    pub vdd_pin: String,
    /// Macro ground pin name in its LEF/Verilog (e.g. `"vssd1"`, `"VGND"`, `"VSS"`).
    pub gnd_pin: String,
    /// When `true` (default), backend auto-generates macro PDN hookups unless overridden in custom settings.
    #[serde(default = "default_true")]
    pub connect_pdn: bool,
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macro_power_config_defaults_connect_pdn_to_true() {
        let parsed: MacroPowerConfig =
            serde_json::from_str(r#"{"vdd_pin":"vccd1","gnd_pin":"vssd1"}"#).unwrap();
        assert!(parsed.connect_pdn);
        assert_eq!(parsed.vdd_pin, "vccd1");
        assert_eq!(parsed.gnd_pin, "vssd1");
    }
}

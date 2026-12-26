use chrono::Utc;
use openhighway_core::{
    BridgePinDirection, DesignDomain, ExecutionTargetConfig, MixedSignalBridgePin,
    MixedSignalCosimRequest, ProjectManifest,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

use super::Cosim;
use crate::RtlOptions;

/// A workspace that is removed at the end.
pub(super) struct Dir(pub(super) PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Dir {
    pub(super) fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let name = format!("openhighway-cosim-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self(root)
    }
}

#[test]
fn the_project_decides_about_ports() {
    let rtl = "module sar #(parameter W = 2) (input clk, output reg [1:0] dac, output [W-1:0] code\n\
               `ifdef DEBUG , output [`DEBUG-1:0] state\n`endif\n);\nendmodule\n";
    let files = [
        ("sar.v", rtl),
        ("tb.spice", "* t\nV1 clk 0 1\nR1 dac_0 0 1\n.end\n"),
    ];
    let dir = Dir::new("ports", &files);
    let request = MixedSignalCosimRequest {
        project: ProjectManifest {
            id: "p".into(),
            name: "Demo".into(),
            domain: DesignDomain::MixedSignal,
            pdk: "sky130A".into(),
            backend_id: "orfs".into(),
            top_module: "sar".into(),
            source_files: vec!["sar.v".into()],
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local { tool_root: None },
            config: BTreeMap::new(),
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        },
        digital_top: "sar".into(),
        digital_sources: vec![],
        analog_netlist: "tb.spice".into(),
        bridges: vec![MixedSignalBridgePin {
            name: "clk".into(),
            analog_node: "clk".into(),
            direction: BridgePinDirection::AnalogToDigital,
            bit_width: 1,
            vdd_v: None,
        }],
        vdd_v: 1.8,
        v_il_v: None,
        v_ih_v: None,
        t_rise_ns: None,
        t_fall_ns: None,
        tran_step_ns: 1.0,
        tran_stop_ns: 50.0,
        corner: None,
    };
    let widths = |defines: &[&str], parameters: &[(&str, &str)]| {
        let parameters = parameters.iter();
        let options = RtlOptions {
            defines: defines.iter().map(|define| define.to_string()).collect(),
            parameters: parameters
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            ..RtlOptions::default()
        };
        let cosim = Cosim::new(request.clone(), Some(options), None, dir.0.clone()).unwrap();
        let widths = cosim.widths.iter();
        let widths = widths.map(|(name, width)| format!("{name}={width}"));
        (widths.collect::<Vec<_>>().join(" "), cosim.ports.len())
    };
    assert_eq!(widths(&[], &[]), ("code=2 dac=2".into(), 3));
    let set = widths(&["DEBUG=5", "FAST"], &[("W", "4")]);
    assert_eq!(set, ("code=4 dac=2 state=5".into(), 4));
}

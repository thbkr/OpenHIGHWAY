use openhighway_core::{
    CoreError, DiagnosticSeverity, PadPlacement, PadRole, PadringGenerateRequest,
    PadringGenerateResponse, PadringPlan, PinEdge,
};
use openhighway_rtl::{ChipPorts, module_ports};
use openhighway_workspace::Workspace;
use serde_json::{Value, json};
use std::path::PathBuf;

use super::{Chip, generate_padring};

const CORE: &str = "module core #(parameter N = 4) (
  input wire clk, input wire [N-1:0] sel, output wire [1:0] count,
  input wire [1:0] gpio_in, output wire [1:0] gpio_out, output wire [1:0] gpio_oe,
  input wire scl_i, output wire scl_o, output wire scl_oen,
  inout wire bias, inout wire bidir, output wire unused);
endmodule
";

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("openhighway-padring-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("rtl")).unwrap();
        std::fs::write(root.join("rtl/core.v"), CORE).unwrap();
        Self(root)
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn generate(&self, request: &PadringGenerateRequest) -> PadringGenerateResponse {
        generate_padring(&Workspace::open(&self.0).unwrap(), request).unwrap()
    }

    fn fails(&self, request: &PadringGenerateRequest) -> CoreError {
        generate_padring(&Workspace::open(&self.0).unwrap(), request).unwrap_err()
    }
}

fn pad(name: &str, edge: PinEdge, role: PadRole, signal: Option<&str>) -> PadPlacement {
    PadPlacement {
        instance_name: name.into(),
        edge,
        order: 0,
        role,
        signal_name: signal.map(String::from),
        cell_name: None,
        bondpad: true,
    }
}

/// All supplies on the west edge.
fn supplies() -> Vec<PadPlacement> {
    use PadRole::{Avdd, Avss, VddCore, VddIo, VssCore, VssIo};
    let roles = [
        ("p_vdd", VddCore),
        ("p_vss", VssCore),
        ("p_vddio", VddIo),
        ("p_vssio", VssIo),
        ("p_avdd", Avdd),
        ("p_avss", Avss),
    ];
    let pads = roles.map(|(name, role)| pad(name, PinEdge::West, role, None));
    pads.to_vec()
}

fn request(pdk: &str, pads: Vec<PadPlacement>) -> PadringGenerateRequest {
    let project = json!({
        "id": "p", "name": "Demo", "domain": "digital", "pdk": pdk, "backend_id": "orfs",
        "top_module": "core", "source_files": ["rtl/core.v"], "target": {"kind": "local"},
        "config": {}, "macros": [],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    });
    PadringGenerateRequest {
        project: serde_json::from_value(project).unwrap(),
        padring: Some(PadringPlan {
            enabled: true,
            die_width_um: 2000.0,
            die_height_um: 2000.0,
            pad_ring_margin_um: 400.0,
            pad_pitch_um: None,
            corner_cell: None,
            pads,
        }),
        output_dir: Some("padring".into()),
        write_files: false,
    }
}

fn plan(request: &mut PadringGenerateRequest) -> &mut PadringPlan {
    request.padring.as_mut().unwrap()
}

/// Codes of the issues, those of errors with an exclamation mark.
fn codes(response: &PadringGenerateResponse) -> Vec<String> {
    let codes = response.issues.iter().map(|issue| match issue.severity {
        DiagnosticSeverity::Error => format!("{}!", issue.code),
        _ => issue.code.clone(),
    });
    codes.collect()
}

/// An instance in the wrapper without spaces.
fn instance(verilog: &str, name: &str) -> String {
    let start = verilog.find(&format!(" {name} (")).unwrap();
    let text = &verilog[start..];
    let text = &text[..text.find(");\n").unwrap()];
    let line = verilog[..start].rfind('\n').unwrap() + 1;
    let cell = verilog[line..start]
        .trim()
        .trim_start_matches("(* keep *) ");
    format!("{cell}{}", text.split_whitespace().collect::<String>())
}

#[test]
fn every_role_has_a_cell_in_each_pdk() {
    use PadRole::*;
    let dir = Dir::new("roles");
    let roles = [
        DigitalIn,
        DigitalOut,
        DigitalInout,
        AnalogIo,
        VddCore,
        VssCore,
        VddIo,
        VssIo,
        Avdd,
        Avss,
    ];
    let expected = [
        (
            "sky130hd",
            "sky130_ef_io__",
            [
                "gpiov2_pad_wrapped",
                "gpiov2_pad_wrapped",
                "gpiov2_pad_wrapped",
                "analog_pad",
                "vccd_lvc_clamped_pad",
                "vssd_lvc_clamped_pad",
                "vddio_hvc_clamped_pad",
                "vssio_hvc_clamped_pad",
                "vdda_hvc_clamped_pad",
                "vssa_hvc_clamped_pad",
            ],
            "corner_pad",
        ),
        (
            "gf180mcuD",
            "gf180mcu_fd_io__",
            [
                "in_c", "bi_t", "bi_t", "asig_5p0", "dvdd", "dvss", "dvdd", "dvss", "asig_5p0",
                "asig_5p0",
            ],
            "cor",
        ),
        (
            "ihp-sg13g2",
            "sg13g2_",
            [
                "IOPadIn",
                "IOPadOut16mA",
                "IOPadInOut16mA",
                "IOPadAnalog",
                "IOPadVdd",
                "IOPadVss",
                "IOPadIOVdd",
                "IOPadIOVss",
                "IOPadAnalog",
                "IOPadAnalog",
            ],
            "Corner",
        ),
        (
            "nangate45",
            "generic_io_",
            [
                "in", "out", "inout", "analog", "vdd", "vss", "vddio", "vssio", "analog", "analog",
            ],
            "corner",
        ),
    ];
    for (pdk, prefix, cells, corner) in expected {
        let pads = roles.iter().enumerate().map(|(i, role)| {
            let edge = [PinEdge::North, PinEdge::South, PinEdge::East][i % 3];
            pad(&format!("pad{i}"), edge, *role, None)
        });
        let response = dir.generate(&request(pdk, pads.collect()));
        assert!(response.valid, "{pdk}: {:?}", response.issues);
        assert_eq!(response.pad_count, 10);
        let verilog = &response.files["padring/core_chip.v"];
        let script = &response.files["padring/padring.tcl"];
        for (i, cell) in cells.iter().enumerate() {
            let line = format!("(* keep *) {prefix}{cell} pad{i} (");
            assert!(verilog.contains(&line), "{pdk}: no {line}");
            let line = format!(" -master {prefix}{cell} pad{i}\n");
            assert!(script.contains(&line), "{pdk}: no {line}");
        }
        assert_eq!(
            verilog
                .matches(&format!("{prefix}{corner} IO_CORNER_"))
                .count(),
            4
        );
        assert!(script.contains(&format!("\nplace_corners {prefix}{corner}\n")));
        let map: Value =
            serde_json::from_str(&response.files["padring/padring_pin_map.json"]).unwrap();
        assert_eq!(map["pads"].as_array().unwrap().len(), 10);
    }
}

#[test]
fn pads_are_connected_to_the_ports_of_the_core() {
    let dir = Dir::new("ports");
    let mut pads = supplies();
    pads.extend([
        pad("p_clk", PinEdge::North, PadRole::DigitalIn, Some("clk")),
        pad("p_sel2", PinEdge::North, PadRole::DigitalIn, Some("sel[2]")),
        pad(
            "p_count0",
            PinEdge::East,
            PadRole::DigitalOut,
            Some("count[0]"),
        ),
        pad(
            "p_count1",
            PinEdge::East,
            PadRole::DigitalOut,
            Some("count[1]"),
        ),
        pad(
            "p_gpio1",
            PinEdge::East,
            PadRole::DigitalInout,
            Some("gpio[1]"),
        ),
        pad("p_scl", PinEdge::South, PadRole::DigitalInout, Some("scl")),
        pad("p_bias", PinEdge::South, PadRole::AnalogIo, Some("bias")),
    ]);
    let response = dir.generate(&request("ihp-sg13g2", pads.clone()));
    assert!(response.valid, "{:?}", response.issues);
    let verilog = &response.files["padring/core_chip.v"];
    assert_eq!(
        instance(verilog, "u_core"),
        "coreu_core(.clk(clk),.sel({1'b0,sel[2],1'b0,1'b0}),.count(count),\
         .gpio_in({gpio_in[1],1'b0}),.gpio_out(gpio_out),.gpio_oe(gpio_oe),\
         .scl_i(scl_i),.scl_o(scl_o),.scl_oen(scl_oen),.bias(bias),.bidir(),.unused()"
    );
    let rails = "`ifdefUSE_POWER_PINS,.vdd(VDD),.vss(VSS),.iovdd(IOVDD),.iovss(IOVSS)`endif";
    for (name, expected) in [
        ("p_clk", "sg13g2_IOPadInp_clk(.pad(clk_PAD),.p2c(clk)"),
        (
            "p_sel2",
            "sg13g2_IOPadInp_sel2(.pad(sel_PAD[2]),.p2c(sel[2])",
        ),
        (
            "p_count1",
            "sg13g2_IOPadOut16mAp_count1(.pad(count_PAD[1]),.c2p(count[1])",
        ),
        (
            "p_gpio1",
            "sg13g2_IOPadInOut16mAp_gpio1(.pad(gpio_PAD[1]),.c2p(gpio_out[1]),.p2c(gpio_in[1]),.c2p_en(gpio_oe[1])",
        ),
        (
            "p_scl",
            "sg13g2_IOPadInOut16mAp_scl(.pad(scl_PAD),.c2p(scl_o),.p2c(scl_i),.c2p_en(~scl_oen)",
        ),
        (
            "p_bias",
            "sg13g2_IOPadAnalogp_bias(.pad(bias_PAD),.padres(bias)",
        ),
    ] {
        assert_eq!(instance(verilog, name), format!("{expected}{rails}"));
    }
    assert_eq!(
        instance(verilog, "p_vddio"),
        "sg13g2_IOPadIOVddp_vddio(`ifdefUSE_POWER_PINS.vdd(VDD),.vss(VSS),.iovdd(IOVDD),.iovss(IOVSS)`endif"
    );
    assert!(verilog.contains("    inout wire [1:0] count_PAD,\n"));
    assert!(
        verilog.contains("    inout wire [2:2] sel_PAD\n")
            || verilog.contains("    inout wire [2:2] sel_PAD,\n")
    );
    let open: Vec<&str> = response
        .issues
        .iter()
        .map(|issue| issue.message.as_str())
        .collect();
    assert_eq!(
        open,
        [
            "Inputs of 'core' without a pad for all bits are always 0 there: sel, gpio_in",
            "Outputs of 'core' without a pad for all bits: gpio_out, gpio_oe, bidir, unused",
        ]
    );

    // The pads of gf180 have no protection of the second kind, and the enable is active high.
    let response = dir.generate(&request("gf180mcuD", pads.clone()));
    let verilog = &response.files["padring/core_chip.v"];
    assert!(instance(verilog, "u_core").contains(".bias(bias_PAD)"));
    assert!(instance(verilog, "p_scl").contains(".OE(~scl_oen),.IE(1'b1)"));
    assert!(instance(verilog, "p_count0").contains(".A(count[0]),.OE(1'b1),.IE(1'b0)"));
    // That of sky130 is active low, and levels of the I/O supply are taken from the pad.
    let response = dir.generate(&request("sky130A", pads));
    let verilog = &response.files["padring/core_chip.v"];
    let scl = instance(verilog, "p_scl");
    assert!(
        scl.contains(".OE_N(scl_oen)") && scl.contains(".DM(3'b110)"),
        "{scl}"
    );
    assert!(scl.contains(".HLD_H_N(p_scl_one)") && scl.contains(".TIE_HI_ESD(p_scl_one)"));
    assert!(instance(verilog, "p_gpio1").contains(".OE_N(~gpio_oe[1])"));
    let clk = instance(verilog, "p_clk");
    assert!(
        clk.contains(".OE_N(1'b1)") && clk.contains(".DM(3'b001)"),
        "{clk}"
    );
}

#[test]
fn signals_have_to_fit_to_the_core() {
    let dir = Dir::new("signals");
    let check = |role, signal, expected: &[&str]| {
        let mut pads = supplies();
        pads.push(pad("p", PinEdge::North, role, signal));
        let codes = codes(&dir.generate(&request("ihp-sg13g2", pads)));
        let codes = codes.iter().map(String::as_str);
        let codes: Vec<&str> = codes
            .filter(|code| !code.starts_with("unconnected_"))
            .collect();
        assert_eq!(codes, expected, "{role:?} {signal:?}");
    };
    use PadRole::{AnalogIo, DigitalIn, DigitalInout, DigitalOut};
    check(DigitalIn, Some("clk"), &[]);
    check(DigitalIn, None, &["missing_pad_signal"]);
    check(DigitalIn, Some("clock"), &["unknown_core_port"]);
    check(DigitalIn, Some("sel"), &["pad_width_mismatch!"]);
    check(DigitalIn, Some("sel[4]"), &["pad_width_mismatch!"]);
    check(DigitalIn, Some("count[0]"), &["pad_direction_mismatch!"]);
    check(DigitalOut, Some("clk"), &["pad_direction_mismatch!"]);
    check(DigitalOut, Some("sel[0"), &["invalid_pad_signal!"]);
    check(DigitalOut, Some("x; reg y"), &["invalid_pad_signal!"]);
    check(DigitalInout, Some("bidir"), &["inout_core_port"]);
    check(DigitalInout, Some("other"), &["unknown_core_port"]);
    check(DigitalInout, Some("clk"), &[]);
    check(AnalogIo, Some("clk"), &[]);

    // Without the RTL, the ports are guessed.
    let mut request = request("ihp-sg13g2", supplies());
    request.project.source_files.clear();
    plan(&mut request).pads.extend([
        pad("p_a", PinEdge::North, DigitalIn, Some("a[1]")),
        pad("p_io", PinEdge::North, DigitalInout, Some("io")),
    ]);
    let response = dir.generate(&request);
    assert_eq!(codes(&response), ["unknown_core_ports"]);
    let core = instance(&response.files["padring/core_chip.v"], "u_core");
    assert_eq!(
        core,
        "coreu_core(.a(a),.io_in(io_in),.io_out(io_out),.io_oe(io_oe),\
         .AVDD(AVDD),.AVSS(AVSS)"
    );
}

#[test]
fn problems_of_a_plan_are_reported() {
    let dir = Dir::new("problems");
    let check = |change: &dyn Fn(&mut PadringPlan), expected: &[&str]| {
        let mut request = request("ihp-sg13g2", supplies());
        change(plan(&mut request));
        request.write_files = true;
        let response = dir.generate(&request);
        let codes = codes(&response);
        let codes = codes.iter().map(String::as_str);
        let codes: Vec<&str> = codes
            .filter(|code| !code.starts_with("unconnected_"))
            .collect();
        assert_eq!(codes, expected);
        let has_errors = expected.iter().any(|code| code.ends_with('!'));
        assert_eq!(response.valid, !has_errors);
        // A plan with errors is not written.
        assert_eq!(dir.0.join("padring").exists(), !has_errors, "{expected:?}");
        let _ = std::fs::remove_dir_all(dir.0.join("padring"));
    };
    check(&|_| {}, &[]);
    check(&|p| p.die_width_um = 0.0, &["invalid_die_size!"]);
    check(&|p| p.die_height_um = f64::NAN, &["invalid_die_size!"]);
    check(
        &|p| p.pad_ring_margin_um = -1.0,
        &["invalid_pad_ring_margin!"],
    );
    check(&|p| p.pad_ring_margin_um = 1000.0, &["empty_core_area!"]);
    check(&|p| p.pad_pitch_um = Some(0.0), &["invalid_pad_pitch!"]);
    check(
        &|p| p.pad_ring_margin_um = 200.0,
        &["pad_ring_margin_too_small"],
    );
    check(&|p| p.pad_pitch_um = Some(70.0), &["pad_pitch_too_small"]);
    check(
        &|p| p.die_width_um = 2000.5,
        &["padring_off_grid", "padring_off_grid"],
    );
    // Six pads of 80 µm need 5 pitches and one width, and there are 1360 µm.
    check(&|p| p.pad_pitch_um = Some(256.0), &[]);
    check(
        &|p| p.pad_pitch_um = Some(256.1),
        &["padring_edge_overflow!"],
    );
    check(&|p| p.die_height_um = 1119.0, &["padring_edge_overflow!"]);
    check(
        &|p| p.pads[1].instance_name = "p_vdd".into(),
        &["duplicate_pad_instance!"],
    );
    check(
        &|p| p.pads[1].instance_name = "u_core".into(),
        &["duplicate_pad_instance!"],
    );
    check(
        &|p| p.pads[1].instance_name = "p vss".into(),
        &["invalid_pad_instance!"],
    );
    check(
        &|p| {
            for name in ["a", "b"] {
                let clk = pad(name, PinEdge::North, PadRole::DigitalIn, Some("clk"));
                p.pads.push(clk);
            }
        },
        &["duplicate_pad_signal!"],
    );
    // Supplies have several pads, but no signal can have the same name.
    check(
        &|p| {
            p.pads[0].signal_name = Some("VDDC".into());
            let mut second = p.pads[0].clone();
            second.instance_name = "p_vdd2".into();
            p.pads.push(second);
        },
        &[],
    );
    check(
        &|p| {
            p.pads[0].signal_name = Some("clk".into());
            let clk = pad("p_clk", PinEdge::North, PadRole::DigitalIn, Some("clk"));
            p.pads.push(clk);
        },
        &["duplicate_pad_signal!"],
    );
    check(
        &|p| p.pads.retain(|p| p.role != PadRole::VssIo),
        &["missing_power_pad"],
    );
    check(&|p| p.pads.clear(), &["missing_power_pad"; 4]);
    check(
        &|p| p.pads[0].cell_name = Some("my_pad".into()),
        &["unknown_pad_cell"],
    );
    check(
        &|p| p.pads[0].cell_name = Some("sg13g2_IOPadIn".into()),
        &["pad_cell_mismatch!"],
    );
    check(
        &|p| p.pads[0].cell_name = Some("a b".into()),
        &["invalid_pad_cell!"],
    );
    check(
        &|p| p.corner_cell = Some("a;b".into()),
        &["invalid_pad_cell!"],
    );
    check(
        &|p| p.pads.push(pad("c", PinEdge::North, PadRole::Corner, None)),
        &["corner_pad_ignored"],
    );
}

/// Where the pads of an edge begin, in the order of the script.
fn places(response: &PadringGenerateResponse, row: &str) -> Vec<(String, f64)> {
    let script = &response.files["padring/padring.tcl"];
    let lines = script.lines().filter_map(|line| {
        let line = line.strip_prefix(&format!("place_pad -row {row} -location "))?;
        let words: Vec<&str> = line.split(' ').collect();
        Some((words[3].to_string(), words[0].parse().unwrap()))
    });
    lines.collect()
}

#[test]
fn pads_are_spread_along_their_edge() {
    let dir = Dir::new("places");
    let mut request = request("ihp-sg13g2", vec![]);
    for (name, order) in [("c", 7), ("a", 1), ("space", 2), ("b", 2)] {
        let role = match name {
            "space" => PadRole::Spacer,
            _ => PadRole::DigitalIn,
        };
        let mut pad = pad(name, PinEdge::North, role, None);
        pad.order = order;
        plan(&mut request).pads.push(pad);
    }
    // 1360 µm between the corners, so 208 µm between four places of 80 µm.
    let response = dir.generate(&request);
    let expected = |places: &[(&str, f64)]| -> Vec<(String, f64)> {
        places
            .iter()
            .map(|(name, at)| (name.to_string(), *at))
            .collect()
    };
    assert_eq!(
        places(&response, "IO_NORTH"),
        expected(&[("a", 528.0), ("b", 1104.0), ("c", 1392.0)])
    );
    assert_eq!(response.pad_count, 3);
    // From center to center, and in the middle of the edge.
    plan(&mut request).pad_pitch_um = Some(100.0);
    let response = dir.generate(&request);
    assert_eq!(
        places(&response, "IO_NORTH"),
        expected(&[("a", 810.0), ("b", 1010.0), ("c", 1110.0)])
    );
    let map: Value = serde_json::from_str(&response.files["padring/padring_pin_map.json"]).unwrap();
    // Counterclockwise, so from the right on this edge.
    let c = &map["pads"][0];
    assert_eq!(
        (&c["pin"], &c["instance"], &c["position"]),
        (&json!(1), &json!("c"), &json!(3))
    );
    assert_eq!(
        c["outline"],
        json!({"x": 1110.0, "y": 1680.0, "width": 80.0, "height": 180.0})
    );
    // The bond pads of this PDK are outside of the cells.
    assert_eq!(c["bondpad"]["center"], json!([1150.0, 1895.0]));
}

#[test]
fn missing_bond_pads_are_reported() {
    let dir = Dir::new("bondpad");
    let mut request = request("ihp-sg13g2", supplies());
    let code = "missing_bondpad_cell".to_string();
    // The platform of ORFS has them.
    assert!(!codes(&dir.generate(&request)).contains(&code));
    request.project.backend_id = "librelane".into();
    let response = dir.generate(&request);
    assert!(response.valid);
    let issue = response.issues.iter().find(|issue| issue.code == code);
    let message = &issue.unwrap().message;
    assert!(
        message.contains("do not have the cell 'bondpad_70x70'"),
        "{message}"
    );
    // In the I/O cells of other PDKs.
    request.project.pdk = "sky130A".into();
    assert!(!codes(&dir.generate(&request)).contains(&code));
    request.project.pdk = "ihp-sg13g2".into();
    let mut without = request.clone();
    let pads = plan(&mut without).pads.iter_mut();
    pads.for_each(|pad| pad.bondpad = false);
    assert!(!codes(&dir.generate(&without)).contains(&code));
    let cell =
        json!({ "name": "bondpad_70x70", "lef_path": "ip/pad.lef", "gds_path": "ip/pad.gds" });
    request.project.macros = vec![serde_json::from_value(cell).unwrap()];
    assert!(!codes(&dir.generate(&request)).contains(&code));
}

#[test]
fn rails_of_sky130_are_connected_where_there_is_space() {
    let dir = Dir::new("bridges");
    let mut pads = supplies();
    let mut request = request("sky130A", pads.clone());
    let response = dir.generate(&request);
    let script = &response.files["padring/padring.tcl"];
    let cell = "sky130_ef_io__connect_vcchib_vccd_and_vswitch_vddio_slice_20um";
    assert!(script.contains(&format!(
        "-location 200 -master {cell} ring_connect_vcchib_vswitch\n"
    )));
    assert!(!script.contains("ring_connect_vdda_vssa"));
    assert!(script.contains("add_global_connection -net VDDA -pin_pattern {^VDDA_PAD$} -power\n"));

    // Without analog supplies, their rails belong to the I/O cells.
    pads.truncate(4);
    plan(&mut request).pads = pads.clone();
    let response = dir.generate(&request);
    assert!(!codes(&response).contains(&"missing_power_pad".to_string()));
    let verilog = &response.files["padring/core_chip.v"];
    assert_eq!(
        instance(verilog, "ring_connect_vdda_vssa"),
        "sky130_ef_io__connect_vdda_vddio_and_vssa_vssio_slice_20umring_connect_vdda_vssa(\
         `ifdefUSE_POWER_PINS.VDDIO(VDDIO),.VSSIO(VSSIO),.VDDA(VDDIO),.VSSA(VSSIO)`endif"
    );
    assert!(!verilog.contains("inout wire VDDA"));
    let script = &response.files["padring/padring.tcl"];
    assert!(script.contains("add_global_connection -net VDDIO -pin_pattern {^VDDA$} -power\n"));

    // Four pads fill 300 µm of every edge.
    for edge in [PinEdge::North, PinEdge::South, PinEdge::East] {
        for i in 0..4 {
            let name = format!("{edge:?}{i}");
            pads.push(pad(&name, edge, PadRole::VssIo, None));
        }
    }
    let plan = plan(&mut request);
    (plan.die_width_um, plan.die_height_um) = (710.0, 718.0);
    plan.pad_ring_margin_um = 220.0;
    plan.pads = pads;
    let codes = codes(&dir.generate(&request));
    let missing = codes
        .iter()
        .filter(|code| *code == "missing_ring_connection");
    assert_eq!(missing.count(), 2, "{codes:?}");
}

#[test]
fn pads_can_share_a_rail() {
    let dir = Dir::new("shared");
    let mut request = request("gf180mcuC", supplies());
    let pads = &mut plan(&mut request).pads;
    pads[0].signal_name = Some("VDDC".into());
    pads[2].signal_name = Some("DVDD".into());
    let response = dir.generate(&request);
    let shared = response
        .issues
        .iter()
        .find(|i| i.code == "shared_supply_rail");
    assert_eq!(
        shared.unwrap().message,
        "DVDD is the same supply as VDDC: the cells of gf180mcu_fd_io have one rail for both"
    );
    let verilog = &response.files["padring/core_chip.v"];
    assert_eq!(
        instance(verilog, "p_vddio"),
        "gf180mcu_fd_io__dvddp_vddio(`ifdefUSE_POWER_PINS.DVDD(VDDC),.DVSS(VSS),.VSS(VSS)`endif"
    );
    // There is no analog supply in the ring, so it is a signal.
    assert_eq!(
        instance(verilog, "p_avdd").split('`').next().unwrap(),
        "gf180mcu_fd_io__asig_5p0p_avdd(.ASIG5V(AVDD_PAD)"
    );
}

#[test]
fn files_are_written_into_the_workspace() {
    let dir = Dir::new("files");
    let mut request = request("ihp-sg13g2", supplies());
    let preview = dir.generate(&request);
    assert!(!dir.0.join("padring").exists());
    assert_eq!(preview.wrapper_verilog_path, "padring/core_chip.v");
    assert_eq!(preview.padring_tcl_path, "padring/padring.tcl");
    assert_eq!(preview.pin_map_path, "padring/padring_pin_map.json");
    assert_eq!(preview.files.len(), 3);
    assert_eq!(preview.core_bounds_um, [400.0, 400.0, 1600.0, 1600.0]);

    // That of the project is used if there is no other one.
    let plan = request.padring.take();
    assert!(matches!(dir.fails(&request), CoreError::Config(_)));
    request.project.floorplan = Some(openhighway_core::FloorplanPlan {
        padring: plan,
        ..Default::default()
    });
    request.write_files = true;
    request.output_dir = Some("chip/ring/".into());
    let written = dir.generate(&request);
    for (path, content) in &written.files {
        assert!(path.starts_with("chip/ring/"), "{path}");
        assert_eq!(dir.read(path), *content);
    }

    // Own files are replaced, and those of somebody else are kept.
    let wrapper = dir.0.join("chip/ring/core_chip.v");
    std::fs::write(
        &wrapper,
        "// Generated by OpenHIGHWAY. An earlier version\n",
    )
    .unwrap();
    dir.generate(&request);
    assert!(!dir.0.join("chip/ring/core_chip.v.bak").exists());
    std::fs::write(&wrapper, "module mine;\nendmodule\n").unwrap();
    dir.generate(&request);
    assert_eq!(
        dir.read("chip/ring/core_chip.v.bak"),
        "module mine;\nendmodule\n"
    );
    assert!(
        dir.read("chip/ring/core_chip.v")
            .contains("module core_chip")
    );

    // Two projects with the same chip.
    request.output_dir = None;
    let id = request.project.id.clone();
    let mut other = request.clone();
    other.project.id = "other".into();
    let default = format!(".openhighway-work/{id}/padring/core_chip.v");
    assert_eq!(dir.generate(&request).wrapper_verilog_path, default);
    let default = ".openhighway-work/other/padring/core_chip.v";
    assert_eq!(dir.generate(&other).wrapper_verilog_path, default);
    let workspace = Workspace::open(&dir.0).unwrap();
    let project = serde_json::to_string(&request.project).unwrap();
    workspace.write("one/chip.json", &project, true).unwrap();
    let default = "one/padring/core_chip.v";
    assert_eq!(dir.generate(&request).wrapper_verilog_path, default);

    for path in ["../elsewhere", "/etc", "a b"] {
        request.output_dir = Some(path.into());
        generate_padring(&Workspace::open(&dir.0).unwrap(), &request).unwrap_err();
    }
    request.output_dir = Some(".".into());
    assert_eq!(dir.generate(&request).padring_tcl_path, "padring.tcl");
    request.project.top_module = "core; rm".into();
    assert!(matches!(dir.fails(&request), CoreError::Config(_)));
}

#[test]
fn a_flow_gets_the_chip_around_the_design() {
    use PadRole::{DigitalIn, DigitalOut};
    let mut pads = supplies();
    pads.push(pad("p_clk", PinEdge::North, DigitalIn, Some("clk")));
    pads.push(pad("p_count", PinEdge::East, DigitalOut, Some("count[0]")));
    let made = request("ihp-sg13g2", pads);
    let mut project = made.project.clone();
    let sources = [("rtl/core.v".to_string(), CORE.to_string())];
    let parameters = [("N".to_string(), "6".to_string())];
    let chip = |project: &_| Chip::of(project, &sources, &parameters);
    assert_eq!(chip(&project).unwrap(), None);
    project.floorplan = Some(Default::default());
    project.floorplan.as_mut().unwrap().padring = made.padring.clone();
    let found = chip(&project).unwrap().unwrap();
    assert_eq!(found.top_module, "core_chip");
    assert_eq!(found.die_um, [0.0, 0.0, 2000.0, 2000.0]);
    assert_eq!(found.core_um, [400.0, 400.0, 1600.0, 1600.0]);
    assert!(found.ring_um > 100.0 && found.ring_um < 400.0, "{found:?}");
    assert_eq!(found.port_of("clk"), Some("clk_PAD"));
    assert_eq!(found.port_of("sel"), None);
    // The design is an instance of the chip with its parameters.
    let core = format!("core #(.N(6)) {} (", Chip::CORE);
    let wrapper: Vec<&str> = found.wrapper.split_whitespace().collect();
    assert!(wrapper.join(" ").contains(&core), "{}", found.wrapper);
    assert!(found.script.contains("p_clk"));

    let plan = |project: &mut openhighway_core::ProjectManifest, edit: fn(&mut PadringPlan)| {
        edit(
            project
                .floorplan
                .as_mut()
                .unwrap()
                .padring
                .as_mut()
                .unwrap(),
        );
    };
    // Nothing can be built with an error in the plan.
    let mut wrong = project.clone();
    plan(&mut wrong, |plan| plan.die_width_um = 500.0);
    let error = chip(&wrong).unwrap_err();
    assert!(matches!(error, CoreError::Config(_)), "{error}");
    assert!(
        error.to_string().contains("the padring cannot be built"),
        "{error}"
    );
    plan(&mut wrong, |plan| plan.enabled = false);
    assert_eq!(chip(&wrong).unwrap(), None);
}

/// The checks of the whole chip know its ports without a wrapper, so they have to give them the same names.
#[test]
fn the_ports_of_the_chip_are_those_of_the_wrapper() {
    use PadRole::{AnalogIo, DigitalIn, DigitalInout, DigitalOut};
    for pdk in ["sky130A", "gf180mcuD", "ihp-sg13g2", "other"] {
        let mut pads = supplies();
        for (instance, edge, role, signal) in [
            ("p_clk", PinEdge::North, DigitalIn, Some("clk")),
            ("p_count0", PinEdge::East, DigitalOut, Some("count[0]")),
            ("p_count1", PinEdge::East, DigitalOut, Some("count[1]")),
            ("io_PAD", PinEdge::West, DigitalInout, Some("io")),
            ("p_bias", PinEdge::South, AnalogIo, None),
        ] {
            pads.push(pad(instance, edge, role, signal));
        }
        let made = request(pdk, pads);
        let mut project = made.project.clone();
        project.backend_id = "orfs".into();
        project.floorplan = Some(Default::default());
        project.floorplan.as_mut().unwrap().padring = made.padring.clone();
        let sources = [("rtl/core.v".to_string(), CORE.to_string())];
        let wrapper = Chip::of(&project, &sources, &[]).unwrap().unwrap();
        let chip = ChipPorts::of(&project, &module_ports(&sources, "core")).unwrap();
        assert_eq!(chip.module, wrapper.top_module);
        let text = [("chip.v".to_string(), wrapper.wrapper.clone())];
        let declared = module_ports(&text, &wrapper.top_module);
        let declared = declared.into_iter().map(|port| (port.name, port.width));
        // Without the supplies, some of which are analog signals in libraries that have no rail for them.
        let is_signal = |name: &str| name.contains("_PAD") && !name.starts_with("AV");
        let mut declared: Vec<(String, u32)> =
            declared.filter(|(name, _)| is_signal(name)).collect();
        let known = chip.declared().into_iter();
        let mut known: Vec<(String, u32)> = known.map(|port| (port.name, port.width)).collect();
        declared.sort();
        known.sort();
        assert_eq!(known, declared, "{pdk}");
        assert_eq!(chip.port_of("io").as_deref(), Some("io_PAD_1"));
        for signal in ["clk", "count[1]", "io"] {
            assert_eq!(chip.port_of(signal).as_deref(), wrapper.port_of(signal));
        }
    }
}

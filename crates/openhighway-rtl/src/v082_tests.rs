use openhighway_core::{
    DiagnosticSeverity, PreflightIssue, PreflightRequest, ProjectManifest, QuickFixAction,
    RtlScanReport,
};
use openhighway_workspace::Workspace;
use serde_json::json;

use crate::lexer::without_comments;
use crate::{DesignInstances, outline, padring_problem, preflight, scan_files};

fn scan(code: &str) -> RtlScanReport {
    scan_files(&[("top.sv".into(), code.into())], Some("top"))
}

fn instances(code: &str, macros: &[&str]) -> DesignInstances {
    let files = [("top.sv".into(), code.into())];
    let found = outline(&files, "top", macros, &[]);
    found.unwrap().instances
}

fn names(found: &DesignInstances) -> Vec<(&str, &str)> {
    let found = found.instances.iter();
    found
        .map(|i| (i.instance_name.as_str(), i.module_name.as_str()))
        .collect()
}

#[test]
fn reports_have_ports_and_instances_of_the_top_module() {
    let report = scan(
        "module top #(parameter W = 8) (input logic clk, input logic [W-1:0] d, output [3:0][1:0] q, inout vin);
           core u_core (.clk, .d(d));
           sram_32x8 #(.INIT(0)) u_ram (.clk0(clk));
           sky130_fd_sc_hd__inv_1 u_inv (.A(d[0]));
         endmodule
         module core (input clk, input [7:0] d);
           sram_32x8 u_ram (.clk0(clk)); stage u_stage (.clk); sky130_fd_sc_hd__buf_1 u_buf ();
         endmodule
         module stage (input clk); reg q; always @(posedge clk) q <= !q; endmodule",
    );
    let ports = report.top_ports.iter();
    let ports: Vec<(&str, &str, u32)> = ports
        .map(|p| (p.name.as_str(), p.direction.as_str(), p.width))
        .collect();
    assert_eq!(
        ports,
        [
            ("clk", "input", 1),
            ("d", "input", 8),
            ("q", "output", 8),
            ("vin", "inout", 1)
        ]
    );
    let instances = report.macro_instances.iter();
    let instances: Vec<(&str, &str)> = instances
        .map(|i| (i.instance_name.as_str(), i.module_name.as_str()))
        .collect();
    // Black boxes first. What is below other modules does not matter unless it is one.
    assert_eq!(
        instances,
        [
            ("u_core.u_ram", "sram_32x8"),
            ("u_ram", "sram_32x8"),
            ("u_core", "core")
        ]
    );
}

#[test]
fn generated_instances_have_the_names_of_their_blocks() {
    let code = "module top (input clk);
          localparam N = 2;
          for (genvar i = 0; i < N; i = i + 1) begin : g_bank
            if (i == 1) begin : g_last ram u_ram (.clk); end
            else ram u_ram (.clk);
          end
          genvar j;
          generate for (j = 3; j >= 2; j--) begin : g_down bank #(.HAS_RAM(j == 2)) u_bank (.clk); end endgenerate
          ram u_array [1:0] (.clk);
        endmodule
        module bank #(parameter HAS_RAM = 0) (input clk);
          generate if (HAS_RAM) begin : g_ram ram u_ram (.clk); end endgenerate
        endmodule";
    let found = instances(code, &[]);
    assert_eq!(
        names(&found),
        [
            ("g_bank[0].genblk1.u_ram", "ram"),
            ("g_bank[1].g_last.u_ram", "ram"),
            ("g_down[2].u_bank.g_ram.u_ram", "ram"),
            ("u_array[0]", "ram"),
            ("u_array[1]", "ram"),
            ("g_down[3].u_bank", "bank"),
            ("g_down[2].u_bank", "bank"),
        ]
    );
    // Because of the block without a name.
    assert!(!found.is_complete);
    assert!(found.find("g_down[2]/u_bank/g_ram/u_ram").is_some());
    assert!(!found.lacks("genblk1.g_bank[0].u_ram"));
    assert!(found.lacks("u_sram"));
    assert!(instances(&code.replace("else ram", "else if (0) ram"), &[]).is_complete);
}

#[test]
fn models_and_stubs_of_macros_are_black_boxes() {
    let code = "module top (input clk); core u_core (.clk); endmodule
        module core (input clk); ram u_ram (.clk); model u_model (.clk); endmodule
        (* blackbox *) module ram (input clk); endmodule
        module model (input clk); reg q; always @(posedge clk) q <= 1; endmodule";
    let found = instances(code, &[]);
    assert_eq!(names(&found), [("u_core.u_ram", "ram"), ("u_core", "core")]);
    assert!(found.is_complete && found.lacks("u_ram"));
    let found = instances(code, &["model"]);
    assert_eq!(names(&found)[1], ("u_core.u_model", "model"));
    // Whatever a macro stands for is not known.
    let code = "module top (input clk); `RAM(u_ram, clk) ram u_other (.clk); endmodule";
    let found = instances(code, &[]);
    assert_eq!(names(&found), [("u_other", "ram")]);
    assert!(!found.lacks("u_ram") && found.lacks("u_core"));
    assert!(outline(&[], "top", &[], &[]).is_none());
}

#[test]
fn sampled_inputs_are_no_clocks() {
    let clocks = |code: &str| {
        let ports = "input clk, input sck, input spi_clk, input [1:0] d, output reg q";
        scan(&format!("module top ({ports}); {code}")).detected_clocks
    };
    let register = "always @(posedge clk) q <= d[0];";
    // As in many SPI slaves: directly, through logic, and in a module below.
    for sampled in [
        "reg [1:0] s; always @(posedge clk) s <= {s[0], sck}; endmodule",
        "reg s, next; always @(*) begin next = sck; end always @(posedge clk) s <= next; endmodule",
        "reg s; wire x = ~sck; always_ff @(posedge clk) if (x) s <= 1; endmodule",
        "sync u_sync (.c(clk), .d(sck)); endmodule
         module sync (input c, d); reg q; always @(posedge c) q <= d; endmodule",
        "sync u_sync (clk, sck); endmodule
         module sync (input c, d); reg q; always @(posedge c) q <= d; endmodule",
    ] {
        assert_eq!(clocks(&format!("{register}{sampled}")), ["clk", "spi_clk"]);
    }
    // Other uses, or none at all, do not rule it out.
    for clock in [
        "reg s; always @(posedge sck) s <= d[1]; endmodule",
        "reg s, t; always @(posedge clk) t <= sck; wire c = sck & d[0]; always @(negedge c) s <= d[1]; endmodule",
        "reg s; always @(posedge clk) s <= sck; ram u_ram (.clk1(sck)); endmodule",
        "reg s; always @(posedge clk) s <= sck; `FF(s, d, sck) endmodule",
        "reg s, t; always @(posedge clk) s <= sck; always @* if (sck) t = d[1]; endmodule",
        "reg s; always @(posedge clk) s <= sck; buffer u_buffer (.a(sck), .y(c)); reg t; always @(posedge c) t <= 1; endmodule
         module buffer (input a, output y); assign y = a; endmodule",
        "endmodule",
    ] {
        let found = clocks(&format!("{register}{clock}"));
        assert_eq!(found, ["clk", "spi_clk", "sck"], "{clock}");
    }
}

#[test]
fn unfinished_code_has_instances_too() {
    let code = without_comments(
        "module top (input clk); for (genvar i = 0; i < 4; i++) begin : g if (i > 1) begin ram u (.clk); end end
         always @(posedge clk) begin if (a) b <= c; end bank #(.N(2)) u_bank [1:0] (.*); endmodule
         module bank #(N = 1) (input clk); bank u_bank (.*); ram u_ram (clk); endmodule",
    );
    for end in (0..code.len()).filter(|end| code.is_char_boundary(*end)) {
        scan(&code[..end]);
    }
}

#[test]
fn an_outline_has_what_a_compiler_is_asked_for() {
    let code = "interface bus_if; endinterface
        module top #(parameter N = 1, parameter type T = logic, localparam M = 2) (
          input clk, input sck, input [N-1:0] d, bus_if bus);
          reg s; always @(posedge clk) s <= sck;
          for (genvar i = 0; i < N; i++) begin : g ram u_ram (); end
        endmodule";
    let files = [("top.sv".into(), code.into())];
    let found = outline(&files, "top", &[], &[("N".into(), "4'd3".into())]).unwrap();
    assert_eq!(found.modules, ["top"]);
    let ports: Vec<&str> = found.ports.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(ports, ["clk", "sck", "d"]);
    assert_eq!(found.interfaces, ["bus"]);
    assert_eq!(found.parameters, ["N"]);
    assert_eq!(found.sampled, ["sck"]);
    assert_eq!(names(&found.instances).len(), 3);
}

#[test]
fn names_of_macros_are_no_ports() {
    let code = "`define BUS(name, w) logic [w-1:0] name
        module top (input clk, output `BUS(data, 8), input en); endmodule";
    let report = scan(code);
    let ports = report.top_ports.iter().map(|port| port.name.as_str());
    assert_eq!(ports.collect::<Vec<_>>(), ["clk", "en"]);
    assert_eq!(report.estimated_io_pins, Some(3));
}

const SRAM_LEF: &str = "MACRO sky130_sram_tiny\n  CLASS BLOCK ;\n  SIZE 100 BY 50 ;\n\
    PIN clk0\n DIRECTION INPUT ;\n PORT\n LAYER met4 ;\n RECT 0 0 1 90 ;\n END\n END clk0\n\
    PIN vccd1\n DIRECTION INOUT ;\n USE POWER ;\n PORT\n LAYER met4 ;\n RECT 2 2 4 48 ;\n\
    LAYER met3 ;\n RECT 2 2 98 4 ;\n END\n END vccd1\n\
    PIN vssd1\n DIRECTION INOUT ;\n USE GROUND ;\n PORT\n LAYER met4 ;\n RECT 6 2 8 48 ;\n\
    LAYER met3 ;\n RECT 2 6 98 8 ;\n END\n END vssd1\nEND sky130_sram_tiny\nEND LIBRARY\n";
const SRAM_TOP: &str = "module top (input clk, output q);\n\
    generate for (genvar i = 0; i < 2; i = i + 1) begin : g_bank\n\
    sky130_sram_tiny u_ram (.clk0(clk));\n end endgenerate\n\
    sky130_fd_sc_hd__buf_1 u_buf (.A(clk), .X(q));\nendmodule\n";

/// A directory with a design that has two memories.
fn sram_workspace(name: &str) -> (std::path::PathBuf, Workspace) {
    let dir = std::env::temp_dir().join(format!("openhighway-{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("ip")).unwrap();
    for (path, text) in [
        ("top.v", SRAM_TOP),
        ("ip/m.lef", SRAM_LEF),
        ("ip/m.gds", ""),
        ("ip/m.lib", ""),
    ] {
        std::fs::write(dir.join(path), text).unwrap();
    }
    let workspace = Workspace::open(&dir).unwrap();
    (dir, workspace)
}

fn sram_project(backend: &str, places: &[(&str, &str)]) -> ProjectManifest {
    let places = places.iter().enumerate().map(|(i, (instance, orientation))| {
        json!({
            "instance_name": instance, "macro_name": "sky130_sram_tiny", "x_um": 200 * i, "y_um": 0,
            "orientation": orientation, "halo_um": null, "locked": true,
        })
    });
    serde_json::from_value(json!({
        "id": "p", "name": "p", "domain": "digital", "top_module": "top", "source_files": ["top.v"],
        "pdk": if backend == "orfs" { "sky130hd" } else { "sky130A" }, "backend_id": backend,
        "target": {"kind": "docker", "image": "x", "mounts": []},
        "config": {"extra_json": {"PRIMARY_GDSII_STREAMOUT_TOOL": "klayout"}},
        "macros": [{
            "name": "sky130_sram_tiny", "lef_path": "ip/m.lef", "gds_path": "ip/m.gds",
            "lib_path": "ip/m.lib", "origin_um": null, "orientation": null,
        }],
        "floorplan": {
            "die_area_um": [0, 0, 800, 400], "macro_placements": places.collect::<Vec<_>>(),
        },
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap()
}

fn issues(workspace: &Workspace, project: &ProjectManifest) -> Vec<PreflightIssue> {
    let project = project.clone();
    preflight(workspace, &PreflightRequest { project })
        .unwrap()
        .issues
}

fn codes(issues: &[PreflightIssue]) -> Vec<(&str, bool)> {
    let is_error = |issue: &PreflightIssue| issue.severity == DiagnosticSeverity::Error;
    issues
        .iter()
        .map(|issue| (issue.code.as_str(), is_error(issue)))
        .collect()
}

const BOTH: [(&str, &str); 2] = [("g_bank[0].u_ram", "N"), ("g_bank[1]/u_ram", "FS")];

#[test]
fn preflight_checks_placed_macros() {
    let (dir, workspace) = sram_workspace("placed");
    for backend in ["orfs", "librelane"] {
        assert_eq!(
            codes(&issues(&workspace, &sram_project(backend, &BOTH))),
            []
        );

        // A name that is not in the RTL, and one that only looks like another.
        let wrong = issues(
            &workspace,
            &sram_project(backend, &[("u_ram0", "N"), BOTH[0], BOTH[1]]),
        );
        assert_eq!(codes(&wrong), [("unknown_macro_instance", true)]);
        assert!(
            wrong[0]
                .detail
                .contains("'g_bank[0].u_ram', 'g_bank[1].u_ram'"),
            "{wrong:?}"
        );

        let turned = [BOTH[0], ("g_bank[1].u_ram", "E")];
        let turned = issues(&workspace, &sram_project(backend, &turned));
        assert_eq!(codes(&turned), [("macro_pins_along_straps", true)]);
        assert!(turned[0].detail.contains("met5") && turned[0].detail.contains("PSM-0069"));
    }
    // ORFS finds a place for them.
    assert_eq!(codes(&issues(&workspace, &sram_project("orfs", &[]))), []);
    let open = issues(&workspace, &sram_project("librelane", &BOTH[..1]));
    assert_eq!(codes(&open), [("unplaced_macro", true)]);
    assert!(open[0].detail.contains("'g_bank[1].u_ram'") && open[0].detail.contains("PDN-0235"));

    // The user takes care of the power grid.
    let mut own = sram_project("orfs", &[BOTH[0], ("g_bank[1].u_ram", "W")]);
    own.config
        .insert("extra_mk_vars".into(), json!({"PDN_TCL": "my_pdn.tcl"}));
    assert_eq!(codes(&issues(&workspace, &own)), []);
    // The sources may be read in another way.
    let mut defined = sram_project("orfs", &[("g_bank[2].u_ram", "N")]);
    defined
        .config
        .insert("verilog_defines".into(), json!("BANKS=3"));
    assert_eq!(
        codes(&issues(&workspace, &defined)),
        [("unknown_macro_instance", false)]
    );
    let mut without_file = sram_project("orfs", &[("g_bank[0].u_ram", "W")]);
    without_file.macros[0].lef_path = "/foss/pdks/m.lef".into();
    assert_eq!(
        codes(&issues(&workspace, &without_file)),
        [("macro_pins_along_straps", true)]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pins_that_only_fit_when_turned_are_told() {
    let (dir, workspace) = sram_workspace("lying");
    // Like an amplifier whose supply pins are along its upper and lower edge.
    let lying = SRAM_LEF
        .replace("sky130_sram_tiny", "my_ota")
        .replace("RECT 2 2 4 48", "RECT 2 46 98 48")
        .replace("RECT 6 2 8 48", "RECT 2 2 98 4");
    std::fs::write(dir.join("ip/m.lef"), lying).unwrap();
    std::fs::write(
        dir.join("top.v"),
        SRAM_TOP.replace("sky130_sram_tiny", "my_ota"),
    )
    .unwrap();
    let project = |orientation| {
        let mut project = sram_project("orfs", &[("g_bank[0].u_ram", orientation)]);
        project.macros[0].name = "my_ota".into();
        project.floorplan.as_mut().unwrap().macro_placements[0].macro_name = "my_ota".into();
        project
    };
    let upright = issues(&workspace, &project("N"));
    assert_eq!(codes(&upright), [("macro_pins_along_straps", false)]);
    assert_eq!(codes(&issues(&workspace, &project("E"))), []);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn preflight_finds_missing_modules() {
    let (dir, workspace) = sram_workspace("modules");
    let put = |text: &str| std::fs::write(dir.join("top.v"), text).unwrap();
    let project = sram_project("orfs", &[]);
    put(
        "module top (input clk, output q);\n core u_core (.clk(clk), .q(q));\n\
         sky130_fd_io__top_gpio u_pad ();\n `ifdef SIM\n monitor u_monitor ();\n `endif\nendmodule\n\
         primitive p_and (y, a, b);\n output y; input a, b;\n table 1 1 : 1; endtable\nendprimitive\n\
         module core (input clk, output q);\n dmem #(4) u_dmem (.clk(clk));\n dmem u_other ();\n\
         p_and u_and (q, clk, clk);\n sky130_sram_2kbyte u_big ();\nendmodule\n",
    );
    let missing = issues(&workspace, &project);
    assert_eq!(codes(&missing), [("missing_module", true); 2]);
    let details: Vec<&str> = missing.iter().map(|issue| issue.detail.as_str()).collect();
    assert!(
        details[0].contains("'dmem' of 'u_core.u_dmem', 'u_core.u_other'"),
        "{details:?}"
    );
    assert!(details[1].contains("'sky130_sram_2kbyte'") && details[1].contains("Liberty"));

    // It may be in the file that is included.
    put("`include \"more.v\"\nmodule top (input clk);\n core u_core (.clk(clk));\nendmodule\n");
    assert_eq!(
        codes(&issues(&workspace, &project)),
        [("missing_module", false)]
    );
    let mut extra = project.clone();
    extra
        .config
        .insert("extra_mk_vars".into(), json!({"ADDITIONAL_LIBS": "x.lib"}));
    assert_eq!(codes(&issues(&workspace, &extra)), []);

    put("module top (input clk);\n INVx1_ASAP7_75t_R u_a ();\n INV_X4 u_b ();\nendmodule\n");
    let on = |pdk: &str| {
        let mut project = project.clone();
        project.pdk = pdk.into();
        let found = issues(&workspace, &project)
            .into_iter()
            .map(|issue| issue.detail);
        found.collect::<String>()
    };
    let (nangate45, asap7) = (on("nangate45"), on("asap7"));
    assert!(nangate45.contains("INVx1_ASAP7_75t_R") && !nangate45.contains("INV_X4"));
    assert!(!asap7.contains("INVx1_ASAP7_75t_R") && asap7.contains("INV_X4"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn macros_of_orfs_have_no_parameters() {
    let (dir, workspace) = sram_workspace("parameters");
    let rtl = "module top (input clk);\n sky130_sram_tiny #(.VERBOSE(0), .DELAY(3)) u_ram (.clk0(clk));\nendmodule\n";
    std::fs::write(dir.join("top.v"), rtl).unwrap();
    let project = sram_project("orfs", &[]);
    let found = issues(&workspace, &project);
    assert_eq!(codes(&found), [("macro_parameters", true)]);
    assert!(found[0].detail.contains("VERBOSE, DELAY of the macro"));
    let fix = &found[0].quick_fix.as_ref().unwrap().action;
    let QuickFixAction::SetConfig { key, value, .. } = fix else {
        panic!("{fix:?}");
    };

    // slang takes them, and LibreLane gets a module that has them.
    let mut slang = project.clone();
    slang.config.insert(key.clone(), value.clone());
    assert_eq!(codes(&issues(&workspace, &slang)), []);
    let mut auto = project.clone();
    std::fs::write(dir.join("p.sv"), "package p; endpackage\n").unwrap();
    auto.source_files.push("p.sv".into());
    assert_eq!(codes(&issues(&workspace, &auto)), []);
    let librelane = sram_project("librelane", &[("u_ram", "N")]);
    assert_eq!(codes(&issues(&workspace, &librelane)), []);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn preflight_checks_the_views_of_macros() {
    let (dir, workspace) = sram_workspace("views");
    let mut project = sram_project("orfs", &BOTH);
    project.macros[0].lib_path = None;
    assert_eq!(
        codes(&issues(&workspace, &project)),
        [("missing_macro_stub", true)]
    );
    project.backend_id = "librelane".into();
    project.pdk = "sky130A".into();
    // Made from the LEF.
    assert_eq!(codes(&issues(&workspace, &project)), []);
    project.macros[0].lef_path = "ip/none.lef".into();
    let missing = issues(&workspace, &project);
    assert_eq!(
        codes(&missing),
        [("missing_macro_file", true), ("missing_macro_stub", true)]
    );
    assert!(missing[0].detail.contains("'ip/none.lef'"));

    project.macros[0].lef_path = "ip/m.lef".into();
    project.source_files.push("sram.v".into());
    let stub =
        "(* blackbox *) module sky130_sram_tiny (input clk0);\n parameter VERBOSE = 1;\nendmodule";
    std::fs::write(dir.join("sram.v"), stub).unwrap();
    assert_eq!(codes(&issues(&workspace, &project)), []);
    let model = "module sky130_sram_tiny (input clk0);\n reg [7:0] mem [0:255];\n\
        always @(posedge clk0) $display(\"Reading at %0t\", $time);\nendmodule";
    std::fs::write(dir.join("sram.v"), model).unwrap();
    let found = issues(&workspace, &project);
    assert_eq!(codes(&found), [("behavioral_macro_model", false)]);
    assert!(found[0].detail.contains("'sram.v'") && found[0].quick_fix.is_some());
    project.macros.clear();
    project.floorplan = None;
    let found = issues(&workspace, &project);
    assert_eq!(codes(&found), [("behavioral_macro_model", false)]);
    assert!(found[0].detail.contains("Register the memory"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn preflight_tells_what_flows_make_of_a_padring() {
    let (dir, workspace) = sram_workspace("preflight-padring");
    let with_ring = |backend: &str, pdk: &str, config: serde_json::Value| {
        let mut project = sram_project(backend, &[]);
        project.macros.clear();
        project.source_files = vec!["plain.v".into()];
        project.pdk = pdk.into();
        project.config = serde_json::from_value(config).unwrap();
        let plan = json!({
            "enabled": true, "die_width_um": 1500, "die_height_um": 1500, "pad_ring_margin_um": 400,
        });
        let floorplan = project.floorplan.as_mut().unwrap();
        floorplan.padring = serde_json::from_value(plan).unwrap();
        project
    };
    let plain = "module top (input clk, output reg q); always @(posedge clk) q <= !q; endmodule\n";
    std::fs::write(dir.join("plain.v"), plain).unwrap();
    let ports = "create_clock -name clk -period 10 [get_ports clk]\n";
    std::fs::write(dir.join("core.sdc"), ports).unwrap();
    std::fs::write(
        dir.join("chip.sdc"),
        ports.replace("ports clk", "ports clk_PAD"),
    )
    .unwrap();
    let codes = |project: &ProjectManifest| -> Vec<String> {
        let issues = issues(&workspace, project).into_iter();
        let codes = issues.map(|issue| {
            assert_eq!(issue.severity, DiagnosticSeverity::Warning, "{issue:?}");
            issue.code
        });
        codes.filter(|code| code.starts_with("padring")).collect()
    };

    let librelane = with_ring("librelane", "ihp-sg13g2", json!({}));
    assert_eq!(codes(&librelane), ["padring_not_in_flow"]);
    let problem = padring_problem(&librelane).unwrap();
    assert!(
        problem.contains("builds 'top' without its padring"),
        "{problem}"
    );

    let ihp = with_ring("orfs", "ihp-sg13g2", json!({"clock_port": "clk"}));
    assert_eq!((codes(&ihp), padring_problem(&ihp)), (vec![], None));
    let sky130 = with_ring("orfs", "sky130hd", json!({}));
    assert_eq!(codes(&sky130), ["padring_without_io_cells"]);
    let cells = json!({"extra_mk_vars": {"ADDITIONAL_LEFS": "io.lef", "ADDITIONAL_GDS": "io.gds"}});
    let sky130 = with_ring("orfs", "sky130hd", cells);
    assert!(codes(&sky130).is_empty());

    // The ports of the chip have other names than those of the design.
    for (sdc, expected) in [
        ("core.sdc", vec!["padring_constraints"]),
        ("chip.sdc", vec![]),
    ] {
        let config = json!({"clock_port": "clk", "custom_sdc_file": sdc});
        let project = with_ring("orfs", "ihp-sg13g2", config);
        assert_eq!(codes(&project), expected, "{sdc}");
    }

    // One that is switched off does not matter.
    let mut project = with_ring("librelane", "ihp-sg13g2", json!({}));
    let plan = project
        .floorplan
        .as_mut()
        .unwrap()
        .padring
        .as_mut()
        .unwrap();
    plan.enabled = false;
    assert!(codes(&project).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

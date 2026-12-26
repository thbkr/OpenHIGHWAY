use openhighway_core::{
    CoreError, DesignDomain, DiagnosticSeverity, ExecutionTargetConfig, ImportFilelistRequest,
    ImportFilelistResponse, PreflightRequest, PreflightResponse, ProjectManifest, QuickFixAction,
    Result, RtlScanReport, RtlScanRequest,
};
use openhighway_workspace::Workspace;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;
use crate::classify::File;
use crate::lexer::{tokens, without_comments};

/// Workspace in a temporary directory.
struct Fixture {
    base: PathBuf,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-rtl-{}-{count}", std::process::id());
        let base = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("ws")).unwrap();
        let fixture = Self { base };
        for (path, content) in files {
            fixture.put(path, content.as_bytes());
        }
        fixture
    }

    fn put(&self, path: &str, content: &[u8]) {
        let path = self.base.join("ws").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn workspace(&self) -> Workspace {
        Workspace::open(&self.base.join("ws")).unwrap()
    }

    fn scan(&self, paths: &[&str]) -> Result<RtlScanReport> {
        let paths = paths.iter().map(|p| p.to_string()).collect();
        scan(&self.workspace(), &RtlScanRequest { paths })
    }

    fn import(&self, path: &str) -> Result<ImportFilelistResponse> {
        let path = path.into();
        import_filelist(&self.workspace(), &ImportFilelistRequest { path })
    }

    fn preflight(&self, project: ProjectManifest) -> PreflightResponse {
        preflight(&self.workspace(), &PreflightRequest { project }).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

const PKG: &str = "// Types of the design\npackage core_pkg;\n  parameter int WIDTH = 16;\n\
    typedef logic [WIDTH-1:0] data_t;\n  typedef enum logic [1:0] {IDLE, RUN} state_e;\n\
    typedef struct packed { data_t a, b; logic valid; } pair_t;\nendpackage\n";
const TOP: &str = "`include \"defs.svh\"\nmodule chip_top import core_pkg::*; #(\n  parameter int DEPTH = 8,\n\
    parameter LANES = 2 * `FACTOR,\n  localparam int BITS = $clog2(DEPTH)\n) (\n\
    input  logic clk_en, sys_clk, rst_n,\n  input  data_t din [LANES],\n  output core_pkg::pair_t pair,\n\
    output logic [BITS-1:0] level, output logic full\n);\n  fifo #(.DEPTH(DEPTH)) u_fifo (.*);\n\
    `ifndef SYNTHESIS\n  a_full: assert property (@(posedge sys_clk) full |-> !full);\n  `endif\nendmodule\n";
const FIFO: &str = "module fifo #(parameter DEPTH = 4) (input clk, output full);\n\
    /* module ghost(); endmodule */\n  cell_ff u_ff [3:0] (.clk(clk));\n\
    a: assert property (@(posedge clk) 1);\nendmodule\n";

fn design() -> Fixture {
    Fixture::new(&[
        ("rtl/a_top.sv", TOP),
        (
            "rtl/cell_ff.v",
            "module cell_ff(clk, q); input clk; output [3:0] q; reg [3:0] q; endmodule",
        ),
        (
            "rtl/defs.svh",
            "`ifndef DEFS\n`define DEFS\n`define FACTOR 2\n`endif\n",
        ),
        ("rtl/fifo.sv", FIFO),
        ("rtl/z_pkg.sv", PKG),
        (
            "tb/tb_chip.sv",
            "module tb_chip; import dv_pkg::*; chip_top dut(); bus_if bus(); initial $finish; endmodule",
        ),
        (
            "tb/dv_pkg.sv",
            "package dv_pkg; import core_pkg::*; class item; endclass endpackage",
        ),
        ("tb/bus_if.sv", "interface bus_if; logic a; endinterface"),
        (
            "tb/smoke.sv",
            "module smoke; initial begin $dumpvars; #10 $finish; end chip_top dut(); endmodule",
        ),
        (
            "dv/fifo_assertions.sv",
            "module fifo_assertions(input clk); endmodule bind fifo fifo_assertions u(.*);",
        ),
        ("dv/scoreboard.sv", "class scoreboard; endclass"),
        (
            "rtl/protocol_props.sv",
            "module protocol_props(input clk); p: assert property (@(posedge clk) 1); endmodule",
        ),
        (".openhighway-work/p/old.v", "module old; endmodule"),
        ("node_modules/x/other.v", "module other; endmodule"),
        ("notes.txt", "module text; endmodule"),
    ])
}

#[test]
fn scan_sorts_files_and_finds_the_top_module() {
    let report = design().scan(&[]).unwrap();
    assert_eq!(report.package_files, ["rtl/defs.svh", "rtl/z_pkg.sv"]);
    assert_eq!(
        report.rtl_files,
        [
            "rtl/defs.svh",
            "rtl/z_pkg.sv",
            "rtl/a_top.sv",
            "rtl/cell_ff.v",
            "rtl/fifo.sv"
        ]
    );
    assert_eq!(report.testbench_files, ["tb/smoke.sv", "tb/tb_chip.sv"]);
    assert_eq!(
        report.sim_helper_files,
        [
            "dv/fifo_assertions.sv",
            "dv/scoreboard.sv",
            "rtl/protocol_props.sv",
            "tb/bus_if.sv",
            "tb/dv_pkg.sv"
        ]
    );
    assert_eq!(report.suggested_top_module.as_deref(), Some("chip_top"));
    assert_eq!(report.suggested_clock_port.as_deref(), Some("sys_clk"));
    let parameters: Vec<_> = report
        .top_parameters
        .iter()
        .map(|p| (p.name.as_str(), p.default_value.as_str()))
        .collect();
    assert_eq!(parameters, [("DEPTH", "8"), ("LANES", "2*`FACTOR")]);
    // 3 + 4 * 16 + 33 + 3 + 1
    assert_eq!(report.estimated_io_pins, Some(104));
    assert_eq!(report.detected_modules, ["chip_top", "cell_ff", "fifo"]);
}

#[test]
fn scans_of_a_directory_leave_out_other_projects() {
    let module = |name: &str| format!("module {name} (input clk); endmodule\n");
    let (counter, blinky, other) = (module("counter"), module("blinky"), module("other"));
    let fixture = Fixture::new(&[
        ("counter/sources/rtl/counter.v", counter.as_str()),
        ("blinky/sources/rtl/blinky.v", &blinky),
        // Begins with the name of a project.
        ("counter2/sources/rtl/other.v", &other),
        ("fresh/fresh.ohw", "{}"),
    ]);
    for dir in ["counter", "counter/", "./counter"] {
        let report = fixture.scan(&[dir]).unwrap();
        assert_eq!(report.rtl_files, ["counter/sources/rtl/counter.v"], "{dir}");
        assert_eq!(report.detected_modules, ["counter"], "{dir}");
        assert_eq!(report.suggested_top_module.as_deref(), Some("counter"));
    }
    // One that has no sources yet has none, and not those next to it.
    let empty = fixture.scan(&["fresh"]).unwrap();
    assert!(empty.rtl_files.is_empty() && empty.testbench_files.is_empty());
    assert!(empty.detected_modules.is_empty() && empty.suggested_top_module.is_none());
    assert_eq!(fixture.scan(&[]).unwrap().rtl_files.len(), 3);
}

#[test]
fn scan_can_be_limited_to_paths() {
    let fixture = design();
    let report = fixture.scan(&["rtl/fifo.sv", "rtl/cell_ff.v", "rtl/fifo.sv", "notes.txt"]);
    let report = report.unwrap();
    assert_eq!(report.rtl_files, ["rtl/fifo.sv", "rtl/cell_ff.v"]);
    assert_eq!(report.suggested_top_module.as_deref(), Some("fifo"));
    assert_eq!(report.suggested_clock_port.as_deref(), Some("clk"));
    assert_eq!(report.estimated_io_pins, Some(2));
    assert_eq!(fixture.scan(&["tb"]).unwrap().testbench_files.len(), 2);
    assert!(matches!(fixture.scan(&["../x"]), Err(CoreError::Config(_))));
    assert!(matches!(
        fixture.scan(&["none"]),
        Err(CoreError::NotFound(_))
    ));

    let empty = Fixture::new(&[]).scan(&[]).unwrap();
    assert!(empty.rtl_files.is_empty() && empty.suggested_top_module.is_none());
    assert_eq!(empty.estimated_io_pins, None);
}

#[test]
fn what_the_design_needs_belongs_to_it() {
    // Processors have scoreboards.
    let fixture = Fixture::new(&[
        (
            "core.sv",
            "`include \"assertions.svh\"\nmodule core(input clk, output q); scoreboard u_sb(.clk); endmodule",
        ),
        (
            "scoreboard.sv",
            "module scoreboard(input clk); assert property (@(posedge clk) 1); endmodule",
        ),
        (
            "include/assertions.svh",
            "`define ASSERT(x) assert property (x);",
        ),
        ("sim/ram.v", "module ram(input clk, output q); endmodule"),
        (
            "sim/wrap_ram.v",
            "module wrap_ram(input clk, output q); ram u(); endmodule",
        ),
        (
            "checks.sv",
            "`ifndef SYNTHESIS\nmodule checks(output x); endmodule\n`endif",
        ),
    ]);
    fixture.put(
        "latin.v",
        b"// \xe9\xe8\nmodule latin(input clk, output [7:0] q); core u(); endmodule",
    );
    let report = fixture.scan(&[]).unwrap();
    assert_eq!(
        report.rtl_files,
        [
            "include/assertions.svh",
            "core.sv",
            "latin.v",
            "scoreboard.sv"
        ]
    );
    assert_eq!(
        report.sim_helper_files,
        ["sim/ram.v", "sim/wrap_ram.v", "checks.sv"]
    );
    assert_eq!(report.suggested_top_module.as_deref(), Some("latin"));
}

#[test]
fn packages_come_in_the_order_of_their_use() {
    let report = Fixture::new(&[
        (
            "a_pkg.sv",
            "package a_pkg; import c_pkg::*; localparam X = b_pkg::Y; endpackage",
        ),
        (
            "b_pkg.sv",
            "package b_pkg; localparam Y = c_pkg::Z; endpackage",
        ),
        ("c_pkg.sv", "package c_pkg; localparam Z = 3; endpackage"),
        // They need each other, which no tool accepts. It must not hang here.
        (
            "d_pkg.sv",
            "package d_pkg; localparam A = e_pkg::B; endpackage",
        ),
        (
            "e_pkg.sv",
            "package e_pkg; localparam B = d_pkg::A; endpackage",
        ),
        (
            "m.sv",
            "module m(input [a_pkg::X:0] i, input [d_pkg::A:0] j); endmodule",
        ),
    ]);
    let report = report.scan(&[]).unwrap();
    assert_eq!(
        report.package_files,
        ["c_pkg.sv", "b_pkg.sv", "a_pkg.sv", "e_pkg.sv", "d_pkg.sv"]
    );
    assert_eq!(report.estimated_io_pins, Some(5));
}

fn pins(code: &str) -> u32 {
    let code = without_comments(code);
    let file = File::new("m.sv", &code);
    let files = [&file];
    let top = top::find_top(&files).unwrap();
    top::io_pins(top, &files, &HashMap::new())
}

#[test]
fn counts_pins() {
    for (code, expected) in [
        ("module m; endmodule", 0),
        (
            "module m(input a, b, output reg [7:0] c, d, inout wire [0:3] e); endmodule",
            22,
        ),
        ("module m(input [3:0] a, input b, c); endmodule", 6),
        (
            "module m(a, b, c); input [3:0] a; output b; output [1:0] c; endmodule",
            7,
        ),
        (
            "module m(a, b); parameter W = 5; input [W-1:0] a, b; task t; input [99:0] x; endtask endmodule",
            10,
        ),
        (
            "module m #(parameter A = 1 << 3, B = A > 4 ? A * 2 : 1)(input [B-1:0] x); endmodule",
            16,
        ),
        (
            "module m(input logic [3:0][7:0] x, output byte y, output int z); endmodule",
            72,
        ),
        (
            "module m(input logic x [3], input logic y [1:0][4]); endmodule",
            11,
        ),
        (
            "module m(input [8'h1F:0] x, input ['d3:0] y, input [(2**3)-1:0] z); endmodule",
            44,
        ),
        (
            "typedef union packed { logic [7:0] a; logic [31:0] b; } u_t; module m(input u_t x, (* keep *) input y); endmodule",
            33,
        ),
        (
            "typedef enum {A, B} e_t; module m(input e_t x, input logic signed [3:0] y = 0); endmodule",
            36,
        ),
        (
            "module m(input clk, bus_if.slave bus, input unknown_t x, input [Q:0] y); endmodule",
            3,
        ),
        (
            "module m(input [$bits(p::t)-1:0] x); endmodule package p; typedef logic [8:0] t; endpackage",
            9,
        ),
        // Without an end, and too large.
        (
            "module m(input [A:0] x); parameter A = B; parameter B = A; endmodule",
            1,
        ),
        (
            "module m(input [64'h7fffffffffffffff:0] x, input [4000000000:0] y, z); endmodule",
            u32::MAX,
        ),
        ("module m(input [((((((((1:0] x", 0),
    ] {
        assert_eq!(pins(code), expected, "{code}");
    }
    let deep = format!(
        "module m(input [{}1{}:0] x); endmodule",
        "(".repeat(9999),
        ")".repeat(9999)
    );
    assert_eq!(pins(&deep), 1);
    let mut wide = String::from("module m(input [P40:0] x); parameter P0 = 1;");
    (1..=40).for_each(|i| wide += &format!("parameter P{i} = P{0} + P{0};", i - 1));
    assert_eq!(pins(&(wide + "endmodule")), 1);
}

#[test]
fn evaluates_expressions() {
    let (packages, defines, overrides) = Default::default();
    let none = source::Declarations::default();
    let scope = expr::Scope::new(&none, &none, &packages, &defines, &overrides);
    for (text, expected) in [
        ("1 + 2 * 3", Some(7)),
        ("(1 + 2) * 3 - -1", Some(10)),
        ("2 ** 3 ** 2", Some(512)),
        ("7 / 2 + 7 % 4", Some(6)),
        ("1 << 4 >> 2", Some(4)),
        ("1 < 2 && 3 >= 3 || 0", Some(1)),
        ("5 & 3 | 8 ^ 1", Some(9)),
        ("1 ? 2 : 3 / 0", Some(2)),
        ("$clog2(1)", Some(0)),
        ("$clog2(9)", Some(4)),
        ("int'(5) + 4'(3)", Some(8)),
        ("16'hF_F + 4'b101", Some(260)),
        ("'0", Some(0)),
        ("1_000", Some(1000)),
        ("!0 + ~0", Some(0)),
        ("1 / 0", None),
        ("9223372036854775807 + 1", None),
        ("1 +", None),
        ("", None),
        ("name", None),
        ("\"text\"", None),
        ("$clog2", None),
        ("(", None),
    ] {
        assert_eq!(scope.evaluate(&tokens(text)), expected, "{text}");
    }
}

#[test]
fn chooses_the_clock() {
    let clock = |ports: &str| {
        let code = format!("module m({ports}); endmodule");
        let file = File::new("m.sv", &code);
        let top = top::find_module(&[&file], "m").unwrap();
        top::clock_ports(top, &[&file]).into_iter().next()
    };
    for (ports, expected) in [
        ("input core_clk, input clk", Some("clk")),
        ("input rst, input CLOCK", Some("CLOCK")),
        ("input wb_clk_i, input wb_rst_i", Some("wb_clk_i")),
        ("input clk_en, input clk_sel, input i_clk", Some("i_clk")),
        ("input s_axi_aclk", Some("s_axi_aclk")),
        ("output clk, input a", None),
        ("input [3:0] clk", None),
        ("input clk_enable, input a", None),
    ] {
        assert_eq!(clock(ports).as_deref(), expected, "{ports}");
    }
}

#[test]
fn comments_and_strings_are_told_apart() {
    assert_eq!(
        without_comments("a \"// no \\\" comment\" // yes\nb /* c\n */ d / /* e"),
        "a \"// no \\\" comment\"  \nb  \n d /  "
    );
    assert_eq!(tokens("a::b: c"), ["a", "::", "b", ":", "c"]);
}

#[test]
fn survives_unfinished_code() {
    let code = without_comments(&format!("{TOP}{PKG}{FIFO}"));
    let ends = (0..code.len()).filter(|end| code.is_char_boundary(*end));
    for end in ends {
        let file = File::new("m.sv", &code[..end]);
        if let Some(top) = top::find_top(&[&file]) {
            top::io_pins(top, &[&file], &HashMap::new());
        }
    }
    for code in [
        "`",
        "`define",
        "`ifdef",
        "`else `endif `endif",
        "module #(",
        "package",
        "bind",
        "\"",
        "`include",
    ] {
        File::new("m.sv", code);
    }
}

#[test]
fn reads_filelists() {
    let fixture = Fixture::new(&[
        ("rtl/pkg.sv", ""),
        ("rtl/top.sv", ""),
        ("rtl/my file.sv", ""),
        ("rtl/ip/ip.sv", ""),
        ("rtl/ip/inc/ip.svh", ""),
        ("lib/cells.v", ""),
        ("rtl/ip/ip.f", "+incdir+inc\nip.sv\n-f ../design.f\n"),
        (
            "rtl/design.f",
            "\u{feff}// Design\r\n# more\r\n+incdir+.+../lib // both\r\n+define+SYNTH+WIDTH=8\r\n-DDEPTH=4 -D FAST\r\n\
             pkg.sv \\\r\n  rtl/top.sv\r\n\"my file.sv\" /* top.sv\n old.sv */\r\n-F ip/ip.f\n-v ..\\lib\\cells.v\n\
             pkg.sv\nmissing.sv # not there\n${HOME}/x.sv\n-sv -timescale=1ns/1ps\n+libext+.v -y lib\n-f",
        ),
    ]);
    let list = fixture.import("rtl/design.f").unwrap();
    assert_eq!(
        list.source_files,
        [
            "rtl/pkg.sv",
            "rtl/top.sv",
            "rtl/my file.sv",
            "rtl/ip/ip.sv",
            "lib/cells.v",
            "rtl/missing.sv"
        ]
    );
    assert_eq!(list.include_dirs, ["rtl", "lib", "rtl/ip/inc"]);
    assert_eq!(list.defines, ["SYNTH", "WIDTH=8", "DEPTH=4", "FAST"]);
    let warnings = list.warnings.join("\n");
    for expected in [
        "'rtl/design.f' includes itself",
        "'rtl/missing.sv' does not exist",
        "${HOME}/x.sv",
        "'-sv' is ignored",
        "'-y lib' is ignored",
        "'+libext+.v' is ignored",
        "'-f' at the end",
    ] {
        assert!(warnings.contains(expected), "{expected}\n{warnings}");
    }

    let inside = fixture.workspace().locate("rtl/top.sv").unwrap();
    fixture.put("abs.f", inside.to_str().unwrap().as_bytes());
    assert_eq!(
        fixture.import("abs.f").unwrap().source_files,
        ["rtl/top.sv"]
    );
    fixture.put("empty.f", b"// nothing\n");
    assert_eq!(fixture.import("empty.f").unwrap().warnings.len(), 1);
}

#[test]
fn filelists_cannot_leave_the_workspace() {
    let fixture = Fixture::new(&[("rtl/top.sv", "")]);
    std::fs::write(fixture.base.join("secret.sv"), "").unwrap();
    for line in [
        "../../secret.sv",
        "/etc/passwd",
        "+incdir+../..",
        "-I../../",
        "-f ../../secret.f",
        "C:/x.sv",
        "a/../../../secret.sv",
    ] {
        fixture.put("rtl/list.f", line.as_bytes());
        let result = fixture.import("rtl/list.f");
        assert!(
            matches!(result, Err(CoreError::Config(_))),
            "{line}: {result:?}"
        );
    }
    assert!(matches!(
        fixture.import("../secret.f"),
        Err(CoreError::Config(_))
    ));
    assert!(matches!(
        fixture.import("none.f"),
        Err(CoreError::NotFound(_))
    ));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            fixture.base.join("secret.sv"),
            fixture.base.join("ws/rtl/link.sv"),
        )
        .unwrap();
        fixture.put("rtl/list.f", b"link.sv");
        assert!(fixture.import("rtl/list.f").is_err());
    }
}

fn project(backend_id: &str, sources: &[&str], config: Value) -> ProjectManifest {
    let config: BTreeMap<String, Value> = serde_json::from_value(config).unwrap();
    ProjectManifest {
        id: "p".into(),
        name: "P".into(),
        domain: DesignDomain::Digital,
        pdk: "sky130hd".into(),
        backend_id: backend_id.into(),
        top_module: "chip_top".into(),
        source_files: sources.iter().map(|s| s.to_string()).collect(),
        sim_files: vec![],
        sim_profiles: vec![],
        target: ExecutionTargetConfig::Local { tool_root: None },
        config,
        backend_configs: Default::default(),
        macros: vec![],
        floorplan: None,
        analog_setup: None,
        cosim_setup: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    }
}

fn codes(response: &PreflightResponse) -> Vec<&str> {
    response.issues.iter().map(|i| i.code.as_str()).collect()
}

const SOURCES: [&str; 5] = [
    "rtl/defs.svh",
    "rtl/z_pkg.sv",
    "rtl/fifo.sv",
    "rtl/cell_ff.v",
    "rtl/a_top.sv",
];

#[test]
fn preflight_passes_a_good_project() {
    let fixture = design();
    for (backend, config) in [
        ("orfs", json!({"clock_port": "sys_clk"})),
        ("librelane", json!({"CLOCK_PORT": "sys_clk"})),
    ] {
        let response = fixture.preflight(project(backend, &SOURCES, config));
        assert!(response.ready && response.issues.is_empty(), "{response:?}");
    }
}

#[test]
fn design_sources_are_those_that_a_module_needs() {
    let files = [
        ("defines.vh", "`define FAST"),
        ("tb_defs.vh", "`define PERIOD 10"),
        ("width.vh", "`define WIDTH 4"),
        ("pkg.sv", "package pkg; endpackage"),
        ("alu.sv", "`include \"width.vh\"\nmodule alu; endmodule"),
        (
            "top.sv",
            "module top import pkg::*; (); alu u (); endmodule",
        ),
        ("unused.sv", "module unused; endmodule"),
        (
            "tb.sv",
            "`include \"tb_defs.vh\"\nmodule tb; top u (); endmodule",
        ),
    ];
    let files = files.map(|(path, text)| (path.to_string(), text.to_string()));
    let found = crate::design_sources(&files, "top").unwrap();
    assert_eq!(
        found,
        ["defines.vh", "width.vh", "pkg.sv", "alu.sv", "top.sv"]
    );
    assert_eq!(crate::design_sources(&files, "missing"), None);
}

#[test]
fn preflight_finds_problems_of_sources() {
    let fixture = design();
    let config = json!({"clock_port": "sys_clk"});
    let check = |sources: &[&str]| fixture.preflight(project("orfs", sources, config.clone()));

    let missing = check(&["rtl/none.sv", "rtl/a_top.sv"]);
    assert_eq!(codes(&missing), ["missing_source"]);
    assert!(!missing.ready && matches!(missing.issues[0].severity, DiagnosticSeverity::Error));
    // The top module may be in the missing file.
    assert_eq!(codes(&check(&["rtl/none.sv"])), ["missing_source"]);
    assert_eq!(codes(&check(&["rtl"])), ["missing_source"]);
    assert_eq!(codes(&check(&[])), ["no_sources"]);

    let mut sources = SOURCES.to_vec();
    sources.extend(["tb/tb_chip.sv", "dv/fifo_assertions.sv", "dv/scoreboard.sv"]);
    let simulation = check(&sources);
    assert_eq!(
        codes(&simulation),
        [
            "testbench_in_sources",
            "simulation_file_in_sources",
            "simulation_file_in_sources"
        ]
    );
    assert!(simulation.ready);

    let order = check(&[
        "rtl/defs.svh",
        "rtl/a_top.sv",
        "rtl/fifo.sv",
        "rtl/cell_ff.v",
        "rtl/z_pkg.sv",
    ]);
    assert_eq!(codes(&order), ["package_order"]);
    assert!(order.ready && order.issues[0].detail.contains("'rtl/a_top.sv'"));

    let top = check(&["rtl/fifo.sv", "rtl/cell_ff.v"]);
    assert_eq!(codes(&top), ["top_module_not_found"]);
    assert!(!top.ready && top.issues[0].detail.contains("suggest 'fifo'"));
}

#[test]
fn preflight_finds_problems_of_settings() {
    let fixture = design();
    let check =
        |backend: &str, config: Value| fixture.preflight(project(backend, &SOURCES, config));

    for (backend, key) in [("orfs", "clock_port"), ("librelane", "CLOCK_PORT")] {
        for config in [json!({}), json!({ key: "clock" })] {
            let clock = check(backend, config);
            assert_eq!(codes(&clock), ["clock_port_not_found"]);
            assert!(clock.ready);
            let fix = clock.issues[0].quick_fix.as_ref().unwrap();
            let QuickFixAction::SetConfig {
                key: set, value, ..
            } = &fix.action
            else {
                panic!("{fix:?}");
            };
            assert_eq!((set.as_str(), value), (key, &json!("sys_clk")));
        }
    }

    // Constraints of the user define the clocks.
    fixture.put("top.sdc", b"create_clock");
    assert!(
        check("orfs", json!({"custom_sdc_file": "top.sdc"}))
            .issues
            .is_empty()
    );
    let missing = check("orfs", json!({"custom_sdc_file": "none.sdc"}));
    assert_eq!(codes(&missing), ["missing_constraints"]);
    assert!(!missing.ready);
    let script = json!({"custom_sdc_file": "top.sdc", "PDN_TCL": "none.tcl"});
    let missing = check("orfs", script);
    assert_eq!(codes(&missing), ["missing_script"]);
    assert!(!missing.ready);

    let wide = |config: Value| {
        let mut all = json!({"clock_port": "sys_clk"});
        all.as_object_mut()
            .unwrap()
            .extend(config.as_object().unwrap().clone());
        check("orfs", all)
    };
    let pins = wide(json!({"verilog_top_params": "LANES=16"}));
    assert_eq!(codes(&pins), ["many_io_pins"]);
    assert!(
        pins.ready && pins.issues[0].detail.contains("296 pins"),
        "{pins:?}"
    );
    let sized = json!({"verilog_top_params": "LANES=16", "die_area": "0 0 900 900"});
    assert!(wide(sized).issues.is_empty());
    let sized = json!({"verilog_top_params": "LANES=16", "extra_mk_vars": {"DIE_AREA": "0 0 9 9"}});
    assert!(wide(sized).issues.is_empty());
}

#[test]
fn preflight_knows_what_it_cannot_check() {
    let fixture = design();
    let config = json!({"clock_port": "sys_clk"});
    let mut remote = project("orfs", &["remote/only.sv"], config.clone());
    remote.target = serde_json::from_value(json!({
        "kind": "ssh_remote", "host": "lab", "user": "me", "port": 22,
        "remote_workdir": "/scratch",
    }))
    .unwrap();
    let response = fixture.preflight(remote);
    assert_eq!(codes(&response), ["remote_source"]);
    assert!(response.ready);

    let mut docker = project("orfs", &["/foss/pdks/cells.v"], config.clone());
    docker.target =
        serde_json::from_value(json!({"kind": "docker", "image": "x", "mounts": []})).unwrap();
    assert!(fixture.preflight(docker).ready);
    let local = project("orfs", &["/does/not/exist.v"], config);
    assert!(!fixture.preflight(local).ready);

    // Schematics have no top module in the sources.
    let mut analog = project("spice", &[], json!({}));
    analog.domain = DesignDomain::Analog;
    assert!(fixture.preflight(analog).issues.is_empty());
}

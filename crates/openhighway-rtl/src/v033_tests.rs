//! Tests of project creation and of the testbench inspector.

use openhighway_core::{
    CoreError, CreateProjectRequest, DesignDomain, ExecutionTargetConfig,
    InspectTestbenchesRequest, OpenedProject, PreflightRequest, ProjectManifest, Result,
    TestbenchInfo,
};
use openhighway_workspace::{ProjectScope, ProjectStore, Workspace};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

const PKG: &str = "package core_pkg; parameter int W = 8; endpackage\n";
const FIFO: &str = "module core_fifo import core_pkg::*; (input clk, input [W-1:0] d, output [W-1:0] q);\nendmodule\n";
const FRONTEND: &str = "module frontend_core import core_pkg::*; (input clk, output [W-1:0] q);\n  core_fifo u_fifo (.clk(clk), .d('0), .q(q));\nendmodule\n";
const TOP: &str = "`include \"defs.svh\"\nmodule soc_top (input logic clk, input logic rst_n, output logic [7:0] q);\n  frontend_core u_front (.clk, .q);\n  other_ip #(.N(2)) u_ip ();\nendmodule\n";
const STUB: &str = "module frontend_core (input clk, output [7:0] q); endmodule\n";
const SCOREBOARD: &str =
    "module core_scoreboard (input clk, input [7:0] q);\n  initial $display(\"sb\");\nendmodule\n";
const TB_FRONTEND: &str = "module tb_frontend_core;\n  logic clk; logic [7:0] q; int n;\n  frontend_core dut (.clk(clk), .q(q));\n  core_scoreboard u_sb (.clk(clk), .q(q));\n  initial begin\n    if ($test$plusargs(\"DUMP_VCD\")) begin $dumpfile(\"a.vcd\"); $dumpvars; end\n    if (!$value$plusargs(\"N_CYCLES=%0d\", n)) n = 5;\n    if ($test$plusargs(\"DUMP_VCD\")) $display(n);\n    $finish;\n  end\nendmodule\n";
const TB_TOP: &str = "module tb_soc_top;\n  logic clk, rst_n; logic [7:0] q;\n  soc_top dut (.*);\n  initial #10 $finish;\nendmodule\n";
const TB_OLD: &str = "module tb_old; soc_top dut (); initial $finish; endmodule\n";

const DESIGN: [(&str, &str); 11] = [
    ("rtl/a_top.sv", TOP),
    ("rtl/core_fifo.sv", FIFO),
    ("rtl/frontend_core.sv", FRONTEND),
    ("rtl/defs.svh", "`define X 1\n"),
    ("rtl/legacy/a_stub.sv", STUB),
    ("rtl/pkg/core_pkg.sv", PKG),
    ("tb/core_scoreboard.sv", SCOREBOARD),
    ("tb/legacy/tb_soc_stub.sv", TB_OLD),
    ("tb/tb_frontend_core.sv", TB_FRONTEND),
    ("tb/tb_soc_top.sv", TB_TOP),
    ("constraints/mychip.sdc", "create_clock clk\n"),
];

/// Directory next to the test program. Projects cannot be created in one for temporary files.
struct Fixture {
    base: PathBuf,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let program = std::env::current_exe().unwrap();
        let name = format!("openhighway-v033-{}-{count}", std::process::id());
        let base = program.parent().unwrap().join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("ws")).unwrap();
        let fixture = Self {
            base: base.canonicalize().unwrap(),
        };
        files
            .iter()
            .for_each(|(path, text)| fixture.put(path, text));
        fixture
    }

    fn root(&self) -> PathBuf {
        self.base.join("ws")
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn store(&self, scope: ProjectScope) -> ProjectStore {
        ProjectStore::new(self.root(), scope, self.base.join("recent.json"))
    }

    fn create(&self, request: &CreateProjectRequest) -> Result<OpenedProject> {
        create_project(&self.store(ProjectScope::Workspace), request)
    }

    fn inspect(&self, project: &ProjectManifest) -> Vec<TestbenchInfo> {
        let request = InspectTestbenchesRequest {
            project: project.clone(),
            extra_paths: vec![],
        };
        let workspace = Workspace::open(&self.root()).unwrap();
        inspect_testbenches(&workspace, &request)
            .unwrap()
            .testbenches
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn request(destination: &str, imports: &[&str]) -> CreateProjectRequest {
    CreateProjectRequest {
        name: "My Chip".into(),
        destination_dir: destination.into(),
        domain: DesignDomain::Digital,
        backend_id: "orfs".into(),
        pdk: "sky130hd".into(),
        top_module: None,
        clock_port: None,
        target: Some(ExecutionTargetConfig::Local { tool_root: None }),
        import_paths: imports.iter().map(|p| p.to_string()).collect(),
        copy_sources: true,
    }
}

fn project(sources: &[&str], top: &str) -> ProjectManifest {
    serde_json::from_value(json!({
        "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
        "top_module": top, "source_files": sources, "target": {"kind": "local"}, "config": {}, "macros": [],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
    }))
    .unwrap()
}

#[test]
fn created_projects_have_a_directory_of_their_own() {
    let fixture = Fixture::new(&DESIGN);
    fixture.put("rtl/notes.txt", "x");
    fixture.put("rtl/.git/config.v", "module hidden; endmodule");
    let opened = fixture
        .create(&request("designs/mychip", &["rtl", "tb", "constraints"]))
        .unwrap();
    let project = &opened.project;
    assert_eq!(opened.path, "designs/mychip/my_chip.ohw");
    assert!(project.id.starts_with("my_chip-"));
    assert!(opened.runs.is_empty());
    assert_eq!(project.top_module, "soc_top");
    assert_eq!(project.config["clock_port"], "clk");
    let sdc = "designs/mychip/constraints/mychip.sdc";
    assert_eq!(project.config["custom_sdc_file"], sdc);
    assert_eq!(
        project.source_files,
        [
            "include/defs.svh",
            "rtl/pkg/core_pkg.sv",
            "rtl/a_top.sv",
            "rtl/core_fifo.sv",
            "rtl/frontend_core.sv"
        ]
        .map(|name| format!("designs/mychip/sources/{name}"))
    );
    assert_eq!(
        project.sim_files,
        [
            "legacy/tb_soc_stub.sv",
            "tb_frontend_core.sv",
            "tb_soc_top.sv",
            "core_scoreboard.sv"
        ]
        .map(|name| format!("designs/mychip/sim/{name}"))
    );
    let dir = fixture.root().join("designs/mychip");
    for file in project.source_files.iter().chain(&project.sim_files) {
        assert!(fixture.root().join(file).is_file(), "{file}");
    }
    assert!(dir.join("logs").is_dir() && dir.join("outputs").is_dir());
    // An old version of a module that is there again would only break the synthesis.
    assert!(dir.join("sources/rtl/legacy/a_stub.sv").is_file());
    assert!(!dir.join("sources/rtl/notes.txt").exists());

    // Another one there would replace the first.
    let again = fixture.create(&request("designs/mychip", &[]));
    assert!(matches!(again, Err(CoreError::Conflict(_))));
    // Two projects never share their results.
    let other = fixture.create(&request("designs/other", &[])).unwrap();
    assert_ne!(other.project.id, project.id);
    assert_eq!(other.project.top_module, "");
    assert!(other.project.source_files.is_empty());
}

#[test]
fn what_the_request_says_wins_over_what_is_detected() {
    let fixture = Fixture::new(&DESIGN);
    let mut request = request("p", &["rtl/core_fifo.sv", "rtl/a_top.sv"]);
    request.backend_id = "librelane".into();
    request.top_module = Some("core_fifo".into());
    request.clock_port = Some("my_clk".into());
    let project = fixture.create(&request).unwrap().project;
    assert_eq!(project.top_module, "core_fifo");
    assert_eq!(project.config["CLOCK_PORT"], "my_clk");
    assert!(!project.config.contains_key("PNR_SDC_FILE"));
}

#[test]
fn files_with_the_same_name_keep_their_directories() {
    let a = "module a (input clk); endmodule\n";
    let files = [
        ("x/top.v", "module top (input clk); endmodule\n"),
        ("x/one/cell.v", a),
        ("x/two/Cell.v", "module b (input clk); endmodule\n"),
        ("y/one/cell.v", "module c (input clk); endmodule\n"),
        ("z/z.v", "`include \"inc/z.vh\"\nmodule z; endmodule\n"),
        ("z/inc/z.vh", "// z\n"),
    ];
    let fixture = Fixture::new(&files);
    let opened = fixture.create(&request("p", &["x", "y", "z"])).unwrap();
    let mut sources = opened.project.source_files;
    sources.sort();
    assert_eq!(
        sources,
        [
            "p/sources/rtl/inc/z.vh",
            "p/sources/rtl/one/cell.v",
            "p/sources/rtl/top.v",
            "p/sources/rtl/two/Cell.v",
            "p/sources/rtl/y/one/cell.v",
            "p/sources/rtl/z.v"
        ]
    );
    let copied = std::fs::read_to_string(fixture.root().join("p/sources/rtl/one/cell.v"));
    assert_eq!(copied.unwrap(), a);
}

/// The files of a project directory, without the project file.
fn files_in(fixture: &Fixture, dir: &str) -> Vec<String> {
    fn collect(root: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => collect(root, &path, found),
                false => found.push(path.strip_prefix(root).unwrap().to_str().unwrap().into()),
            }
        }
    }
    let (root, mut found) = (fixture.root().join(dir), Vec::new());
    collect(&root, &root, &mut found);
    found.retain(|path| !path.ends_with(".ohw"));
    found.sort();
    found
}

#[test]
fn imported_directories_keep_their_structure() {
    let module = |name: &str| format!("module {name} (input clk); endmodule\n");
    let (foo, bar) = (module("foo"), module("bar"));
    let bus = format!("`include \"../bus/defs.vh\"\n{}", module("bus"));
    let files = [
        ("plain/A/foo.sv", &foo[..]),
        ("plain/B/bar.sv", &bar),
        ("plain/B/size.svh", "`define SIZE 1\n"),
        (
            "plain/tb/tb_foo.sv",
            "module tb_foo; foo dut (); initial $finish; endmodule\n",
        ),
        (
            "plain/my core/baz.sv",
            "module baz (input clk); endmodule\n",
        ),
        ("nested/rtl/bus.v", &bus),
        ("nested/bus/defs.vh", "`include \"more.vh\"\n"),
        ("nested/bus/more.vh", "\n"),
        (
            "twins/a/a.v",
            "`include \"twin.vh\"\nmodule a (input clk); endmodule\n",
        ),
        ("twins/a/twin.vh", "`define TWIN 1\n"),
        (
            "twins/b/b.v",
            "`include \"twin.vh\"\nmodule b (input clk); endmodule\n",
        ),
        ("twins/b/twin.vh", "`define TWIN 2\n"),
        ("more/foo.sv", "module more_foo (input clk); endmodule\n"),
        ("more/B/x.v", "module x (input clk); endmodule\n"),
    ];
    let fixture = Fixture::new(&files);
    let created = |dir: &str, imports: &[&str]| {
        let opened = fixture.create(&request(dir, imports)).unwrap();
        let project = &opened.project;
        for file in project.source_files.iter().chain(&project.sim_files) {
            assert!(fixture.root().join(file).is_file(), "{file}");
        }
        files_in(&fixture, dir)
    };
    assert_eq!(
        created("p", &["plain"]),
        [
            "sim/tb_foo.sv",
            "sources/include/size.svh",
            "sources/rtl/A/foo.sv",
            "sources/rtl/B/bar.sv",
            // The tools do not support spaces.
            "sources/rtl/my_core/baz.sv",
        ]
    );
    // `include "../bus/defs.vh"` still finds it.
    assert_eq!(
        created("q", &["nested"]),
        [
            "sources/rtl/bus/defs.vh",
            "sources/rtl/bus/more.vh",
            "sources/rtl/rtl/bus.v",
        ]
    );
    // Each file gets the header next to it.
    assert_eq!(
        created("r", &["twins"]),
        [
            "sources/rtl/a/a.v",
            "sources/rtl/a/twin.vh",
            "sources/rtl/b/b.v",
            "sources/rtl/b/twin.vh",
        ]
    );
    // A directory moves as a whole if one of its files would replace another.
    assert_eq!(
        created("s", &["plain/A", "more"]),
        [
            "sources/rtl/foo.sv",
            "sources/rtl/more/B/x.v",
            "sources/rtl/more/foo.sv",
        ]
    );
}

#[test]
fn single_files_are_sorted_by_their_role() {
    let files = [
        (
            "a/top.v",
            "`include \"bus/defs.vh\"\nmodule top (input clk); cell_a u (); endmodule\n",
        ),
        ("a/bus/defs.vh", "\n"),
        ("a/size.svh", "\n"),
        ("a/cell.v", "module cell_a (); endmodule\n"),
        ("b/Cell.v", "module cell_b (); endmodule\n"),
        (
            "b/tb.v",
            "module tb; top dut (); initial $finish; endmodule\n",
        ),
        (
            "b/amp.spice",
            ".include \"bias.inc\"\n.subckt amp a b\n.ends\n",
        ),
        ("b/bias.inc", "* bias\n"),
        ("b/amp.sym", "v {xschem version=3.4.4}\n"),
        ("b/top.sdc", "create_clock [get_ports clk]\n"),
        ("b/rom.hex", "00\n"),
    ];
    let fixture = Fixture::new(&files);
    let mut request = request("p", &files.map(|(path, _)| path));
    request.domain = DesignDomain::MixedSignal;
    let project = fixture.create(&request).unwrap().project;
    let found = files_in(&fixture, "p");
    assert_eq!(
        found,
        [
            "constraints/top.sdc",
            "sim/tb.v",
            "sources/analog/amp.spice",
            "sources/analog/amp.sym",
            "sources/analog/bias.inc",
            // `include "bus/defs.vh"` finds it in `sources/include`.
            "sources/include/bus/defs.vh",
            "sources/include/size.svh",
            "sources/rom.hex",
            "sources/rtl/a/cell.v",
            "sources/rtl/b/Cell.v",
            "sources/rtl/top.v",
        ]
    );
    let headers = openhighway_workspace::include_dirs(&project.source_files);
    let wanted = ["p/sources/include/bus", "p/sources/include"];
    assert!(
        wanted.iter().all(|dir| headers.iter().any(|h| h == dir)),
        "{headers:?}"
    );
    let dir = fixture.root().join("p");
    for part in ["sources/rtl", "sources/analog", "macros", "logs", "outputs"] {
        assert!(dir.join(part).is_dir(), "{part}");
    }
}

#[test]
fn names_in_other_scripts_do_not_collide() {
    let fixture = Fixture::new(&[]);
    let mut paths = Vec::new();
    for name in ["내 칩", "다른 칩", "칩 v2", "침 v2", "🚀", "My Chip"] {
        let mut request = request("p", &[]);
        request.name = name.into();
        let opened = fixture.create(&request).unwrap();
        assert_eq!(opened.project.name, name);
        assert!(opened.path.is_ascii(), "{}", opened.path);
        paths.push(opened.path);
        // The same one is still refused.
        let again = fixture.create(&request);
        assert!(matches!(again, Err(CoreError::Conflict(_))), "{name}");
    }
    assert!(paths[0].starts_with("p/project-"), "{paths:?}");
    assert!(paths[2].starts_with("p/v2-"), "{paths:?}");
    assert_eq!(paths[5], "p/my_chip.ohw");
}

#[test]
fn projects_never_replace_files() {
    let fixture = Fixture::new(&[
        ("rtl/a.v", "module a; endmodule"),
        ("p/sources/rtl/a.v", "module mine; endmodule"),
    ]);
    let created = fixture.create(&request("p", &["rtl"]));
    assert!(matches!(created, Err(CoreError::Conflict(_))));
    assert!(!fixture.root().join("p/my_chip.ohw").exists());
    let kept = std::fs::read_to_string(fixture.root().join("p/sources/rtl/a.v"));
    assert_eq!(kept.unwrap(), "module mine; endmodule");
    // Files that are in the project already stay where they are.
    let opened = fixture.create(&request("p", &["p/sources"])).unwrap();
    assert_eq!(opened.project.source_files, ["p/sources/rtl/a.v"]);
}

#[test]
fn sources_can_stay_where_they_are() {
    let fixture = Fixture::new(&DESIGN);
    let mut request = request("p", &["rtl/pkg", "rtl/core_fifo.sv", "tb/tb_soc_top.sv"]);
    request.copy_sources = false;
    let project = fixture.create(&request).unwrap().project;
    assert_eq!(
        project.source_files,
        ["rtl/pkg/core_pkg.sv", "rtl/core_fifo.sv"]
    );
    assert_eq!(project.sim_files, ["tb/tb_soc_top.sv"]);
    assert!(!fixture.root().join("p/sources/rtl/core_fifo.sv").exists());
}

const RAM: &str = "sky130_sram_1kbyte_1rw1r_32x256_8";

fn lef(name: &str) -> String {
    format!(
        "MACRO {name}\n CLASS BLOCK ;\n SIZE 9 BY 9 ;\n PIN vccd1\n USE POWER ;\n END vccd1\n \
         PIN vssd1\n USE GROUND ;\n END vssd1\nEND {name}\n"
    )
}

#[test]
fn memories_come_with_all_their_files() {
    let top = format!("module top (input clk); {RAM} u_ram (.clk0(clk)); endmodule");
    let model =
        format!("module {RAM} (input clk0); always @(posedge clk0) #1 $display(1); endmodule");
    let lefs = [lef(RAM), lef("unused")];
    let [gds, lib] = ["gds", "TT_1p8V_25C.lib"].map(|end| match end {
        "gds" => format!("ip/ram/{RAM}.gds"),
        end => format!("ip/ram/{RAM}_{end}"),
    });
    let (model_file, lef_file) = (format!("ip/{RAM}.v"), format!("ip/ram/{RAM}.lef"));
    let files = [
        ("rtl/top.v", top.as_str()),
        (&model_file, &model),
        (&lef_file, &lefs[0]),
        (&gds, "gds"),
        (&lib, "library (ram) {}"),
        ("ip/ram/unused.lef", &lefs[1]),
        ("ip/ram/unused.gds", "gds"),
        ("ip/cells.lib", "library (cells) {}"),
        ("ip/ram/ram.spice", "* ram"),
    ];
    let fixture = Fixture::new(&files);
    let project = fixture
        .create(&request("p", &["rtl", "ip"]))
        .unwrap()
        .project;
    assert_eq!(project.top_module, "top");
    assert_eq!(project.source_files, ["p/sources/rtl/top.v"]);
    assert_eq!(project.sim_files, [format!("p/sim/{RAM}.v")]);
    let [ram] = &project.macros[..] else {
        panic!("{:?}", project.macros);
    };
    assert_eq!(ram.name, RAM);
    assert_eq!(ram.lef_path, format!("p/macros/{RAM}.lef"));
    assert_eq!(ram.gds_path, format!("p/macros/{RAM}.gds"));
    let library = format!("p/macros/{RAM}_TT_1p8V_25C.lib");
    assert_eq!(ram.lib_path.as_deref(), Some(library.as_str()));
    let power = ram.power.as_ref().unwrap();
    assert_eq!((&*power.vdd_pin, &*power.gnd_pin), ("vccd1", "vssd1"));
    let mut copied: Vec<_> = std::fs::read_dir(fixture.root().join("p/macros"))
        .unwrap()
        .map(|file| file.unwrap().file_name())
        .collect();
    copied.sort();
    // The macro that is not used yet is there as well, but no library without a layout.
    let library = format!("{RAM}_TT_1p8V_25C.lib");
    let own = ["gds", "lef"].map(|end| format!("{RAM}.{end}"));
    assert_eq!(
        copied,
        [&own[0], &own[1], &library, "unused.gds", "unused.lef"]
    );
    let workspace = Workspace::open(&fixture.root()).unwrap();
    let found = preflight(&workspace, &PreflightRequest { project }).unwrap();
    assert!(found.ready, "{found:?}");

    // Without a layout, and where it is. Whoever chooses a file by itself needs it.
    let mut request = request("q", &["rtl", &lef_file, "ip/ram/unused.lef"]);
    request.copy_sources = false;
    let project = fixture.create(&request).unwrap().project;
    let names: Vec<_> = project
        .macros
        .iter()
        .map(|m| (&*m.name, &*m.gds_path))
        .collect();
    assert_eq!(names, [(RAM, ""), ("unused", "")]);
    assert_eq!(project.macros[0].lef_path, lef_file);
    let found = preflight(&workspace, &PreflightRequest { project }).unwrap();
    let missing = found
        .issues
        .iter()
        .filter(|i| i.code == "missing_macro_file");
    assert_eq!(missing.count(), 2);
    assert!(!found.ready);
}

#[test]
fn mixed_signal_projects_have_rtl_and_circuits() {
    let files = [
        (
            "a/top.v",
            "module top (input clk); amp u_amp (); endmodule\n",
        ),
        (
            "a/tb_top.v",
            "module tb_top; top dut (); initial $finish; endmodule\n",
        ),
        ("a/amp.spice", ".subckt amp in out\n.ends\n"),
        ("a/bias.cir", ".subckt bias in out\n.ends\n"),
        ("a/amp.sch", "v {xschem version=3.4.4}\n"),
        ("a/amp.lef", &lef("amp")),
        ("a/top.sdc", "create_clock [get_ports clk]\n"),
    ];
    let fixture = Fixture::new(&files);
    let mut request = request("p", &["a"]);
    request.domain = DesignDomain::MixedSignal;
    let project = fixture.create(&request).unwrap().project;
    let mut sources = project.source_files.clone();
    assert_eq!(sources.remove(0), "p/sources/rtl/top.v");
    sources.sort();
    assert_eq!(
        sources,
        ["amp.sch", "amp.spice", "bias.cir"].map(|name| format!("p/sources/analog/{name}"))
    );
    assert_eq!(project.sim_files, ["p/sim/tb_top.v"]);
    assert_eq!(project.top_module, "top");
    assert_eq!(project.config["clock_port"], "clk");
    assert_eq!(project.macros[0].lef_path, "p/macros/amp.lef");

    // Digital projects have no use for circuits, and circuits alone need no scan.
    request.domain = DesignDomain::Digital;
    request.destination_dir = "q".into();
    let project = fixture.create(&request).unwrap().project;
    assert_eq!(project.source_files, ["q/sources/rtl/top.v"]);
    request.domain = DesignDomain::MixedSignal;
    request.destination_dir = "r".into();
    request.import_paths = vec!["a/amp.spice".into()];
    let project = fixture.create(&request).unwrap().project;
    assert_eq!(project.source_files, ["r/sources/analog/amp.spice"]);
    assert_eq!(project.top_module, "amp");
}

#[test]
fn layouts_are_never_dropped() {
    let files = [
        ("a/top.v", "module top (input clk); endmodule\n"),
        ("a/xschem/amp.sch", "v {xschem version=3.4.4}\n"),
        ("a/xschem/amp.spice", ".subckt amp in out\n.ends\n"),
        ("a/layout/amp.GDS", "gds"),
        ("a/README.md", "# amp\n"),
        ("b/amp.spice", ".subckt amp in out\n.ends\n"),
        ("b/mag/amp.mag", "magic\n"),
        ("b/mag/mirror.mag", "magic\n"),
    ];
    let fixture = Fixture::new(&files);
    let create = |domain: DesignDomain, destination: &str, imports: &[&str]| {
        let mut request = request(destination, imports);
        request.domain = domain;
        let project = fixture.create(&request).unwrap().project;
        let mut files = files_in(&fixture, destination);
        files.retain(|file| file.to_lowercase().ends_with(".gds") || file.ends_with(".mag"));
        let setup = project.analog_setup.clone();
        (project, files, setup.and_then(|setup| setup.layout_path))
    };

    let (project, layouts, path) = create(DesignDomain::Analog, "analog", &["a"]);
    assert_eq!(layouts, ["sources/analog/layout/amp.GDS"]);
    assert_eq!(
        path.as_deref(),
        Some("analog/sources/analog/layout/amp.GDS")
    );
    // Layouts are not simulated.
    let mut sources = project.source_files;
    sources.sort();
    let dir = "analog/sources/analog/xschem";
    assert_eq!(
        sources,
        ["amp.sch", "amp.spice"].map(|f| format!("{dir}/{f}"))
    );

    let (project, layouts, path) = create(DesignDomain::MixedSignal, "mixed", &["a"]);
    assert_eq!(layouts, ["macros/amp.GDS"]);
    assert_eq!(path.as_deref(), Some("mixed/macros/amp.GDS"));
    // There is no LEF for a hard macro.
    assert!(project.macros.is_empty());

    let (project, layouts, path) = create(DesignDomain::Digital, "digital", &["a"]);
    assert_eq!((layouts, path), (vec!["macros/amp.GDS".to_string()], None));
    assert!(project.analog_setup.is_none());

    // Nobody can tell which of several is meant.
    let (_, layouts, path) = create(DesignDomain::Analog, "several", &["b"]);
    let own = ["amp.mag", "mirror.mag"].map(|file| format!("sources/analog/mag/{file}"));
    assert_eq!((layouts, path), (own.to_vec(), None));
    // One that is chosen by itself.
    let chosen = ["b/amp.spice", "b/mag/amp.mag"];
    let (_, layouts, path) = create(DesignDomain::MixedSignal, "chosen", &chosen);
    assert_eq!(layouts, ["macros/amp.mag"]);
    assert_eq!(path.as_deref(), Some("chosen/macros/amp.mag"));
}

#[test]
fn oasis_layouts_are_imported_like_gdsii() {
    let used = "module top (input clk); ram u_ram (.clk(clk)); endmodule\n";
    let files = [
        ("a/top.v", used),
        ("a/amp.spice", ".subckt amp in out\n.ends\n"),
        ("a/ram.lef", &lef("ram")),
        ("a/layout/ram.gds", "gds"),
        ("a/layout/amp.oas", "oas"),
        ("a/layout/bias.OASIS", "oasis"),
        ("a/layout/pll.gdsii", "gdsii"),
        ("a/layout/notes.txt", "none"),
    ];
    let fixture = Fixture::new(&files);
    let create = |domain: DesignDomain, destination: &str, imports: &[&str]| {
        let mut request = request(destination, imports);
        request.domain = domain;
        let project = fixture.create(&request).unwrap().project;
        let mut files = files_in(&fixture, destination);
        let is_text = |file: &String| {
            let ends = [".v", ".spice", ".lef", ".ohw"];
            ends.iter().any(|end| file.ends_with(end))
        };
        files.retain(|file| !is_text(file));
        files.sort();
        (project, files)
    };
    let layouts = ["amp.oas", "bias.OASIS", "pll.gdsii", "ram.gds"];
    let single = ["a/top.v", "a/layout/amp.oas", "a/layout/bias.OASIS"];

    // A directory, and files by themselves.
    for (domain, name) in [
        (DesignDomain::Digital, "digital"),
        (DesignDomain::MixedSignal, "mixed"),
    ] {
        let (project, files) = create(domain, name, &["a"]);
        assert_eq!(files, layouts.map(|file| format!("macros/{file}")));
        // The one with an outline is a macro, as before.
        let [ram] = &project.macros[..] else {
            panic!("{:?}", project.macros);
        };
        assert_eq!(ram.gds_path, format!("{name}/macros/ram.gds"));
        // Layouts are no sources.
        let sources = project.source_files.iter().chain(&project.sim_files);
        assert!(!sources.clone().any(|file| file.contains("macros/")));

        let (project, files) = create(domain, &format!("{name}_files"), &single);
        assert_eq!(files, ["macros/amp.oas", "macros/bias.OASIS"]);
        assert!(project.macros.is_empty());
    }

    // Circuits have their layouts next to them. Magic only reads one of these.
    let (project, files) = create(DesignDomain::Analog, "analog", &["a"]);
    let own = layouts.map(|file| format!("sources/analog/layout/{file}"));
    assert_eq!(files, own);
    let layout = project.analog_setup.unwrap().layout_path;
    let expected = "analog/sources/analog/layout/ram.gds";
    assert_eq!(layout.as_deref(), Some(expected));
    let chosen = ["a/amp.spice", "a/layout/amp.oas"];
    let (project, files) = create(DesignDomain::Analog, "analog_files", &chosen);
    assert_eq!(files, ["sources/analog/amp.oas"]);
    assert!(project.analog_setup.is_none());

    // Where they are.
    let mut request = request("linked", &["a"]);
    request.copy_sources = false;
    let project = fixture.create(&request).unwrap().project;
    assert_eq!(project.macros[0].gds_path, "a/layout/ram.gds");
}

#[test]
fn servers_only_create_projects_inside_their_workspace() {
    let fixture = Fixture::new(&DESIGN);
    std::fs::write(fixture.base.join("outside.v"), "module x; endmodule").unwrap();
    let outside = fixture.base.join("outside.v");
    let outside = outside.to_str().unwrap();
    for destination in ["../p", "/p", ".git/p", "my chip", " "] {
        let created = fixture.create(&request(destination, &[]));
        assert!(
            matches!(created, Err(CoreError::Config(_))),
            "{destination}"
        );
    }
    for import in [outside, "../outside.v"] {
        let created = fixture.create(&request("p", &[import]));
        assert!(matches!(created, Err(CoreError::Config(_))), "{import}");
    }
    let missing = fixture.create(&request("p", &["nothing.v"]));
    assert!(matches!(missing, Err(CoreError::NotFound(_))));
    // Nothing is left behind by those that failed.
    assert!(!fixture.root().join("p").exists());
}

#[test]
fn applications_create_projects_anywhere() {
    let fixture = Fixture::new(&DESIGN);
    let store = fixture.store(ProjectScope::AnyLocation);
    let destination = fixture.base.join("my chips/mychip");
    let shown = destination.to_str().unwrap();
    let rtl = fixture.root().join("rtl");
    let tb = fixture.root().join("tb/tb_soc_top.sv");
    let imports = [rtl.to_str().unwrap(), tb.to_str().unwrap()];
    let opened = create_project(&store, &request(shown, &imports)).unwrap();
    assert_eq!(Path::new(&opened.path), destination.join("my_chip.ohw"));
    assert_eq!(store.workspace_root(), destination);
    assert_eq!(opened.project.source_files[0], "sources/include/defs.svh");
    assert_eq!(opened.project.sim_files, ["sim/tb_soc_top.sv"]);
    assert_eq!(store.recent()[0].path, opened.path);
    assert!(opened.file_hash.is_some());
    assert_eq!(
        store.open(&opened.path).unwrap().file_hash,
        opened.file_hash
    );

    // Without copies, a local flow reads the sources where they are. Simulations need theirs.
    let destination = fixture.base.join("linked");
    let mut linked = request(destination.to_str().unwrap(), &imports);
    linked.copy_sources = false;
    let opened = create_project(&store, &linked).unwrap();
    let source = rtl.join("defs.svh");
    assert_eq!(Path::new(&opened.project.source_files[0]), source);
    assert_eq!(opened.project.sim_files, ["sim/tb_soc_top.sv"]);
    // A container does not see them.
    let destination = fixture.base.join("container");
    linked.destination_dir = destination.to_str().unwrap().into();
    linked.target = Some(ExecutionTargetConfig::Docker {
        image: String::new(),
        mounts: vec![],
    });
    let opened = create_project(&store, &linked).unwrap();
    assert_eq!(opened.project.source_files[0], "sources/include/defs.svh");

    let temporary = std::env::temp_dir().join("mychip");
    for wrong in [
        temporary.to_str().unwrap(),
        "relative",
        "/",
        "/a/../b",
        outside_file(&rtl),
    ] {
        let created = create_project(&store, &request(wrong, &[]));
        assert!(matches!(created, Err(CoreError::Config(_))), "{wrong}");
    }
}

fn outside_file(rtl: &Path) -> &'static str {
    let path = rtl.join("a_top.sv/project");
    String::leak(path.to_str().unwrap().into())
}

#[test]
fn testbenches_come_with_the_files_they_need() {
    let fixture = Fixture::new(&DESIGN);
    let found = fixture.inspect(&project(&[], "soc_top"));
    let paths: Vec<&str> = found.iter().map(|t| t.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "tb/tb_soc_top.sv",
            "tb/tb_frontend_core.sv",
            "tb/legacy/tb_soc_stub.sv"
        ]
    );
    let [top, frontend, old] = &found[..] else {
        unreachable!()
    };
    assert_eq!(top.target_dut.as_deref(), Some("soc_top"));
    assert_eq!(
        top.recommended_sources,
        [
            "rtl/defs.svh",
            "rtl/pkg/core_pkg.sv",
            "rtl/a_top.sv",
            "rtl/frontend_core.sv",
            "rtl/core_fifo.sv"
        ]
    );
    assert!(top.recommended_helpers.is_empty() && !top.has_dumpfile);

    assert_eq!(frontend.top_module.as_deref(), Some("tb_frontend_core"));
    assert_eq!(frontend.target_dut.as_deref(), Some("frontend_core"));
    assert_eq!(
        frontend.instantiated_modules,
        ["frontend_core", "core_scoreboard"]
    );
    assert_eq!(
        frontend.recommended_sources,
        [
            "rtl/pkg/core_pkg.sv",
            "rtl/frontend_core.sv",
            "rtl/core_fifo.sv"
        ]
    );
    assert_eq!(frontend.recommended_helpers, ["tb/core_scoreboard.sv"]);
    assert_eq!(frontend.detected_plusargs, ["DUMP_VCD", "N_CYCLES"]);
    assert!(frontend.has_dumpfile && !frontend.is_legacy);
    assert!(old.is_legacy);
}

#[test]
fn testbenches_prefer_the_files_of_the_project() {
    let fixture = Fixture::new(&DESIGN);
    let project = project(&["rtl/legacy/a_stub.sv"], "frontend_core");
    let found = fixture.inspect(&project);
    assert_eq!(found[0].path, "tb/tb_frontend_core.sv");
    assert_eq!(found[0].recommended_sources, ["rtl/legacy/a_stub.sv"]);
}

#[test]
fn testbenches_without_a_known_design() {
    let fixture = Fixture::new(&[
        ("rtl/a.v", "module a (input clk); endmodule"),
        (
            "sim/tb_unknown.v",
            "module tb_unknown; vendor_ip dut (); initial $finish; endmodule",
        ),
        (
            "sim/tb_alone.v",
            "module tb_alone; reg clk; always #5 clk = ~clk; initial begin fork join_none $finish; end endmodule",
        ),
        (
            "sim/tb_parts.v",
            "module drv (input c); endmodule\nmodule tb_parts; drv d (1'b0); initial $finish; endmodule",
        ),
        (
            "sim/tb_include.v",
            "`include \"../rtl/a.v\"\nmodule tb_include; a dut (1'b0); initial $finish; endmodule",
        ),
    ]);
    let found = fixture.inspect(&project(&["rtl/a.v"], "a"));
    let of = |name: &str| found.iter().find(|t| t.path.contains(name)).unwrap();
    // The module may be somewhere that is not known here.
    assert_eq!(of("unknown").recommended_sources, ["rtl/a.v"]);
    assert_eq!(of("unknown").target_dut, None);
    assert!(of("alone").recommended_sources.is_empty());
    assert!(of("alone").instantiated_modules.is_empty());
    assert!(of("parts").recommended_sources.is_empty());
    // It is compiled as part of the testbench already.
    assert!(of("include").recommended_sources.is_empty());
    assert_eq!(of("include").target_dut.as_deref(), Some("a"));
}

/// Two designs with the same names in one workspace, and one without a project.
#[test]
fn testbenches_of_other_projects_are_left_out() {
    let tb = |name: &str, dut: &str| {
        let text = format!("module {name}; {dut} u_dut(); helper u_helper(); endmodule");
        text.replace(
            "helper u_helper(); ",
            if dut == "top" {
                "helper u_helper(); "
            } else {
                ""
            },
        )
    };
    let (top, helper) = (
        "module top(input clk); endmodule",
        "module helper; endmodule",
    );
    let fixture = Fixture::new(&[
        ("a/rtl/top.v", top),
        ("a/tb/tb_top.v", &tb("tb_top", "top")),
        ("a/tb/tb_other.v", &tb("tb_other", "unknown_ip")),
        ("b/rtl/top.v", top),
        ("b/tb/tb_top.v", &tb("tb_top", "top")),
        ("b/tb/helper.v", helper),
        ("c/other.v", "module other(input clk); endmodule"),
        ("c/tb_other.v", &tb("tb_c", "other")),
        ("lib/sim/helper.v", helper),
    ]);
    let found = |project: &ProjectManifest| {
        let found = fixture.inspect(project).into_iter();
        found.map(|info| info.path).collect::<Vec<_>>()
    };
    let mut a = project(&["a/rtl/top.v"], "top");
    a.id = "a".into();
    let mut b = project(&["b/rtl/top.v"], "top");
    b.id = "b".into();
    let save = |path: &str, project: &ProjectManifest| {
        fixture.put(path, &serde_json::to_string(project).unwrap());
    };
    // Without a file, the project is where its sources are.
    assert_eq!(found(&a), ["a/tb/tb_top.v", "a/tb/tb_other.v"]);
    save("a/a.json", &a);
    save("b/b.json", &b);
    assert_eq!(found(&a), ["a/tb/tb_top.v", "a/tb/tb_other.v"]);
    assert_eq!(found(&b), ["b/tb/tb_top.v"]);
    // Files that no project has can be used by all of them.
    let info = &fixture.inspect(&a)[0];
    assert_eq!(info.recommended_sources, ["a/rtl/top.v"]);
    assert_eq!(info.recommended_helpers, ["lib/sim/helper.v"]);

    // What the user names is always shown.
    a.sim_files = vec!["b/tb/tb_top.v".into()];
    assert_eq!(found(&a)[0], "b/tb/tb_top.v");

    // Both in the workspace itself, where only the design tells which testbench is for whom.
    for file in ["a/a.json", "b/b.json"] {
        std::fs::remove_file(fixture.root().join(file)).unwrap();
    }
    let mut c = project(&["c/other.v"], "other");
    c.id = "c".into();
    a.sim_files.clear();
    save("a.json", &a);
    save("c.json", &c);
    assert_eq!(found(&c), ["c/tb_other.v", "a/tb/tb_other.v"]);
    assert_eq!(found(&a), ["a/tb/tb_top.v", "a/tb/tb_other.v"]);
}

#[test]
fn designs_are_found_inside_of_helpers_and_interfaces_are_added() {
    let fixture = Fixture::new(&[
        (
            "rtl/dut.sv",
            "module dut (bus_if.slave bus); leaf u_leaf (); endmodule",
        ),
        ("rtl/leaf.sv", "module leaf; assign x = `DEPTH; endmodule"),
        ("rtl/macros.sv", "`define DEPTH 4\n"),
        (
            "rtl/bus_if.sv",
            "interface bus_if (input clk); modport slave (input clk); endinterface",
        ),
        (
            "tb/harness.sv",
            "module harness; bus_if bus (clk); dut u_dut (.bus(bus)); endmodule",
        ),
        (
            "tb/tb_all.sv",
            "module tb_all; harness h (); initial $finish; endmodule",
        ),
    ]);
    let found = fixture.inspect(&project(&[], "dut"));
    let all = found.iter().find(|t| t.path == "tb/tb_all.sv").unwrap();
    assert_eq!(all.target_dut.as_deref(), Some("dut"));
    assert_eq!(
        all.recommended_sources,
        [
            "rtl/macros.sv",
            "rtl/bus_if.sv",
            "rtl/dut.sv",
            "rtl/leaf.sv"
        ]
    );
    assert_eq!(all.recommended_helpers, ["tb/harness.sv"]);
}

#[test]
fn listed_simulation_files_are_testbenches_whatever_their_name() {
    let run = "module run_all; core_fifo f (); endmodule\n";
    let fixture = Fixture::new(&[("rtl/f.sv", FIFO), ("rtl/run.sv", run), ("rtl/pkg.sv", PKG)]);
    assert!(
        fixture
            .inspect(&project(&["rtl/f.sv"], "core_fifo"))
            .is_empty()
    );
    let mut project = project(&["rtl/f.sv"], "core_fifo");
    project.sim_files = vec!["rtl/run.sv".into(), "gone.sv".into()];
    let found = fixture.inspect(&project);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].target_dut.as_deref(), Some("core_fifo"));
    assert_eq!(found[0].recommended_sources, ["rtl/pkg.sv", "rtl/f.sv"]);

    let request = InspectTestbenchesRequest {
        project,
        extra_paths: vec!["nothing".into()],
    };
    let workspace = Workspace::open(&fixture.root()).unwrap();
    let missing = inspect_testbenches(&workspace, &request);
    assert!(matches!(missing, Err(CoreError::NotFound(_))));
}

#[test]
fn ports_have_widths() {
    let files = [("p.sv", PKG), ("f.sv", FIFO)].map(|(p, t)| (p.to_string(), t.to_string()));
    let ports = module_ports(&files, "core_fifo");
    let ports: Vec<_> = ports
        .iter()
        .map(|p| (p.name.as_str(), p.direction.as_str(), p.width))
        .collect();
    assert_eq!(
        ports,
        [("clk", "input", 1), ("d", "input", 8), ("q", "output", 8)]
    );
    assert!(module_ports(&files, "nothing").is_empty());
}

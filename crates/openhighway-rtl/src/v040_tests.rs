//! Tests of designs with several clocks.

use openhighway_core::{
    CoreError, GenerateSdcRequest, PreflightRequest, PreflightResponse, ProjectManifest,
    RtlScanRequest,
};
use openhighway_workspace::Workspace;
use serde_json::{Value, json};
use std::path::PathBuf;

use super::*;

const TOP: &str = "module chip (\n  input logic spi_clk, input logic clk_i, input logic aclk, input logic jtag_tck,\n\
    input logic clk_en, input logic clk_sel_i, input logic pll_clk_lock, input logic [1:0] ext_clk,\n\
    input logic ref_clk_p, ref_clk_n, input logic rst_n, output logic out_clk\n);\nendmodule\n";
const CLOCKS: [&str; 5] = ["clk_i", "spi_clk", "ref_clk_p", "aclk", "jtag_tck"];

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("openhighway-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("rtl")).unwrap();
        std::fs::write(dir.join("rtl/chip.sv"), TOP).unwrap();
        let single = "module single (input clk, input d); endmodule";
        std::fs::write(dir.join("rtl/single.v"), single).unwrap();
        std::fs::write(dir.join("rtl/comb.v"), "module comb (input a); endmodule").unwrap();
        Self(dir)
    }

    fn workspace(&self) -> Workspace {
        Workspace::open(&self.0).unwrap()
    }

    fn preflight(&self, project: ProjectManifest) -> PreflightResponse {
        preflight(&self.workspace(), &PreflightRequest { project }).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn project(backend: &str, top: &str, config: Value) -> ProjectManifest {
    serde_json::from_value(json!({
        "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": backend,
        "top_module": top, "source_files": ["rtl/chip.sv", "rtl/single.v", "rtl/comb.v"],
        "target": { "kind": "local", "tool_root": null }, "config": config, "macros": [],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap()
}

fn request(project: ProjectManifest) -> GenerateSdcRequest {
    GenerateSdcRequest {
        project,
        clock_ports: vec![],
        default_period_ns: None,
        output_path: None,
    }
}

#[test]
fn all_clocks_are_found() {
    let dir = Dir::new("clocks");
    let scan = |path: &str| {
        let paths = vec![path.into()];
        scan(&dir.workspace(), &RtlScanRequest { paths }).unwrap()
    };
    let report = scan("rtl/chip.sv");
    assert_eq!(report.detected_clocks, CLOCKS);
    assert_eq!(report.suggested_clock_port.as_deref(), Some("clk_i"));
    assert_eq!(scan("rtl/single.v").detected_clocks, ["clk"]);
    let report = scan("rtl/comb.v");
    assert!(report.detected_clocks.is_empty() && report.suggested_clock_port.is_none());
}

#[test]
fn several_clocks_need_constraints() {
    let dir = Dir::new("multi-clock");
    std::fs::write(dir.0.join("top.sdc"), "").unwrap();
    let codes = |backend, top, config| {
        let response = dir.preflight(project(backend, top, config));
        assert!(response.ready);
        let codes = response.issues.into_iter().map(|issue| issue.code);
        codes.collect::<Vec<_>>()
    };
    let expected = ["multiple_clocks_without_sdc"];
    assert_eq!(
        codes("orfs", "chip", json!({ "clock_port": "clk_i" })),
        expected
    );
    assert_eq!(
        codes("librelane", "chip", json!({ "CLOCK_PORT": "clk_i" })),
        expected
    );
    for (backend, top, config) in [
        ("orfs", "single", json!({})),
        ("orfs", "chip", json!({ "custom_sdc_file": "top.sdc" })),
        (
            "orfs",
            "chip",
            json!({ "clock_port": "clk_i", "extra_mk_vars": { "SDC_FILE": "top.sdc" } }),
        ),
        (
            "librelane",
            "chip",
            json!({ "CLOCK_PORT": "clk_i", "PNR_SDC_FILE": "top.sdc" }),
        ),
    ] {
        assert!(
            codes(backend, top, config.clone()).is_empty(),
            "{backend} {top} {config}"
        );
    }
    let project = project("orfs", "chip", json!({ "clock_port": "clk_i" }));
    let issue = dir.preflight(project).issues.remove(0);
    assert_eq!(
        issue.title,
        "Multiple clock inputs detected without a custom SDC file"
    );
    assert!(
        issue.detail.starts_with(
            "Detected clocks: clk_i, spi_clk, ref_clk_p, aclk, jtag_tck. Single-clock"
        )
    );
    assert!(issue.quick_fix.is_none());
}

#[test]
fn starter_constraints_have_every_clock() {
    let dir = Dir::new("sdc");
    let workspace = dir.workspace();
    let project = project("orfs", "chip", json!({ "clock_period_ns": "4" }));
    let response = generate_starter_sdc(&workspace, &request(project.clone())).unwrap();
    assert_eq!(response.path, "constraints/p_chip.sdc");
    assert_eq!(response.clock_ports, CLOCKS);
    let written = std::fs::read_to_string(dir.0.join(&response.path)).unwrap();
    assert_eq!(written, response.content);
    for clock in CLOCKS {
        let line = format!("\ncreate_clock -name {clock} -period 4 [get_ports {{{clock}}}]\n");
        assert!(written.contains(&line), "{written}");
        assert!(written.contains(&format!("#   -group [get_clocks {{{clock}}}]")));
    }
    assert!(written.contains("\nset_input_delay 0.8 -clock clk_i $data_inputs\n"));
    assert!(written.contains("\n# set_clock_groups -asynchronous \\\n"));
    // ORFS takes the period for synthesis from the first line with this option.
    let first = written.find("-period").unwrap();
    assert!(written[..first].ends_with("create_clock -name clk_i "));

    // Changes of the engineer are kept, and nothing is written if nothing changes.
    generate_starter_sdc(&workspace, &request(project.clone())).unwrap();
    let path = |name: &str| dir.0.join("constraints").join(name);
    assert!(!path("p_chip.sdc.bak").exists());
    for edited in ["# mine 1", "# mine 2"] {
        std::fs::write(path("p_chip.sdc"), edited).unwrap();
        generate_starter_sdc(&workspace, &request(project.clone())).unwrap();
        assert_eq!(
            std::fs::read_to_string(path("p_chip.sdc")).unwrap(),
            written
        );
    }
    let kept = |name| std::fs::read_to_string(path(name)).unwrap();
    assert_eq!(kept("p_chip.sdc.bak"), "# mine 1");
    assert_eq!(kept("p_chip.sdc.bak2"), "# mine 2");
}

/// Two projects with the same top module.
#[test]
fn starter_constraints_are_not_shared() {
    let dir = Dir::new("sdc-projects");
    let workspace = dir.workspace();
    let of = |id: &str, period: &str| {
        let config = json!({ "clock_period_ns": period });
        let project = project("orfs", "chip", config);
        ProjectManifest {
            id: id.into(),
            ..project
        }
    };
    let generate = |project: &ProjectManifest| {
        generate_starter_sdc(&workspace, &request(project.clone())).unwrap()
    };
    let save = |path: &str, project: &ProjectManifest| {
        let text = serde_json::to_string(project).unwrap();
        workspace.write(path, &text, true).unwrap();
    };
    let (mut first, second) = (of("first", "4"), of("second", "8"));
    let paths = [generate(&first).path, generate(&second).path];
    assert_eq!(
        paths,
        ["constraints/first_chip.sdc", "constraints/second_chip.sdc"]
    );
    assert!(
        workspace
            .read_lossy(&paths[0])
            .unwrap()
            .contains("-period 4 ")
    );

    save("one/first.json", &first);
    save("two/second.json", &second);
    let paths = [generate(&first).path, generate(&second).path];
    assert_eq!(
        paths,
        ["one/constraints/chip.sdc", "two/constraints/chip.sdc"]
    );

    // A project of an earlier version keeps its file, unless another one uses it as well.
    first.source_files.push("constraints/chip.sdc".into());
    assert_eq!(generate(&first).path, "constraints/chip.sdc");
    let mut third = of("third", "2");
    third.source_files.push("constraints/chip.sdc".into());
    save("three/third.json", &third);
    assert_eq!(generate(&first).path, "one/constraints/chip.sdc");
}

#[test]
fn starter_constraints_follow_the_request() {
    let dir = Dir::new("sdc-request");
    let workspace = dir.workspace();
    let generate = |change: &dyn Fn(&mut GenerateSdcRequest)| {
        let mut request = request(project("librelane", "comb", json!({})));
        change(&mut request);
        generate_starter_sdc(&workspace, &request)
    };
    let given = generate(&|r| {
        r.clock_ports = vec!["clk[0]".into(), " clk[0] ".into()];
        r.output_path = Some("./sdc/a.sdc".into());
    });
    let given = given.unwrap();
    assert_eq!(given.path, "sdc/a.sdc");
    assert_eq!(given.clock_ports, ["clk[0]"]);
    assert!(
        given
            .content
            .contains("create_clock -name clk_0 -period 10 [get_ports {clk[0]}]")
    );
    // There is nothing to separate.
    assert!(!given.content.contains("set_clock_groups"));

    let picoseconds = generate(&|r| {
        r.project.pdk = "asap7".into();
        r.project.top_module = "chip".into();
        r.default_period_ns = Some(0.31);
    });
    assert!(picoseconds.unwrap().content.contains("-period 310 "));

    // There are no clocks in `comb`.
    let refused = |change: &dyn Fn(&mut GenerateSdcRequest)| {
        let result = generate(change);
        assert!(matches!(result, Err(CoreError::Config(_))), "{result:?}");
    };
    refused(&|_| {});
    for port in ["", "clk; exit", "a b", "[exec ls]", "$x", "a}"] {
        refused(&|r| r.clock_ports = vec![port.into()]);
    }
    for path in [
        "../a.sdc",
        "/etc/a.sdc",
        "a.tcl",
        "a b.sdc",
        "sdc",
        "$x.sdc",
    ] {
        refused(&|r| {
            r.clock_ports = vec!["clk".into()];
            r.output_path = Some(path.into());
        });
    }
    for period in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        refused(&|r| {
            r.clock_ports = vec!["clk".into()];
            r.default_period_ns = Some(period);
        });
    }
    refused(&|r| r.project.top_module = "../x".into());
}

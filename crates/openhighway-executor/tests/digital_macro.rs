//! Hard macros of finished digital blocks, with a backend that only writes small files.

use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::{
    EventStream, ExecContext, ExecutableBackend, MacroSources, MacroViews, NodeOutcome, RunManager,
    TopStraps,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const RESULTS: &str = ".openhighway-work/p/results/sky130hd/blk/base";

/// The power pins are on two layers, and `d` goes the other way round. The obstructions cover the pins, as those
/// of OpenROAD do.
const LEF: &str = "VERSION 5.8 ;\nMACRO blk\n  FOREIGN blk 0 0 ;\n  CLASS BLOCK ;\n  SIZE 20 BY 10 ;\n\
    \x20 PIN clk\n    DIRECTION INPUT ;\n    USE SIGNAL ;\n    PORT\n      LAYER met2 ;\n        RECT 1 0 1.2 0.4 ;\n    END\n  END clk\n\
    \x20 PIN d[0]\n    DIRECTION INPUT ;\n    USE SIGNAL ;\n    PORT\n      LAYER met2 ;\n        RECT 3 0 3.2 0.4 ;\n    END\n  END d[0]\n\
    \x20 PIN d[1]\n    DIRECTION INPUT ;\n    USE SIGNAL ;\n    PORT\n      LAYER met2 ;\n        RECT 5 0 5.2 0.4 ;\n    END\n  END d[1]\n\
    \x20 PIN q\n    DIRECTION OUTPUT ;\n    USE SIGNAL ;\n    PORT\n      LAYER met2 ;\n        RECT 7 0 7.2 0.4 ;\n    END\n  END q\n\
    \x20 PIN VPWR\n    DIRECTION INOUT ;\n    USE POWER ;\n    PORT\n      LAYER met4 ;\n        RECT 2 1 3.6 9 ;\n    END\n  END VPWR\n\
    \x20 PIN VPB\n    DIRECTION INOUT ;\n    USE POWER ;\n    PORT\n      LAYER nwell ;\n        RECT 0 0 20 10 ;\n    END\n  END VPB\n\
    \x20 PIN VGND\n    DIRECTION INOUT ;\n    USE GROUND ;\n    PORT\n      LAYER met4 ;\n        RECT 8 1 9.6 9 ;\n    END\n  END VGND\n\
    \x20 OBS\n    LAYER met1 ;\n     RECT 0 0 20 10 ;\n    LAYER met2 ;\n     RECT 0 0 20 10 ;\n    LAYER met4 ;\n     RECT 2 1 9.6 9 ;\n  END\n\
    END blk\nEND LIBRARY\n";
const LIBERTY: &str = "library (blk) {\n  cell (\"blk\") {\n    area : 7.5 \n    pin(\"VPWR\") {\n      direction : input;\n    }\n    pin(\"clk\") {\n      direction : input;\n    }\n  }\n}\n";
const NETLIST: &str =
    "module blk (clk,\n    q,\n    d);\n input clk;\n output q;\n input [0:1] d;\nendmodule\n";

/// A GDSII file with one cell, and a rectangle of the given width on met4.
fn gds(width: i32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut add = |kind: u16, data: &[u8]| {
        let length = data.len().next_multiple_of(2);
        bytes.extend((length as u16 + 4).to_be_bytes());
        bytes.extend(kind.to_be_bytes());
        bytes.extend(data);
        bytes.extend(vec![0; length - data.len()]);
    };
    add(0x0002, &[2, 88]);
    add(0x0102, &[0; 24]);
    add(0x0206, b"lib");
    // 1e-3 and 1e-9 in the number format of GDSII.
    let units = [0x3E41_8937_4BC6_A7F0_u64, 0x3944_B82F_A09B_5A54];
    add(0x0305, &units.map(u64::to_be_bytes).concat());
    add(0x0502, &[0; 24]);
    add(0x0606, b"blk");
    let corners = [0, 0, width, 0, width, 10_000, 0, 10_000, 0, 0];
    add(0x0800, &[]);
    add(0x0D02, &[0, 71]);
    add(0x0E02, &[0, 20]);
    add(0x1003, &corners.map(i32::to_be_bytes).concat());
    add(0x1100, &[]);
    add(0x0700, &[]);
    add(0x0400, &[]);
    bytes
}

/// Its only stages are `synth` and `finish`, which writes the layout.
struct Flow;

#[async_trait]
impl FlowBackend for Flow {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: "orfs".into(),
            display_name: String::new(),
            description: String::new(),
            supported_domains: vec![],
            supported_pdks: vec![],
        }
    }

    fn config_schema(&self) -> ConfigSchema {
        ConfigSchema {
            backend_id: "orfs".into(),
            version: "1".into(),
            sections: vec![],
        }
    }

    fn generate_config(&self, _: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        Ok(GeneratedConfigBundle {
            files: BTreeMap::new(),
        })
    }

    fn build_flow_graph(&self, _: &ProjectManifest) -> Result<FlowGraph> {
        let node = |(id, before): (&str, Option<&str>)| FlowNode {
            id: id.into(),
            label: id.into(),
            kind: NodeKind::Custom(id.into()),
            domain: DesignDomain::Digital,
            group: "g".into(),
            depends_on: before.into_iter().map(String::from).collect(),
            inputs: vec![],
            outputs: vec![],
            backend_params: BTreeMap::new(),
            status: NodeStatus::Pending,
            started_at: None,
            finished_at: None,
            produced_artifacts: vec![],
        };
        Ok(FlowGraph {
            id: "g".into(),
            backend_id: "orfs".into(),
            nodes: [("synth", None), ("finish", Some("synth"))]
                .map(node)
                .into(),
        })
    }

    fn parse_metrics(&self, _: &BTreeMap<String, String>) -> Result<RunMetrics> {
        Ok(RunMetrics::default())
    }
}

#[async_trait]
impl ExecutableBackend for Flow {
    async fn prepare(&self, _: &ExecContext) -> Result<()> {
        Ok(())
    }

    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        let setting = |key: &str| ctx.project.config.get(key).and_then(|v| v.as_u64());
        if node.id == "finish" {
            let width = setting("width").unwrap_or(20_000) as i32;
            // A run keeps the files of its own layout.
            let state = format!("database of {width}");
            let root = ctx.runtime.local_root().unwrap();
            std::fs::create_dir_all(root.join(RESULTS))?;
            std::fs::write(root.join(RESULTS).join("6_final.gds"), gds(width))?;
            std::fs::write(root.join(RESULTS).join("6_final.odb"), state)?;
        }
        let digital = DigitalMetrics {
            drc_violations: setting("drc"),
            ..DigitalMetrics::default()
        };
        Ok(NodeOutcome {
            metrics: Some(RunMetrics {
                digital: Some(digital),
                ..RunMetrics::default()
            }),
            ..NodeOutcome::default()
        })
    }

    fn macro_sources(&self, _: &ProjectManifest) -> Vec<String> {
        vec![format!("{RESULTS}/6_final.odb")]
    }

    /// The corner is the content of the database, which tells the run that it belongs to.
    async fn make_macro_views(
        &self,
        ctx: &ExecContext,
        sources: &MacroSources,
    ) -> Result<MacroViews> {
        let database = sources.file("/6_final.odb").unwrap();
        let corner = ctx.runtime.read_text_file(database).await?;
        ctx.log(LogSeverity::Info, format!("Read {database}")).await;
        let path = |name: &str| format!("{}/{name}", sources.dir);
        let mut libraries = Vec::new();
        for (name, text) in [
            ("blk.lef", LEF),
            ("slow.lib", LIBERTY),
            ("typ.lib", LIBERTY),
            ("v", NETLIST),
        ] {
            ctx.runtime.write_text_file(&path(name), text).await?;
            if let Some(corner) = name.strip_suffix(".lib").filter(|_| sources.liberty) {
                libraries.push((corner.to_string(), path(name)));
            }
        }
        Ok(MacroViews {
            lef: path("blk.lef"),
            libraries,
            netlist: Some(path("v")),
            top_straps: Some(TopStraps {
                layer: "met4",
                settings: "with less".into(),
            }),
            warnings: vec![corner],
        })
    }
}

struct Lab {
    root: PathBuf,
    manager: RunManager,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Lab {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-digital-macro-{}-{count}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(root.join("rtl")).unwrap();
        let rtl =
            "module blk #(parameter W = 2) (input clk, input [0:W-1] d, output q); endmodule\n";
        std::fs::write(root.join("rtl/blk.v"), rtl).unwrap();
        Self {
            manager: RunManager::new(root.clone(), [Arc::new(Flow) as _]),
            root,
        }
    }

    fn read(&self, path: &str) -> String {
        let bytes = std::fs::read(self.root.join(path)).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    async fn run(&self, config: serde_json::Value, target: Option<&str>) -> String {
        let mut events = self.manager.subscribe();
        let target = target.map(String::from);
        let run_id = self.manager.start_run(project(config), target).unwrap();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), events.next());
            if let AppEvent::RunFinished { record } = event.await.unwrap().unwrap()
                && record.run_id == run_id
            {
                assert!(record.succeeded);
                return run_id;
            }
        }
    }

    async fn package(
        &self,
        request: PackageDigitalMacroRequest,
    ) -> Result<PackageDigitalMacroResponse> {
        self.manager.package_digital_macro(request).await
    }
}

fn project(config: serde_json::Value) -> ProjectManifest {
    let project = json!({
        "id": "p", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
        "backend_id": "orfs", "top_module": "blk", "source_files": ["rtl/blk.v"],
        "target": {"kind": "local"}, "config": config, "macros": [],
        "created_at": Utc::now(), "updated_at": Utc::now(),
    });
    serde_json::from_value(project).unwrap()
}

fn request(more: serde_json::Value) -> PackageDigitalMacroRequest {
    let mut request = json!({ "project": project(json!({})) });
    let fields = request.as_object_mut().unwrap();
    fields.extend(more.as_object().unwrap().clone());
    serde_json::from_value(request).unwrap()
}

async fn log_of(events: &mut EventStream) -> String {
    let mut text = String::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.next());
        match event.await.unwrap().unwrap() {
            AppEvent::LogBatch { run_id, lines } if run_id == "digital-package-p" => {
                for line in lines {
                    text += &format!("{}\n", line.text);
                }
                if text.contains("Packaged '") {
                    return text;
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_finished_block_becomes_a_macro() {
    let lab = Lab::new();
    lab.run(json!({}), None).await;
    let mut events = lab.manager.subscribe();
    let result = lab.package(request(json!({}))).await.unwrap();
    let path = |name: &str| format!("macros/blk/blk.{name}");
    assert_eq!(result.macro_name, "blk");
    assert_eq!(
        [&result.lef_path, &result.gds_path],
        [&path("lef"), &path("gds")]
    );
    // The typical corner is the one that flows with a single file get.
    assert_eq!(result.lib_paths, [path("lib"), path("slow.lib")]);
    assert_eq!(result.blackbox_verilog_path, path("bb.v"));
    assert_eq!([result.width_um, result.height_um], [20.0, 10.0]);
    let reference = &result.macro_reference;
    assert_eq!(reference.kind, Some(MacroKind::Digital));
    assert_eq!(reference.name, "blk");
    assert_eq!(reference.lib_path, Some(path("lib")));
    let power = reference.power.as_ref().unwrap();
    assert_eq!(
        [power.vdd_pin.as_str(), power.gnd_pin.as_str()],
        ["VPWR", "VGND"]
    );

    let lef = lab.read(&result.lef_path);
    assert!(!lef.contains("nwell") && lef.contains("PIN VPWR"), "{lef}");
    // The obstructions stay away from the pins, which would be connected by them otherwise, and tell routers how far.
    let obstructions = lef.split_once("  OBS\n").unwrap().1;
    let on = |layer: &str| {
        let shapes = obstructions
            .split("LAYER ")
            .find(|text| text.starts_with(layer));
        shapes
            .unwrap()
            .lines()
            .skip(1)
            .map(str::trim)
            .collect::<Vec<_>>()
    };
    assert_eq!(on("met1")[0], "RECT 0 0 20 10 ;");
    assert_eq!(
        on("met2")[..6],
        [
            "RECT 0 0 0.86 0.54 ;",
            "RECT 1.34 0 2.86 0.54 ;",
            "RECT 3.34 0 4.86 0.54 ;",
            "RECT 5.34 0 6.86 0.54 ;",
            "RECT 7.34 0 20 0.54 ;",
            "RECT 0 0.54 20 10 ;"
        ]
    );
    assert_eq!(on("met4")[0], "RECT 3.9 1 7.7 9 ;");
    for rule in ["met1 ;", "met2 SPACING 0.14 ;", "met4 SPACING 0.3 ;"] {
        assert!(
            obstructions.contains(&format!("    LAYER {rule}\n")),
            "{lef}"
        );
    }
    let liberty = lab.read(&result.lib_paths[0]);
    assert!(
        !liberty.contains("VPWR") && liberty.contains("area : 200.000;"),
        "{liberty}"
    );
    let stub = lab.read(&result.blackbox_verilog_path);
    for part in [
        "(* blackbox *)",
        "module blk #(",
        "parameter W = 2",
        "input clk",
        "input [0:1] d",
        "output q",
    ] {
        assert!(stub.contains(part), "{part}: {stub}");
    }
    let layout = std::fs::read(lab.root.join(&result.gds_path)).unwrap();
    // The outline of the macro is the only addition.
    assert!(layout.len() > gds(20_000).len());

    assert!(
        result
            .warnings
            .iter()
            .any(|text| text.contains("met4") && text.contains("with less"))
    );
    let log = log_of(&mut events).await;
    assert!(
        log.contains("Read ") && log.contains("6_final.odb"),
        "{log}"
    );
    assert!(log.contains("Packaged 'blk' (20 x 10 um"), "{log}");

    // Packaging again replaces the files, unless somebody has changed them.
    let stub_path = lab.root.join(&result.blackbox_verilog_path);
    std::fs::write(&stub_path, stub + "// mine\n").unwrap();
    let again = lab.package(request(json!({}))).await.unwrap();
    assert!(
        again.warnings.iter().any(|text| text.contains("blk.bb.v")),
        "{:?}",
        again.warnings
    );
}

#[tokio::test]
async fn macros_have_the_layout_of_the_wanted_run() {
    let lab = Lab::new();
    let first = lab.run(json!({ "drc": 3 }), None).await;
    let second = lab.run(json!({ "width": 15_000 }), None).await;
    let only_synthesized = lab.run(json!({}), Some("synth")).await;

    let package = async |more| {
        let result = lab.package(request(more)).await.unwrap();
        let layout = std::fs::read(lab.root.join(&result.gds_path)).unwrap();
        let has = |width: i32| layout.windows(4).any(|bytes| bytes == width.to_be_bytes());
        // The outline is as wide as the LEF tells.
        (result.warnings.join("\n"), has(15_000), result)
    };
    let (warnings, is_second, _) = package(json!({})).await;
    assert!(
        is_second && warnings.contains("database of 15000"),
        "{warnings}"
    );
    assert!(!warnings.contains("DRC"), "{warnings}");
    let more = json!({ "run_id": second });
    assert!(package(more).await.1);
    // The database of the earlier run was replaced, but is still there with its history.
    let more = json!({
        "run_id": first, "macro_name": "cpu", "output_dir": "ip/cpu",
        "generate_liberty": false, "include_blackbox_stub": false,
    });
    let (warnings, is_second, result) = package(more).await;
    assert!(
        !is_second && warnings.contains("database of 20000"),
        "{warnings}"
    );
    assert!(warnings.contains("3 DRC violations"), "{warnings}");
    assert_eq!(result.lef_path, "ip/cpu/cpu.lef");
    assert!(lab.read("ip/cpu/cpu.lef").contains("MACRO cpu\n"));
    assert!(result.lib_paths.is_empty() && result.blackbox_verilog_path.is_empty());
    assert_eq!(result.macro_reference.lib_path, None);
    let files = std::fs::read_dir(lab.root.join("ip/cpu")).unwrap().count();
    assert_eq!(files, 2);

    let error = lab
        .package(request(json!({ "run_id": only_synthesized })))
        .await;
    let error = error.unwrap_err();
    assert!(
        matches!(&error, CoreError::Config(text) if text.contains("last stage")),
        "{error}"
    );
}

#[tokio::test]
async fn only_finished_blocks_can_be_macros() {
    let lab = Lab::new();
    let error = lab.package(request(json!({}))).await.unwrap_err();
    assert!(
        matches!(&error, CoreError::Config(text) if text.contains("no finished layout")),
        "{error}"
    );
    let error = lab
        .package(request(json!({ "run_id": "r9" })))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, CoreError::NotFound(text) if text.contains("r9")),
        "{error}"
    );
    lab.run(json!({}), None).await;
    for (more, expected) in [
        (json!({ "macro_name": "my block" }), "my block"),
        (json!({ "output_dir": "../elsewhere" }), "elsewhere"),
    ] {
        let error = lab.package(request(more)).await.unwrap_err();
        assert!(
            matches!(&error, CoreError::Config(text) if text.contains(expected)),
            "{error}"
        );
    }
    assert!(!lab.root.join("macros").exists());
}

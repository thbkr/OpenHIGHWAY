//! Verification, extraction and packaging of analog layouts with stand-ins for the tools.
#![cfg(unix)]

use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::{EventStream, RunManager};
use openhighway_workspace::{analog_verify_fingerprint, load_analog_pex};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const WORK: &str = ".openhighway-work/p";
const MATCH: &str = include_str!("../src/fixtures/lvs_good.rpt");
const MISMATCH: &str = include_str!("../src/fixtures/lvs_missing.rpt");
const SCHEMATIC: &str = "* bench\nX1 a b vdd 0 stage\nV1 vdd 0 1.8\n\
    .subckt stage in out VDD VSS\nXM1 out in VSS VSS nfet w=1 l=0.15\n.ends\n";

/// Magic checks that it gets the layout, and does what the script with the given name is for.
const MAGIC: &str = r#"
echo "$ANALOG_CELL|$ANALOG_PORTS|$ANALOG_CTHRESH|$ANALOG_RTHRESH|$ANALOG_HIDE" >> "$root/calls"
[ -f "$ANALOG_LAYOUT" ] || exit 1
if [ -f "$root/block" ]; then pwd > "$root/scratch"; touch "$root/blocked"; sleep 60; fi
flat() {
  printf '.subckt openhighway_flat vss in OUT%s\nX0 OUT in vss vss nfet w=1 l=0.15\n' "$1"
  if [ -n "$ANALOG_RTHRESH" ]; then echo 'R0 OUT OUT.t0 12.5'; fi
  printf 'C0 OUT vss 0.12f\nC1 in vss 0.02f\n.ends\n'
}
case $5 in
  cells.tcl) if [ "$ANALOG_CELL" = stage ]; then : > cells; : > boundary
    else echo "the layout has no cell '$ANALOG_CELL'" > problem; fi ;;
  drc.tcl) cp "$root/rules" report ;;
  extract.tcl) flat "$(cat "$root/more_ports")" > flat.spice ;;
  package.tcl) cp "$root/abstract" lef.lef; echo '-0.5 0' > origin
    case $ANALOG_LAYOUT in *.mag) cp "$root/layout/stage.gds" gds.gds ;; esac ;;
esac
"#;

const LEF: &str = "VERSION 5.7 ;\nMACRO stage\n  CLASS BLOCK ;\n  ORIGIN 0.000 0.000 ;\n  SIZE 20.000 BY 10.000 ;\n\
    \x20 PIN in\n    PORT\n      LAYER met1 ;\n        RECT 0.000 1.000 1.000 2.000 ;\n    END\n  END in\n\
    \x20 PIN en\n    DIRECTION INPUT ;\n    PORT\n      LAYER met1 ;\n        RECT 0.000 4.000 1.000 5.000 ;\n    END\n  END en\n\
    \x20 PIN VDD\n    USE POWER ;\n    PORT\n      LAYER met4 ;\n        RECT 0.000 8.000 20.000 10.000 ;\n    END\n  END VDD\n\
    \x20 PIN VSS\n    USE GROUND ;\n    PORT\n      LAYER met4 ;\n        RECT 0.000 0.000 20.000 2.000 ;\n    END\n  END VSS\n\
    \x20 OBS\n      LAYER li1 ;\n        RECT 0.000 0.000 20.000 10.000 ;\n  END\nEND stage\nEND LIBRARY\n";

/// A GDSII file with a rectangle on each of the layers, whose lower left corner is at (`x`, 0)
/// nanometers.
fn gds(x: i32, layers: &[[u8; 2]]) -> Vec<u8> {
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
    add(0x0606, b"stage");
    let end = x + 20_000;
    let corners = [x, 0, end, 0, end, 10_000, x, 10_000, x, 0];
    for [layer, datatype] in layers {
        add(0x0800, &[]);
        add(0x0D02, &[0, *layer]);
        add(0x0E02, &[0, *datatype]);
        add(0x1003, &corners.map(i32::to_be_bytes).concat());
        add(0x1100, &[]);
    }
    add(0x0700, &[]);
    add(0x0400, &[]);
    bytes
}

struct Workspace(PathBuf);

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Workspace {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-analog-{}-{count}", std::process::id());
        let workspace = Self(std::env::temp_dir().join(name));
        workspace.write("spice/stage.spice", SCHEMATIC);
        workspace.write("layout/stage.gds", gds(500, &[[68, 20]]));
        workspace.write("layout/stage.mag", "magic\n");
        workspace.write("rules", "stage\n------\n[INFO] COUNT: 0\n");
        workspace.write("report", MATCH);
        workspace.write("abstract", LEF);
        workspace.write("more_ports", " vdd");
        workspace.write_tool("magic", MAGIC);
        workspace.write_tool("netgen", "cp \"$root/report\" report\n");
        for pdk in ["sky130A", "gf180mcuD"] {
            let path = format!("tools/share/pdk/{pdk}/libs.tech/magic/{pdk}.magicrc");
            workspace.write(&path, "");
        }
        workspace
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        let bytes = std::fs::read(self.0.join(path));
        String::from_utf8_lossy(&bytes.unwrap_or_else(|e| panic!("{path}: {e}"))).into()
    }

    fn write_tool(&self, name: &str, script: &str) {
        let path = format!("tools/bin/{name}");
        let root = self.0.display();
        self.write(&path, format!("#!/bin/sh\nroot='{root}'\n{script}"));
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.0.join(path), executable).unwrap();
    }

    fn manager(&self) -> Arc<RunManager> {
        Arc::new(RunManager::new(self.0.clone(), []))
    }

    fn project(&self) -> ProjectManifest {
        ProjectManifest {
            id: "p".into(),
            name: "Demo".into(),
            domain: DesignDomain::Analog,
            pdk: "sky130A".into(),
            backend_id: "spice".into(),
            top_module: "stage".into(),
            source_files: vec!["spice/stage.spice".into()],
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local {
                tool_root: Some(self.0.join("tools").to_str().unwrap().into()),
            },
            config: BTreeMap::new(),
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn verify(&self) -> AnalogVerifyRequest {
        AnalogVerifyRequest {
            project: self.project(),
            layout_path: "layout/stage.gds".into(),
            cell_name: None,
            schematic_path: None,
            run_drc: true,
            run_lvs: true,
        }
    }

    fn pex(&self, mode: PexMode) -> AnalogPexRequest {
        AnalogPexRequest {
            project: self.project(),
            layout_path: "layout/stage.gds".into(),
            cell_name: None,
            mode,
            cthresh_ff: None,
            rthresh_ohm: None,
            output_path: None,
        }
    }

    fn package(&self) -> PackageAnalogMacroRequest {
        PackageAnalogMacroRequest {
            project: self.project(),
            layout_path: "layout/stage.gds".into(),
            macro_name: None,
            output_dir: None,
            pins: vec![],
            add_obstructions: true,
            leakage_power_mw: None,
        }
    }

    /// Waits until a tool runs that does not end by itself.
    async fn wait_until_blocked(&self) {
        let blocked = self.0.join("blocked");
        for _ in 0..1000 {
            if blocked.exists() {
                std::fs::remove_file(blocked).unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no tool was started");
    }

    /// The directory that the blocked tool ran in.
    fn scratch(&self) -> PathBuf {
        PathBuf::from(self.read("scratch").trim())
    }
}

/// All lines of a log up to one with the given start.
async fn log(events: &mut EventStream, id: &str, node: &str, end: &str) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();
    while !texts.last().is_some_and(|text| text.starts_with(end)) {
        let event = tokio::time::timeout(Duration::from_secs(20), events.next()).await;
        let Ok(Some(AppEvent::LogBatch { run_id, lines })) = event else {
            panic!("{event:?} after {texts:?}");
        };
        assert_eq!(run_id, id);
        assert!(lines.iter().all(|l| l.node_id.as_deref() == Some(node)));
        texts.extend(lines.into_iter().map(|line| line.text));
    }
    texts
}

#[tokio::test]
async fn layouts_are_checked_and_compared() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    let result = manager.run_analog_verify(workspace.verify()).await.unwrap();
    assert!(result.supported && result.passed, "{result:?}");
    assert_eq!(result.pdk_mapped.as_deref(), Some("sky130A"));
    assert_eq!(result.cell_name, "stage");
    let (drc, lvs) = (result.drc.unwrap(), result.lvs.unwrap());
    assert!(drc.passed && drc.rules.is_empty() && lvs.passed);
    let reports = [("drc", drc.report_path), ("lvs", lvs.report_path)];
    for (name, path) in reports {
        let path = path.unwrap();
        assert_eq!(path, format!("{WORK}/analog-verify/{name}.rpt"));
        // The check of another cell replaces only the first one.
        let kept = format!("{WORK}/analog-verify/stage_{name}.rpt");
        assert_eq!(workspace.read(&kept), workspace.read(&path));
    }
    assert_eq!(
        workspace.read(&format!("{WORK}/analog-verify/lvs.rpt")),
        MATCH
    );
    let texts = log(
        &mut events,
        "analog-verify-p",
        "analog_verify",
        "Verification ",
    )
    .await;
    let text = texts.join("\n");
    for step in [
        "Checking design rules with Magic (sky130A)",
        "Comparing layout vs schematic",
    ] {
        assert!(text.contains(step), "{text}");
    }
    assert!(text.contains("Verification passed after"), "{text}");
    // Magic makes ports of the labels with these names.
    assert!(workspace.read("calls").contains("stage|in out VDD VSS|"));

    workspace.write(
        "rules",
        "stage\n------\nMetal spacing < 0.14um (met1.2)\n------\n 1um 1um 2um 2um\n 3um 1um 4um 2um\n------\n\
         [INFO] COUNT: 2\n",
    );
    workspace.write("report", MISMATCH);
    let result = manager.run_analog_verify(workspace.verify()).await.unwrap();
    assert!(!result.passed);
    let (drc, lvs) = (result.drc.unwrap(), result.lvs.unwrap());
    assert_eq!((drc.passed, drc.violation_count), (false, 2));
    assert_eq!(drc.rules[0].rule, "Metal spacing < 0.14um (met1.2)");
    assert!(!lvs.passed && lvs.error_count > 0 && !lvs.mismatches.is_empty());
    log(
        &mut events,
        "analog-verify-p",
        "analog_verify",
        "Verification failed",
    )
    .await;

    // Only what was asked for.
    let request = AnalogVerifyRequest {
        run_drc: false,
        layout_path: "layout/stage.mag".into(),
        ..workspace.verify()
    };
    workspace.write("report", MATCH);
    let result = manager.run_analog_verify(request.clone()).await.unwrap();
    assert!(result.passed && result.drc.is_none() && result.lvs.is_some());
    let request = AnalogVerifyRequest {
        run_lvs: false,
        ..workspace.verify()
    };
    let result = manager.run_analog_verify(request).await.unwrap();
    assert!(!result.passed && result.drc.is_some() && result.lvs.is_none());
}

#[tokio::test]
async fn results_tell_which_inputs_they_have() {
    let workspace = Workspace::new();
    let request = workspace.verify();
    let result = workspace
        .manager()
        .run_analog_verify(request.clone())
        .await
        .unwrap();
    let made = result.sources_fingerprint.unwrap();
    let saved = workspace.read(&format!("{WORK}/analog_verify.json"));
    let saved: AnalogVerifyResult = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved.sources_fingerprint.as_ref(), Some(&made));

    let mut project = request.project;
    let setup = project.analog_setup.get_or_insert_default();
    setup.layout_path = Some(request.layout_path.clone());
    let now = |project: &ProjectManifest| {
        let now = analog_verify_fingerprint(&workspace.0, project).unwrap();
        now.unwrap() == made
    };
    assert!(now(&project));
    // Settings of the digital flow do not matter, but the layout does.
    project
        .config
        .insert("core_utilization".into(), serde_json::json!(31));
    assert!(now(&project));
    let mut layout = std::fs::read(workspace.0.join(&request.layout_path)).unwrap();
    layout.push(0);
    std::fs::write(workspace.0.join(&request.layout_path), layout).unwrap();
    assert!(!now(&project));
}

#[tokio::test]
async fn the_latest_extraction_is_kept_with_its_inputs() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let latest = || load_analog_pex(&workspace.0, "p").unwrap();
    assert!(latest().is_none());
    let request = workspace.pex(PexMode::COnly);
    let result = manager.extract_analog_pex(request.clone()).await.unwrap();
    let made = result.sources_fingerprint.clone().unwrap();
    assert_eq!(
        serde_json::json!(latest().unwrap()),
        serde_json::json!(result)
    );
    // The same as for a check of the same layout, so that both become outdated together.
    let verified = manager.run_analog_verify(workspace.verify()).await.unwrap();
    assert_eq!(verified.sources_fingerprint.as_ref(), Some(&made));
    let mut project = request.project.clone();
    project.analog_setup.get_or_insert_default().layout_path = Some(request.layout_path.clone());
    let now = || analog_verify_fingerprint(&workspace.0, &project).unwrap();
    assert_eq!(now(), Some(made.clone()));
    let layout = workspace.0.join(&request.layout_path);
    let mut bytes = std::fs::read(&layout).unwrap();
    bytes.push(0);
    std::fs::write(&layout, bytes).unwrap();
    assert_ne!(now(), Some(made.clone()));
    // It still tells which inputs it was made of.
    assert_eq!(latest().unwrap().sources_fingerprint, Some(made));

    // One that fails does not replace it, and a clean build removes it.
    let mut failing = request.clone();
    failing.layout_path = "layout/none.gds".into();
    manager.extract_analog_pex(failing).await.unwrap_err();
    assert!(latest().is_some());
    manager.clean_project("p".into(), true).await.unwrap();
    assert!(latest().is_none());
}

#[tokio::test]
async fn schematics_are_exported_with_xschem() {
    let workspace = Workspace::new();
    workspace.write(
        "spice/stage.sch",
        "v {xschem version=3.4.5 file_version=1.2}\n",
    );
    workspace.write_tool(
        "xschem",
        "printf '.subckt stage out in vdd vss\\nXM1 out in vss vss nfet w=1 l=0.15\\n.ends\\n' > \"$XSCHEM_DIR/stage.spice\"\n",
    );
    let mut request = workspace.pex(PexMode::COnly);
    request.project.source_files = vec!["spice/stage.sch".into()];
    let result = workspace.manager().extract_analog_pex(request).await;
    let result = result.unwrap();
    assert_eq!(result.schematic_ports, ["out", "in", "vdd", "vss"]);
    assert!(result.port_order_matched, "{result:?}");
}

#[tokio::test]
async fn parasitics_are_extracted_for_the_testbench() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    let result = manager
        .extract_analog_pex(workspace.pex(PexMode::COnly))
        .await;
    let result = result.unwrap();
    assert!(result.supported && result.port_order_matched, "{result:?}");
    assert_eq!(result.warnings, [""; 0]);
    assert_eq!((result.parasitic_caps, result.parasitic_resistors), (2, 0));
    assert_eq!(
        result.pex_netlist_path,
        format!("{WORK}/pex/stage_pex_c_only.spice")
    );
    assert_eq!(result.schematic_ports, ["in", "out", "VDD", "VSS"]);
    assert_eq!(result.extracted_ports, ["vss", "in", "OUT", "vdd"]);
    let netlist = workspace.read(&result.pex_netlist_path);
    assert!(
        netlist.contains("\n.subckt stage in OUT vdd vss\n"),
        "{netlist}"
    );
    log(
        &mut events,
        "analog-pex-p",
        "analog_pex",
        "Extracted 2 capacitors",
    )
    .await;

    let request = AnalogPexRequest {
        cthresh_ff: Some(0.5),
        rthresh_ohm: Some(2.0),
        output_path: Some("pex/mine.spice".into()),
        ..workspace.pex(PexMode::Rc)
    };
    let result = manager.extract_analog_pex(request).await.unwrap();
    assert_eq!((result.parasitic_caps, result.parasitic_resistors), (2, 1));
    assert_eq!(result.pex_netlist_path, "pex/mine.spice");
    assert!(
        workspace
            .read("pex/mine.spice")
            .contains("R0 OUT OUT.t0 12.5")
    );
    let calls = workspace.read("calls");
    assert!(
        calls.contains("|0.01||\n") && calls.contains("|0.5|2|\n"),
        "{calls}"
    );

    // A label is missing.
    workspace.write("more_ports", "");
    let result = manager.extract_analog_pex(workspace.pex(PexMode::Rc)).await;
    let result = result.unwrap();
    assert!(!result.port_order_matched);
    assert!(result.warnings[0].contains("no ports VDD"), "{result:?}");
    let netlist = workspace.read(&result.pex_netlist_path);
    assert!(netlist.contains(".subckt stage vss in OUT\n"), "{netlist}");
    // Nothing to compare the ports to.
    let mut request = workspace.pex(PexMode::Rc);
    request.project.source_files.clear();
    let result = manager.extract_analog_pex(request).await.unwrap();
    assert!(!result.port_order_matched && !result.warnings.is_empty());
}

#[tokio::test]
async fn layouts_become_macros() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let mut events = manager.subscribe();
    let made = manager
        .package_analog_macro(workspace.package())
        .await
        .unwrap();
    assert_eq!((made.width_um, made.height_um), (20.0, 10.0));
    assert_eq!(made.gds_path, "macros/stage/stage.gds");
    // The corner is at (0, 0), like that of the abstract view, and LibreLane needs an outline.
    let expected = gds(0, &[[68, 20], [235, 4]]);
    assert_eq!(
        std::fs::read(workspace.0.join(&made.gds_path)).unwrap(),
        expected
    );
    let roles: Vec<(&str, MacroPinRole)> = made
        .pins
        .iter()
        .map(|pin| (pin.name.as_str(), pin.role))
        .collect();
    use MacroPinRole::{AnalogIo, DigitalIn, Ground, Power};
    let expected = [
        ("in", AnalogIo),
        ("en", DigitalIn),
        ("VDD", Power),
        ("VSS", Ground),
    ];
    assert_eq!(roles, expected);
    let reference = &made.macro_reference;
    assert_eq!(
        reference.lib_path.as_deref(),
        Some("macros/stage/stage.lib")
    );
    let power = reference.power.as_ref().unwrap();
    assert_eq!(
        (
            power.vdd_pin.as_str(),
            power.gnd_pin.as_str(),
            power.connect_pdn
        ),
        ("VDD", "VSS", true)
    );
    // The schematic has one more.
    assert!(
        made.warnings.iter().any(|w| w.contains("no pins out")),
        "{made:?}"
    );
    let stub = workspace.read(&made.blackbox_verilog_path);
    assert!(stub.contains("(* blackbox *)\nmodule stage"), "{stub}");
    let lib = workspace.read(&made.lib_path);
    assert!(
        lib.contains(r#"pg_pin ("VDD")"#) && lib.contains("cell_leakage_power : 0.1"),
        "{lib}"
    );
    let texts = log(
        &mut events,
        "analog-package-p",
        "analog_package",
        "Packaged ",
    )
    .await;
    assert!(
        texts.last().unwrap().contains("(20 x 10 um, 4 pins)"),
        "{texts:?}"
    );

    // What users have changed is kept.
    workspace.write(&made.lib_path, lib.replace(": 0.1;", ": 0.2;"));
    let request = PackageAnalogMacroRequest {
        layout_path: "layout/stage.mag".into(),
        add_obstructions: false,
        ..workspace.package()
    };
    let again = manager.package_analog_macro(request).await.unwrap();
    assert_eq!(
        workspace
            .read(&again.lib_path)
            .lines()
            .skip(1)
            .collect::<Vec<_>>(),
        lib.lines().skip(1).collect::<Vec<_>>()
    );
    assert!(workspace.0.join("macros/stage/stage.lib.bak").exists());
    assert!(!workspace.0.join("macros/stage/stage.bb.v.bak").exists());
    let calls = workspace.read("calls");
    assert!(
        calls.contains("|||1\n") && calls.contains("VSS|||\n"),
        "{calls}"
    );

    let elsewhere = PackageAnalogMacroRequest {
        output_dir: Some("ip/analog".into()),
        ..workspace.package()
    };
    let made = manager
        .package_analog_macro(elsewhere.clone())
        .await
        .unwrap();
    assert_eq!(made.lef_path, "ip/analog/stage.lef");

    // It is still there if somebody moves the files to where earlier versions put them.
    std::fs::rename(
        workspace.0.join("macros/stage"),
        workspace.0.join("macros/p_stage"),
    )
    .unwrap();
    let moved = manager.package_analog_macro(workspace.package()).await;
    assert_eq!(moved.unwrap().gds_path, "macros/p_stage/stage.gds");
    std::fs::rename(
        workspace.0.join("macros/p_stage"),
        workspace.0.join("macros/stage"),
    )
    .unwrap();

    // Another project with a macro of the same name does not replace it by default, ...
    let renamed = |w: &String| w.contains("another macro at the same place");
    let lib = workspace.read(&made.lib_path);
    let mut other = workspace.package();
    other.project.id = "q".into();
    let made = manager.package_analog_macro(other.clone()).await.unwrap();
    assert_eq!(made.gds_path, "macros/q_stage/stage.gds");
    assert!(!made.warnings.iter().any(renamed), "{:?}", made.warnings);
    // ... and the earlier one is kept otherwise.
    other.output_dir = elsewhere.output_dir.clone();
    let made = manager.package_analog_macro(other).await.unwrap();
    assert!(made.warnings.iter().any(renamed), "{:?}", made.warnings);
    assert_eq!(workspace.read("ip/analog/stage.lib.bak"), lib);
    for name in ["stage.lef.bak", "stage.gds.bak", "stage.bb.v.bak"] {
        assert!(workspace.0.join("ip/analog").join(name).exists(), "{name}");
    }
}

#[tokio::test]
async fn macros_are_next_to_their_project() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let save = |id: &str, path: &str| {
        let mut project = workspace.package().project;
        project.id = id.into();
        let file = ProjectFileEnvelope::new(project.clone());
        workspace.write(path, serde_json::to_string(&file).unwrap());
        project
    };
    let package = async |project: &ProjectManifest, output_dir: Option<&str>| {
        let request = PackageAnalogMacroRequest {
            project: project.clone(),
            output_dir: output_dir.map(String::from),
            ..workspace.package()
        };
        manager.package_analog_macro(request).await.unwrap()
    };
    let adc = save("adc", "chips/adc/adc.ohw");
    let made = package(&adc, None).await;
    assert_eq!(made.lef_path, "chips/adc/macros/stage/stage.lef");
    assert_eq!(made.macro_reference.gds_path, made.gds_path);
    // A blank one is none, and any other is relative to the workspace.
    let again = package(&adc, Some(" ")).await;
    assert_eq!(again.lef_path, made.lef_path);
    let there = package(&adc, Some("macros/stage")).await;
    assert_eq!(there.lef_path, "macros/stage/stage.lef");

    // The same macro of another project, somewhere else, in the workspace itself, and in the same directory.
    for (id, path, expected) in [
        ("dac", "chips/dac/dac.ohw", "chips/dac/macros/stage"),
        ("top", "top.ohw", "macros/top_stage"),
        ("adc2", "chips/adc/adc2.ohw", "chips/adc/macros/adc2_stage"),
    ] {
        let made = package(&save(id, path), None).await;
        assert_eq!(made.gds_path, format!("{expected}/stage.gds"));
        let is_renamed = |w: &String| w.contains("another macro");
        assert!(!made.warnings.iter().any(is_renamed), "{made:?}");
    }
    // The first one stays where it is.
    assert_eq!(package(&adc, None).await.gds_path, made.gds_path);
}

#[tokio::test]
async fn layouts_of_other_pdks_are_refused() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    let layers = [[1, 0], [5, 0], [6, 0], [8, 0]];
    std::fs::write(workspace.0.join("layout/stage.gds"), gds(0, &layers)).unwrap();
    let package = manager.package_analog_macro(workspace.package()).await;
    let verify = manager.run_analog_verify(workspace.verify()).await;
    let pex = manager
        .extract_analog_pex(workspace.pex(PexMode::COnly))
        .await;
    for error in [package.unwrap_err(), verify.unwrap_err(), pex.unwrap_err()] {
        let CoreError::Config(text) = error else {
            panic!("{error:?}");
        };
        assert!(
            text.contains("was drawn for another PDK") && text.contains("4 layers of ihp-sg13g2"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn invalid_requests_are_explained() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    workspace.write("layout/stage.txt", "");
    for (path, expected) in [
        ("../stage.gds", "config"),
        ("/etc/stage.gds", "config"),
        ("layout/stage.txt", "config"),
        ("layout/none.gds", "not found"),
    ] {
        let verify = AnalogVerifyRequest {
            layout_path: path.into(),
            ..workspace.verify()
        };
        let pex = AnalogPexRequest {
            layout_path: path.into(),
            ..workspace.pex(PexMode::COnly)
        };
        let package = PackageAnalogMacroRequest {
            layout_path: path.into(),
            ..workspace.package()
        };
        for error in [
            manager.run_analog_verify(verify).await.unwrap_err(),
            manager.extract_analog_pex(pex).await.unwrap_err(),
            manager.package_analog_macro(package).await.unwrap_err(),
        ] {
            let kind = match error {
                CoreError::Config(_) => "config",
                CoreError::NotFound(_) => "not found",
                _ => "",
            };
            assert_eq!(kind, expected, "{path}: {error:?}");
        }
    }
    let config = |error: CoreError| match error {
        CoreError::Config(text) => text,
        error => panic!("{error:?}"),
    };
    for output in ["../a.spice", "pex/a.gds", "spice/stage.spice"] {
        let request = AnalogPexRequest {
            output_path: Some(output.into()),
            ..workspace.pex(PexMode::COnly)
        };
        config(manager.extract_analog_pex(request).await.unwrap_err());
    }
    for dir in ["../macros", "/tmp/macros", "my macros"] {
        let request = PackageAnalogMacroRequest {
            output_dir: Some(dir.into()),
            ..workspace.package()
        };
        config(manager.package_analog_macro(request).await.unwrap_err());
    }
    // What Magic finds out.
    let mut request = workspace.verify();
    request.run_lvs = false;
    request.cell_name = Some("other".into());
    let text = config(
        manager
            .run_analog_verify(request.clone())
            .await
            .unwrap_err(),
    );
    assert_eq!(text, "the layout has no cell 'other'");
    request.run_lvs = true;
    let text = config(manager.run_analog_verify(request).await.unwrap_err());
    assert!(text.contains("no subcircuit 'other'"), "{text}");

    // These have no files for Magic and Netgen.
    for pdk in ["nangate45", "asap7"] {
        let mut verify = workspace.verify();
        let mut pex = workspace.pex(PexMode::Rc);
        let mut package = workspace.package();
        for project in [&mut verify.project, &mut pex.project, &mut package.project] {
            project.pdk = pdk.into();
        }
        let result = manager.run_analog_verify(verify).await.unwrap();
        assert!(!result.supported && !result.passed && result.pdk_mapped.is_none());
        let result = manager.extract_analog_pex(pex).await.unwrap();
        assert!(!result.supported && result.pex_netlist_path.is_empty());
        let text = config(manager.package_analog_macro(package).await.unwrap_err());
        assert!(text.contains(pdk), "{text}");
    }
}

#[tokio::test]
async fn a_project_has_one_job_at_a_time_that_can_be_cancelled() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    assert!(!manager.cancel_analog_verify("p").await.cancelled);
    assert!(!manager.cancel_analog_pex("p").await.cancelled);
    let is_conflict = |error: CoreError| matches!(error, CoreError::Conflict(_));
    for is_verification in [true, false] {
        workspace.write("block", "");
        let pending = tokio::spawn({
            let manager = Arc::clone(&manager);
            let (verify, pex) = (workspace.verify(), workspace.pex(PexMode::Rc));
            async move {
                match is_verification {
                    true => manager.run_analog_verify(verify).await.map(|_| ()),
                    false => manager.extract_analog_pex(pex).await.map(|_| ()),
                }
            }
        });
        workspace.wait_until_blocked().await;
        let verify = manager.run_analog_verify(workspace.verify()).await;
        assert!(is_conflict(verify.unwrap_err()));
        let pex = manager
            .extract_analog_pex(workspace.pex(PexMode::COnly))
            .await;
        assert!(is_conflict(pex.unwrap_err()));
        let cleaned = manager.clean_project("p".into(), true).await;
        assert!(is_conflict(cleaned.unwrap_err()));

        // The other kind of job is not affected, and neither are other projects.
        let start = std::time::Instant::now();
        let other = match is_verification {
            true => manager.cancel_analog_pex("p").await,
            false => manager.cancel_analog_verify("p").await,
        };
        assert!(!other.cancelled && !manager.cancel_analog_verify("q").await.cancelled);
        let cancelled = match is_verification {
            true => manager.cancel_analog_verify("p").await,
            false => manager.cancel_analog_pex("p").await,
        };
        assert!(cancelled.cancelled);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(!workspace.scratch().exists());
        let result = pending.await.unwrap();
        assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
        std::fs::remove_file(workspace.0.join("block")).unwrap();
        assert!(
            manager
                .run_analog_verify(workspace.verify())
                .await
                .unwrap()
                .passed
        );
    }
}

#[tokio::test]
async fn several_projects_and_shutdown() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    workspace.write("block", "");
    let mut others = workspace.pex(PexMode::Rc);
    others.project.id = "q".into();
    let first = tokio::spawn({
        let (manager, request) = (Arc::clone(&manager), workspace.verify());
        async move { manager.run_analog_verify(request).await.map(|_| ()) }
    });
    workspace.wait_until_blocked().await;
    let second = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.extract_analog_pex(others).await.map(|_| ()) }
    });
    workspace.wait_until_blocked().await;
    let package = tokio::spawn({
        let (manager, request) = (Arc::clone(&manager), workspace.package());
        async move { manager.package_analog_macro(request).await.map(|_| ()) }
    });
    workspace.wait_until_blocked().await;
    let again = manager.package_analog_macro(workspace.package()).await;
    assert!(matches!(again, Err(CoreError::Conflict(_))), "{again:?}");

    manager.shutdown().await;
    assert!(!workspace.scratch().exists());
    for job in [first, second, package] {
        let result = job.await.unwrap();
        assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
    }
}

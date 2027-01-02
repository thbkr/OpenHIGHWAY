//! Simulations of the extracted netlist in place of the schematic.

use super::flow::{Workspace, run};
use super::*;
use crate::post_layout::EXTRACTED;
use openhighway_core::{AnalogSetupConfig, AnalogSimView};

const TESTBENCH: &str = "* bench\n.include \"cells.spice\"\nVIN a 0 dc 0.9 ac 1\n\
    X1 a b b opamp_top\nX2 b buf\n.control\nop\nmeas dc dc_gain_db find v(b) at=0\n.endc\n";
const CELLS: &str = "* cells\n.subckt buf a\nR1 a 0 1k\n.ends\n\
    .subckt opamp_top inp inn\n+ out m=1\nE1 out 0 inp inn 1000\nRonly_schematic out 0 1k\n\
    .ends opamp_top\nRkept k 0 1\n";
/// With other ports first, and a cell that the schematic has as well.
const LAYOUT: &str = "* extracted\n.option scale=1\n.subckt buf a\nRlayout a 0 2k\n.ends\n\
    .subckt opamp_top out inn inp\nE1 out 0 inp inn 1000\nXb out buf\nC0 out inn 2f\n.ends\n";
const PEX: &str = "pex/opamp_top_pex_rc.spice";

fn setup(path: Option<&str>) -> Option<AnalogSetupConfig> {
    Some(AnalogSetupConfig {
        sim_view: AnalogSimView::PostLayoutPex,
        pex_netlist_path: path.map(String::from),
        ..Default::default()
    })
}

fn workspace(name: &str, files: &[(&str, &str)]) -> Workspace {
    let ws = Workspace::new(&format!("pex-{name}"), TESTBENCH);
    std::fs::create_dir_all(ws.root().join("pex")).unwrap();
    for (path, text) in [("spice/cells.spice", CELLS), (PEX, LAYOUT)] {
        std::fs::write(ws.root().join(path), text).unwrap();
    }
    for (path, text) in files {
        std::fs::write(ws.root().join(path), text).unwrap();
    }
    ws
}

fn post_layout(ws: &Workspace) -> ProjectManifest {
    let mut project = ws.project(&[("corners", json!("tt_25c"))]);
    project.analog_setup = setup(Some(PEX));
    project
}

#[test]
fn the_path_of_the_netlist_is_checked() {
    for (path, message) in [
        (None, "has no netlist"),
        (Some(" "), "has no netlist"),
        (Some("/etc/passwd"), "path of the post-layout netlist"),
        (Some("../other/a.spice"), "path of the post-layout netlist"),
        (Some("pex/a\"b.spice"), "path of the post-layout netlist"),
    ] {
        let mut project = sample_project();
        project.analog_setup = setup(path);
        let error = SpiceBackend::new().generate_config(&project).unwrap_err();
        assert!(matches!(error, CoreError::Config(_)), "{error}");
        assert!(error.to_string().contains(message), "{error}");
        // It does not matter as long as the schematic is simulated.
        let setup = project.analog_setup.as_mut().unwrap();
        setup.sim_view = AnalogSimView::Schematic;
        SpiceBackend::new().generate_config(&project).unwrap();
    }
}

#[tokio::test]
async fn runs_do_not_start_without_the_netlist() {
    let ws = workspace("missing", &[]);
    let mut project = post_layout(&ws);
    project.analog_setup = setup(Some("pex/other.spice"));
    let error = ws.manager().start_run(project.clone(), None).unwrap_err();
    assert!(matches!(error, CoreError::Config(_)), "{error}");
    assert!(error.to_string().contains("'pex/other.spice' is not in"));
    project.analog_setup = setup(Some(PEX));
    ws.manager().start_run(project, None).unwrap();
}

#[tokio::test]
async fn the_layout_takes_the_place_of_the_schematic() {
    let ws = workspace("swap", &[]);
    let project = post_layout(&ws);
    let done = run(&ws, project.clone()).await;
    assert!(done.record.succeeded);
    assert_eq!(done.record.metrics.extra[SIM_VIEW_KEY], "post_layout_pex");
    assert_eq!(done.record.sim_view, Some(AnalogSimView::PostLayoutPex));
    assert!(done.has_log(&format!("parasitics of its layout from {PEX}")));

    let extracted = ws.read(EXTRACTED);
    let header = extracted.find(".subckt opamp_top inp inn out m=1").unwrap();
    // Cells of the layout do not get in the way of those with the same name in the schematic.
    let inner = extracted.find(".subckt buf a\nRlayout").unwrap();
    assert!(header < inner, "{extracted}");
    assert!(extracted.contains("C0 out inn 2f"));

    let deck = ws.read("testbench.spice");
    let position = |text: &str| deck.find(text).unwrap_or_else(|| panic!("{text}: {deck}"));
    let bench = position(".include \"without_0_opamp_top.spice\"");
    assert!(position(&format!(".include \"{EXTRACTED}\"")) < bench);
    let bench = ws.read("without_0_opamp_top.spice");
    assert!(bench.contains(".include \"without_1_cells.spice\""));
    assert!(bench.contains("X1 a b b opamp_top"), "{bench}");
    let cells = ws.read("without_1_cells.spice");
    assert!(!cells.contains("Ronly_schematic"), "{cells}");
    assert!(cells.contains(".subckt buf a\nR1 a 0 1k\n.ends") && cells.contains("Rkept"));
    // Nobody's files are changed.
    let original = std::fs::read_to_string(ws.root().join("spice/cells.spice"));
    assert_eq!(original.unwrap(), CELLS);

    let mut project = project;
    let setup = project.analog_setup.as_mut().unwrap();
    setup.sim_view = AnalogSimView::Schematic;
    let done = run(&ws, project).await;
    assert_eq!(done.record.metrics.extra[SIM_VIEW_KEY], "schematic");
    assert!(!ws.read("testbench.spice").contains(EXTRACTED));
}

#[tokio::test]
async fn a_layout_of_a_cell_below_the_testbench_is_enough() {
    let ws = workspace("below", &[]);
    let mut project = post_layout(&ws);
    project.top_module = "bench".into();
    // It does not count twice if it is one of the sources as well.
    project.source_files.push(PEX.into());
    let done = run(&ws, project).await;
    assert!(done.record.succeeded);
    let deck = ws.read("testbench.spice");
    assert_eq!(deck.matches(".include").count(), 2, "{deck}");
}

#[tokio::test]
async fn a_bare_amplifier_gets_a_testbench_for_its_layout() {
    let ws = workspace("bare", &[("spice/opamp_top.spice", AMPLIFIER)]);
    let done = run(&ws, post_layout(&ws)).await;
    assert!(done.record.succeeded);
    assert!(ws.read(EXTRACTED).contains(".subckt opamp_top inp inn out"));
    assert!(!ws.read("without_0_opamp_top.spice").contains(".subckt"));
}

#[tokio::test]
async fn layouts_that_do_not_fit_are_explained() {
    let other_ports = LAYOUT.replace("opamp_top out inn inp", "opamp_top out inn vip");
    let other_cell = "* a\n.subckt mirror a b\nC1 a b 1f\n.ends\n";
    let two_cells = format!("{other_cell}.subckt pair a b\nC1 a b 1f\n.ends\n");
    for (name, text, messages) in [
        (
            "ports",
            &other_ports[..],
            [
                "other ports than the schematic",
                "only in the schematic: inp; only in the layout: vip",
            ],
        ),
        (
            "unused",
            other_cell,
            ["does not use the subcircuit 'mirror'", PEX],
        ),
        (
            "unknown",
            &two_cells,
            ["has no subcircuit 'opamp_top'", PEX],
        ),
    ] {
        let ws = workspace(name, &[(PEX, text)]);
        let done = run(&ws, post_layout(&ws)).await;
        assert!(!done.record.succeeded, "{name}");
        for message in messages {
            assert!(done.has_log(message), "{name}: {message}");
        }
    }
}

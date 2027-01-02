//! Broken connections in schematics, with messages of Xschem 3.4.8.

use super::*;

const TOP: &str = "v {xschem version=3.4.5 file_version=1.2}\n\
    C {devices/nmos4.sym} 100 0 0 0 {name=M1 model=nch w=5u l=0.18u m=1}\n\
    N 80 0 80 -100 {lab=in}\n\
    C {devices/lab_pin.sym} 80 0 0 0 {name=p1 lab=in}\n\
    C {devices/lab_pin.sym} 80 -100 0 0 {name=p2\nlab=\"other\"}\n\
    C {devices/nmos4.sym} 100 0 0 0 {name=M2 model=nch}\n";
const CELL: &str = "v {xschem version=3.4.5 file_version=1.2}\n\
    C {devices/ipin.sym} 80 0 0 0 {name=p1 lab=in}\n\
    C {devices/lab_pin.sym} 80 200 0 0 {name=p5 lab=bias[3:0]}\n";

/// The log of the node that exports `ana/tb.sch`.
fn exported(messages: &str) -> AnalyzeDiagnosticsRequest {
    let log = format!(
        "Exporting ana/tb.sch\n\
         Using run time directory XSCHEM_SHAREDIR = /foss/tools/xschem/share/xschem\n\
         Sourcing /foss/pdks/sky130A/libs.tech/xschem/xschemrc init file\n\
         setup_tcp_bespice: success : listening to TCP port: 2022\n\
         {messages}\n\
         backend 'spice' error: Xschem could not export 'ana/tb.sch'"
    );
    let mut request = simulated(&log);
    request.project.source_files = vec!["ana/tb.sch".into()];
    request.failed_node_id = Some("node".into());
    request
}

/// What is found if the workspace has the schematics `ana/tb.sch` and `ana/amp.sch`.
fn explain(request: &AnalyzeDiagnosticsRequest) -> Vec<FlowDiagnostic> {
    static NUMBER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("openhighway-schematic-{}-{number}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir_all(dir.join("ana")).unwrap();
    std::fs::write(dir.join("ana/tb.sch"), TOP).unwrap();
    std::fs::write(dir.join("ana/amp.sch"), CELL).unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    let found = analyze_in(Some(&workspace), request).diagnostics;
    std::fs::remove_dir_all(&dir).unwrap();
    for diagnostic in &found {
        assert_eq!(diagnostic.rule_id, "spice.schematic_connectivity");
    }
    found
}

/// Title, and the file and line that the fix opens.
fn places(found: &[FlowDiagnostic]) -> Vec<(&str, String)> {
    let of = |found: &FlowDiagnostic| match &found.quick_fixes[..] {
        [
            QuickFix {
                action: QuickFixAction::OpenFile { path, line },
                ..
            },
        ] => {
            assert_eq!(found.file_path.as_ref(), Some(path));
            assert_eq!(found.line_number, *line);
            format!("{path}:{}", line.unwrap_or_default())
        }
        [] => String::new(),
        fixes => panic!("{fixes:#?}"),
    };
    found.iter().map(|f| (f.title.as_str(), of(f))).collect()
}

#[test]
fn a_node_that_nothing_drives_is_named() {
    let request = exported(
        "-----------/workspace/ana/tb.sch\nError: undriven node: in\n-----------/workspace/ana/tb.sch\n",
    );
    let found = explain(&request);
    let title = "Unconnected schematic node 'in'";
    assert_eq!(places(&found), [(title, "ana/tb.sch:4".into())]);
    assert_eq!(found[0].severity, DiagnosticSeverity::Error);
    assert_eq!(found[0].node_id.as_deref(), Some("node"));
    assert_eq!(
        found[0].evidence.as_deref(),
        Some("Error: undriven node: in")
    );
    assert_eq!(
        found[0].summary,
        "In the schematic 'ana/tb.sch', nothing drives the node 'in': only inputs, such as the gate of a transistor, are connected to it. Connect it to a source, an output or an input pin of the schematic (`ipin`), or correct the label, which has to be the same wherever the node is used."
    );

    // Without the files, and without the name of the sheet.
    for message in ["undriven node: in", "Warning: floating node: in"] {
        let mut request = exported(message);
        request.project.source_files = vec!["ana/amp.sch".into(), "ana/tb.sch".into()];
        let found = analyze(&request).diagnostics;
        assert_eq!(places(&found), [(title, "ana/tb.sch:0".into())]);
    }
}

#[test]
fn each_sheet_has_its_own_nodes() {
    let request = exported(
        "-----------/home/me/ws/ana/tb.sch\n\
         Error: undriven node: in\n\
         Warning: open net: out\n\
         Error: undriven node: #net2\n\
         Error: undriven node: in\n\
         -----------/home/me/ws/ana/amp.sch\n\
         Error: undriven node: bias[0]\n\
         Error: undriven node: bias[1]\n\
         Error: undriven node: bias[2]\n\
         Error: undriven node: bias[3]\n\
         Error: undriven node: en\n\
         -----------/foss/pdks/sky130A/libs.tech/xschem/cell.sch\n\
         Error: undriven node: a\n\
         -----------/home/me/ws/ana/tb.sch\n",
    );
    let found = explain(&request);
    let title = |names| format!("Unconnected schematic {names}");
    assert_eq!(
        places(&found),
        [
            (&*title("nodes 'in' and '#net2'"), "ana/tb.sch:4".into()),
            (
                &*title("nodes 'bias[0]', 'bias[1]', 'bias[2]', 'bias[3]' and 1 more"),
                "ana/amp.sch:3".into()
            ),
            // It is not in the workspace, so that the UI cannot open it.
            (&*title("node 'a'"), String::new()),
        ]
    );
    let unnamed = "Names that start with '#net' are those of wires and pins without a label.";
    assert!(found[0].summary.ends_with(unnamed));
    assert!(!found[1].summary.contains("#net"));
    let library = "In the schematic '/foss/pdks/sky130A/libs.tech/xschem/cell.sch', nothing";
    assert!(found[2].summary.starts_with(library));
}

#[test]
fn shorts_explain_the_other_problems_of_their_nodes() {
    let request = exported(
        "-----------/workspace/ana/tb.sch\n\
         Error: undriven node: other\n\
         -----------/workspace/ana/tb.sch\n\
         Error: Net shorted: in - other\n",
    );
    let found = explain(&request);
    let title = "Shorted schematic nodes 'in' and 'other'";
    assert_eq!(places(&found), [(title, "ana/tb.sch:4".into())]);
    assert_eq!(
        found[0].evidence.as_deref(),
        Some("Error: Net shorted: in - other")
    );

    let request = exported(
        "-----------/workspace/ana/tb.sch\n\
         -----------/workspace/ana/amp.sch\n\
         Error: Instance pin shorted: in - bias\n\
         Error: Instance pin shorted: in - bias\n\
         Warning: open net: bias\n\
         Warning: shorted output node: in\n\
         Error: overlapped instance found: p5(devices/ipin.sym) -> p1\n\
         \n\
         Error: Symbol amp.sym: schematic pin: bias not in symbol\n\
         Error: Symbol amp.sym has 2 pins, its schematic has 3 pins\n\
         -----------/workspace/ana/tb.sch\n",
    );
    let found = explain(&request);
    assert_eq!(
        places(&found),
        [
            (
                "Overlapping schematic instances 'p5' and 'p1'",
                "ana/amp.sch:3".into()
            ),
            (
                "Shorted schematic nodes 'in' and 'bias'",
                "ana/amp.sch:2".into()
            ),
            (
                "Symbol 'amp' has other pins than its schematic",
                "ana/amp.sch:3".into()
            ),
        ]
    );
}

/// Version 3.4.4 checks the symbols at the end, and does not stop.
#[test]
fn older_versions_of_xschem_go_on() {
    let messages = "-----------/workspace/ana/tb.sch\n\
         Error: undriven node: in\n\
         -----------/workspace/ana/amp.sch\n\
         -----------/workspace/ana/tb.sch\n\
         Error: Symbol amp.sym: symbol pin: bias not in schematic\n";
    let mut request = exported(messages);
    let expected = [
        ("Unconnected schematic node 'in'", "ana/tb.sch:4".into()),
        (
            "Symbol 'amp' has other pins than its schematic",
            "ana/amp.sch:3".into(),
        ),
    ];
    assert_eq!(places(&explain(&request)), expected);
    for failed in [Some("sim_tt_25c".into()), None] {
        request.failed_node_id = failed;
        let found = explain(&request);
        assert_eq!(places(&found), expected);
        let is_warning = |f: &FlowDiagnostic| f.severity == DiagnosticSeverity::Warning;
        assert!(found.iter().all(is_warning));
    }
}

#[test]
fn warnings_of_xschem_count_if_nothing_else_stopped_it() {
    let messages = "-----------/workspace/ana/tb.sch\n\
         Warning: shorted output node: other\n\
         Warning: open net: in\n\
         Warning: node: vb goes nowhere\n\
         -----------/workspace/ana/tb.sch\n";
    let mut request = exported(messages);
    let found = explain(&request);
    assert_eq!(
        places(&found),
        [
            (
                "Several outputs drive the schematic node 'other'",
                "ana/tb.sch:6".into()
            ),
            (
                "Unconnected schematic nodes 'in' and 'vb'",
                "ana/tb.sch:4".into()
            ),
        ]
    );
    request.failed_node_id = None;
    assert!(explain(&request).is_empty());
}

#[test]
fn other_tools_and_messages_are_no_schematics() {
    for message in [
        "Error: undriven node:",
        "Error: Net shorted: in",
        "Sum of nodes shorted: 0 - none",
        "[INFO] tool.py:12 shorted: a - b",
        "Error: Symbol amp.sym has 2 pins, its schematic has 3 pins",
        "The net open net: a",
    ] {
        let request = exported(message);
        let found = analyze(&request).diagnostics;
        let is_other = |f: &FlowDiagnostic| f.rule_id != "spice.schematic_connectivity";
        assert!(found.iter().all(is_other), "{message}: {found:#?}");
    }
    // A digital flow has no schematics.
    let request = request("orfs", &["Error: undriven node: in"]);
    assert!(analyze(&request).diagnostics.is_empty());
}

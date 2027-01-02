use openhighway_core::{
    CoreError, HeatmapKind, LayoutHeatmap, LayoutInspectRequest, LayoutInspectResponse,
};
use openhighway_viz_core::LayoutStore;
use std::time::{Duration, SystemTime};

use super::*;

/// From OpenROAD: one of three layers breaks a rule.
const ANTENNAS: &str = "Net: n1
  Pin:   u2/A (inv)
    Layer: met1
      Partial area ratio:    0.42
      Required ratio:    0.00 (Gate area)
      Cumulative area ratio:    1.06
      Required ratio:    0.00 (Cumulative area)
      Partial area ratio:    2.07
      Required ratio:  400.00 (Side area)

    Layer: met3
      Partial area ratio: 2057.63
      Required ratio:    0.00 (Gate area)
      Partial area ratio: 10976.45
      Required ratio:  400.00 (Side area) (VIOLATED)

Net: gone\\[1\\]
  Pin:   nowhere/A (inv)
    Layer: via
      Partial area ratio:    9.00
      Required ratio:    6.00 (Gate area) (VIOLATED)
";
const ROUTE_DRC: &str = "violation type: Short
  srcs: net:n1 net:n2
  bbox = (10.5, 20.0) - (11.0, 20.5) on Layer met2
";
const MAGIC_DRC: &str = "top
----------------------------------------
Metal1 spacing < 0.14um (met1.2)
----------------------------------------
 1.000um 2.000um 1.500um 2.500um
----------------------------------------
[INFO] COUNT: 1
";
const KLAYOUT_DRC: &str = "<report-database><categories><category><name>m2.4</name>
 <description>m2.4 : too close</description></category></categories>
 <cells><cell><name>top</name></cell></cells>
 <top-cell>top</top-cell>
 <items><item><category>'m2.4'</category><cell>top</cell>
 <values><value>box: (3,4;5,6)</value></values></item></items></report-database>";
const DEF: &str = include_str!("../fixtures/top.def");
const TIMING: &str = include_str!("../fixtures/timing.rpt");
/// Sizes of the cells, which the backends write next to a layout.
const CELLS: &str = "LAYER met1
  WIDTH 0.2 ;
END met1
LAYER met2
  WIDTH 0.2 ;
END met2
MACRO inv
  SIZE 2 BY 1 ;
END inv
MACRO sram
  SIZE 8 BY 16 ;
END sram
";
const VPWR: &str = "Instance,Terminal,Layer,X location,Y location,Voltage
u1,VPWR,met1,1.0,0.5,1.80
u2,VPWR,met1,31.0,1.5,1.77
broken,VPWR,met1,3
";
const VGND: &str = "Instance,Terminal,Layer,X location,Y location,Voltage
u1,VGND,met1,1.0,0.5,0.001
u2,VGND,met1,31.0,1.5,0.012
";
const IR_DROP: &str = "########## IR report #################
Net              : VPWR
Supply voltage   : 1.80e+00 V
Worstcase voltage: 1.77e+00 V
Worstcase IR drop: 3.00e-02 V
######################################
########## IR report #################
Net              : VGND
Supply voltage   : 0.00e+00 V
Worstcase voltage: 1.20e-02 V
Worstcase IR drop: 1.20e-02 V
######################################
";
const ORFS: &str = "sky130hd/top/base";

struct Fixture {
    dir: PathBuf,
    layouts: LayoutStore,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oh-overlays-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let layouts = LayoutStore::new(dir.clone());
        Self { dir, layouts }
    }

    /// Writes a file of the project `p`, `age` seconds ago.
    fn file(&self, path: &str, content: impl AsRef<[u8]>, age: u64) {
        let path = self.dir.join(".openhighway-work/p").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        let time = SystemTime::now() - Duration::from_secs(age);
        file.set_modified(time).unwrap();
    }

    fn orfs(&self) {
        let results = format!("results/{ORFS}");
        let reports = format!("reports/{ORFS}");
        self.file(&format!("{results}/4_cts.odb"), "odb", 90);
        self.file(&format!("{results}/5_route.odb"), "odb", 70);
        self.file(&format!("{results}/6_final.def"), DEF, 60);
        self.file(&format!("{results}/6_final.def.cells"), CELLS, 60);
        self.file(&format!("{reports}/5_route_drc.rpt"), ROUTE_DRC, 80);
        self.file(&format!("{reports}/drt_antennas.log"), ANTENNAS, 80);
        self.file(
            &format!("{reports}/6_finish.rpt"),
            &format!("worst slack max -0.25\n{IR_DROP}"),
            50,
        );
        let ours = format!("{reports}/6_openhighway");
        self.file(&format!("{ours}_timing.rpt"), TIMING, 40);
        self.file(&format!("{ours}_voltage_VPWR.csv"), VPWR, 40);
        self.file(&format!("{ours}_voltage_VGND.csv"), VGND, 40);
    }

    fn overlays(&self) -> LayoutSignoffOverlays {
        layout_overlays(&self.dir, "p", &self.layouts).unwrap()
    }

    fn inspect(&self, request: LayoutInspectRequest) -> Result<LayoutInspectResponse> {
        inspect_layout_point(&self.dir, &self.layouts, &request)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn at(document_id: &str, x_um: f64, y_um: f64) -> LayoutInspectRequest {
    LayoutInspectRequest {
        document_id: document_id.into(),
        project_id: None,
        x_um,
        y_um,
        radius_um: None,
        visible_layers: vec![],
    }
}

fn of_kind(overlays: &LayoutSignoffOverlays, kind: OverlayKind) -> Vec<&SignoffOverlayMarker> {
    let markers = overlays.markers.iter();
    markers.filter(|marker| marker.kind == kind).collect()
}

fn maps(overlays: &LayoutSignoffOverlays, kind: HeatmapKind) -> Vec<&LayoutHeatmap> {
    let maps = overlays.heatmaps.iter();
    maps.filter(|map| map.kind == kind).collect()
}

#[test]
fn there_is_nothing_to_show_before_the_first_run() {
    let ws = Fixture::new("empty");
    let overlays = ws.overlays();
    assert_eq!(overlays.project_id, "p");
    assert!(overlays.markers.is_empty() && overlays.heatmaps.is_empty());
    assert!(overlays.warnings.is_empty());
}

#[test]
fn shows_the_reports_of_orfs() {
    let ws = Fixture::new("orfs");
    ws.orfs();
    let overlays = ws.overlays();
    let [short] = of_kind(&overlays, OverlayKind::DrcViolation)[..] else {
        panic!("{:?}", overlays.markers);
    };
    assert_eq!(short.bounds_um, [10.5, 20.0, 11.0, 20.5]);
    assert_eq!(short.rule.as_deref(), Some("Short"));
    assert_eq!(short.severity, DiagnosticSeverity::Error);
    let report = format!(".openhighway-work/p/reports/{ORFS}/5_route_drc.rpt");
    assert_eq!(short.source_file, Some(report));
    assert_eq!(short.source_line, Some(3));

    // Where the gate is, because the report does not tell the position.
    let [antenna] = of_kind(&overlays, OverlayKind::AntennaViolation)[..] else {
        panic!("{:?}", overlays.markers);
    };
    assert_eq!(antenna.bounds_um, [30.0, 1.0, 32.0, 2.0]);
    assert_eq!(antenna.rule.as_deref(), Some("met3 side area"));
    assert_eq!(antenna.source_line, Some(15));
    let details = antenna.details.as_deref().unwrap();
    assert!(details.contains("10976.45") && details.contains("400.00"));
    let [warning] = &overlays.warnings[..] else {
        panic!("{:?}", overlays.warnings);
    };
    assert!(warning.contains("1 of the 2 antenna violations"));
}

#[test]
fn critical_paths_go_from_cell_to_cell() {
    let ws = Fixture::new("paths");
    ws.orfs();
    let overlays = ws.overlays();
    let [setup, hold] = of_kind(&overlays, OverlayKind::TimingPath)[..] else {
        panic!("{:?}", overlays.markers);
    };
    assert_eq!(setup.id, "timing-setup-1");
    assert_eq!(setup.severity, DiagnosticSeverity::Error);
    assert_eq!(setup.waypoints_um, [[1.0, 0.5], [31.0, 1.5], [20.0, 20.0]]);
    assert_eq!(setup.bounds_um, [0.0, 0.0, 32.0, 24.0]);
    assert!(setup.label.contains("-0.250 ns"), "{}", setup.label);
    // From a port, whose position is that of its shape.
    assert_eq!(hold.severity, DiagnosticSeverity::Info);
    assert_eq!(hold.waypoints_um[0], [5.0, 0.2]);
    assert_eq!(hold.rule.as_deref(), Some("hold"));
}

#[test]
fn heatmaps_start_at_the_bottom() {
    let ws = Fixture::new("maps");
    ws.orfs();
    let overlays = ws.overlays();
    for map in &overlays.heatmaps {
        assert!((16..=64).contains(&map.cols) && (16..=64).contains(&map.rows));
        assert_eq!(map.values.len(), (map.cols * map.rows) as usize);
        assert_eq!(map.bounds_um, [0.0, 0.0, 32.0, 32.0]);
        assert!(map.values.iter().all(|value| value.is_finite()));
        let highest = map.values.iter().copied().fold(f32::MIN, f32::max);
        assert_eq!(f64::from(highest), map.max_value);
    }
    let [density] = maps(&overlays, HeatmapKind::Density)[..] else {
        panic!("{:?}", overlays.heatmaps);
    };
    // `u1` is at the bottom left, and the macro in the middle of the upper half.
    assert!(density.values[0] > 0.0);
    let top = &density.values[density.values.len() - density.cols as usize..];
    assert!(top.iter().all(|value| *value == 0.0));
    assert_eq!(maps(&overlays, HeatmapKind::Congestion).len(), 1);

    // The worst one first, as drop below the supply or rise above ground.
    let drops = maps(&overlays, HeatmapKind::IrDrop);
    let labels: Vec<&str> = drops.iter().map(|map| map.label.as_str()).collect();
    assert_eq!(labels, ["IR drop VPWR", "IR drop VGND"]);
    let near = |value: f64, expected: f64| assert!((value - expected).abs() < 1e-3, "{value}");
    near(drops[0].max_value, 30.0);
    near(drops[1].max_value, 12.0);
    assert_eq!(drops[0].unit, "mV");
    // Bins without a cell look like the closest one that has some.
    near(f64::from(drops[1].values[0]), 1.0);
    near(f64::from(*drops[1].values.last().unwrap()), 12.0);
}

#[test]
fn the_dynamic_ir_drop_belongs_to_its_layout() {
    let analysis = |bounds_um: [f64; 4]| {
        let result = serde_json::json!({
            "project_id": "p", "engine": "opensta+pdnsim", "activity_path": "a.vcd", "format": "vcd",
            "dynamic_power": {}, "duration_ms": 1,
            "heatmap": {
                "kind": "dynamic_ir_drop", "label": "Dynamic IR Drop (VPWR)", "unit": "mV",
                "bounds_um": bounds_um, "cols": 1, "rows": 2, "min_value": 1.0, "max_value": 2.0,
                "values": [1.0, 2.0],
            },
        });
        result.to_string()
    };
    let ws = Fixture::new("dynamic");
    let file = "power/dynamic_power.json";
    ws.orfs();
    let before = ws.overlays();
    assert!(maps(&before, HeatmapKind::DynamicIrDrop).is_empty());

    ws.file(file, analysis([0.0, 0.0, 32.0, 32.0]), 10);
    let overlays = ws.overlays();
    let [map] = maps(&overlays, HeatmapKind::DynamicIrDrop)[..] else {
        panic!("{:?}", overlays.heatmaps);
    };
    assert_eq!(map.values, [1.0, 2.0]);
    assert_eq!(overlays.heatmaps.len(), before.heatmaps.len() + 1);
    assert_eq!(overlays.warnings, before.warnings);

    // The layout was made after the analysis, or it even has another size.
    ws.file(file, analysis([0.0, 0.0, 32.0, 32.0]), 100);
    let overlays = ws.overlays();
    assert_eq!(maps(&overlays, HeatmapKind::DynamicIrDrop).len(), 1);
    let warning = overlays.warnings.last().unwrap();
    assert!(warning.contains("made again after"), "{warning}");
    ws.file(file, analysis([0.0, 0.0, 32.0, 40.0]), 10);
    let overlays = ws.overlays();
    assert!(maps(&overlays, HeatmapKind::DynamicIrDrop).is_empty());
    let warning = overlays.warnings.last().unwrap();
    assert!(warning.contains("of an earlier layout"), "{warning}");
    ws.file(file, "{", 10);
    assert_eq!(ws.overlays().warnings, before.warnings);
}

#[test]
fn reports_of_an_earlier_run_are_not_shown() {
    let ws = Fixture::new("outdated");
    ws.orfs();
    // The flow has been started again, and has reached the clock tree.
    ws.file(&format!("results/{ORFS}/4_cts.odb"), "odb", 5);
    let overlays = ws.overlays();
    assert!(of_kind(&overlays, OverlayKind::DrcViolation).is_empty());
    assert!(of_kind(&overlays, OverlayKind::AntennaViolation).is_empty());
}

#[test]
fn shows_the_reports_of_librelane() {
    let ws = Fixture::new("librelane");
    let run = "runs/openhighway";
    ws.file(&format!("{run}/final/def/top.def"), DEF, 10);
    for (path, text) in [
        ("40-openroad-checkantennas/reports/antenna.rpt", ANTENNAS),
        ("44-openroad-detailedrouting/top.drc", ROUTE_DRC),
        // After the routing, with nothing left.
        (
            "46-openroad-checkantennas-1/reports/antenna.rpt",
            "Net: n1\n",
        ),
        ("55-openroad-stapostpnr/nom_tt_025C_1v80/max.rpt", TIMING),
        ("56-openroad-irdropreport/net-VPWR.csv", VPWR),
        ("64-magic-drc/reports/drc.magic.rpt", MAGIC_DRC),
        ("65-klayout-drc/reports/drc.klayout.lyrdb", KLAYOUT_DRC),
    ] {
        ws.file(&format!("{run}/{path}"), text, 20);
    }
    let overlays = ws.overlays();
    let drc = of_kind(&overlays, OverlayKind::DrcViolation);
    let rules: Vec<Option<&str>> = drc.iter().map(|m| m.rule.as_deref()).collect();
    assert_eq!(rules, [Some("Short"), Some("met1.2"), Some("m2.4")]);
    assert_eq!(drc[1].bounds_um, [1.0, 2.0, 1.5, 2.5]);
    assert_eq!(drc[2].bounds_um, [3.0, 4.0, 5.0, 6.0]);
    assert_eq!(drc[2].details.as_deref(), Some("m2.4 : too close"));
    let ids: std::collections::BTreeSet<&str> = drc.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids.len(), 3);
    assert!(of_kind(&overlays, OverlayKind::AntennaViolation).is_empty());
    assert!(!of_kind(&overlays, OverlayKind::TimingPath).is_empty());
    assert_eq!(maps(&overlays, HeatmapKind::IrDrop).len(), 1);
    assert!(overlays.warnings.is_empty(), "{:?}", overlays.warnings);
}

#[test]
fn shows_the_design_rules_of_analog_layouts() {
    let ws = Fixture::new("analog");
    ws.file("analog-verify/drc.rpt", MAGIC_DRC, 5);
    let overlays = ws.overlays();
    assert_eq!(overlays.markers.len(), 1);
    assert_eq!(overlays.markers[0].rule.as_deref(), Some("met1.2"));
    assert!(overlays.heatmaps.is_empty());
}

#[test]
fn broken_layouts_are_a_warning() {
    let ws = Fixture::new("broken");
    ws.orfs();
    ws.file(&format!("results/{ORFS}/6_final.def"), "VERSION 5.8 ;", 60);
    let overlays = ws.overlays();
    assert_eq!(of_kind(&overlays, OverlayKind::DrcViolation).len(), 1);
    assert!(overlays.warnings.iter().any(|w| w.contains("6_final.def")));
}

#[test]
fn tells_what_is_at_a_place() {
    let ws = Fixture::new("inspect");
    ws.orfs();
    let def = format!(".openhighway-work/p/results/{ORFS}/6_final.def");
    let response = ws.inspect(at(&def, 1.0, 0.5)).unwrap();
    let hit = &response.hits[0];
    assert_eq!((hit.kind.as_str(), hit.name.as_str()), ("instance", "u1"));
    assert_eq!(hit.cell_type.as_deref(), Some("inv"));
    assert_eq!(hit.bounds_um, [0.0, 0.0, 2.0, 1.0]);
    assert!(hit.nets.contains(&"n1".to_string()));
    assert_eq!(hit.worst_slack_ns, Some(-0.25));

    let response = ws.inspect(at(&def, 5.0, 0.2)).unwrap();
    let hit = &response.hits[0];
    assert_eq!((hit.kind.as_str(), hit.name.as_str()), ("pin", "a"));
    assert_eq!(hit.worst_slack_ns, Some(0.5));

    let response = ws.inspect(at(&def, 20.0, 20.0)).unwrap();
    let hit = &response.hits[0];
    assert_eq!((hit.kind.as_str(), hit.name.as_str()), ("macro", "ram"));

    // At most twenty of them, however large the circle.
    let mut all = at(&def, 16.0, 16.0);
    all.radius_um = Some(50.0);
    let hits = ws.inspect(all).unwrap().hits;
    assert!(hits.len() > 3 && hits.len() <= 20);
    let order = ["pin", "instance", "macro", "cell", "shape"];
    let rank = |kind: &str| match order.iter().position(|known| *known == kind) {
        // Instances and macros share a rank.
        Some(2) => 1,
        rank => rank.unwrap(),
    };
    assert!(hits.is_sorted_by_key(|hit| rank(&hit.kind)));
}

#[test]
fn bad_places_are_refused() {
    let ws = Fixture::new("refused");
    ws.orfs();
    let def = format!(".openhighway-work/p/results/{ORFS}/6_final.def");
    for (x, radius) in [(f64::NAN, None), (0.0, Some(-1.0)), (0.0, Some(1e6))] {
        let mut request = at(&def, x, 0.0);
        request.radius_um = radius;
        assert!(matches!(ws.inspect(request), Err(CoreError::Config(_))));
    }
    for unknown in ["none.def", "../outside.def", ""] {
        let result = ws.inspect(at(unknown, 0.0, 0.0));
        assert!(matches!(result, Err(CoreError::NotFound(_))), "{unknown}");
    }
    // Far outside of the layout is a fine place without anything.
    let response = ws.inspect(at(&def, 1e5, 1e5)).unwrap();
    assert!(response.hits.is_empty());
}

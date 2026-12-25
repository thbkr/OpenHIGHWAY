use openhighway_core::{HeatmapKind, LayoutHeatmap};

use super::*;
use crate::def::{CELLS, MACROS};
use crate::document::LayoutDocument;
use crate::gds::tests::Writer;
use crate::inspect::{InspectQuery, inspect};

/// A die of 32 x 32 um with two cells, a filler, a macro and a net between two of them. All names
/// with brackets are escaped, as by OpenROAD.
const PLACED: &str = r#"VERSION 5.8 ;
BUSBITCHARS "[]" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
DIEAREA ( 0 0 ) ( 32000 32000 ) ;
ROW ROW_0 unithd 0 0 N DO 60 BY 1 STEP 460 0 ;
ROW ROW_1 unithd 0 1000 FS DO 60 BY 1 STEP 460 0 ;
TRACKS X 170 DO 109 STEP 500 LAYER met1 ;
TRACKS Y 170 DO 109 STEP 400 LAYER met1 ;
TRACKS X 230 DO 80 STEP 400 LAYER met2 ;
COMPONENTS 5 ;
    - u\[0\] inv + PLACED ( 0 0 ) N ;
    - u\[1\] inv + PLACED ( 30000 1000 ) FS ;
    - FILLER_0 fill + SOURCE DIST + PLACED ( 2000 0 ) N ;
    - ram sram + FIXED ( 16000 16000 ) E ;
    - late inv + UNPLACED ;
END COMPONENTS
PINS 2 ;
    - a\[0\] + NET a\[0\] + DIRECTION INPUT + USE SIGNAL
      + PORT
        + LAYER met2 ( -100 -200 ) ( 100 200 )
        + PLACED ( 5000 200 ) N ;
    - VPWR + NET VPWR + SPECIAL + DIRECTION INOUT + USE POWER + PORT + LAYER met2 ( -800 -4000 ) ( 800 4000 ) + FIXED ( 8000 5000 ) N ;
END PINS
SPECIALNETS 1 ;
    - VPWR ( * VPB ) + USE POWER + ROUTED met1 400 + SHAPE FOLLOWPIN ( 0 1000 ) ( 32000 * ) ;
END SPECIALNETS
NETS 3 ;
    - a\[0\] ( u\[0\] A ) ( PIN a\[0\] ) + USE SIGNAL + ROUTED met2 ( 5000 200 ) ( * 600 ) ;
    - n1 ( u\[0\] Y ) ( u\[1\] A ) ( u\[1\] B ) ( late A ) + USE SIGNAL
      + ROUTED met1 ( 1000 500 ) ( 31000 * ) M1M2_PR ;
    - open ( late Y ) ;
END NETS
END DESIGN
"#;

fn sizes() -> TechSizes {
    let mut sizes = TechSizes::default();
    let lef = "LAYER met1\n  WIDTH 0.2 ;\nEND met1\nLAYER met2\n  WIDTH 0.2 ;\nEND met2\n\
        MACRO inv\n  SIZE 2 BY 1 ;\nEND inv\nMACRO fill\n  SIZE 28 BY 1 ;\nEND fill\n\
        MACRO sram\n  SIZE 8 BY 16 ;\nEND sram\n";
    sizes.read(lef.as_bytes()).unwrap();
    sizes
}

fn design() -> PlacedDesign {
    PlacedDesign::read(PLACED.as_bytes(), sizes()).unwrap()
}

#[test]
fn reads_names_positions_and_connections() {
    let design = design();
    assert_eq!(design.name, "top");
    assert_eq!(design.die_um, [0.0, 0.0, 32.0, 32.0]);
    assert_eq!(design.row_height_um, 1.0);
    // 1 / 0.4 um for each of the two layers. The coarser tracks of met1 do not count.
    assert!((design.tracks_per_um - 5.0).abs() < 1e-9);

    let names: Vec<&str> = design.instances.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["u[0]", "u[1]", "FILLER_0", "ram"]);
    let ram = design.instance("ram").unwrap();
    // Turned by a quarter.
    assert_eq!(ram.bounds_um, [16.0, 16.0, 32.0, 24.0]);
    assert_eq!((ram.orientation, ram.is_macro), ("E", true));
    assert_eq!(design.cell_type(ram), "sram");
    let filler = design.instance("FILLER_0").unwrap();
    assert!(filler.is_filler && !filler.is_macro);
    assert!(design.instance("late").is_none());

    let u1 = design.instance("u[1]").unwrap();
    assert_eq!((u1.orientation, u1.is_macro), ("FS", false));
    assert_eq!(design.nets_of(u1), ["n1"]);
    let u0 = design.instance("u[0]").unwrap();
    assert_eq!(design.nets_of(u0), ["a[0]", "n1"]);
    assert_eq!(design.nets_of(ram), Vec::<&str>::new());

    // Those of the supply cover whole straps.
    assert_eq!(design.pins.len(), 1);
    let pin = design.pin("a[0]").unwrap();
    assert_eq!(pin.layer.as_deref(), Some("met2"));
    assert_eq!(pin.net, "a[0]");
    assert_eq!(pin.bounds_um, [4.9, 0.0, 5.1, 0.4]);
}

#[test]
fn finds_instances_and_wires_by_position() {
    let design = design();
    let at = |x: f64, y: f64| [x - 0.1, y - 0.1, x + 0.1, y + 0.1];
    let names = |x, y| {
        let found = design.instances_in(at(x, y));
        found.iter().map(|i| i.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(names(0.5, 0.5), ["u[0]"]);
    assert_eq!(names(2.0, 0.5), ["u[0]", "FILLER_0"]);
    assert_eq!(names(20.0, 20.0), ["ram"]);
    assert_eq!(names(10.0, 10.0), Vec::<String>::new());

    let wires = design.wires_in(at(20.0, 0.5));
    assert_eq!(wires.len(), 1);
    assert_eq!((wires[0].net, wires[0].layer), ("n1", (68, 20)));
    // As wide as the technology says, with ends that extend by half of that.
    let expected = [0.9, 0.4, 31.1, 0.6];
    let is_close = |(a, b): (f64, f64)| (a - b).abs() < 1e-9;
    assert!(wires[0].bounds_um.into_iter().zip(expected).all(is_close));
    let supply = design.wires_in(at(20.0, 1.0));
    assert_eq!(supply[0].net, "VPWR");
}

fn value(map: &LayoutHeatmap, col: u32, row: u32) -> f32 {
    map.values[(row * map.cols + col) as usize]
}

#[test]
fn maps_the_density_from_bottom_to_top() {
    let map = design().density().unwrap();
    assert_eq!(map.kind, HeatmapKind::Density);
    assert_eq!((map.cols, map.rows, map.unit.as_str()), (16, 16, "%"));
    assert_eq!(map.values.len(), 256);
    assert_eq!(map.bounds_um, [0.0, 0.0, 32.0, 32.0]);
    // Bins of 2 x 2 um. An inverter fills half of one, the macro all of its own.
    assert_eq!(value(&map, 0, 0), 50.0);
    assert_eq!(value(&map, 15, 0), 50.0);
    // Fillers are no cells of the design.
    assert_eq!(value(&map, 1, 0), 0.0);
    assert_eq!(value(&map, 8, 8), 100.0);
    assert_eq!(value(&map, 15, 11), 100.0);
    assert_eq!(value(&map, 15, 12), 0.0);
    assert_eq!((map.min_value, map.max_value), (0.0, 100.0));
}

#[test]
fn estimates_the_congestion_from_the_boxes_of_the_nets() {
    let design = design();
    let map = design.congestion().unwrap();
    assert_eq!(
        (map.kind, map.unit.as_str()),
        (HeatmapKind::Congestion, "%")
    );
    // The whole wire length is spread over the bins: 30 + 1 um for `n1`, 4 + 0.3 um for `a[0]`.
    let bin = f64::from(map.cols * map.rows);
    let bin = 32.0 * 32.0 / bin;
    let sum: f64 = map.values.iter().map(|v| f64::from(*v)).sum();
    let length = sum / 100.0 * design.tracks_per_um * bin;
    assert!((length - 35.3).abs() < 1e-3, "{length}");
    // More where the boxes of both overlap, and nothing far away.
    assert!(value(&map, 1, 0) > value(&map, 10, 0));
    assert!(value(&map, 10, 0) > 0.0);
    assert_eq!(value(&map, 10, 5), 0.0);
    // The same again for the same file.
    let again = PlacedDesign::read(PLACED.as_bytes(), sizes()).unwrap();
    assert_eq!(map.values, again.congestion().unwrap().values);
}

#[test]
fn has_no_maps_of_what_is_not_there() {
    let empty = "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 9000 9000 ) ;\nEND DESIGN\n";
    let design = PlacedDesign::read(empty.as_bytes(), TechSizes::default()).unwrap();
    assert!(design.density().is_none() && design.congestion().is_none());
    let nothing = "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\n";
    let design = PlacedDesign::read(nothing.as_bytes(), TechSizes::default()).unwrap();
    assert!(design.density().is_none());

    // Without tracks, the capacity is unknown.
    let text: Vec<&str> = PLACED
        .lines()
        .filter(|l| !l.starts_with("TRACKS"))
        .collect();
    let design = PlacedDesign::read(text.join("\n").as_bytes(), sizes()).unwrap();
    assert_eq!(design.congestion().unwrap().unit, "µm/µm²");
}

#[test]
fn large_dies_have_at_most_64_bins_per_side() {
    let text = PLACED.replace("( 32000 32000 )", "( 1000000 40000 )");
    let map = PlacedDesign::read(text.as_bytes(), sizes()).unwrap();
    let map = map.density().unwrap();
    assert_eq!((map.cols, map.rows), (64, 20));
}

/// The kinds and names of what is found.
fn found(
    document: &LayoutDocument,
    design: Option<&PlacedDesign>,
    at_um: [f64; 2],
    visible_layers: &[(u16, u16)],
) -> Vec<(String, String)> {
    let query = InspectQuery {
        at_um,
        radius_um: None,
        visible_layers,
    };
    let hits = inspect(document, design, query);
    hits.into_iter().map(|h| (h.kind, h.name)).collect()
}

fn names(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |(kind, name): &(&str, &str)| (kind.to_string(), name.to_string());
    expected.iter().map(owned).collect()
}

/// The same design as [`PLACED`] as a DEF document.
fn def_document() -> LayoutDocument {
    let dir = format!(
        "openhighway-design-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    );
    let dir = std::env::temp_dir().join(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("top.def");
    std::fs::write(&path, PLACED).unwrap();
    let cells = "LAYER met1\n  WIDTH 0.2 ;\nEND met1\nMACRO inv\n  SIZE 2 BY 1 ;\nEND inv\n\
        MACRO fill\n  SIZE 28 BY 1 ;\nEND fill\nMACRO sram\n  SIZE 8 BY 16 ;\nEND sram\n";
    std::fs::write(dir.join("top.def.cells"), cells).unwrap();
    let document = LayoutDocument::open("top.def", &path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    document
}

#[test]
fn inspects_a_def() {
    let (document, design) = (def_document(), design());
    let all = found(&document, Some(&design), [1.2, 0.5], &[]);
    // The second one is the supply rail between the rows, less than 0.5 um away.
    let expected = [
        ("instance", "u[0]"),
        ("shape", "met1"),
        ("shape", "met1"),
        ("shape", "prBoundary"),
    ];
    assert_eq!(all, names(&expected));
    let query = InspectQuery {
        at_um: [1.2, 0.5],
        radius_um: None,
        visible_layers: &[],
    };
    let hits = inspect(&document, Some(&design), query);
    assert_eq!(hits[0].cell_type.as_deref(), Some("inv"));
    assert_eq!(hits[0].orientation.as_deref(), Some("N"));
    assert_eq!(hits[0].nets, ["a[0]", "n1"]);
    assert_eq!(hits[1].nets, ["n1"]);
    assert_eq!(hits[1].layer.as_deref(), Some("met1"));

    // Only what is shown can be clicked on.
    let wires = found(&document, Some(&design), [1.2, 0.5], &[(68, 20)]);
    assert_eq!(wires, names(&[("shape", "met1"); 2]));
    assert_eq!(hits[2].nets, ["VPWR"]);
    let macros = found(&document, Some(&design), [20.0, 20.0], &[MACROS]);
    assert_eq!(macros, names(&[("macro", "ram")]));

    // Pins come first, and the filler below last.
    let pin = found(&document, Some(&design), [5.0, 0.1], &[]);
    assert_eq!(pin[0], ("pin".into(), "a[0]".into()));
    assert_eq!(pin[1], ("instance".into(), "FILLER_0".into()));
    // Close to a cell, but outside of it.
    let near = found(&document, Some(&design), [29.8, 1.9], &[CELLS]);
    assert_eq!(near, names(&[("instance", "u[1]")]));
}

#[test]
fn inspects_a_gds_with_the_names_of_its_def() {
    let mut w = Writer::new();
    w.cell("inv", |w| {
        w.rect(68, [0, 0, 2000, 1000]);
    });
    w.cell("via", |w| {
        w.rect(69, [-100, -100, 100, 100]);
    });
    w.cell("top", |w| {
        w.sref("inv", [0, 0], false, 0);
        w.sref("inv", [30000, 2000], true, 0);
        w.sref("via", [30500, 500], false, 0);
        w.rect(68, [1000, 400, 31000, 600]);
    });
    let document = LayoutDocument::from_gds("top.gds", w.finish()).unwrap();
    let design = design();
    // Without names, all that is known is the type of a cell.
    let plain = found(&document, None, [30.5, 0.5], &[]);
    assert_eq!(plain[0], ("cell".into(), "via".into()));
    let hits = inspect(
        &document,
        None,
        InspectQuery {
            at_um: [31.0, 1.5],
            radius_um: Some(0.0),
            visible_layers: &[],
        },
    );
    assert_eq!(
        (hits[0].kind.as_str(), hits[0].name.as_str()),
        ("cell", "inv")
    );
    assert_eq!(hits[0].bounds_um, [30.0, 1.0, 32.0, 2.0]);
    assert_eq!(hits[0].orientation.as_deref(), Some("FS"));

    // With them, the instance takes the place of its cell.
    let named = found(&document, Some(&design), [31.0, 1.5], &[]);
    assert_eq!(named[0], ("instance".into(), "u[1]".into()));
    assert!(named.iter().all(|(kind, _)| kind != "cell"), "{named:?}");
}

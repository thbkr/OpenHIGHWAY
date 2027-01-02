use super::*;
use crate::gds::tests::Writer;
use crate::geometry::DbuRect;
use crate::scene3d::tests::document;

const LICON: (u16, u16) = (66, 44);
const MCON: (u16, u16) = (67, 44);
const VIA: (u16, u16) = (68, 44);
const VIA2: (u16, u16) = (69, 44);
const VIA3: (u16, u16) = (70, 44);

/// A cut of 0.2 um around a position in nanometers.
fn cut([x, y]: [i32; 2]) -> DbuRect {
    [x - 100, y - 100, x + 100, y + 100]
}

fn request() -> ViaPillarRequest {
    ViaPillarRequest {
        document_id: "test".into(),
        roi_bounds_um: None,
        min_stack_depth: None,
        max_pillars: None,
    }
}

fn analyze(document: &LayoutDocument) -> ViaPillarResponse {
    document.analyze_via_pillars(&request()).unwrap()
}

#[test]
fn finds_stacks_of_several_levels() {
    let document = document(|w| {
        // A full stack with two cuts on each level but one.
        for layer in [MCON, VIA, VIA2, VIA3] {
            w.rect_on(layer, cut([1000, 1000]));
            if layer != VIA2 {
                w.rect_on(layer, cut([1400, 1000]));
            }
        }
        // Two levels with a slight offset, far away from it.
        w.rect_on(VIA, cut([5000, 5000]));
        w.rect_on(VIA2, cut([5250, 5000]));
        // Alone, and two levels with one missing between them.
        w.rect_on(VIA2, cut([9000, 9000]));
        w.rect_on(MCON, cut([9000, 1000]));
        w.rect_on(VIA2, cut([9000, 1000]));
        w.rect_on((68, 20), [0, 0, 10_000, 10_000]);
    });
    let response = analyze(&document);
    assert_eq!(response.document_id, "test");
    assert_eq!(response.pdk.as_deref(), Some("sky130"));
    assert_eq!(response.analyzed_bounds_um, [0.0, 0.0, 10.0, 10.0]);
    assert_eq!(response.total_via_shapes_scanned, 12);
    assert_eq!(response.total_pillars_found, 2);
    assert_eq!(response.single_cut_pillar_count, 2);
    assert_eq!(response.max_stack_depth, 4);
    assert!(!response.truncated && response.warnings.is_empty());

    let [full, short] = &response.pillars[..] else {
        panic!("{:?}", response.pillars);
    };
    assert_eq!((&full.id[..], &short.id[..]), ("vp-1", "vp-2"));
    assert_eq!(full.via_layers, ["mcon", "via", "via2", "via3"]);
    assert_eq!(full.cut_counts, [2, 2, 1, 2]);
    assert!(full.single_cut_risk);
    assert_eq!(full.bounds_um, [0.9, 0.9, 1.5, 1.1]);
    assert_eq!(full.center_um, [1.2, 1.0]);
    assert_eq!((full.z_min_um, full.z_max_um), (1.04, 4.03));
    assert_eq!(full.bottom_metal.as_deref(), Some("li1"));
    assert_eq!(full.top_metal.as_deref(), Some("met4"));
    assert_eq!(short.via_layers, ["via", "via2"]);
    assert_eq!(short.bounds_um, [4.9, 4.9, 5.35, 5.1]);
    assert_eq!((short.z_min_um, short.z_max_um), (1.74, 2.79));
}

#[test]
fn redundant_cuts_are_no_risk() {
    let document = document(|w| {
        for layer in [VIA, VIA2] {
            for x in [0, 400, 800] {
                w.rect_on(layer, cut([x, 0]));
            }
        }
    });
    let response = analyze(&document);
    assert_eq!(response.total_pillars_found, 1);
    assert_eq!(response.pillars[0].cut_counts, [3, 3]);
    assert!(!response.pillars[0].single_cut_risk);
    assert_eq!(response.single_cut_pillar_count, 0);
}

#[test]
fn distances_decide_what_belongs_together() {
    // Offset of the upper cut, and distance of a second lower one, in nanometers between the edges.
    let found = |offset: i32, distance: i32| {
        let document = document(|w| {
            w.rect_on(VIA, cut([0, 0]));
            w.rect_on(VIA, cut([0, 200 + distance]));
            w.rect_on(VIA2, cut([200 + offset, 0]));
        });
        let pillars = analyze(&document).pillars;
        pillars.first().map(|pillar| pillar.cut_counts.clone())
    };
    assert_eq!(found(150, 250), Some(vec![2, 1]));
    assert_eq!(found(150, 260), Some(vec![1, 1]));
    assert_eq!(found(160, 250), None);
}

#[test]
fn small_cuts_have_smaller_limits() {
    // ASAP7: cuts of 18 nm on a grid of 36 nm. Nothing connects the two stacks.
    let small = |x: i32| [x, 0, x + 18, 18];
    let document = document(|w| {
        for x in [0, 72] {
            w.rect_on((21, 0), small(x));
            w.rect_on((25, 0), small(x));
        }
        for metal in [19, 20, 30, 40, 80] {
            w.rect_on((metal, 0), [0, 0, 1000, 18]);
        }
    });
    let response = analyze(&document);
    assert_eq!(response.pdk.as_deref(), Some("asap7"));
    assert_eq!(response.total_pillars_found, 2, "{:?}", response.pillars);
}

#[test]
fn the_deepest_and_weakest_stacks_come_first() {
    let document = document(|w| {
        // By x: two levels with single cuts, two with double ones, three with single ones, and another
        // one like the first.
        for (x, layers, cuts) in [
            (30_000, &[VIA, VIA2][..], 1),
            (10_000, &[VIA, VIA2], 2),
            (40_000, &[MCON, VIA, VIA2], 1),
            (20_000, &[VIA2, VIA3], 1),
        ] {
            for layer in layers {
                for i in 0..cuts {
                    w.rect_on(*layer, cut([x, i * 400]));
                }
            }
        }
    });
    let centers = |response: &ViaPillarResponse| -> Vec<f64> {
        response.pillars.iter().map(|p| p.center_um[0]).collect()
    };
    let response = analyze(&document);
    assert_eq!(centers(&response), [40.0, 20.0, 30.0, 10.0]);
    assert_eq!(analyze(&document), response);

    let mut req = request();
    req.max_pillars = Some(0);
    let first = document.analyze_via_pillars(&req).unwrap();
    assert_eq!(centers(&first), [40.0]);
    // The numbers are those of all of them.
    assert_eq!(
        (first.total_pillars_found, first.single_cut_pillar_count),
        (4, 3)
    );
    assert!(
        first.warnings[0].contains("first 1 of 4"),
        "{:?}",
        first.warnings
    );
    assert!(!first.truncated);

    let mut req = request();
    req.min_stack_depth = Some(3);
    assert_eq!(
        centers(&document.analyze_via_pillars(&req).unwrap()),
        [40.0]
    );
    // A single via is no stack.
    req.min_stack_depth = Some(0);
    assert_eq!(
        document
            .analyze_via_pillars(&req)
            .unwrap()
            .total_pillars_found,
        4
    );
    let mut req = request();
    req.roi_bounds_um = Some([15.0, -1.0, 35.0, 1.0]);
    let part = document.analyze_via_pillars(&req).unwrap();
    assert_eq!(centers(&part), [20.0, 30.0]);
    assert_eq!(part.analyzed_bounds_um, [15.0, -1.0, 35.0, 1.0]);
    req.roi_bounds_um = Some([1.0, 1.0, 1.0, 1.0]);
    assert!(document.analyze_via_pillars(&req).is_err());
}

#[test]
fn repeated_cuts_count_once() {
    // Two cells that overlap bring the same cut.
    let mut w = Writer::new();
    w.cell("CELL", |w| {
        w.rect_on(LICON, cut([0, 0]));
        w.rect_on(MCON, cut([0, 0]));
    });
    w.cell("TOP", |w| {
        w.sref("CELL", [1000, 1000], false, 0);
        w.sref("CELL", [1000, 1000], false, 0);
    });
    let document = LayoutDocument::from_gds("test", w.finish()).unwrap();
    let response = analyze(&document);
    assert_eq!(response.pillars[0].cut_counts, [1, 1]);
    assert!(response.pillars[0].single_cut_risk);
}

#[test]
fn vias_of_a_capacitor_are_no_level_of_their_own() {
    // IHP: TopVia1 and Vmim both end on TopMetal1. Only TopVia1 is on top of Via4.
    let document = document(|w| {
        for (x, lower) in [(0, (125, 0)), (5000, (129, 0))] {
            w.rect_on((66, 0), cut([x, 0]));
            w.rect_on(lower, cut([x, 0]));
            w.rect_on((133, 0), cut([x, 0]));
        }
        w.rect_on((126, 0), [0, 0, 6000, 100]);
        w.rect_on((134, 0), [0, 0, 6000, 100]);
    });
    let response = analyze(&document);
    assert_eq!(response.pdk.as_deref(), Some("ihp-sg13g2"));
    let layers: Vec<_> = response
        .pillars
        .iter()
        .map(|p| p.via_layers.join(" "))
        .collect();
    assert_eq!(layers, ["Via4 TopVia1 TopVia2", "Vmim TopVia2"]);
}

#[test]
fn a_layout_without_stacks_says_why() {
    let one = document(|w| w.rect_on(VIA, cut([0, 0])));
    let response = analyze(&one);
    assert!(response.pillars.is_empty() && !response.truncated);
    assert!(
        response.warnings[0].contains("only the via layer 'via'"),
        "{:?}",
        response.warnings
    );
    let none = document(|w| w.rect_on((68, 20), cut([0, 0])));
    assert!(analyze(&none).warnings[0].contains("no via layers"));
}

#[test]
fn too_many_vias_shrink_the_region() {
    // 160000 stacks of two levels.
    let mut w = Writer::new();
    w.cell("STACK", |w| {
        w.rect_on(VIA, [0, 0, 150, 150]);
        w.rect_on(VIA2, [0, 0, 200, 200]);
    });
    w.cell("TOP", |w| {
        w.aref("STACK", [400, 400], [[0, 0], [400_000, 0], [0, 400_000]]);
    });
    let document = LayoutDocument::from_gds("test", w.finish()).unwrap();
    let response = analyze(&document);
    assert!(response.truncated);
    assert!(
        response.warnings[0].contains("more than 250000"),
        "{:?}",
        response.warnings
    );
    assert!(response.total_via_shapes_scanned <= MAX_VIA_SHAPES);
    let [x0, y0, x1, y1] = response.analyzed_bounds_um;
    assert!(x0 > 0.0 && y0 > 0.0 && x1 < 400.0 && y1 < 400.0);
    // Around the middle.
    assert!((x0 + x1 - (y0 + y1)).abs() < 1e-6);
    // Every stack in it was found.
    let expected = (x1 - x0) * (y1 - y0);
    let found = response.total_pillars_found as f64;
    assert!(
        (found / expected - 1.0).abs() < 0.02,
        "{found} of {expected}"
    );
    assert_eq!(response.pillars.len(), DEFAULT_PILLARS);
}

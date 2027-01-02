use super::*;
use crate::gds::tests::Writer;
use openhighway_core::OverlayKind;

fn request(bounds: [f64; 4], size: u32) -> ViewportRequest {
    ViewportRequest {
        document_id: "test".into(),
        width_px: size,
        height_px: size,
        world_bounds_um: bounds,
        visible_layers: vec![],
        show_overlays: true,
    }
}

fn document(build: impl FnOnce(&mut Writer)) -> LayoutDocument {
    let mut w = Writer::new();
    build(&mut w);
    LayoutDocument::from_gds("test", w.finish()).unwrap()
}

/// Rectangles of a scene in nanometers, sorted.
fn absolute(scene: &ViewportScene) -> Vec<[i64; 4]> {
    let g = &scene.geometry;
    let mut rects: Vec<_> = g
        .rects
        .iter()
        .map(|r| {
            [0, 1, 2, 3]
                .map(|i| ((f64::from(r.bounds[i]) + g.origin_um[i % 2]) * 1000.0).round() as i64)
        })
        .collect();
    rects.sort_unstable();
    rects
}

#[test]
fn draws_instances_with_their_transforms() {
    let doc = document(|w| {
        w.cell("LEAF", |w| w.rect(68, [0, 0, 2000, 1000]));
        w.cell("MID", |w| w.sref("LEAF", [10_000, 0], false, 90));
        w.cell("TOP", |w| {
            w.sref("MID", [0, 0], false, 0);
            w.sref("MID", [0, 0], true, 0);
            w.sref("UNDEFINED", [0, 0], false, 0);
        });
    });
    assert_eq!(doc.top_cell, "TOP");
    assert_eq!(doc.bounds_um, [9.0, -2.0, 10.0, 2.0]);
    let scene = doc
        .extract_scene(&request([0.0, -10.0, 20.0, 10.0], 400))
        .unwrap();
    assert_eq!(
        absolute(&scene),
        [[9000, -2000, 10_000, 0], [9000, 0, 10_000, 2000]]
    );
}

#[test]
fn rotated_rectangles_are_not_drawn_as_their_bounding_box() {
    let doc = document(|w| {
        w.cell("WIRE", |w| w.rect(68, [0, 0, 10_000, 100]));
        w.cell("TOP", |w| w.sref("WIRE", [0, 0], false, 45));
    });
    let scene = doc
        .extract_scene(&request([0.0, 0.0, 8.0, 8.0], 400))
        .unwrap();
    let area: i64 = absolute(&scene)
        .iter()
        .map(|r| (r[2] - r[0]) * (r[3] - r[1]))
        .sum();
    assert!((area - 1_000_000).abs() < 50_000, "{area}");
}

#[test]
fn only_visible_array_elements_are_visited() {
    let doc = document(|w| {
        w.cell("BIT", |w| w.rect(68, [0, 0, 500, 500]));
        // 30000 x 30000 elements: impossible to expand.
        let corners = [[0, 0], [30_000_000, 0], [0, 30_000_000]];
        w.cell("TOP", |w| w.aref("BIT", [30_000, 30_000], corners));
    });
    let scene = doc
        .extract_scene(&request([100.0, 200.0, 103.0, 202.0], 600))
        .unwrap();
    let rects = absolute(&scene);
    for x in 100..103 {
        for y in 200..202 {
            let (x, y) = (x * 1000, y * 1000);
            assert!(rects.contains(&[x, y, x + 500, y + 500]));
        }
    }
    assert!(rects.len() < 100, "{}", rects.len());

    // From far away it is an evenly covered area, a quarter as strong as solid metal.
    let scene = doc
        .extract_scene(&request([0.0, 0.0, 30_000.0, 30_000.0], 500))
        .unwrap();
    let solid = f32::from(default_layer_color((68, 20)).a);
    assert!(scene.geometry.rects.len() < 500_000);
    for rect in &scene.geometry.rects {
        let coverage = f32::from(rect.color[3]) / solid;
        assert!((0.2..0.4).contains(&coverage), "{coverage}");
    }
    let covered: i64 = absolute(&scene)
        .iter()
        .map(|r| (r[2] - r[0]) * (r[3] - r[1]))
        .sum();
    assert!(covered as f64 > 0.7 * 9e14, "{covered}");
}

#[test]
fn dense_scenes_stay_within_the_limit() {
    let doc = document(|w| {
        w.cell("TOP", |w| {
            // Long wires that are never small enough to be merged at first.
            for i in 0..3000 {
                w.rect(68, [0, i * 10, 1_000_000, i * 10 + 5]);
            }
        });
        w.cell("CHIP", |w| {
            let corners = [[0, 0], [0, 0], [0, 30_000 * 1000]];
            w.aref("TOP", [1, 1000], corners);
        });
    });
    let scene = doc
        .extract_scene(&request([0.0, 0.0, 1000.0, 30_000.0], 1000))
        .unwrap();
    assert!(!scene.geometry.rects.is_empty());
    assert!(scene.geometry.rects.len() <= MAX_SCENE_RECTS);
}

#[test]
fn filters_and_orders_layers() {
    let doc = document(|w| {
        w.cell("TOP", |w| {
            for layer in [69, 235, 68] {
                w.rect(layer, [0, 0, 1000, 1000]);
            }
        });
    });
    let layers: Vec<_> = doc.info().layers.iter().map(|l| l.gds_layer).collect();
    assert_eq!(layers, [235, 68, 69]);
    let mut req = request([0.0, 0.0, 1.0, 1.0], 100);
    let colors = |req: &ViewportRequest| {
        let scene = doc.extract_scene(req).unwrap();
        scene
            .geometry
            .rects
            .iter()
            .map(|r| r.color[0])
            .collect::<Vec<_>>()
    };
    assert_eq!(colors(&req), [160, 72, 230]);
    req.visible_layers = vec![(69, 20), (68, 0)];
    assert_eq!(colors(&req), [230]);
}

#[test]
fn layers_have_names_and_categories() {
    let named = |doc: &LayoutDocument| -> Vec<_> {
        let layers = doc.info().layers.into_iter();
        let text = |t: Option<String>| t.unwrap_or_default();
        let layers = layers.map(|l| format!("{} {}", text(l.name), text(l.category)));
        layers.collect()
    };
    assert_eq!(
        named(&LayoutDocument::synthetic_demo()),
        [
            "prBoundary boundary",
            "met1 routing",
            "met2 routing",
            "met3 routing"
        ]
    );

    // A technology without a table, as DEF.
    let dir = std::env::temp_dir().join(format!("openhighway-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let def = dir.join("top.def");
    let text = "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 9000 9000 ) ;\n\
                SPECIALNETS 1 ;\n- VDD ( * VDD )\n + ROUTED MET3 400 + SHAPE STRIPE ( 0 500 ) ( 9000 * )\n ;\n\
                END SPECIALNETS\nEND DESIGN\n";
    std::fs::write(&def, text).unwrap();
    let doc = LayoutDocument::open("top.def", &def).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(named(&doc), ["Die area boundary", "MET3 routing"]);
}

#[test]
fn small_movements_reuse_the_scene() {
    let doc = LayoutDocument::synthetic_demo();
    let id = |bounds| {
        let scene = doc.extract_scene(&request(bounds, 512)).unwrap();
        scene.geometry.id
    };
    let first = id([10.0, 10.0, 110.0, 110.0]);
    assert_eq!(id([10.5, 10.2, 110.5, 110.2]), first);
    assert_eq!(id([10.5, 10.2, 111.0, 110.7]), first);
    assert_ne!(id([10.0, 10.0, 20.0, 20.0]), first);
    assert_eq!(id([10.0, 10.0, 110.0, 110.0]), first);
}

#[test]
fn projects_markers_to_the_screen() {
    let marker = |id: &str, kind, bounds_um| OverlayMarker {
        id: id.into(),
        kind,
        label: String::new(),
        bounds_um,
        details: None,
    };
    let mut doc = LayoutDocument::synthetic_demo();
    doc.overlays = vec![
        marker(
            "tiny",
            OverlayKind::DrcViolation,
            [50.0, 50.0, 50.01, 50.01],
        ),
        marker("path", OverlayKind::TimingPath, [20.0, 60.0, 80.0, 90.0]),
        marker(
            "outside",
            OverlayKind::DrcViolation,
            [150.0, 50.0, 151.0, 51.0],
        ),
        marker("broken", OverlayKind::DrcViolation, [f64::NAN; 4]),
    ];
    let mut req = request([0.0, 0.0, 100.0, 100.0], 1000);
    let scene = doc.extract_scene(&req).unwrap();
    let [tiny, path] = &scene.overlays[..] else {
        panic!("{:?}", scene.overlays);
    };
    // Enlarged around its position. The y axis points down on screen.
    let [x0, y0, x1, y1] = tiny.bounds_px;
    assert_eq!(tiny.id, "tiny");
    assert!((x1 - x0 - 9.0).abs() < 0.01 && (y1 - y0 - 9.0).abs() < 0.01);
    assert!((x0 + x1 - 1000.1).abs() < 0.1 && (y0 + y1 - 999.9).abs() < 0.1);
    assert_eq!(path.bounds_px, [200.0, 100.0, 800.0, 400.0]);
    // Frame and fill for the violation, only a frame for the path.
    assert_eq!(scene.overlay_rects.len(), 5 + 4);

    req.show_overlays = false;
    assert!(doc.extract_scene(&req).unwrap().overlay_rects.is_empty());
}

#[test]
fn rejects_impossible_viewports() {
    let doc = LayoutDocument::synthetic_demo();
    let ok = request([0.0, 0.0, 10.0, 10.0], 100);
    assert!(doc.extract_scene(&ok).is_ok());
    let rejected = |edit: fn(&mut ViewportRequest)| {
        let mut req = ok.clone();
        edit(&mut req);
        assert!(doc.extract_scene(&req).is_err(), "{req:?}");
    };
    rejected(|r| r.width_px = 0);
    rejected(|r| r.height_px = 100_000);
    rejected(|r| r.world_bounds_um = [10.0, 0.0, 0.0, 10.0]);
    rejected(|r| r.world_bounds_um[2] = f64::NAN);
    rejected(|r| r.world_bounds_um[2] = f64::INFINITY);
}

#[test]
fn rejects_recursive_and_empty_libraries() {
    let error = |build: fn(&mut Writer)| {
        let mut w = Writer::new();
        build(&mut w);
        let result = LayoutDocument::from_gds("test", w.finish());
        result.unwrap_err().to_string()
    };
    let recursive = error(|w| {
        w.cell("A", |w| w.sref("B", [0, 0], false, 0));
        w.cell("B", |w| w.sref("A", [0, 0], false, 0));
    });
    assert!(recursive.contains("contains itself"), "{recursive}");
    assert!(error(|_| {}).contains("no cells"));
}

#[test]
fn tells_the_format_and_the_size_of_the_hierarchy() {
    let info = LayoutDocument::synthetic_demo().info();
    assert_eq!(info.format.as_deref(), Some("gds"));
    assert_eq!((info.cell_count, info.instance_count), (Some(1), Some(0)));

    let doc = document(|w| {
        w.cell("LEAF", |w| w.rect(68, [0, 0, 500, 500]));
        w.cell("LABELS", |_| {});
        w.cell("ROW", |w| {
            w.aref("LEAF", [30, 20], [[0, 0], [30_000, 0], [0, 20_000]]);
            // It has no shapes, but it is there.
            w.sref("LABELS", [0, 0], false, 0);
        });
        w.cell("TOP", |w| {
            w.sref("ROW", [0, 0], false, 0);
            w.sref("ROW", [0, 50_000], true, 0);
        });
    });
    let info = doc.info();
    assert_eq!(info.format.as_deref(), Some("gds"));
    // Those of a cell count once, however often it is used.
    assert_eq!((info.cell_count, info.instance_count), (Some(4), Some(603)));
}

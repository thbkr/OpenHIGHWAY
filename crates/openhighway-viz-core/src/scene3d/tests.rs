use super::*;
use crate::gds::tests::Writer;
use openhighway_core::HeatmapKind;

pub(crate) fn document(build: impl FnOnce(&mut Writer)) -> LayoutDocument {
    let mut w = Writer::new();
    w.cell("TOP", build);
    LayoutDocument::from_gds("test", w.finish()).unwrap()
}

/// A stack of SKY130 in the middle of 10 x 10 um, from a well to met3.
pub(crate) fn via_stack() -> LayoutDocument {
    document(|w| {
        w.rect_on((235, 4), [0, 0, 10_000, 10_000]);
        w.rect_on((64, 20), [1000, 1000, 9000, 9000]);
        for (layer, half) in [((68, 20), 2000), ((69, 20), 1000), ((70, 20), 1500)] {
            w.rect_on(layer, [5000 - half, 5000 - half, 5000 + half, 5000 + half]);
        }
        w.rect_on((68, 44), [4900, 4900, 5100, 5100]);
        w.rect_on((69, 44), [4900, 4900, 5100, 5100]);
    })
}

pub(crate) fn request(document: &LayoutDocument) -> Viewport3dRequest {
    let view = FitView3d {
        yaw_deg: 45.0,
        pitch_deg: 35.0,
        fov_deg: 38.0,
        projection: Projection3d::Perspective,
        size_px: [320, 200],
        z_scale: 6.0,
        explode_factor: 0.0,
    };
    Viewport3dRequest {
        document_id: "test".into(),
        width_px: 320,
        height_px: 200,
        roi_bounds_um: None,
        camera: document.fit_camera_3d(None, &view).unwrap(),
        visible_layers: vec![],
        z_scale: 6.0,
        explode_factor: 0.0,
        show_substrate: true,
        dim_non_vias: false,
        clip: None,
        overlay_boxes: vec![],
        show_document_overlays: false,
        interactive: false,
        heatmap: None,
    }
}

pub(crate) fn marker(id: &str, bounds_um: [f64; 4]) -> Render3dOverlayBox {
    Render3dOverlayBox {
        id: id.into(),
        kind: "drc_violation".into(),
        bounds_um,
        z_min_um: None,
        z_max_um: None,
        layer_hint: None,
        color_hex: None,
    }
}

fn heatmap(bounds_um: [f64; 4], cols: u32, rows: u32, values: Vec<f32>) -> LayoutHeatmap {
    LayoutHeatmap {
        kind: HeatmapKind::IrDrop,
        label: "IR drop".into(),
        unit: "mV".into(),
        bounds_um,
        cols,
        rows,
        min_value: 0.0,
        max_value: 10.0,
        values,
    }
}

/// What is different, and how.
type Change = (&'static str, fn(&mut Viewport3dRequest));

fn scene(document: &LayoutDocument, req: &Viewport3dRequest) -> Viewport3dScene {
    document.extract_scene_3d(req, MAX_3D_BOXES).unwrap()
}

fn close<const N: usize>(a: [f32; N], b: [f32; N]) -> bool {
    a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-3)
}

/// Index of a layer in the boxes of a scene.
fn index_of(document: &LayoutDocument, name: &str) -> u32 {
    let stack = document.stack();
    find_layer(stack, name).unwrap_or_else(|| panic!("no layer '{name}'")) as u32
}

fn box_on(scene: &Viewport3dScene, index: u32) -> &SceneBox3d {
    let g = &scene.geometry;
    let boxes = g.via_boxes.iter().chain(&g.solid_boxes);
    let mut boxes = boxes.chain(&g.translucent_boxes);
    boxes.find(|b| b.flags & LAYER_INDEX_MASK == index).unwrap()
}

#[test]
fn boxes_have_their_physical_positions_in_three_buckets() {
    let document = via_stack();
    let scene = scene(&document, &request(&document));
    let geometry = &scene.geometry;
    let absolute = |b: &SceneBox3d| {
        let [x, y] = geometry.origin_um.map(|v| v as f32);
        let ([x0, y0, z0], [x1, y1, z1]) = (b.min_xyz, b.max_xyz);
        ([x0 + x, y0 + y, z0], [x1 + x, y1 + y, z1])
    };
    assert_eq!(geometry.document_id, "test");
    assert_eq!(geometry.via_boxes.len(), 2);
    assert_eq!(geometry.solid_boxes.len(), 3);
    assert_eq!(geometry.translucent_boxes.len(), 2);
    assert_eq!(geometry.layer_counts, [1; 7]);

    // The factor for the height is not a part of them.
    assert_eq!(scene.z_scale, 6.0);
    let via = absolute(&geometry.via_boxes[0]);
    assert!(
        close(via.0, [4.9, 4.9, 1.74]) && close(via.1, [5.1, 5.1, 2.01]),
        "{via:?}"
    );
    let met3 = absolute(geometry.solid_boxes.last().unwrap());
    assert!(
        close(met3.0, [3.5, 3.5, 2.79]) && close(met3.1, [6.5, 6.5, 3.64]),
        "{met3:?}"
    );

    let stack = document.stack_info();
    for b in &geometry.via_boxes {
        let layer = &stack.layers[(b.flags & LAYER_INDEX_MASK) as usize];
        assert!(layer.name.starts_with("via"));
        assert_eq!(b.flags & !LAYER_INDEX_MASK, BIT_VIA);
        assert_eq!(b.color[3], 255);
    }
    for b in geometry
        .solid_boxes
        .iter()
        .chain(&geometry.translucent_boxes)
    {
        assert_eq!(b.flags & !LAYER_INDEX_MASK, 0);
    }
    assert!(geometry.translucent_boxes.iter().all(|b| b.color[3] < 128));
    assert_eq!(size_of::<SceneBox3d>(), 32);

    let substrate = scene.substrate_box.unwrap();
    let (low, high) = absolute(&substrate);
    assert!(close(low, [0.0, 0.0, -0.35]) && close(high, [10.0, 10.0, 0.0]));
    assert_eq!(substrate.flags, NO_LAYER | BIT_SUBSTRATE);
}

#[test]
fn only_the_region_and_the_level_of_detail_decide_about_the_geometry() {
    let mut document = via_stack();
    document.overlays = vec![OverlayMarker {
        id: "m1".into(),
        kind: OverlayKind::DrcViolation,
        label: "met1 spacing".into(),
        bounds_um: [4.0, 4.0, 5.0, 5.0],
        details: None,
    }];
    let base = request(&document);
    let first = scene(&document, &base);
    let changes: [Change; 14] = [
        ("yaw", |r| r.camera.yaw_deg += 90.0),
        ("pitch", |r| r.camera.pitch_deg = 80.0),
        ("distance", |r| r.camera.distance_um /= 3.0),
        ("target", |r| r.camera.target_um = [1.0, 2.0, 3.0]),
        ("projection", |r| {
            r.camera.projection = Projection3d::Orthographic
        }),
        ("size", |r| (r.width_px, r.height_px) = (1280, 720)),
        ("Z scale", |r| r.z_scale = 20.0),
        ("explode", |r| r.explode_factor = 2.0),
        ("visible layers", |r| r.visible_layers = vec![(68, 20)]),
        ("X-ray", |r| r.dim_non_vias = true),
        ("substrate", |r| r.show_substrate = false),
        ("clip", |r| {
            r.clip = Some(ClipPlanes3d {
                x_min_frac: 0.5,
                z_max_frac: 0.5,
                ..Default::default()
            });
        }),
        ("markers", |r| {
            r.overlay_boxes = vec![marker("a", [1.0, 1.0, 2.0, 2.0])];
            r.show_document_overlays = true;
        }),
        ("heatmap", |r| {
            r.heatmap = Some(heatmap([0.0, 0.0, 10.0, 10.0], 1, 1, vec![5.0]));
            r.interactive = true;
        }),
    ];
    for (what, change) in changes {
        let mut req = base.clone();
        change(&mut req);
        let other = scene(&document, &req);
        assert!(Arc::ptr_eq(&first.geometry, &other.geometry), "{what}");
    }

    let coarse = document.extract_scene_3d(&base, MAX_3D_BOXES_INTERACTIVE_CPU);
    assert_ne!(coarse.unwrap().geometry.id, first.geometry.id);
    let mut elsewhere = base.clone();
    elsewhere.roi_bounds_um = Some([4.0, 4.0, 6.0, 6.0]);
    assert_ne!(scene(&document, &elsewhere).geometry.id, first.geometry.id);
    // All of them are still there.
    assert_eq!(scene(&document, &base).geometry.id, first.geometry.id);
}

#[test]
fn nearly_the_same_region_shares_the_geometry() {
    let document = via_stack();
    let mut req = request(&document);
    let mut id_of = |roi| {
        req.roi_bounds_um = Some(roi);
        let scene = scene(&document, &req);
        // The planes are exactly where they were asked for, in the coordinates of the boxes.
        let [x, y] = scene.geometry.origin_um;
        let (low, high) = (scene.clip_min_xyz, scene.clip_max_xyz);
        let clipped = [low[0], low[1], high[0], high[1]];
        let clipped = [0, 1, 2, 3].map(|i| f64::from(clipped[i]) + [x, y][i % 2]);
        assert!(
            (0..4).all(|i| (clipped[i] - roi[i]).abs() < 1e-5),
            "{clipped:?}"
        );
        scene.geometry.id
    };
    let first = id_of([2.01, 2.01, 7.99, 7.99]);
    assert_eq!(id_of([2.02, 2.03, 7.98, 7.97]), first);
    assert_ne!(id_of([2.5, 2.01, 8.0, 7.99]), first);
}

#[test]
fn the_cache_keeps_the_regions_that_were_used_last() {
    let document = via_stack();
    let mut req = request(&document);
    let mut id_of = |x: f64| {
        req.roi_bounds_um = Some([x, 0.0, x + 1.0, 1.0]);
        scene(&document, &req).geometry.id
    };
    let ids = [0.0, 2.0, 4.0, 6.0].map(&mut id_of);
    assert_eq!([0.0, 2.0, 4.0, 6.0].map(&mut id_of), ids);
    id_of(0.0);
    id_of(8.0);
    // The second one was the oldest.
    assert_eq!([0.0, 4.0, 6.0].map(&mut id_of), [ids[0], ids[2], ids[3]]);
    assert_ne!(id_of(2.0), ids[1]);
}

#[test]
fn a_scene_has_no_more_boxes_than_allowed() {
    // 90000 vias next to a wire.
    let mut w = Writer::new();
    w.cell("CUT", |w| w.rect_on((68, 44), [0, 0, 150, 150]));
    w.cell("TOP", |w| {
        w.aref("CUT", [300, 300], [[0, 0], [100_000, 0], [0, 100_000]]);
        w.rect_on((68, 20), [-1000, 0, -500, 100_000]);
    });
    let document = LayoutDocument::from_gds("test", w.finish()).unwrap();
    let req = request(&document);
    let count = |max: usize| {
        let scene = document.extract_scene_3d(&req, max).unwrap();
        let count = scene.geometry.via_boxes.len();
        // The wire is never lost.
        assert_eq!(scene.geometry.solid_boxes.len(), 1);
        assert_eq!(scene.primitives(), count + 2);
        count
    };
    assert_eq!(count(MAX_3D_BOXES), 90_000);
    let few = count(MAX_3D_BOXES_INTERACTIVE_CPU);
    assert!((1..MAX_3D_BOXES_INTERACTIVE_CPU).contains(&few), "{few}");
    // Silly limits are corrected.
    assert!(count(0) < MIN_3D_BOXES);
    assert_eq!(count(usize::MAX), 90_000);
}

#[test]
fn merged_boxes_cover_as_much_as_their_shapes() {
    let alone = [1.0, 2.0, 5.0, 4.0];
    assert_eq!(covered(alone, 1.0, 1.0), alone);
    let merged = covered([0.0, 0.0, 2.0, 2.0], 0.25, 4.0);
    assert_eq!(merged, [0.5, 0.5, 1.5, 1.5]);
}

#[test]
fn layers_are_hidden_by_their_bits() {
    let document = via_stack();
    let mut req = request(&document);
    let all = scene(&document, &req);
    assert_eq!(all.layer_visibility_mask, [u32::MAX; 4]);
    assert_eq!(all.primitives(), 8);

    req.visible_layers = vec![(69, 20), (1, 2)];
    let scene = scene(&document, &req);
    let met2 = index_of(&document, "met2");
    assert_eq!(scene.layer_visibility_mask, [1 << met2, 0, 0, 0]);
    assert_eq!(scene.primitives(), 2);
    for index in 0..7 {
        let b = box_on(&scene, index);
        assert_eq!(scene.visible_box(b).is_some(), index == met2, "{index}");
    }
    // It belongs to no layer.
    assert!(scene.visible_box(&scene.substrate_box.unwrap()).is_some());
}

#[test]
fn layers_move_apart_without_changing_their_thickness() {
    let document = via_stack();
    let mut req = request(&document);
    req.explode_factor = 2.0;
    req.z_scale = 3.0;
    let scene = scene(&document, &req);
    // met3 is the highest of seven layers.
    let step = 2.0 * (3.64f32 / 7.0);
    assert!((scene.explode_step_um - step).abs() < 1e-5);
    assert!((scene.max_exploded_z_um - (3.64 + 6.0 * step)).abs() < 1e-5);
    for name in ["nwell", "met1", "via", "met3"] {
        let index = index_of(&document, name);
        let b = box_on(&scene, index);
        let visible = scene.visible_box(b).unwrap();
        let lift = step * index as f32;
        let expected = [b.min_xyz[2], b.max_xyz[2]].map(|z| (z + lift) * 3.0);
        assert!(close([visible.min[2], visible.max[2]], expected), "{name}");
        assert_eq!(visible.cut_faces, 0, "{name}");
    }

    // Too flat to take a share of the height.
    let flat = self::document(|w| w.rect_on((68, 20), [0, 0, 1000, 1000]));
    let mut req = request(&flat);
    req.explode_factor = 99.0;
    let scene = self::scene(&flat, &req);
    assert!((scene.explode_step_um - 3.0 * 1.74).abs() < 1e-5);
}

#[test]
fn planes_cut_the_boxes_and_mark_the_faces() {
    let document = via_stack();
    let mut req = request(&document);
    req.clip = Some(ClipPlanes3d {
        x_min_frac: 0.45,
        y_max_frac: 0.5,
        z_max_frac: 0.9,
        ..Default::default()
    });
    let scene = scene(&document, &req);
    let origin = scene.geometry.origin_um.map(|v| v as f32);
    let visible = |name: &str| {
        let visible = scene.visible_box(box_on(&scene, index_of(&document, name)));
        visible.map(|v| {
            let ([x0, y0, z0], [x1, y1, z1]) = (v.min, v.max);
            let [x, y] = origin;
            (
                [x0 + x, y0 + y, z0 / 6.0],
                [x1 + x, y1 + y, z1 / 6.0],
                v.cut_faces,
            )
        })
    };
    let (low, high, cut) = visible("met1").unwrap();
    assert!(close(low, [4.5, 3.0, 1.38]) && close(high, [7.0, 5.0, 1.74]));
    // At -x and +y.
    assert_eq!(cut, 0b001001);
    let (_, high, cut) = visible("met3").unwrap();
    assert!((high[2] - 3.64 * 0.9).abs() < 1e-3);
    assert_eq!(cut, 0b101001);
    // The floor is cut from the sides only.
    let floor = scene.visible_box(&scene.substrate_box.unwrap()).unwrap();
    assert!((floor.min[2] + 0.35 * 6.0).abs() < 1e-4 && floor.max[2] == 0.0);
    assert_eq!(floor.cut_faces, 0b001001);

    let mut req = request(&document);
    for (z_min_frac, expected) in [(0.0, true), (0.5, false)] {
        req.clip = Some(ClipPlanes3d {
            z_min_frac,
            ..Default::default()
        });
        let scene = self::scene(&document, &req);
        let b = box_on(&scene, index_of(&document, "nwell"));
        assert_eq!(scene.visible_box(b).is_some(), expected);
        assert!(scene.visible_box(&scene.substrate_box.unwrap()).is_some());
    }
    // Planes that have passed each other leave nothing.
    req.clip = Some(ClipPlanes3d {
        x_min_frac: 0.8,
        x_max_frac: 0.2,
        ..Default::default()
    });
    let scene = self::scene(&document, &req);
    let boxes = scene
        .geometry
        .solid_boxes
        .iter()
        .chain(&scene.substrate_box);
    assert!(boxes.copied().all(|b| scene.visible_box(&b).is_none()));
}

#[test]
fn nothing_is_cut_without_planes() {
    let document = via_stack();
    let scene = scene(&document, &request(&document));
    let g = &scene.geometry;
    let boxes = g.via_boxes.iter().chain(&g.solid_boxes);
    let boxes = boxes
        .chain(&g.translucent_boxes)
        .chain(&scene.substrate_box);
    assert!(
        boxes
            .copied()
            .all(|b| scene.visible_box(&b).unwrap().cut_faces == 0)
    );
}

#[test]
fn a_heatmap_becomes_tiles_on_the_silicon() {
    let document = via_stack();
    let mut req = request(&document);
    // Row 0 is at the bottom. The right half is outside of the region.
    let values = vec![10.0, 0.0, 5.0, 0.0, f32::NAN, 2.0, 1.0, 1.0];
    req.heatmap = Some(heatmap([0.0, 0.0, 20.0, 10.0], 4, 2, values));
    let found = scene(&document, &req);
    let origin = found.geometry.origin_um.map(|v| v as f32);
    let at = |b: &SceneBox3d| [0, 1].map(|i| (b.min_xyz[i] + origin[i], b.max_xyz[i] + origin[i]));
    let places: Vec<_> = found.heatmap_boxes.iter().map(at).collect();
    assert_eq!(
        places,
        [[(0.0, 5.0), (0.0, 5.0)], [(5.0, 10.0), (5.0, 10.0)]]
    );
    let hot = &found.heatmap_boxes[0];
    assert_eq!([hot.min_xyz[2], hot.max_xyz[2]], [0.01, 0.04]);
    assert_eq!(hot.flags, NO_LAYER | BIT_HEATMAP);
    assert_eq!(hot.color, [232, 44, 36, 255]);

    // From blue over cyan and yellow to red.
    assert_eq!(thermal_color(0.0), [32, 72, 224, 255]);
    assert_eq!(thermal_color(1.0 / 3.0), [24, 204, 232, 255]);
    assert_eq!(thermal_color(2.0 / 3.0), [248, 220, 56, 255]);
    assert_eq!(thermal_color(7.0), thermal_color(1.0));

    req.heatmap = Some(heatmap([0.0, 0.0, 20.0, 10.0], 4, 2, vec![1.0; 7]));
    let error = document.extract_scene_3d(&req, MAX_3D_BOXES).unwrap_err();
    assert!(
        error.to_string().contains("7 values, but 4 x 2 cells"),
        "{error}"
    );
    // All values are the same.
    let mut flat = heatmap([0.0, 0.0, 10.0, 10.0], 1, 1, vec![3.0]);
    (flat.min_value, flat.max_value) = (3.0, 3.0);
    req.heatmap = Some(flat);
    assert_eq!(
        scene(&document, &req).heatmap_boxes[0].color,
        thermal_color(0.0)
    );
}

#[test]
fn markers_are_where_their_layer_is() {
    let document = via_stack();
    let mut req = request(&document);
    let tiny = [5.0, 5.0, 5.01, 5.01];
    let on = |name: &str| Render3dOverlayBox {
        layer_hint: Some(name.into()),
        ..marker(name, tiny)
    };
    req.overlay_boxes = vec![
        marker("all", [1.0, 1.0, 3.0, 2.0]),
        on("MET2"),
        on("68/44"),
        on("nonsense"),
        Render3dOverlayBox {
            z_min_um: Some(1.38),
            z_max_um: Some(2.37),
            color_hex: Some("#010203".into()),
            kind: "via_pillar".into(),
            ..marker("pillar", tiny)
        },
        marker("elsewhere", [50.0, 50.0, 51.0, 51.0]),
    ];
    let found = scene(&document, &req);
    let heights: Vec<_> = found
        .overlays
        .iter()
        .map(|o| [o.z_min_um, o.z_max_um])
        .collect();
    let all = [0.0, 3.64];
    assert_eq!(
        heights,
        [all, [2.01, 2.37], [1.74, 2.01], all, [1.38, 2.37]]
    );
    let layers: Vec<_> = found
        .overlays
        .iter()
        .map(|o| o.layer.map(|l| l as u32))
        .collect();
    let (met2, via) = (index_of(&document, "met2"), index_of(&document, "via"));
    assert_eq!(layers, [None, Some(met2), Some(via), None, None]);
    assert_eq!(found.overlays[1].bounds_um, tiny);

    for (drawn, overlay) in found.overlay_boxes.iter().zip(&found.overlays) {
        assert_ne!(drawn.flags & BIT_OVERLAY, 0);
        // Large enough to be seen, and a bit larger than what it marks.
        let size = [0, 1].map(|i| drawn.max_xyz[i] - drawn.min_xyz[i]);
        assert!(size.iter().all(|size| *size >= 0.15), "{size:?}");
        assert!(f64::from(drawn.min_xyz[2]) < overlay.z_min_um);
        assert!(f64::from(drawn.max_xyz[2]) > overlay.z_max_um);
        let visible = found.visible_box(drawn).unwrap();
        assert_eq!(visible.cut_faces & 0b100000, 0, "{}", overlay.id);
    }
    assert_eq!(found.overlay_boxes[4].color[..3], [1, 2, 3]);

    // In the exploded view, it follows its layers. Hiding those does not hide it.
    req.explode_factor = 1.0;
    req.visible_layers = vec![(64, 20)];
    let found = scene(&document, &req);
    let step = found.explode_step_um;
    let met1 = index_of(&document, "met1");
    assert_eq!(
        found.lift_um(found.overlay_boxes[1].flags),
        [step * met2 as f32; 2]
    );
    let ends = [met1, met2].map(|index| step * index as f32);
    assert_eq!(found.lift_um(found.overlay_boxes[4].flags), ends);
    assert!(
        found
            .overlay_boxes
            .iter()
            .all(|b| found.visible_box(b).is_some())
    );
}

#[test]
fn markers_of_the_layout_are_shown_on_request() {
    let mut document = via_stack();
    let of = |id: &str, kind: OverlayKind, label: &str, details: Option<&str>| OverlayMarker {
        id: id.into(),
        kind,
        label: label.into(),
        bounds_um: [4.0, 4.0, 5.0, 5.0],
        details: details.map(String::from),
    };
    document.overlays = vec![
        of(
            "a",
            OverlayKind::DrcViolation,
            "Metal Spacing",
            Some("on met2, 0.1 um"),
        ),
        of("b", OverlayKind::AntennaViolation, "met1", None),
        of("c", OverlayKind::MacroBoundary, "met3_ram", None),
        of("d", OverlayKind::TimingPath, "worst path", None),
    ];
    let mut req = request(&document);
    assert!(scene(&document, &req).overlay_boxes.is_empty());
    req.show_document_overlays = true;
    req.overlay_boxes = vec![marker("own", [1.0, 1.0, 2.0, 2.0])];
    let found = scene(&document, &req);
    let found: Vec<_> = found
        .overlays
        .iter()
        .map(|o| (&o.id[..], &o.kind[..], o.z_min_um))
        .collect();
    let expected = [
        ("a", "drc_violation", 2.01),
        ("b", "antenna_violation", 1.38),
        ("c", "macro_boundary", 0.0),
        ("d", "timing_path", 0.0),
        ("own", "drc_violation", 0.0),
    ];
    assert_eq!(found, expected);
}

#[test]
fn a_technology_with_too_many_layers_loses_its_markers_first() {
    // 150 layers that nobody knows. Three of them are only boundaries.
    let document = document(|w| {
        for number in 300..450 {
            w.rect_on((number, 0), [0, 0, 1000, 1000]);
        }
        w.rect_on((235, 4), [0, 0, 1000, 1000]);
    });
    let stack = document.stack();
    assert_eq!(stack.layers.len(), 151);
    let drawn = drawn_layers(stack);
    assert_eq!(drawn.len(), MAX_LAYERS);
    assert!(drawn.is_sorted());
    let lost = drawn
        .iter()
        .find(|i| Bucket::of(&stack.layers[**i]) == Bucket::Translucent);
    assert_eq!(lost, None);

    let mut req = request(&document);
    let highest = stack.layers[drawn[127]].gds_layer;
    req.visible_layers = vec![(highest, 0)];
    let scene = scene(&document, &req);
    assert_eq!(scene.layer_visibility_mask, [0, 0, 0, 1 << 31]);
    assert_eq!(scene.geometry.layer_counts.len(), MAX_LAYERS);
    assert_eq!(scene.primitives(), 2);
}

#[test]
fn requests_that_make_no_sense_are_refused() {
    let document = via_stack();
    let base = request(&document);
    let changes: [Change; 9] = [
        ("no pixels", |r| r.width_px = 0),
        ("too many pixels", |r| r.height_px = 1 << 20),
        ("yaw", |r| r.camera.yaw_deg = f64::NAN),
        ("target", |r| r.camera.target_um[2] = f64::INFINITY),
        ("distance", |r| r.camera.distance_um = 0.0),
        ("region", |r| r.roi_bounds_um = Some([5.0, 5.0, 5.0, 9.0])),
        ("Z scale", |r| r.z_scale = f64::NAN),
        ("explode factor", |r| r.explode_factor = f64::INFINITY),
        ("plane", |r| {
            r.clip = Some(ClipPlanes3d {
                x_min_frac: f64::NAN,
                ..Default::default()
            });
        }),
    ];
    for (what, change) in changes {
        let mut req = base.clone();
        change(&mut req);
        let result = document.extract_scene_3d(&req, MAX_3D_BOXES);
        assert!(matches!(result, Err(CoreError::Config(_))), "{what}");
    }

    // These have limits instead.
    let mut req = base.clone();
    req.camera.pitch_deg = 90.0;
    req.camera.fov_deg = 1.0;
    req.z_scale = 0.1;
    req.explode_factor = -1.0;
    let scene = scene(&document, &req);
    assert_eq!((scene.camera.pitch_deg, scene.camera.fov_deg), (89.0, 10.0));
    assert_eq!((scene.z_scale, scene.explode_step_um), (1.0, 0.0));
}

#[test]
fn an_empty_layout_can_be_shown() {
    let document = document(|_| {});
    let scene = scene(&document, &request(&document));
    assert_eq!(scene.primitives(), 1);
}

#[test]
fn the_matrix_pixels_and_rays_agree() {
    let document = via_stack();
    for projection in [Projection3d::Perspective, Projection3d::Orthographic] {
        let mut req = request(&document);
        req.camera.projection = projection;
        req.camera.yaw_deg = 200.0;
        let scene = scene(&document, &req);
        let view = scene.view();
        let matrix = view.view_projection();
        let [near, far] = view.depth_range();
        for point in [[5.0, 5.0, 3.0], [1.0, 2.0, 0.0], [9.0, 3.0, 20.0]] {
            let at = view.to_camera(point);
            let pixel = view.to_pixel(at);
            assert!(near < at[2] && at[2] < far);

            let clip = [0, 1, 2, 3].map(|row| {
                let sum = (0..3).map(|i| f64::from(matrix[i][row]) * point[i]);
                sum.sum::<f64>() + f64::from(matrix[3][row])
            });
            let [x, y, depth] = [0, 1, 2].map(|i| clip[i] / clip[3]);
            assert!(
                ((x + 1.0) * 160.0 - pixel[0]).abs() < 1e-3,
                "{projection:?}"
            );
            assert!(
                ((1.0 - y) * 100.0 - pixel[1]).abs() < 1e-3,
                "{projection:?}"
            );
            assert!((0.0..1.0).contains(&depth), "{depth}");

            // The ray through the pixel goes back to the point.
            let ray = view.ray(pixel[0], pixel[1]);
            let hit = [0, 1, 2].map(|i| ray.origin[i] + ray.direction[i] * at[2]);
            assert!((0..3).all(|i| (hit[i] - point[i]).abs() < 1e-6), "{hit:?}");
        }
    }
}

#[test]
fn the_fitting_camera_shows_everything() {
    let document = via_stack();
    for projection in [Projection3d::Perspective, Projection3d::Orthographic] {
        for (yaw_deg, pitch_deg, size_px) in [
            (0.0, 2.0, [200, 200]),
            (30.0, 60.0, [900, 200]),
            (200.0, 89.0, [100, 800]),
        ] {
            let camera = document.fit_camera_3d(
                Some([2.0, 2.0, 8.0, 6.0]),
                &FitView3d {
                    yaw_deg,
                    pitch_deg,
                    fov_deg: 38.0,
                    projection,
                    size_px,
                    z_scale: 6.0,
                    explode_factor: 1.0,
                },
            );
            let mut req = request(&document);
            req.camera = camera.unwrap();
            req.roi_bounds_um = Some([2.0, 2.0, 8.0, 6.0]);
            [req.width_px, req.height_px] = size_px;
            req.explode_factor = 1.0;
            let scene = scene(&document, &req);
            let view = scene.view();
            let mut closest = f64::INFINITY;
            let (low, high) = (scene.clip_min_xyz, scene.clip_max_xyz);
            for i in 0..8 {
                let corner =
                    [0, 1, 2].map(|a| f64::from(if i >> a & 1 == 0 { low[a] } else { high[a] }));
                let corner = [
                    corner[0],
                    corner[1],
                    corner[2].min(scene.max_exploded_z_um.into()) * 6.0,
                ];
                let at = view.to_camera(corner);
                assert!(at[2] > view.depth_range()[0]);
                let [x, y] = view.to_pixel(at);
                let [w, h] = size_px.map(f64::from);
                let gap = (x / w).min(1.0 - x / w).min(y / h).min(1.0 - y / h);
                assert!(gap >= 0.0, "{projection:?} {yaw_deg} {pitch_deg}: {x} {y}");
                closest = closest.min(gap);
            }
            // Without wasting the space.
            assert!(
                closest < 0.12,
                "{projection:?} {yaw_deg} {pitch_deg}: {closest}"
            );
        }
    }
}

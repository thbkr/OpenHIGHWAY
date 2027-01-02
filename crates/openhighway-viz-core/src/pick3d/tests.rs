use super::*;
use crate::gds::tests::Writer;
use crate::scene3d::tests::{document, marker, request, via_stack};
use openhighway_core::{ClipPlanes3d, Projection3d, Render3dOverlayBox, Viewport3dRequest};

fn pick_at(
    document: &LayoutDocument,
    req: &Viewport3dRequest,
    [x_px, y_px]: [f64; 2],
) -> Option<Pick3dHit> {
    let req = Pick3dRequest {
        viewport: req.clone(),
        x_px,
        y_px,
        project_id: None,
    };
    let response = document.pick_3d(&req, None).unwrap();
    assert_eq!((response.x_px, response.y_px), (x_px, y_px));
    response.hit
}

/// The pixel of a position on the chip, before the layers have been moved.
fn pixel_of(document: &LayoutDocument, req: &Viewport3dRequest, [x, y, z]: [f64; 3]) -> [f64; 2] {
    let scene = document.scene_3d(req, LodTier::FULL).unwrap();
    let origin = scene.geometry.origin_um;
    let view = scene.view();
    view.to_pixel(view.to_camera([x - origin[0], y - origin[1], z * f64::from(scene.z_scale)]))
}

/// What is at the pixel of a position.
fn pick(document: &LayoutDocument, req: &Viewport3dRequest, at: [f64; 3]) -> Option<Pick3dHit> {
    pick_at(document, req, pixel_of(document, req, at))
}

fn close<const N: usize>(a: [f64; N], b: [f64; N]) -> bool {
    a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 2e-3)
}

#[test]
fn the_closest_box_is_hit_at_its_surface() {
    let document = via_stack();
    for projection in [Projection3d::Perspective, Projection3d::Orthographic] {
        let mut req = request(&document);
        req.camera.projection = projection;
        // On top of met3, which hides everything in the middle.
        let hit = pick(&document, &req, [5.0, 5.2, 3.64]).unwrap();
        assert_eq!((&hit.kind[..], &hit.layer_name[..]), ("metal", "met3"));
        assert_eq!((hit.gds_layer, hit.gds_datatype), (Some(70), Some(20)));
        assert_eq!(hit.material, Some(LayerMaterial3d::Metal));
        assert_eq!(hit.bounds_um, [3.5, 3.5, 6.5, 6.5]);
        assert_eq!((hit.z_min_um, hit.z_max_um), (2.79, 3.64));
        assert!(
            close(hit.hit_point_um, [5.0, 5.2, 3.64]),
            "{:?}",
            hit.hit_point_um
        );
        assert_eq!(hit.overlay_id, None);

        // At the side of it. The viewer is at +x and +y.
        let hit = pick(&document, &req, [6.5, 5.0, 3.0]).unwrap();
        assert_eq!(hit.layer_name, "met3");
        assert!(
            close(hit.hit_point_um, [6.5, 5.0, 3.0]),
            "{:?}",
            hit.hit_point_um
        );

        // The silicon next to the well, and nothing beside the chip.
        let hit = pick(&document, &req, [9.5, 5.0, 0.0]).unwrap();
        assert_eq!(
            (&hit.kind[..], &hit.layer_name[..]),
            ("substrate", "Substrate")
        );
        assert!(
            close(hit.hit_point_um, [9.5, 5.0, 0.0]),
            "{:?}",
            hit.hit_point_um
        );
        assert_eq!(pick(&document, &req, [25.0, 25.0, 0.0]), None);
        assert_eq!(pick_at(&document, &req, [-5.0, 20.0]), None);
    }
}

#[test]
fn what_is_hidden_or_cut_away_cannot_be_hit() {
    let document = via_stack();
    let mut req = request(&document);
    let middle = [5.0, 5.0, 3.64];
    let name = |req: &Viewport3dRequest, at| pick(&document, req, at).map(|hit| hit.layer_name);
    assert_eq!(name(&req, middle).as_deref(), Some("met3"));
    req.visible_layers = vec![(68, 20), (69, 44)];
    assert_eq!(name(&req, [5.0, 5.0, 2.79]).as_deref(), Some("via2"));
    assert_eq!(name(&req, [4.0, 6.0, 1.74]).as_deref(), Some("met1"));

    // Everything above 2.2 um is gone: the cut is the surface of met2.
    let mut req = request(&document);
    req.clip = Some(ClipPlanes3d {
        z_max_frac: 2.2 / 3.64,
        ..Default::default()
    });
    let hit = pick(&document, &req, [5.0, 5.0, 2.2]).unwrap();
    assert_eq!(hit.layer_name, "met2");
    assert!((hit.hit_point_um[2] - 2.2).abs() < 2e-3);
    // The whole layer, and not only what is left of it.
    assert_eq!((hit.z_min_um, hit.z_max_um), (2.01, 2.37));

    req.clip = Some(ClipPlanes3d {
        x_max_frac: 0.5,
        ..Default::default()
    });
    let hit = pick(&document, &req, [5.0, 4.95, 2.5]).unwrap();
    assert_eq!((&hit.kind[..], &hit.layer_name[..]), ("via", "via2"));
    assert!(close(hit.hit_point_um, [5.0, 4.95, 2.5]));
    req.show_substrate = false;
    req.visible_layers = vec![(68, 20)];
    assert_eq!(name(&req, [8.0, 8.0, 0.0]), None);
}

#[test]
fn the_exploded_view_reports_heights_on_the_chip() {
    let document = via_stack();
    let mut req = request(&document);
    req.explode_factor = 1.0;
    req.z_scale = 12.0;
    // The exploded stack is much higher.
    req.camera.distance_um *= 6.0;
    let scene = document.scene_3d(&req, LodTier::FULL).unwrap();
    let index = document
        .stack()
        .layers
        .iter()
        .position(|l| l.name == "met3");
    let lift = f64::from(scene.explode_step_um) * index.unwrap() as f64;
    let hit = pick(&document, &req, [5.5, 4.5, 3.64 + lift]).unwrap();
    assert_eq!(hit.layer_name, "met3");
    assert!(
        close(hit.hit_point_um, [5.5, 4.5, 3.64]),
        "{:?}",
        hit.hit_point_um
    );
    // At the side, at a third of its thickness.
    let hit = pick(&document, &req, [6.5, 5.0, 3.07 + lift]).unwrap();
    assert!(
        close(hit.hit_point_um, [6.5, 5.0, 3.07]),
        "{:?}",
        hit.hit_point_um
    );
}

#[test]
fn in_xray_mode_a_via_wins_over_the_metal_in_front_of_it() {
    let document = via_stack();
    let mut req = request(&document);
    let through = [5.0, 5.0, 2.6];
    assert_eq!(pick(&document, &req, through).unwrap().layer_name, "met3");
    req.dim_non_vias = true;
    let hit = pick(&document, &req, through).unwrap();
    assert_eq!((&hit.kind[..], &hit.layer_name[..]), ("via", "via2"));
    assert_eq!(hit.bounds_um, [4.9, 4.9, 5.1, 5.1]);
    // Where there is no via, the metal can still be chosen.
    let hit = pick(&document, &req, [3.6, 6.4, 3.64]).unwrap();
    assert_eq!(hit.layer_name, "met3");
}

#[test]
fn markers_and_wells_can_be_hit() {
    let document = via_stack();
    let mut req = request(&document);
    let well = pick(&document, &req, [8.5, 8.5, 0.2]).unwrap();
    assert_eq!((&well.kind[..], &well.layer_name[..]), ("device", "nwell"));

    req.overlay_boxes = vec![
        Render3dOverlayBox {
            layer_hint: Some("met3".into()),
            ..marker("spacing", [4.0, 4.0, 5.0, 5.0])
        },
        // Behind met3.
        Render3dOverlayBox {
            layer_hint: Some("met1".into()),
            ..marker("hidden", [4.9, 4.9, 5.1, 5.1])
        },
    ];
    let hit = pick(&document, &req, [4.5, 4.5, 3.64]).unwrap();
    assert_eq!(hit.kind, "overlay");
    assert_eq!(hit.overlay_id.as_deref(), Some("spacing"));
    assert_eq!(hit.layer_name, "met3");
    assert_eq!(hit.bounds_um, [4.0, 4.0, 5.0, 5.0]);
    assert_eq!((hit.z_min_um, hit.z_max_um), (2.79, 3.64));
    let hit = pick(&document, &req, [6.0, 6.0, 3.64]).unwrap();
    assert_eq!((hit.kind, hit.overlay_id), ("metal".into(), None));
}

#[test]
fn a_box_for_many_shapes_leads_to_the_one_that_is_there() {
    // A wire of 90 x 90 um made of half a million pieces.
    let mut w = Writer::new();
    w.cell("PART", |w| w.rect_on((68, 20), [0, 0, 100, 100]));
    w.cell("TOP", |w| {
        w.aref("PART", [900, 900], [[0, 0], [90_000, 0], [0, 90_000]]);
    });
    let document = LayoutDocument::from_gds("test", w.finish()).unwrap();
    let req = request(&document);
    let scene = document.scene_3d(&req, LodTier::FULL).unwrap();
    assert!(scene.geometry.solid_boxes.len() < 400_000);
    let hit = pick(&document, &req, [45.05, 45.05, 1.74]).unwrap();
    assert!(
        close(hit.bounds_um, [45.0, 45.0, 45.1, 45.1]),
        "{:?}",
        hit.bounds_um
    );
}

#[test]
fn impossible_pixels_are_refused() {
    let document = document(|w| w.rect_on((68, 20), [0, 0, 1000, 1000]));
    let req = Pick3dRequest {
        viewport: request(&document),
        x_px: f64::NAN,
        y_px: 1.0,
        project_id: None,
    };
    assert!(matches!(
        document.pick_3d(&req, None),
        Err(CoreError::Config(_))
    ));
}

/// Two inverters, a macro, a wire on two metals with a via, and a supply rail.
const PLACED: &str = "VERSION 5.8 ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 32000 32000 ) ;\n\
    ROW ROW_0 unithd 0 0 N DO 60 BY 1 STEP 460 0 ;\nROW ROW_1 unithd 0 1000 FS DO 60 BY 1 STEP 460 0 ;\n\
    COMPONENTS 3 ;\n- u1 inv + PLACED ( 2000 0 ) N ;\n- u2 inv + PLACED ( 20000 1000 ) FS ;\n\
    - ram sram + FIXED ( 16000 16000 ) N ;\nEND COMPONENTS\n\
    PINS 1 ;\n- a + NET a + DIRECTION INPUT + USE SIGNAL\n + PORT\n + LAYER met2 ( -500 -500 ) ( 500 500 )\n\
    + PLACED ( 10000 30000 ) N ;\nEND PINS\n\
    NETS 2 ;\n- a ( u1 A ) ( PIN a ) + USE SIGNAL ;\n- n1 ( u1 Y ) ( u2 A ) + USE SIGNAL\n\
    + ROUTED met1 ( 6000 8000 ) ( 12000 * )\n NEW met2 ( 12000 8000 ) ( * 12000 ) ;\nEND NETS\nEND DESIGN\n";
const SIZES: &str = "LAYER met1\n  WIDTH 0.5 ;\nEND met1\nLAYER met2\n  WIDTH 0.5 ;\nEND met2\n\
    MACRO inv\n  SIZE 4 BY 1 ;\nEND inv\nMACRO sram\n  SIZE 8 BY 12 ;\nEND sram\n";

fn placed() -> (LayoutDocument, PlacedDesign) {
    let id = std::thread::current().id();
    let dir = format!("openhighway-pick3d-{}-{id:?}", std::process::id());
    let dir = std::env::temp_dir().join(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("top.def");
    std::fs::write(&path, PLACED).unwrap();
    std::fs::write(dir.join("top.def.cells"), SIZES).unwrap();
    let opened = (
        LayoutDocument::open("top.def", &path),
        PlacedDesign::open(&path),
    );
    std::fs::remove_dir_all(&dir).unwrap();
    (opened.0.unwrap(), opened.1.unwrap())
}

#[test]
fn a_design_adds_the_names() {
    let (document, design) = placed();
    let mut req = request(&document);
    // From above, where nothing is in front of the cells.
    req.camera.pitch_deg = 89.0;
    let pick = |at: [f64; 3]| {
        let [x_px, y_px] = pixel_of(&document, &req, at);
        let req = Pick3dRequest {
            viewport: req.clone(),
            x_px,
            y_px,
            project_id: None,
        };
        document.pick_3d(&req, Some(&design)).unwrap().hit.unwrap()
    };
    let names = |hit: &Pick3dHit| (hit.instance_name.clone(), hit.cell_type.clone());
    let some = |name: &str| Some(name.to_string());

    let cell = pick([4.0, 0.5, 0.85]);
    assert_eq!(cell.kind, "cell", "{cell:?}");
    assert_eq!(names(&cell), (some("u1"), some("inv")));
    assert_eq!(cell.nets, ["a", "n1"]);
    let ram = pick([20.0, 20.0, 1.35]);
    assert_eq!(ram.kind, "macro");
    assert_eq!(names(&ram), (some("ram"), some("sram")));

    for at in [[8.0, 8.0, 1.74], [12.0, 10.0, 2.37]] {
        let wire = pick(at);
        assert_eq!(
            (&wire.kind[..], &wire.nets[..]),
            ("metal", &[String::from("n1")][..])
        );
        assert_eq!(names(&wire), (None, None));
    }
    let floor = pick([30.0, 5.0, 0.0]);
    assert_eq!(
        (&floor.kind[..], names(&floor)),
        ("substrate", (None, None))
    );
    assert!(floor.nets.is_empty());

    // Without the design, there are no names.
    let hit = self::pick(&document, &req, [4.0, 0.5, 0.85]).unwrap();
    assert_eq!((hit.instance_name, hit.nets), (None, vec![]));
}

#[test]
fn shapes_of_a_gds_get_the_names_of_its_def() {
    let (_, design) = placed();
    // The same die: a contact inside of u1, a via on the wire, and fill beside them.
    let document = document(|w| {
        w.rect_on((235, 4), [0, 0, 32_000, 32_000]);
        w.rect_on((66, 44), [3000, 400, 3170, 570]);
        w.rect_on((68, 44), [11_900, 7900, 12_100, 8100]);
        w.rect_on((68, 20), [26_000, 6000, 28_000, 7000]);
    });
    let req = request(&document);
    let pick = |at: [f64; 3]| {
        let [x_px, y_px] = pixel_of(&document, &req, at);
        let req = Pick3dRequest {
            viewport: req.clone(),
            x_px,
            y_px,
            project_id: None,
        };
        document.pick_3d(&req, Some(&design)).unwrap().hit.unwrap()
    };
    let contact = pick([3.085, 0.485, 0.94]);
    assert_eq!(
        (&contact.kind[..], &contact.layer_name[..]),
        ("via", "licon1")
    );
    assert_eq!(contact.instance_name.as_deref(), Some("u1"));
    let via = pick([12.0, 8.0, 2.01]);
    assert_eq!(
        (&via.layer_name[..], &via.nets[..]),
        ("via", &[String::from("n1")][..])
    );
    assert_eq!(via.instance_name, None);
    let fill = pick([27.0, 6.5, 1.74]);
    assert_eq!((&fill.layer_name[..], &fill.nets[..]), ("met1", &[][..]));
    assert_eq!(fill.instance_name, None);
}

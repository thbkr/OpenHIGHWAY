use super::*;
use openhighway_core::{
    Camera3d, ClipPlanes3d, HeatmapKind, LayoutHeatmap, Pick3dRequest, Projection3d,
    Render3dOverlayBox,
};
use openhighway_viz_core::{
    BIT_HEATMAP, BIT_OVERLAY, BIT_SUBSTRATE, BIT_VIA, FitView3d, NO_LAYER, Scene3dGeometry,
    SceneBox3d,
};
use std::sync::Arc;

const SIZE: u32 = 200;
const BACKDROP: [u8; 3] = BACKGROUND;

fn boxed(min_xyz: [f32; 3], max_xyz: [f32; 3], color: [u8; 4], flags: u32) -> SceneBox3d {
    SceneBox3d {
        min_xyz,
        max_xyz,
        color,
        flags,
    }
}

/// A region of 10 x 10 um from straight above: a pixel for every 0.05 um. The solid box is red and covers
/// the left half up to a height of 2 um. The via is green, higher, and in the middle. The well is white,
/// flat, and covers the right half.
pub(crate) fn scene() -> Viewport3dScene {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 32);
    let geometry = Scene3dGeometry {
        id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        document_id: "test".into(),
        origin_um: [0.0, 0.0],
        translucent_boxes: vec![boxed(
            [5.0, 0.0, 0.0],
            [10.0, 10.0, 0.2],
            [255, 255, 255, 89],
            0,
        )],
        solid_boxes: vec![boxed(
            [0.0, 0.0, 1.0],
            [5.0, 10.0, 2.0],
            [200, 0, 0, 235],
            1,
        )],
        via_boxes: vec![boxed(
            [4.0, 4.0, 2.0],
            [6.0, 6.0, 3.0],
            [0, 200, 0, 255],
            2 | BIT_VIA,
        )],
        layer_counts: vec![1, 1, 1],
    };
    Viewport3dScene {
        width_px: SIZE,
        height_px: SIZE,
        roi_bounds_um: [0.0, 0.0, 10.0, 10.0],
        camera: Camera3d {
            target_um: [5.0, 5.0, 0.0],
            // North is up.
            yaw_deg: -90.0,
            pitch_deg: 89.0,
            distance_um: 5.0 / 19f64.to_radians().tan(),
            fov_deg: 38.0,
            projection: Projection3d::Orthographic,
        },
        geometry: Arc::new(geometry),
        z_scale: 1.0,
        explode_step_um: 0.0,
        max_exploded_z_um: 3.0,
        clip_min_xyz: [0.0, 0.0, 0.0],
        clip_max_xyz: [10.0, 10.0, 3.0],
        layer_visibility_mask: [u32::MAX; 4],
        dim_non_vias: false,
        substrate_box: None,
        heatmap_boxes: vec![],
        overlay_boxes: vec![],
        overlays: vec![],
    }
}

/// The color at a position in micrometers, seen from above.
fn at(frame: &RenderedFrame, x: f64, y: f64) -> [u8; 3] {
    let column = (x / 10.0 * f64::from(SIZE)) as usize;
    let row = ((1.0 - y / 10.0) * f64::from(SIZE)) as usize;
    let i = (row * SIZE as usize + column) * 4;
    frame.rgba[i..i + 3].try_into().unwrap()
}

/// Which of the three colors is the strongest, if one is.
fn hue(color: [u8; 3]) -> Option<usize> {
    let highest = color.iter().max().unwrap();
    let mut channels = (0..3).filter(|i| color[*i] == *highest);
    channels.next().filter(|_| channels.next().is_none())
}

fn brightness([r, g, b]: [u8; 3]) -> u32 {
    u32::from(r) + u32::from(g) + u32::from(b)
}

const RED: Option<usize> = Some(0);
const GREEN: Option<usize> = Some(1);
const BLUE: Option<usize> = Some(2);

fn hides_what_is_behind(backend: &dyn RenderBackend) {
    let scene = scene();
    let frame = backend.render_3d(&scene).unwrap();
    assert_eq!((frame.width_px, frame.height_px), (SIZE, SIZE));
    assert_eq!(frame.rgba.len(), (SIZE * SIZE * 4) as usize);
    assert_eq!(frame.backend_name, backend.name());
    assert_eq!(frame.rendered_primitives, 3);
    assert!(frame.rgba.chunks(4).all(|pixel| pixel[3] == 255));
    assert_eq!(hue(at(&frame, 2.0, 5.0)), RED);
    // The via is drawn first, and is still in front.
    assert_eq!(hue(at(&frame, 4.5, 5.0)), GREEN);
    assert_eq!(hue(at(&frame, 5.5, 5.0)), GREEN);
    // One can see through the well.
    let well = at(&frame, 8.0, 5.0);
    assert!(well[0] > 60 && well[0] < 160, "{well:?}");
    // Edges are darker.
    let (edge, inside) = (at(&frame, 0.01, 5.0), at(&frame, 2.0, 5.0));
    assert!(edge[0] < inside[0], "{edge:?} {inside:?}");
}

fn applies_the_controls_of_the_view(backend: &dyn RenderBackend) {
    let plain = scene();
    let draw = |change: &dyn Fn(&mut Viewport3dScene)| {
        let mut scene = plain.clone();
        change(&mut scene);
        backend.render_3d(&scene).unwrap()
    };
    // Hidden layers.
    let frame = draw(&|s| s.layer_visibility_mask = [0b101, 0, 0, 0]);
    assert_eq!(at(&frame, 2.0, 5.0), BACKDROP);
    assert_eq!(hue(at(&frame, 5.0, 5.0)), GREEN);
    assert_eq!(frame.rendered_primitives, 2);
    let frame = draw(&|s| s.layer_visibility_mask = [0; 4]);
    assert!(frame.rgba.chunks(4).all(|pixel| pixel[..3] == BACKDROP));

    // Planes: what is left of 3 um and above 2.5 um is gone.
    let frame = draw(&|s| {
        s.clip_min_xyz[0] = 3.0;
        s.clip_max_xyz[2] = 2.5;
    });
    assert_eq!(at(&frame, 2.9, 5.0), BACKDROP);
    assert_eq!(hue(at(&frame, 3.5, 5.0)), RED);
    // The cut through the via is lighter than its surface, with a bright rim.
    let uncut = draw(&|_| ());
    assert!(brightness(at(&frame, 5.0, 5.0)) > brightness(at(&uncut, 5.0, 5.0)));
    let rim = at(&frame, 5.97, 5.0);
    assert!(rim[0] > 150 && rim[1] > 150, "{rim:?}");
    let frame = draw(&|s| s.clip_max_xyz[2] = 1.9);
    assert_eq!(hue(at(&frame, 4.5, 5.0)), RED);

    // From the side, the exploded view and the Z scale move boxes up.
    let side = |s: &mut Viewport3dScene| {
        s.camera.pitch_deg = 2.0;
        s.camera.target_um[2] = 0.0;
    };
    let via_rows = |frame: &RenderedFrame| {
        let rows = (0..SIZE).filter(|row| {
            let y = 10.0 - (f64::from(*row) + 0.5) / f64::from(SIZE) * 10.0;
            hue(at(frame, 5.9, y)) == GREEN
        });
        let rows: Vec<u32> = rows.collect();
        (rows[0], rows[rows.len() - 1])
    };
    // 3 um are 60 pixels above the middle.
    let (top, bottom) = via_rows(&draw(&|s| side(s)));
    assert!(
        top.abs_diff(40) <= 4 && bottom.abs_diff(60) <= 4,
        "{top} {bottom}"
    );
    let frame = draw(&|s| {
        side(s);
        s.explode_step_um = 0.5;
        s.max_exploded_z_um = 4.0;
        s.clip_max_xyz[2] = 4.0;
    });
    let (higher, lower) = via_rows(&frame);
    assert_eq!((top - higher, bottom - lower), (20, 20));
    let frame = draw(&|s| {
        side(s);
        s.z_scale = 1.5;
    });
    let (higher, lower) = via_rows(&frame);
    assert!((top - higher).abs_diff(30) <= 1, "{top} {higher}");
    assert!((lower - higher).abs_diff(30) <= 3, "{higher} {lower}");
}

fn shows_vias_through_everything_in_xray_mode(backend: &dyn RenderBackend) {
    let mut scene = scene();
    let mut geometry = Scene3dGeometry {
        id: u64::MAX - 1,
        document_id: "test".into(),
        origin_um: [0.0, 0.0],
        via_boxes: scene.geometry.via_boxes.clone(),
        solid_boxes: scene.geometry.solid_boxes.clone(),
        translucent_boxes: vec![],
        layer_counts: vec![0, 1, 2],
    };
    // A metal above the via.
    geometry.solid_boxes.push(boxed(
        [0.0, 3.0, 3.0],
        [10.0, 7.0, 3.5],
        [0, 0, 220, 235],
        1,
    ));
    scene.geometry = Arc::new(geometry);
    scene.max_exploded_z_um = 3.5;
    scene.clip_max_xyz[2] = 3.5;
    let frame = backend.render_3d(&scene).unwrap();
    assert_eq!(hue(at(&frame, 5.0, 5.0)), BLUE);

    scene.dim_non_vias = true;
    let xray = backend.render_3d(&scene).unwrap();
    assert_eq!(hue(at(&xray, 5.0, 5.0)), GREEN);
    // What was red is a shadow without much color.
    let [r, g, b] = at(&xray, 2.0, 1.0);
    assert!(r > BACKDROP[0] && r < 60, "{r} {g} {b}");
    assert!(r.abs_diff(g) < 20, "{r} {g} {b}");
    // Two layers are denser than one.
    assert!(brightness(at(&xray, 2.0, 5.0)) > brightness([r, g, b]));
}

fn shows_the_floor_and_markers(backend: &dyn RenderBackend) {
    let mut scene = scene();
    scene.layer_visibility_mask = [0b010, 0, 0, 0];
    // Cut off all layers up to 1.5 um: the floor stays.
    scene.clip_min_xyz[2] = 1.5;
    scene.substrate_box = Some(boxed(
        [0.0, 0.0, -0.35],
        [10.0, 10.0, 0.0],
        [58, 66, 86, 255],
        NO_LAYER | BIT_SUBSTRATE,
    ));
    let tile = |x: f32, color| {
        let (low, high) = ([x, 0.0, 0.01], [x + 1.0, 5.0, 0.04]);
        boxed(low, high, color, NO_LAYER | BIT_HEATMAP)
    };
    scene.heatmap_boxes = vec![tile(7.0, [232, 44, 36, 255]), tile(8.0, [32, 72, 224, 255])];
    scene.overlay_boxes = vec![boxed(
        [1.0, 4.0, 1.4],
        [3.0, 6.0, 2.1],
        [255, 230, 0, 150],
        1 | 1 << 16 | BIT_OVERLAY,
    )];
    let frame = backend.render_3d(&scene).unwrap();
    assert_eq!(frame.rendered_primitives, 5);
    // The silicon is blue and gray.
    assert_eq!(hue(at(&frame, 7.5, 8.0)), BLUE);
    // The colors of the heatmap are not shaded, so that they match its legend.
    let (hot, cold) = (at(&frame, 7.5, 2.5), at(&frame, 8.5, 2.5));
    assert!(hot[0] >= 230 && hot[1] <= 46, "{hot:?}");
    assert!(cold[2] >= 222 && cold[0] <= 34, "{cold:?}");
    // The marker lets the metal below shine through, and has a bright frame.
    let (marker, metal) = (at(&frame, 2.0, 5.0), at(&frame, 2.0, 2.0));
    assert!(marker[1] > 90 && metal[1] < 20, "{marker:?} {metal:?}");
    let rim = at(&frame, 1.03, 5.0);
    assert!(
        brightness(rim) > brightness(marker) + 60,
        "{rim:?} {marker:?}"
    );
    assert_eq!(at(&frame, 9.99, 9.99).map(|v| v > 20), [true; 3]);
}

/// Everything that works on one backend has to work on the other one.
fn draws_everything(backend: &dyn RenderBackend) {
    hides_what_is_behind(backend);
    applies_the_controls_of_the_view(backend);
    shows_vias_through_everything_in_xray_mode(backend);
    shows_the_floor_and_markers(backend);
}

#[test]
fn the_cpu_draws_everything() {
    draws_everything(&CpuTileBackend);
}

/// A view of the demo with everything that there is.
fn demo_request(document: &LayoutDocument, projection: Projection3d) -> Viewport3dRequest {
    let view = FitView3d {
        yaw_deg: 30.0,
        pitch_deg: 40.0,
        fov_deg: 38.0,
        projection,
        size_px: [480, 320],
        z_scale: 6.0,
        explode_factor: 0.0,
    };
    Viewport3dRequest {
        document_id: "demo_soc".into(),
        width_px: 480,
        height_px: 320,
        roi_bounds_um: None,
        camera: document.fit_camera_3d(None, &view).unwrap(),
        visible_layers: vec![],
        z_scale: 6.0,
        explode_factor: 0.0,
        show_substrate: true,
        dim_non_vias: false,
        clip: None,
        overlay_boxes: vec![Render3dOverlayBox {
            id: "a".into(),
            kind: "drc_violation".into(),
            bounds_um: [90.0, 90.0, 110.0, 110.0],
            z_min_um: None,
            z_max_um: None,
            layer_hint: None,
            color_hex: None,
        }],
        show_document_overlays: false,
        interactive: false,
        heatmap: Some(LayoutHeatmap {
            kind: HeatmapKind::IrDrop,
            label: "IR drop".into(),
            unit: "mV".into(),
            bounds_um: document.bounds_um,
            cols: 8,
            rows: 8,
            min_value: 0.0,
            max_value: 64.0,
            values: (0..64).map(|i| i as f32).collect(),
        }),
    }
}

/// Changes of the view that need nothing but other numbers.
type Change = (&'static str, fn(&mut Viewport3dRequest));
const CHANGES: [Change; 9] = [
    ("nothing", |_| ()),
    ("camera", |r| r.camera.yaw_deg = -70.0),
    ("close-up", |r| r.camera.distance_um = 30.0),
    ("Z scale", |r| r.z_scale = 15.0),
    ("explode", |r| r.explode_factor = 1.5),
    ("layers", |r| r.visible_layers = vec![(68, 20), (70, 20)]),
    ("X-ray", |r| r.dim_non_vias = true),
    ("planes", |r| {
        r.clip = Some(ClipPlanes3d {
            x_min_frac: 0.3,
            y_max_frac: 0.6,
            z_max_frac: 0.8,
            ..Default::default()
        });
    }),
    ("floor", |r| {
        r.show_substrate = false;
        r.heatmap = None;
        r.overlay_boxes.clear();
    }),
];

#[test]
fn a_click_hits_what_is_drawn() {
    let document = LayoutDocument::synthetic_demo();
    for projection in [Projection3d::Perspective, Projection3d::Orthographic] {
        for (what, change) in CHANGES {
            let mut request = demo_request(&document, projection);
            // Nothing that can be seen but not be clicked on.
            request.heatmap = None;
            change(&mut request);
            let frame = render_layout_3d(&CpuTileBackend, &document, &request).unwrap();
            for (x, y) in (0..24).flat_map(|i| (0..16).map(move |k| (i * 20 + 7, k * 20 + 9))) {
                let pick = Pick3dRequest {
                    viewport: request.clone(),
                    x_px: f64::from(x) + 0.5,
                    y_px: f64::from(y) + 0.5,
                    project_id: None,
                };
                let hit = document.pick_3d(&pick, None).unwrap().hit;
                let i = ((y * 480 + x) * 4) as usize;
                let is_drawn = frame.rgba[i..i + 3] != BACKDROP;
                assert_eq!(hit.is_some(), is_drawn, "{what} at {x}, {y}: {hit:?}");
            }
        }
    }
}

#[test]
fn only_the_cpu_asks_for_less_detail_and_only_while_moving() {
    struct Counting(bool, std::sync::Mutex<Vec<usize>>);
    impl RenderBackend for Counting {
        fn name(&self) -> &'static str {
            "counting"
        }
        fn render(&self, _: &ViewportScene) -> Result<RenderedFrame> {
            unreachable!()
        }
        fn prefers_interactive_lod(&self) -> bool {
            self.0
        }
        fn render_3d(&self, scene: &Viewport3dScene) -> Result<RenderedFrame> {
            self.1.lock().unwrap().push(scene.geometry.id as usize);
            CpuTileBackend.render_3d(scene)
        }
    }
    assert!(CpuTileBackend.prefers_interactive_lod());
    let document = LayoutDocument::synthetic_demo();
    for (prefers_less, scenes) in [(true, 2), (false, 1)] {
        let backend = Counting(prefers_less, Default::default());
        for interactive in [false, true, false, true] {
            let mut request = demo_request(&document, Projection3d::Perspective);
            request.interactive = interactive;
            render_layout_3d(&backend, &document, &request).unwrap();
        }
        let mut ids = backend.1.into_inner().unwrap();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), scenes);
    }
}

#[cfg(feature = "gpu")]
mod gpu {
    use super::*;
    use crate::fallback::GpuWithFallback;
    use openhighway_core::CoreError;

    /// Skips the test where there is not even a GPU in software.
    fn backend(cache_bytes: u64) -> Option<WgpuBackend> {
        WgpuBackend::try_new(AdapterPolicy::AllowSoftware, cache_bytes)
            .inspect_err(|e| eprintln!("skipped: {e}"))
            .ok()
    }

    #[test]
    fn the_gpu_draws_everything() {
        if let Some(gpu) = backend(64 << 20) {
            draws_everything(&gpu);
            assert!(!gpu.prefers_interactive_lod());
        }
    }

    /// Share of the pixels that differ visibly.
    fn difference(a: &RenderedFrame, b: &RenderedFrame) -> f64 {
        assert_eq!(a.rgba.len(), b.rgba.len());
        let pairs = a.rgba.chunks(4).zip(b.rgba.chunks(4));
        let differs = |(a, b): &(&[u8], &[u8])| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 2);
        pairs.filter(differs).count() as f64 / (a.rgba.len() / 4) as f64
    }

    #[test]
    fn gpu_and_cpu_draw_the_same_without_uploading_anything_again() {
        let Some(gpu) = backend(64 << 20) else {
            return;
        };
        let document = LayoutDocument::synthetic_demo();
        for projection in [Projection3d::Perspective, Projection3d::Orthographic] {
            for (what, change) in CHANGES {
                let mut request = demo_request(&document, projection);
                change(&mut request);
                let on_gpu = render_layout_3d(&gpu, &document, &request).unwrap();
                let on_cpu = render_layout_3d(&CpuTileBackend, &document, &request).unwrap();
                assert_eq!(on_gpu.rendered_primitives, on_cpu.rendered_primitives);
                // Only where a line goes exactly through the center of a pixel.
                let share = difference(&on_gpu, &on_cpu);
                assert!(share < 0.002, "{projection:?} {what}: {share}");
            }
        }
        // All of it was the same region.
        let (cached, uploads) = gpu.cached_scenes_3d();
        assert_eq!((cached.len(), uploads), (1, 1));

        // Moving on a GPU keeps the detail.
        let mut request = demo_request(&document, Projection3d::Perspective);
        request.interactive = true;
        render_layout_3d(&gpu, &document, &request).unwrap();
        assert_eq!(gpu.cached_scenes_3d().1, 1);
        request.roi_bounds_um = Some([20.0, 20.0, 60.0, 60.0]);
        render_layout_3d(&gpu, &document, &request).unwrap();
        assert_eq!(gpu.cached_scenes_3d().1, 2);
    }

    #[test]
    fn regions_that_were_not_used_for_long_leave_the_gpu() {
        // Three boxes of 32 bytes each, and not more than two scenes of that.
        let Some(gpu) = backend(200) else {
            return;
        };
        let scenes = [scene(), scene(), scene()];
        let id = |i: usize| scenes[i].geometry.id;
        for i in [0, 1, 0, 2] {
            gpu.render_3d(&scenes[i]).unwrap();
        }
        assert_eq!(gpu.cached_scenes_3d(), (vec![id(0), id(2)], 3));
        // The frame of a scene that is too large for the cache works, too.
        let gpu = backend(10).unwrap();
        for scene in &scenes {
            let frame = gpu.render_3d(scene).unwrap();
            assert_eq!(hue(at(&frame, 2.0, 5.0)), RED);
        }
        assert_eq!(gpu.cached_scenes_3d().0, [id(2)]);
    }

    #[test]
    fn both_views_share_a_backend_and_sizes_may_change() {
        let Some(gpu) = backend(64 << 20) else {
            return;
        };
        let document = LayoutDocument::synthetic_demo();
        let flat = openhighway_core::ViewportRequest {
            document_id: "demo_soc".into(),
            width_px: 300,
            height_px: 100,
            world_bounds_um: document.bounds_um,
            visible_layers: vec![],
            show_overlays: false,
        };
        let flat = document.extract_scene(&flat).unwrap();
        let before = gpu.render(&flat).unwrap();
        for (width, height) in [(480, 320), (97, 211), (480, 320)] {
            let mut request = demo_request(&document, Projection3d::Perspective);
            (request.width_px, request.height_px) = (width, height);
            let frame = render_layout_3d(&gpu, &document, &request).unwrap();
            assert_eq!(frame.rgba.len(), (width * height * 4) as usize);
            assert_eq!(gpu.render(&flat).unwrap().rgba, before.rgba);
        }
        assert_eq!(gpu.cached_scenes_3d().1, 1);
    }

    #[test]
    fn a_gpu_that_fails_is_replaced_by_the_cpu() {
        struct Broken;
        impl RenderBackend for Broken {
            fn name(&self) -> &'static str {
                "broken"
            }
            fn render(&self, _: &ViewportScene) -> Result<RenderedFrame> {
                CpuTileBackend.render(&LayoutDocument::synthetic_demo().extract_scene(
                    &openhighway_core::ViewportRequest {
                        document_id: "demo_soc".into(),
                        width_px: 10,
                        height_px: 10,
                        world_bounds_um: [0.0, 0.0, 10.0, 10.0],
                        visible_layers: vec![],
                        show_overlays: false,
                    },
                )?)
            }
            fn render_3d(&self, _: &Viewport3dScene) -> Result<RenderedFrame> {
                Err(CoreError::Runtime("device lost".into()))
            }
        }
        let backend = GpuWithFallback::new(Broken);
        assert!(!backend.prefers_interactive_lod());
        for _ in 0..3 {
            let frame = backend.render_3d(&scene()).unwrap();
            assert_eq!(frame.backend_name, CpuTileBackend.name());
            assert_eq!(hue(at(&frame, 2.0, 5.0)), RED);
        }
        // It has given up on this view, and not on the other one.
        assert!(backend.prefers_interactive_lod());
        assert_eq!(backend.name(), "broken");
    }
}

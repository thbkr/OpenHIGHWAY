use super::*;
use openhighway_core::{OverlayKind, OverlayMarker, ViewportRequest};
use openhighway_viz_core::{LayoutDocument, SceneGeometry, SceneRect};
use std::sync::Arc;

fn demo() -> LayoutDocument {
    let mut doc = LayoutDocument::synthetic_demo();
    doc.overlays = vec![OverlayMarker {
        id: "drc-1".into(),
        kind: OverlayKind::DrcViolation,
        label: String::new(),
        bounds_um: [100.0, 100.0, 104.0, 104.0],
        details: None,
    }];
    doc
}

fn request(bounds: [f64; 4], width: u32, height: u32) -> ViewportRequest {
    ViewportRequest {
        document_id: "demo_soc".into(),
        width_px: width,
        height_px: height,
        world_bounds_um: bounds,
        visible_layers: vec![],
        show_overlays: true,
    }
}

/// 10 x 10 pixels showing 10 x 10 micrometers.
fn scene_of(rects: Vec<SceneRect>) -> ViewportScene {
    ViewportScene {
        width_px: 10,
        height_px: 10,
        world_bounds_um: [0.0, 0.0, 10.0, 10.0],
        geometry: Arc::new(SceneGeometry {
            id: u64::MAX,
            document_id: "test".into(),
            origin_um: [0.0, 0.0],
            rects,
        }),
        overlays: vec![],
        overlay_rects: vec![],
        culled_count: 0,
    }
}

fn pixel(frame: &RenderedFrame, x: usize, y: usize) -> [u8; 4] {
    let i = (y * frame.width_px as usize + x) * 4;
    frame.rgba[i..i + 4].try_into().unwrap()
}

const BACKDROP: [u8; 4] = [11, 16, 32, 255];

#[test]
fn cpu_tile_backend_renders_demo_layout() {
    let doc = demo();
    let scene = doc
        .extract_scene(&request(doc.bounds_um, 400, 400))
        .unwrap();
    let frame = CpuTileBackend.render(&scene).unwrap();
    assert_eq!(frame.rgba.len(), 400 * 400 * 4);
    assert!(frame.rendered_primitives > 100);
    // The frame around the violation.
    assert_eq!(pixel(&frame, 200, 196), [255, 72, 72, 255]);
}

fn draws_exact_pixels(backend: &dyn RenderBackend) {
    let rect = |bounds, color| SceneRect { bounds, color };
    let scene = scene_of(vec![
        rect([2.0, 1.0, 5.0, 3.0], [200, 100, 0, 255]),
        // Half transparent on top, reaching out of the picture.
        rect([4.0, 2.0, 1e6, 3.0], [0, 100, 200, 128]),
        // Far thinner than a pixel.
        rect([7.4, 5.0, 7.401, 9.0], [255, 255, 255, 255]),
        rect([-5.0, -5.0, -1.0, 20.0], [255, 0, 0, 255]),
    ]);
    let frame = backend.render(&scene).unwrap();
    // World y 1..3 is at rows 7 and 8, counted from the top.
    assert_eq!(pixel(&frame, 2, 8), [200, 100, 0, 255]);
    assert_eq!(pixel(&frame, 1, 8), BACKDROP);
    assert_eq!(pixel(&frame, 2, 9), BACKDROP);
    assert_eq!(pixel(&frame, 2, 6), BACKDROP);
    assert_eq!(pixel(&frame, 4, 7), [100, 100, 100, 255]);
    assert_eq!(pixel(&frame, 9, 7), [5, 58, 116, 255]);
    assert_eq!(pixel(&frame, 7, 1), [255, 255, 255, 255]);
    assert_eq!(pixel(&frame, 7, 4), [255, 255, 255, 255]);
    assert_eq!(pixel(&frame, 8, 4), BACKDROP);
    assert_eq!(pixel(&frame, 0, 5), BACKDROP);

    let empty = backend.render(&scene_of(vec![])).unwrap();
    assert!(empty.rgba.chunks(4).all(|p| p == BACKDROP));
}

#[test]
fn cpu_draws_exact_pixels() {
    draws_exact_pixels(&CpuTileBackend);
}

#[test]
fn cpu_profiles_get_the_cpu_renderer() {
    let profile = HardwareProfile {
        device_class: ComputeDeviceClass::CpuFallback,
        adapter_name: String::new(),
        graphics_backend: String::new(),
        unified_memory: true,
        cpu_logical_cores: 1,
        system_memory_mib: 1024,
        recommended_tile_cache_mib: 128,
    };
    assert_eq!(select_render_backend(&profile).name(), "rayon-cpu");
}

/// These run on any Vulkan, Metal or DX12 implementation, also in software (e.g. lavapipe from the
/// `mesa-vulkan-drivers` package).
#[cfg(feature = "gpu")]
mod gpu {
    use super::*;
    use crate::fallback::GpuWithFallback;
    use openhighway_core::CoreError;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn backend(cache_bytes: u64) -> Option<WgpuBackend> {
        match WgpuBackend::try_new(AdapterPolicy::AllowSoftware, cache_bytes) {
            Ok(backend) => Some(backend),
            Err(CoreError::NotFound(_)) => {
                eprintln!("skipped: this machine has no graphics adapter");
                None
            }
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn gpu_draws_exact_pixels() {
        if let Some(gpu) = backend(1 << 20) {
            draws_exact_pixels(&gpu);
        }
    }

    #[test]
    fn gpu_and_cpu_produce_the_same_picture() {
        let Some(shared) = backend(64 << 20) else {
            return;
        };
        same_picture_as_cpu(&shared);
        // Software Vulkan supports the path for integrated GPUs. OpenGL does not.
        eprintln!("shared buffers tested: {}", shared.uses_unified_memory());
        // The way it works on graphics cards with memory of their own.
        let copying = WgpuBackend::create(AdapterPolicy::AllowSoftware, 64 << 20, false).unwrap();
        assert!(!copying.uses_unified_memory());
        same_picture_as_cpu(&copying);
    }

    fn same_picture_as_cpu(gpu: &WgpuBackend) {
        let doc = demo();
        // Widths that do and do not need row padding.
        for (bounds, width, height) in [
            (doc.bounds_um, 512, 512),
            ([-50.0, 20.0, 170.0, 130.0], 333, 201),
            ([99.0, 99.5, 105.3, 103.7], 641, 480),
        ] {
            let scene = doc.extract_scene(&request(bounds, width, height)).unwrap();
            let (a, b) = (
                gpu.render(&scene).unwrap(),
                CpuTileBackend.render(&scene).unwrap(),
            );
            assert_eq!(a.rgba.len(), b.rgba.len());
            // Blending may round differently, and an edge may fall on either side of a pixel
            // boundary if it lies exactly on it.
            let different = a
                .rgba
                .chunks(4)
                .zip(b.rgba.chunks(4))
                .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 3))
                .count();
            let pixels = (width * height) as usize;
            assert!(
                different * 500 < pixels,
                "{different} of {pixels} pixels differ"
            );
        }
    }

    #[test]
    fn geometry_stays_on_the_gpu() {
        let Some(gpu) = backend(64 << 20) else { return };
        let doc = demo();
        let frame = |bounds| {
            let scene = doc.extract_scene(&request(bounds, 512, 512)).unwrap();
            gpu.render(&scene).unwrap()
        };
        let first = frame([10.0, 10.0, 110.0, 110.0]);
        let panned = frame([11.0, 11.0, 111.0, 111.0]);
        assert_ne!(first.rgba, panned.rgba);
        assert_eq!(gpu.cached_geometries().len(), 1);
        frame([10.0, 10.0, 20.0, 20.0]);
        assert_eq!(gpu.cached_geometries().len(), 2);
    }

    #[test]
    fn cache_respects_its_budget_and_prefers_the_current_document() {
        let rects = vec![
            SceneRect {
                bounds: [0.0; 4],
                color: [0; 4]
            };
            100
        ];
        // Room for two of three scenes.
        let Some(gpu) = backend(2 * 100 * size_of::<SceneRect>() as u64) else {
            return;
        };
        let render = |id, document: &str| {
            let mut scene = scene_of(vec![]);
            scene.geometry = Arc::new(SceneGeometry {
                id,
                document_id: document.into(),
                origin_um: [0.0; 2],
                rects: rects.clone(),
            });
            gpu.render(&scene).unwrap();
        };
        render(1, "a");
        render(2, "b");
        render(3, "a");
        assert_eq!(gpu.cached_geometries(), [1, 3]);
        render(4, "a");
        assert_eq!(gpu.cached_geometries(), [3, 4]);
    }

    #[test]
    fn oversized_frames_are_rendered_by_the_cpu() {
        let Some(gpu) = backend(1 << 20) else { return };
        let mut scene = scene_of(vec![]);
        scene.width_px = 1 << 20;
        scene.height_px = 1;
        assert!(gpu.render(&scene).is_err());
        let backend = GpuWithFallback::new(gpu);
        assert_eq!(backend.render(&scene).unwrap().backend_name, "rayon-cpu");
        // The GPU is still in use for everything else.
        assert_eq!(
            backend.render(&scene_of(vec![])).unwrap().backend_name,
            "wgpu-gpu"
        );
    }

    #[test]
    fn a_lost_gpu_is_replaced_by_the_cpu() {
        struct Broken(AtomicUsize);
        impl RenderBackend for &Broken {
            fn name(&self) -> &'static str {
                "broken"
            }
            fn render(&self, _: &ViewportScene) -> Result<RenderedFrame> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Err(CoreError::Runtime("device lost".into()))
            }
            fn render_3d(&self, _: &Viewport3dScene) -> Result<RenderedFrame> {
                unreachable!("nothing works on a GPU that was lost")
            }
        }
        let broken = Broken(AtomicUsize::new(0));
        let backend = GpuWithFallback::new(&broken);
        assert_eq!(backend.name(), "broken");
        for _ in 0..10 {
            assert_eq!(
                backend.render(&scene_of(vec![])).unwrap().backend_name,
                "rayon-cpu"
            );
        }
        assert_eq!(broken.0.load(Ordering::Relaxed), 3);
        assert_eq!(backend.name(), "rayon-cpu");
        assert!(backend.prefers_interactive_lod());
        let frame = backend.render_3d(&crate::tests3d::scene()).unwrap();
        assert_eq!(frame.backend_name, "rayon-cpu");
    }
}

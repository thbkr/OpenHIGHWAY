//! Commands for layouts in three dimensions. They are the counterparts of the server's HTTP endpoints, except
//! that the desktop app saves a picture itself. Contract: `docs/V110_CONTRACT.md`.

use openhighway_core::{
    LayoutStackInfo, Pick3dRequest, Pick3dResponse, SaveLayout3dPngRequest,
    SaveLayout3dPngResponse, ViaPillarRequest, ViaPillarResponse, Viewport3dRequest,
};
use tauri::ipc::{Request, Response};

use crate::workspace::{Answer, Desktop, answer, argument};

/// The layers of a layout with their heights, from the bottom to the top. The only argument is `document_id`.
#[tauri::command(async)]
pub fn get_layout_stack(state: Desktop, request: Request) -> Answer<LayoutStackInfo> {
    let id = argument(&request, "document_id").ok_or("the argument document_id is missing")?;
    answer(state.layouts.open(id).map(|document| document.stack_info()))
}

/// The pixels of a view as RGBA8.
// `async` runs it on a worker thread, like all of them: a window must not freeze while a large layout is loaded.
#[tauri::command(async)]
pub fn render_layout_3d_frame(state: Desktop, req: Viewport3dRequest) -> Answer<Response> {
    let document = answer(state.layouts.open(&req.document_id))?;
    let frame = openhighway_renderer::render_layout_3d(state.renderer.as_ref(), &document, &req);
    answer(frame.map(|frame| Response::new(frame.rgba)))
}

#[tauri::command(async)]
pub fn pick_layout_3d(state: Desktop, req: Pick3dRequest) -> Answer<Pick3dResponse> {
    let root = state.projects.workspace_root();
    let hit = openhighway_reports::pick_layout_3d(&root, &state.layouts, &req);
    answer(hit)
}

#[tauri::command(async)]
pub fn analyze_via_pillars(state: Desktop, req: ViaPillarRequest) -> Answer<ViaPillarResponse> {
    let document = answer(state.layouts.open(&req.document_id))?;
    answer(document.analyze_via_pillars(&req))
}

/// Saves a view as a PNG file where the user has chosen in the dialog of the system.
#[tauri::command(async)]
pub fn save_layout_3d_png(
    state: Desktop,
    req: SaveLayout3dPngRequest,
) -> Answer<SaveLayout3dPngResponse> {
    let document = answer(state.layouts.open(&req.viewport.document_id))?;
    let renderer = state.renderer.as_ref();
    answer(openhighway_renderer::save_layout_3d_png(
        renderer, &document, &req,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};
    use tauri::WebviewWindow;
    use tauri::ipc::{CallbackFn, InvokeBody, InvokeResponseBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response};
    use tauri::webview::InvokeRequest;

    /// Like `invoke`, for an answer that is not JSON.
    fn invoke_for_bytes(window: &WebviewWindow<MockRuntime>, cmd: &str, args: Value) -> Vec<u8> {
        let url = match cfg!(any(windows, target_os = "android")) {
            true => "http://tauri.localhost",
            false => "tauri://localhost",
        };
        let request = InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        };
        match get_ipc_response(window, request).unwrap() {
            InvokeResponseBody::Raw(bytes) => bytes,
            InvokeResponseBody::Json(text) => panic!("unexpected JSON: {text}"),
        }
    }

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v110-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                get_layout_stack,
                render_layout_3d_frame,
                pick_layout_3d,
                analyze_via_pillars,
                save_layout_3d_png,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        for argument in ["document_id", "documentId"] {
            let stack = ok("get_layout_stack", json!({ argument: "demo_soc" }));
            assert_eq!(stack["pdk"], "sky130", "{stack}");
            assert_eq!(stack["layers"][1]["name"], "met1");
        }
        let error = failed("get_layout_stack", json!({}));
        assert!(error.contains("document_id"), "{error}");

        let viewport = json!({
            "document_id": "demo_soc",
            "width_px": 64,
            "height_px": 48,
            "camera": {
                "target_um": [100.0, 100.0, 1.0], "yaw_deg": 45.0, "pitch_deg": 60.0,
                "distance_um": 400.0,
            },
        });
        let args = json!({ "req": viewport });
        let rgba = invoke_for_bytes(&window, "render_layout_3d_frame", args);
        assert_eq!(rgba.len(), 64 * 48 * 4);
        assert!(rgba.chunks(4).any(|pixel| pixel != &rgba[..4]));
        let mut missing = viewport.clone();
        missing["document_id"] = json!("missing.gds");
        let error = failed("render_layout_3d_frame", json!({ "req": missing }));
        assert!(error.contains("missing.gds"), "{error}");

        let pick = json!({ "viewport": viewport, "x_px": 32.0, "y_px": 24.0 });
        let found = ok("pick_layout_3d", json!({ "req": pick }));
        assert!(found["hit"]["layer_name"].is_string(), "{found}");

        let req = json!({ "document_id": "demo_soc", "min_stack_depth": 2 });
        let found = ok("analyze_via_pillars", json!({ "req": req }));
        assert_eq!(found["total_pillars_found"], 0, "{found}");

        // --- Picture
        let save = |path: &str| {
            let req = json!({ "viewport": viewport, "output_path": path });
            json!({ "req": req })
        };
        let file = root.join("pictures/new/stack.png");
        let path = file.to_str().unwrap();
        // The directory is new, and the second one replaces the first one.
        for _ in 0..2 {
            let saved = ok("save_layout_3d_png", save(path));
            let picture = std::fs::read(&file).unwrap();
            assert!(picture.starts_with(b"\x89PNG\r\n"));
            assert_eq!(saved["output_path"], path);
            assert_eq!(saved["bytes_written"], picture.len());
            assert_eq!(
                (&saved["width_px"], &saved["height_px"]),
                (&json!(64), &json!(48))
            );
            assert_eq!(saved["backend_name"], "rayon-cpu");
            assert_eq!(saved["rendered_primitives"], 422);
            let entries = std::fs::read_dir(file.parent().unwrap()).unwrap();
            assert_eq!(entries.count(), 1);
        }
        for (path, expected) in [
            ("", "is required"),
            ("stack.png", "is not an absolute path"),
            (root.to_str().unwrap(), "is a directory"),
        ] {
            let error = failed("save_layout_3d_png", save(path));
            assert!(error.contains(expected), "{error}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}

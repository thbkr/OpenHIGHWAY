//! Command for hard macros of finished digital blocks, the counterpart of the server's HTTP endpoint.
//! Contract: `docs/V090_CONTRACT.md`.

use openhighway_core::{PackageDigitalMacroRequest, PackageDigitalMacroResponse};

use crate::workspace::{Answer, Desktop, answer};

/// Answers when all files of the macro are written. Its log is reported through `app-event`.
#[tauri::command]
pub async fn package_digital_macro(
    state: Desktop<'_>,
    req: PackageDigitalMacroRequest,
) -> Answer<PackageDigitalMacroResponse> {
    answer(state.runs.package_digital_macro(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::json;

    /// Names and arguments as agreed with the UI.
    #[test]
    fn digital_blocks_are_packaged() {
        let name = format!("openhighway-desktop-v090-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let window = window(&root, tauri::generate_handler![package_digital_macro]);
        let failed = |more: serde_json::Value| {
            let mut request = json!({ "project": {
                "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
                "backend_id": "orfs", "top_module": "blk", "source_files": ["blk.v"],
                "target": { "kind": "local" }, "config": {}, "macros": [],
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            } });
            let fields = request.as_object_mut().unwrap();
            fields.extend(more.as_object().unwrap().clone());
            let args = json!({ "req": request });
            let error = invoke(&window, "package_digital_macro", args).unwrap_err();
            error.as_str().unwrap().to_string()
        };
        let error = failed(json!({}));
        assert!(error.contains("no finished layout"), "{error}");
        let error = failed(json!({ "run_id": "r1" }));
        assert!(error.contains("run 'r1'"), "{error}");
        let error = failed(json!({ "macro_name": "a b" }));
        assert!(error.contains("'a b'"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }
}

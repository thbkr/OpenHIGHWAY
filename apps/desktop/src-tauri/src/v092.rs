//! Commands for the power of a digital design while it does what a simulation did. They are the
//! counterparts of the server's HTTP endpoints. Contract: `docs/V092_CONTRACT.md`.

use openhighway_core::{DynamicPowerCancelResponse, DynamicPowerRequest, DynamicPowerResult};

use crate::workspace::{Answer, Desktop, answer};

/// Answers when the analysis has ended. Its log is reported through `app-event`.
#[tauri::command]
pub async fn run_dynamic_power(
    state: Desktop<'_>,
    req: DynamicPowerRequest,
) -> Answer<DynamicPowerResult> {
    answer(state.runs.run_dynamic_power(req).await)
}

/// The last result, or `null` if there is none.
// The UI passes `project_id`, unlike the arguments of older commands.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_dynamic_power(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<Option<DynamicPowerResult>> {
    answer(state.runs.dynamic_power(project_id).await)
}

/// Answers when the analysis has stopped, or at once if there is none. `run_dynamic_power` then fails.
#[tauri::command]
pub async fn cancel_dynamic_power(state: Desktop<'_>) -> Answer<DynamicPowerCancelResponse> {
    Ok(state.runs.cancel_dynamic_power().await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v092-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(root.join(".openhighway-work/p1/power")).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![run_dynamic_power, get_dynamic_power, cancel_dynamic_power],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        let cancelled = ok("cancel_dynamic_power", json!({}));
        assert_eq!(cancelled, json!({ "cancelled": false }));
        let own = json!({ "project_id": "p1" });
        assert_eq!(ok("get_dynamic_power", own.clone()), Value::Null);
        let error = failed("get_dynamic_power", json!({ "projectId": "p1" }));
        assert!(error.contains("project_id"), "{error}");
        let result = json!({
            "project_id": "p1", "engine": "opensta", "activity_path": "sim/a.vcd", "format": "vcd",
            "dynamic_power": { "total_mw": 1.5 }, "duration_ms": 10,
        });
        let file = root.join(".openhighway-work/p1/power/dynamic_power.json");
        std::fs::write(file, result.to_string()).unwrap();
        let loaded = ok("get_dynamic_power", own);
        assert_eq!(loaded["dynamic_power"]["total_mw"], 1.5);

        let request = |path: &str| {
            json!({ "req": {
                "project": {
                    "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
                    "backend_id": "orfs", "top_module": "counter", "source_files": ["counter.v"],
                    "target": { "kind": "local" }, "macros": [],
                    "config": { "clock_port": "clk", "clock_period_ns": 10.0 },
                    "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
                },
                "activity_path": path, "time_window_ns": [0.0, 100.0], "run_dynamic_ir_drop": true,
            } })
        };
        for (path, expected) in [
            ("sim/missing.vcd", "not found"),
            ("../outside.vcd", "outside"),
        ] {
            let error = failed("run_dynamic_power", request(path));
            assert!(error.contains(expected), "{error}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}

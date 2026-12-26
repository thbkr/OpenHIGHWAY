//! Commands for mixed-signal co-simulation, the I/O padring of a chip, the queue of a Slurm cluster,
//! and the auto-tuner. They are the counterparts of the server's HTTP endpoints. Contract:
//! `docs/V080_CONTRACT.md`.

use openhighway_core::{
    AutoTuneRecord, AutoTuneRequest, CancelLvsResponse, MixedSignalCosimRequest,
    MixedSignalCosimResult, PadringGenerateRequest, PadringGenerateResponse, SlurmCancelRequest,
    SlurmCancelResponse, SlurmClusterStatus, SlurmStatusRequest,
};

use openhighway_workspace::load_cosim_result;
use tauri::ipc::Request;

use crate::workspace::{Answer, Desktop, answer, project_id};

/// Answers when the simulation has ended. Its log is reported through `app-event`.
#[tauri::command]
pub async fn run_mixed_signal_cosim(
    state: Desktop<'_>,
    req: MixedSignalCosimRequest,
) -> Answer<MixedSignalCosimResult> {
    answer(state.runs.run_mixed_signal_cosim(req).await)
}

/// The latest co-simulation. Contract: `docs/V085_HARDENING_CONTRACT.md`.
#[tauri::command(async)]
pub fn get_mixed_signal_cosim(
    state: Desktop,
    request: Request,
) -> Answer<Option<MixedSignalCosimResult>> {
    let root = state.projects.workspace_root();
    answer(load_cosim_result(&root, project_id(&request)?))
}

/// Answers when the simulation has stopped, or at once if there is none. `run_mixed_signal_cosim` then
/// fails.
// The UI passes `project_id`, unlike the arguments of older commands.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_mixed_signal_cosim(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<CancelLvsResponse> {
    Ok(state.runs.cancel_mixed_signal_cosim(&project_id).await)
}

/// What is wrong with a padring is the result.
#[tauri::command(async)]
pub fn generate_padring(
    state: Desktop,
    req: PadringGenerateRequest,
) -> Answer<PadringGenerateResponse> {
    let workspace = state.workspace();
    answer(workspace.and_then(|w| openhighway_viz_core::generate_padring(&w, &req)))
}

/// Not having a cluster is an answer, too.
#[tauri::command]
pub async fn get_slurm_status(
    state: Desktop<'_>,
    req: SlurmStatusRequest,
) -> Answer<SlurmClusterStatus> {
    Ok(state.runs.slurm_status(req).await)
}

#[tauri::command]
pub async fn cancel_slurm_job(
    state: Desktop<'_>,
    req: SlurmCancelRequest,
) -> Answer<SlurmCancelResponse> {
    answer(state.runs.cancel_slurm_job(req).await)
}

/// Answers at once. The auto-tuner goes on in the background, and `app-event` tells how it proceeds.
#[tauri::command]
pub async fn start_auto_tune(state: Desktop<'_>, req: AutoTuneRequest) -> Answer<AutoTuneRecord> {
    answer(state.runs.start_auto_tune(req).await)
}

/// Answers when the trial has stopped.
// `tune_id`, as above.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_auto_tune(state: Desktop<'_>, tune_id: String) -> Answer<AutoTuneRecord> {
    answer(state.runs.cancel_auto_tune(&tune_id).await)
}

// `project_id`, as above.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_auto_tunes(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<Vec<AutoTuneRecord>> {
    answer(state.runs.list_auto_tunes(project_id).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v080-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let write = |path: &str, text: &str| std::fs::write(root.join(path), text).unwrap();
        write(
            "ctrl.v",
            "module ctrl(input clk, output q); assign q = clk; endmodule",
        );
        write("filter.spice", "R1 q out 1k\nC1 out 0 1p\n");
        let window = window(
            &root,
            tauri::generate_handler![
                run_mixed_signal_cosim,
                get_mixed_signal_cosim,
                cancel_mixed_signal_cosim,
                generate_padring,
                get_slurm_status,
                cancel_slurm_job,
                start_auto_tune,
                cancel_auto_tune,
                list_auto_tunes,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };
        // Nothing may be started, whatever is installed on this computer.
        let docker =
            json!({ "kind": "docker", "image": "openhighway/no-such-image", "mounts": [] });
        let request = |more: Value| {
            let mut req = json!({ "project": {
                "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
                "backend_id": "orfs", "top_module": "ctrl", "source_files": ["ctrl.v"],
                "target": docker, "macros": [],
                "config": { "clock_port": "clk", "clock_period_ns": 10.0 },
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            } });
            let more = more.as_object().unwrap().clone();
            req.as_object_mut().unwrap().extend(more);
            json!({ "req": req })
        };

        let get = |args: Value| ok("get_mixed_signal_cosim", args);
        assert_eq!(get(json!({ "project_id": "p1" })), Value::Null);
        let simulated = json!({
            "succeeded": false, "engine": "ngspice_d_cosim", "duration_ms": 1,
            "waveform_path": null, "bridge_spice_path": null, "digital_signals": [],
            "analog_signals": [], "measurements": {}, "error": "stopped", "warnings": [],
        });
        let work = root.join(".openhighway-work/p1");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("cosim_result.json"), simulated.to_string()).unwrap();
        assert_eq!(get(json!({ "project_id": "p1" })), simulated);
        assert_eq!(get(json!({ "projectId": "p1" })), simulated);
        assert!(failed("get_mixed_signal_cosim", json!({})).contains("project_id"));

        for (command, wrong, expected) in [
            ("cancel_mixed_signal_cosim", "projectId", "project_id"),
            ("cancel_auto_tune", "tuneId", "tune_id"),
            ("list_auto_tunes", "projectId", "project_id"),
        ] {
            let error = failed(command, json!({ wrong: "p1" }));
            assert!(error.contains(expected), "{error}");
        }

        // --- Co-simulation
        let cancelled = ok("cancel_mixed_signal_cosim", json!({ "project_id": "p1" }));
        assert_eq!(cancelled, json!({ "cancelled": false }));
        let cosim = |port: &str| {
            request(json!({
                "digital_top": "ctrl", "analog_netlist": "filter.spice",
                "bridges": [{ "name": port, "analog_node": "q", "direction": "digital_to_analog" }],
                "tran_step_ns": 1, "tran_stop_ns": 10,
            }))
        };
        let error = failed("run_mixed_signal_cosim", cosim("none"));
        assert!(error.contains("none"), "{error}");

        // --- Padring
        let pad = |edge: &str, role: &str, signal: Value| {
            json!({
                "instance_name": format!("u_{role}"), "edge": edge, "order": 0, "role": role,
                "signal_name": signal,
            })
        };
        let padring = json!({
            "enabled": true, "die_width_um": 1000, "die_height_um": 1000, "pad_ring_margin_um": 250,
            "pads": [
                pad("west", "digital_in", json!("clk")), pad("east", "digital_out", json!("q")),
                pad("north", "vdd_core", Value::Null), pad("south", "vss_core", Value::Null),
            ],
        });
        let plan = request(json!({ "padring": padring, "write_files": false }));
        let plan = ok("generate_padring", plan);
        assert_eq!(plan["valid"], true, "{plan}");
        // This project has no file, so no directory is known to be its own.
        let wrapper = ".openhighway-work/p1/padring/ctrl_chip.v";
        assert_eq!(plan["wrapper_verilog_path"], wrapper);
        assert_eq!(plan["core_bounds_um"], json!([250.0, 250.0, 750.0, 750.0]));
        assert!(!root.join(wrapper).exists() && !root.join("padring").exists());

        // --- Slurm
        let status = ok("get_slurm_status", json!({ "req": { "target": docker } }));
        assert_eq!(status["available"], false, "{status}");
        let cancel = |id: &str| json!({ "req": { "target": docker, "job_id": id } });
        let answer = ok("cancel_slurm_job", cancel("42_1"));
        assert_eq!(
            (&answer["job_id"], &answer["cancelled"]),
            (&json!("42_1"), &json!(false))
        );
        let error = failed("cancel_slurm_job", cancel("42; id"));
        assert!(error.contains("42; id"), "{error}");

        // --- Auto-tuner
        let list = || ok("list_auto_tunes", json!({ "project_id": "p1" }));
        assert_eq!(list(), json!([]));
        let error = failed("cancel_auto_tune", json!({ "tune_id": "tune-0" }));
        assert!(error.contains("tune-0"), "{error}");
        let knob = json!({ "key": "none", "label": "None", "min": 1, "max": 2, "step": 1 });
        let error = failed("start_auto_tune", request(json!({ "knobs": [knob] })));
        assert!(error.contains("'none' is not a setting"), "{error}");
        let tune = ok(
            "start_auto_tune",
            request(json!({ "objective": "max_fmax" })),
        );
        assert_eq!(
            (&tune["objective"], &tune["max_trials"]),
            (&json!("max_fmax"), &json!(8))
        );
        // It ends by itself, because its image does not exist.
        let id = json!({ "tune_id": tune["tune_id"] });
        assert_eq!(ok("cancel_auto_tune", id)["completed"], true);
        assert_eq!(list()[0]["tune_id"], tune["tune_id"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}

# OpenHIGHWAY v0.8.0 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, Mixed-Signal `d_cosim` bridge rules, Full-Chip I/O Padring generation, Lab HPC / Slurm monitoring, Smart Adaptive PPA Auto-Tuner semantics, and UI contracts for **v0.8.0 (Full-Chip Mixed-Signal Co-Sim, I/O Padring & HPC Auto-Closure)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v080.rs` (plus additive `#[serde(default)]` `FloorplanPlan.padring` in `v040.rs` and `AppEvent::AutoTuneUpdated` in `protocol.rs`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

> **Design Principle & Hard Invariants:**
> 1. Zero starter templates or fake sample data in live (`http` / `tauri`) modes.
> 2. **NEVER degrade `Layout.tsx`'s 0ms offscreen pan/zoom reprojection, interactive LOD, or 0-extra-render overlays/Ruler/Inspector!**
> 3. Annotate every multi-word Tauri command argument with `#[tauri::command(rename_all = "snake_case")]`.

---

## 1. Mixed-Signal True Co-Simulation (`ngspice d_cosim` + Verilator)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Run Mixed-Signal Co-Simulation | `POST /api/ams/cosim` (`MixedSignalCosimRequest`) | `run_mixed_signal_cosim { req }` | `MixedSignalCosimResult` |
| Cancel active Mixed-Signal Co-Sim | `POST /api/ams/cosim/cancel` (`{ project_id }`) | `cancel_mixed_signal_cosim { project_id }` (`rename_all = "snake_case"`) | `CancelLvsResponse` |

### 1.1 Backend Semantics (`openhighway-executor`, `openhighway-backend-spice`, `apps/server`, `apps/desktop/src-tauri`)
- At most one active co-sim job per `project_id` (`409 Conflict` on overlap; blocks `clean_project_work` with `409`); cancellation stops active `verilator`/`ngspice` processes or containers cleanly.
- Streams real-time compilation and simulation logs via `AppEvent::LogBatch { run_id: format!("cosim-{project_id}"), node_id: Some("cosim"), ... }` to all subscribed windows.
- **Compilation & Bridge Generation (in `hpretl/iic-osic-tools` / local `ngspice` + `verilator`):**
  - Resolves `digital_sources` (workspace-jailed `.v`/`.sv`; defaults to RTL files in `project.source_files` if empty) and `analog_netlist` (workspace-jailed `.spice`/`.sp`/`.cir`, or exports `.sch` via headless Xschem).
  - Compiles `digital_top` into an XSPICE `d_cosim` shared library (`ngspice-vlnggen` or Verilator C++ wrapper `.so`) under `.openhighway-work/<project_id>/cosim/`.
  - Generates `cosim_wrapper.spice`:
    - Loads PDK corner models when `project.config.load_pdk_models` is enabled (using `req.corner` or `"tt_25c"`).
    - Includes `analog_netlist`.
    - Emits XSPICE `adc_bridge` (with `in_low = v_il_v`, `in_high = v_ih_v`, defaults `0.3*vdd_v` / `0.7*vdd_v`) for `AnalogToDigital` pins and `dac_bridge` (with `out_low = 0.0`, `out_high = vdd_v`, `t_rise`, `t_fall`) for `DigitalToAnalog` pins, expanding buses (`bit_width > 1`) across `<analog_node>_0..<width-1>` (or `<analog_node>[i]`).
    - Instantiates the `d_cosim` digital model (`A_dig [...] [...] d_cosim_model`) and runs transient analysis (`tran <tran_step_ns>n <tran_stop_ns>n`), writing a unified `cosim.raw` containing both analog node voltages and digital bridge signals on the exact same time axis!
  - Parses any `.meas` values into `measurements` and lists discovered `analog_signals` and `digital_signals`.

---

## 2. Full-Chip I/O Padring & Bondpad Planner

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Validate & generate Full-Chip Padring files | `POST /api/floorplan/generate-padring` (`PadringGenerateRequest`) | `generate_padring { req }` | `PadringGenerateResponse` |

### 2.1 Backend Semantics (`openhighway-viz-core`, `openhighway-workspace`, `apps/server`, `apps/desktop/src-tauri`)
- Uses `req.padring` if provided, otherwise `project.floorplan.padring` (error `400` if missing).
- **Geometric & Electrical Validation (`issues: Vec<FloorplanIssue>`):**
  - Verifies positive `die_width_um`, `die_height_um`, `pad_ring_margin_um`, and non-empty inner `core_bounds_um = [margin, margin, die_width - margin, die_height - margin]`.
  - Checks that each edge's pad count fits within the edge length at the required pad pitch (`pad_pitch_um` or PDK default pad width) — emits `padring_edge_overflow` (`Error`) if exceeded.
  - Checks for duplicate `instance_name` (`duplicate_pad_instance`, `Error`), duplicate `signal_name` (`duplicate_pad_signal`, `Error`), and missing core/IO power & ground pads (`missing_power_pad`, `Warning`).
- **PDK-Aware Pad Cell Defaults (`sky130*`, `gf180mcu*`, `ihp-sg13g2`, plus generic fallback):**
  - Maps `PadRole` (`DigitalIn`, `DigitalOut`, `DigitalInout`, `AnalogIo`, `VddCore`, `VssCore`, `VddIo`, `VssIo`, `Avdd`, `Avss`, `Corner`, `Spacer`) to the PDK's standard IO/power/corner pad cell names when `cell_name` is omitted.
- **Generated Deliverables (previewed in `files`, written atomically under workspace-jailed `output_dir` default `padring/` when `write_files: true`):**
  1. `<top>_chip.v`: Full-chip top-level Verilog wrapper instantiating `<top>` core plus every placed pad & corner cell.
  2. `padring.tcl`: OpenROAD `make_io_sites` / `place_pad` / `place_corners` / `place_io_fill` / `connect_by_abutment` Tcl script.
  3. `padring_pin_map.json`: Structured pin-to-pad coordinate and bondpad map for packaging/PCB handoff.

---

## 3. Lab HPC / Slurm Cockpit

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Query Slurm partitions & jobs | `POST /api/hpc/slurm/status` (`SlurmStatusRequest`) | `get_slurm_status { req }` | `SlurmClusterStatus` |
| Cancel a Slurm job (`scancel`) | `POST /api/hpc/slurm/cancel` (`SlurmCancelRequest`) | `cancel_slurm_job { req }` | `SlurmCancelResponse` |

### 3.1 Backend Semantics (`openhighway-runtime`, `openhighway-executor`, `apps/server`, `apps/desktop/src-tauri`)
- Supports both `ExecutionTargetConfig::SshRemote` (queries cluster through SSH / `openhighway-agent`) and `ExecutionTargetConfig::Local` (queries local `sinfo`/`squeue` when running directly on a Slurm login node; returns `available: false` cleanly for `Docker` or non-Slurm machines — HTTP `200`, never `500`!).
- **`get_slurm_status`:**
  - Runs machine-parseable `sinfo -h -o "%P|%a|%D|%F|%C|%l"` and `squeue -h -o "%i|%j|%u|%P|%T|%M|%l|%D|%C|%R"` (with `-u $USER` when `req.user_only` is `true`).
  - Parses partitions (`nodes_total`, `nodes_idle`, `nodes_allocated`, `cpus_total`, `cpus_idle`, `max_time`) and jobs (`job_id`, `name`, `user`, `partition`, `state`, `elapsed`, `time_limit`, `nodes`, `cpus`, `reason_or_nodelist`, marking `is_openhighway: true` for OpenHIGHWAY-prefixed job names).
- **`cancel_slurm_job`:**
  - Strictly validates `req.job_id` (digits, optional `_` array suffix, optional `.` step suffix — rejecting any shell metacharacters with `400`!).
  - Invokes `scancel <job_id>` on the target and returns `SlurmCancelResponse`.

---

## 4. Smart Adaptive PPA Auto-Tuner & Auto-Closure Loop

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Start Smart Adaptive Auto-Tuner | `POST /api/autotune/start` (`AutoTuneRequest`) | `start_auto_tune { req }` | `AutoTuneRecord` |
| Cancel active Auto-Tuner | `POST /api/autotune/:tune_id/cancel` | `cancel_auto_tune { tune_id }` (`rename_all = "snake_case"`) | `AutoTuneRecord` |
| List persisted Auto-Tuner runs | `GET /api/autotune?project_id=...` | `list_auto_tunes { project_id }` (`rename_all = "snake_case"`) | `AutoTuneRecord[]` |

### 4.1 Streaming Event & Lifecycle
- `AppEvent::AutoTuneUpdated { run: AutoTuneRecord }` (`event: "auto_tune_updated"`), broadcast to all WebSocket clients and Tauri windows (single listener on UI).
- At most one active Auto-Tuner per `project_id` (`409 Conflict` on overlap; blocks `clean_project_work` with `409`).
- Persisted to `.openhighway-work/<project_id>/autotune.json` (retaining last 20 runs, preserved on clean-keep-history).

### 4.2 Backend Semantics (`openhighway-executor`, `openhighway-workspace`)
- Clamps `max_trials` to `2..=50`.
- When `req.knobs` is empty, chooses sensible default knobs from the backend schema (e.g. `clock_period_ns` and `core_utilization` for ORFS/LibreLane). Validates every knob key exists and `min < max && step > 0`.
- **Adaptive Feedback Search Algorithm (Deterministic & Explainable):**
  - Trial 1 runs the project's current baseline configuration (`rationale: "Baseline configuration"`).
  - After each trial finishes, inspects real `RunMetrics` (`wns_ns`, `hold_wns_ns`, `drc_violations`, `die_area_um2`, `fmax_mhz`, `total_power_mw`) and evaluates `constraints_met` (`require_timing_clean`, `require_drc_clean`) + normalized objective `score`:
    - If **routing DRC > 0** and utilization knob exists: reduces `core_utilization` (explaining in `rationale`).
    - If **setup WNS < 0** and clock period knob exists: computes exact required relaxation (`clock_period - wns + safety_margin`, quantized to `step` and clamped to `[min, max]`) to jump directly toward timing closure instead of blind grid steps!
    - Once **constraints are met**:
      - `CloseTiming`: marks `converged = true` and stops early!
      - `MaxFmax`: binary/step-tightens `clock_period_ns` to find maximum clean frequency!
      - `MinArea`: increases `core_utilization` carefully while preserving DRC 0 & WNS >= 0!
      - `MinPower` / `BalancedPpa`: explores coordinate perturbations around the best feasible point!
  - Never re-runs identical override combinations; stops early (`converged = true`) when no unvisited improving candidate remains or `CloseTiming` succeeds.
  - Clean cancellation stops the active trial immediately and emits final `AutoTuneUpdated` (`completed: true, cancelled: true`).

---

## 5. Frontend UI Contract (`GPT` — `apps/desktop/ui/**` ONLY)

1. **Transport Client (`client.ts` + HTTP / Tauri IPC / Mock):**
   - `runMixedSignalCosim(req)` (`POST /api/ams/cosim` / `run_mixed_signal_cosim { req }`)
   - `cancelMixedSignalCosim(projectId)` (`POST /api/ams/cosim/cancel` `{ project_id }` / `cancel_mixed_signal_cosim { project_id: projectId }`)
   - `generatePadring(req)` (`POST /api/floorplan/generate-padring` / `generate_padring { req }`)
   - `getSlurmStatus(req)` (`POST /api/hpc/slurm/status` / `get_slurm_status { req }`)
   - `cancelSlurmJob(req)` (`POST /api/hpc/slurm/cancel` / `cancel_slurm_job { req }`)
   - `startAutoTune(req)` (`POST /api/autotune/start` / `start_auto_tune { req }`)
   - `cancelAutoTune(tuneId)` (`POST /api/autotune/${encodeURIComponent(tuneId)}/cancel` / `cancel_auto_tune { tune_id: tuneId }`)
   - `listAutoTunes(projectId)` (`GET /api/autotune?project_id=...` / `list_auto_tunes { project_id: projectId }`)
   - Handle `AppEvent` `auto_tune_updated` and `cosim-<project_id>` live log batches on the existing single event listener (no duplicate Tauri listeners).
   - Provide realistic Mock implementations for all 8 APIs.
2. **Mixed-Signal Co-Simulation Panel (in `Waveforms` / Verification for `mixed_signal` & `analog` projects):**
   - Configure `digital_top`, `digital_sources`, `analog_netlist`, supply `vdd_v` / `v_il` / `v_ih` / `t_rise` / `t_fall`, `tran_step_ns` / `tran_stop_ns`, and an editable **A/D & D/A Bridge Pin Mapping Table** (`Port`, `Analog Node`, `Direction: A→D / D→A`, `Width`).
   - **`Run Co-Sim`** / **`Cancel`** with live log progress, summary of analog/digital signals & `.meas` results, and 1-click **`Open Synchronized Waveform`** (loading `res.waveform_path` directly into `WaveViewer`!) + **`Open Wrapper Deck`**.
3. **Full-Chip I/O Padring Planner (mode/sub-tab inside `FloorplanEditor.tsx`):**
   - Toggle `Enable Full-Chip Padring`, edit `Die Width/Height`, `Pad Ring Margin`, `Pad Pitch`, and add/reorder pads across `North` / `South` / `East` / `West` with `Role` (`Digital In/Out/Inout`, `Analog IO`, `VDD/VSS Core/IO`, `AVDD/AVSS`, `Spacer`), `Signal`, `Cell Override`, and `Bondpad` toggle.
   - Render a clean **2D Padring Ring Diagram** around the core showing color-coded signal/analog/power/corner pads & bondpads!
   - **`Validate & Preview`** (`write_files: false`) and **`Generate Padring Files`** (`write_files: true`), displaying validation issues and previewing `<top>_chip.v` and `padring.tcl`, persisting cleanly into `project.floorplan.padring`!
4. **Lab HPC / Slurm Cockpit (accessible from `TargetSettings` / Header Target Status when target is `ssh_remote` or `local`):**
   - `Refresh Cluster` button calling `getSlurmStatus`, `My Jobs Only` toggle, **Partitions & Resources Table** (`Partition`, `State`, `Nodes Idle/Total`, `CPUs Idle/Total`, `Max Time`), and **Slurm Jobs Queue Table** (`Job ID`, `Name`, `User`, `Partition`, `State`, `Elapsed`, `Nodes/CPUs`, `Reason/Nodes`, `Cancel` button calling `cancelSlurmJob` for active jobs, highlighting OpenHIGHWAY jobs!).
5. **Smart Adaptive PPA Auto-Tuner (sub-mode inside `Sweep.tsx` alongside Grid Sweep & Monte Carlo):**
   - Objective selector (`Close Timing`, `Max Fmax`, `Min Area`, `Min Power`, `Balanced PPA`), `Max Trials`, `Require Timing Clean` / `Require DRC Clean` checkboxes, editable knob bounds (`Key`, `Min`, `Max`, `Step`), **`Start Auto-Tune`** / **`Cancel`**, live trial progress bar, convergence badge, historical run selector, **Trial Trajectory Table** (showing `Overrides`, **`Rationale`**, `Score`, `Constraints Met`, `WNS`, `Fmax`, `Area`, `DRC`), and 1-click **`Apply Best Settings`** to `project.config`!
6. **Ownership & Invariants:**
   - **Claude (`feat/v080-ams-hpc-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/cli`, `apps/remote-agent`, `apps/desktop/src-tauri`) and `docs/V080_CONTRACT.md` §6 Backend Implementation Notes if needed. Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v080.rs`.
   - **GPT (`feat/v080-ams-hpc-ui`):** `apps/desktop/ui/**` only. Never touches Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, `Layout.tsx` core rendering, or `WaveViewer.tsx` core rendering.
   - **Language Policy:** Write ALL commits, PR text, docs, and code comments strictly in **English**.

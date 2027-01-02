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

---

## 6. Implementation Notes (Backend)

What the types do not tell, and where the tools needed something else than planned above. Checked with ngspice 47, Verilator 5.054, Yosys, OpenROAD and LibreLane 3 in `hpretl/iic-osic-tools`, ORFS in `openroad/orfs`, a real Slurm 23.11 cluster (also over SSH), and with the UI of this version against a real server.

### 6.1 Mixed-signal co-simulation
- **Failures of the tools are a result:** `200` with `succeeded: false` and `error`. If ngspice stops in the middle, the waveform up to there is still offered. `400` is for requests that cannot work: an unknown module or port, a wrong width or direction, a port with two bridges, a node that is driven by two ports, more than 10 million time steps, paths outside of the workspace.
- **Cancelling:** the pending request fails with `400` (`cancelled`), as for LVS and LEC. Closing its connection cancels it, too.
- **Files** in `.openhighway-work/<project_id>/cosim/`: `cosim_wrapper.spice`, `analog.spice` (a copy of the circuit), `<top>_cosim.v`, `.f` and `.so`, `ngspice.log`, `cosim.raw`. The next co-simulation of the project replaces them.
- **RTL** is compiled by `ngspice vlnggen`, which calls Verilator. Our own module around `digital_top` gives every bit a port of its own. RTL with delays is compiled with `--timing`.
- **The circuit is a testbench:** it has the sources, and may have `.param`, `.meas`, `.ic` and `.options`. The request says what to simulate, so an own `.tran` is not run, and `.control` sections are left out with a warning.
- **Schematics** (`.sch`) are exported with Xschem first.
- **Bus bits** are the nodes `<node>[i]` if the circuit has such nodes, and `<node>_<i>` otherwise.
- **Inputs of the RTL without a bridge** are 0, and `warnings` names them. **Outputs without a bridge** are still recorded into the Co-Sim waveforms (since v0.8.6 `#106`); any digital output that cannot be recorded (such as `real`, `inout`, or oversized ports) is named in `warnings` with the reason.
- **PDK models:** `load_pdk_models` turns them on or off. A project without this setting (such as an ORFS one) loads them only if the circuit uses devices that it does not define. If the circuit loads the models of the PDK itself, those of the chosen corner replace them.
- **`corner`** also sets the temperature. If it has a supply (`ss_125c_1v62`), that one replaces `vdd_v` for the bridges and for the parameter `VDD`. `vdd_v` of a pin scales its thresholds as well.
- **Default supply (since v0.9.6):** `cosim_setup.vdd_v`, or else `vdd_v` of the analog backend (`config` or `backend_configs.spice`), or else the nominal supply of the PDK: 1.8 V for sky130, 1.2 V for ihp-sg13g2, 3.3 V for gf180, 0.7 V for asap7 and 1.1 V for nangate45. The CLI and `cosim_fingerprint` take it from `analog_supply_v` in `openhighway-workspace`. The UI has the same rules in `supplyVoltage.ts`. Change both together, or a co-simulation of a project without a saved supply counts as outdated right after it has run. A request without `vdd_v` still means 1.8 V, so clients have to send it.
- **Edges** of `dac_bridge` take 0.1 ns by default. The bridges themselves delay a signal by 1 ps.
- **Names in the `.raw`:** `v(dig_<port>)` is what the RTL sees or drives, as a voltage from 0 V to the supply. A bus has `v(dig_<port>_<i>)` for its bits, and `dig_<port>` for its value as a number. `digital_signals` and `analog_signals` have exactly the names in the file.
- **`.meas`** results that ngspice could not find are named in `warnings`.
- **ORFS projects:** `openroad/orfs` has neither ngspice nor Verilator, so an image with these tools is used if there is one.

### 6.2 I/O padring
- **`enabled`** is not looked at. Whoever asks for the files gets them.
- **Coordinates:** `order` goes from left to right (north, south) and from bottom to top (west, east). Without `pad_pitch_um`, pads are spread evenly. With it, they are centered on the edge, and the pitch is the distance between their centers. Positions are multiples of the width of the I/O site.
- **Pads with the role `corner`** are ignored with a warning, since every ring gets its four corners. A `spacer` without a cell leaves a gap for the fillers.
- **`write_files: true` with errors** in `issues` writes nothing. Files of the same name that somebody else has written are kept as `<name>.bak`.
- **Wrapper:** the core is instantiated with the ports that the RTL has. Pads for a bit of a bus have a signal such as `data[3]`. `digital_inout` needs separate ports of the core: `<signal>_in`, `<signal>_out` and `<signal>_oe`, or common variants of these names (`_i`, `_o`, `_oen`, ...). A warning tells if the output enable is missing. Supply pins are in the wrapper only inside of `` `ifdef USE_POWER_PINS ``.
- **`padring.tcl`** is made for `FOOTPRINT_TCL` of ORFS, or for a script that has loaded the LEF files and the netlist. It finds out by itself what the I/O site is called.
- **`padring_pin_map.json`** counts the pads counterclockwise from the upper end of the west edge, as the pins of a package are. Positions of the bond pad openings come from the I/O cells.
- **sky130:** pads are from `sky130_ef_io`. The ring needs connections between some of its rails, which the slices next to supply pads make. Without analog supplies, `VDDA`/`VSSA` are connected to the I/O supply.
- **gf180mcu:** the core and the I/O have the same supply, so `vdd_core` and `vdd_io` are the same net (`shared_supply_rail`). There is no analog rail; `avdd` and `avss` use the analog pad.
- **ihp-sg13g2:** the bond pad is a cell of its own (`bondpad_70x70`), which not all versions of the PDK have. There is no analog rail, as above. Verilator 5.054 rejects the PDK's own `sg13g2_io.v`, but not the wrapper.
- **Other PDKs** get generic cells (`generic_io_in`, ...), which have to be replaced by `cell_name`. The wrapper has models of them, so that it can be simulated.
- **Issue codes:**

| Severity | Codes |
| :--- | :--- |
| error | `invalid_die_size`, `invalid_pad_ring_margin`, `empty_core_area`, `invalid_pad_pitch`, `padring_edge_overflow`, `duplicate_pad_instance`, `duplicate_pad_signal`, `invalid_pad_instance`, `invalid_pad_signal`, `invalid_pad_cell`, `pad_cell_mismatch`, `pad_width_mismatch`, `pad_direction_mismatch` |
| warning | `missing_power_pad`, `missing_pad_signal`, `corner_pad_ignored`, `unknown_pad_cell`, `shared_supply_rail`, `padring_off_grid`, `pad_pitch_too_small`, `pad_ring_margin_too_small`, `missing_ring_connection`, `unknown_io_library`, `unknown_core_ports`, `unknown_core_port`, `inout_core_port`, `missing_output_enable`, `unconnected_core_input`, `unconnected_core_output` |

### 6.3 Slurm
- **`available: false` with a `detail`** is the answer for everything that goes wrong: Docker targets, no Slurm, a controller that does not answer, a failed SSH login. Only an invalid `job_id` is `400`.
- **Commands run on the login node itself.** `slurm_partition` and `apptainer_image` of the target do not matter here. They are given up after 90 s.
- **`cancelled: false`** if Slurm refuses it (somebody else's job), and if the job is not in the queue. `scancel` itself reports success for jobs that have ended long ago, so the queue is asked first.
- **`cancelled: true`** means that Slurm took the request. The job may still be listed as `COMPLETING` for some seconds.
- **Array jobs:** `123_4` is one task. Waiting tasks are listed in one line such as `123_[5-9]`, which is not a valid ID to cancel. `123` cancels the whole array; the error says so.
- **OpenHIGHWAY jobs** come first. At most 2,000 jobs are listed, and `detail` tells how many there are.
- **`max_time`** is given as Slurm prints it (`infinite`, `7-00:00:00`).

### 6.4 Auto-tuner
- **Backends:** those with a clock period or a core utilization, which are ORFS (`clock_period_ns`, `core_utilization`) and LibreLane (`CLOCK_PERIOD`, `FP_CORE_UTIL`). Others are `400`.
- **Default knobs:** the clock from 0.3 to 10 times the current period in about 50 steps for one period, and the utilization from 10 % to 80 % in steps of 5 %. Settings without any effect in the project are left out, such as the utilization with a fixed die area, or the period with an own SDC file. They are `400` if asked for.
- **Objectives need their knob:** `max_fmax` the clock, `min_area` the utilization. Otherwise, the request is `400`. Other numeric settings can be knobs, too. They are varied one step at a time once nothing else helps.
- **Clock relaxation** is the missing time and 2 % of the period, rounded up to the next step. Tools stop optimizing once the timing is met, so a path that gets longer with the period needs a second step at times.
- **`max_fmax`** follows the length of the longest path if this gains more than 10 %, tries 10 % less otherwise, and then halves the interval between the last period that works and the first that does not.
- **DRC violations** lower the utilization by 10 %, or by 20 % from 100 violations on. **Hold violations** lower it by 10 %, since buffers need space.
- **A failed flow** lowers the utilization by 20 %. After three failures in a row, or if the first stage has failed, the auto-tuner stops, since the settings are not the reason then.
- **`score`** is 1 for a baseline that meets the constraints and grows with every improvement. It is below 0 if they are not met. Scores of different runs cannot be compared.
- **`best_trial_index` is one of `trials[].index`,** which start at 1. It is `null`, and `best_overrides` is empty, as long as no trial meets the constraints. `converged` is then `false` in the end, also if the auto-tuner stopped early because nothing can help.
- **`require_timing_clean: false`** has no effect on `close_timing` and `max_fmax`.
- **Missing results:** with `target_node_id`, violations that nobody has looked for yet do not count. Without it, a trial without a DRC count does not meet the constraints, and its `error` says so.
- **`min_power`** only slows the clock down if the clock was asked for as a knob. Otherwise, the slowest clock would always win.
- **Directories:** a trial has a directory of its own, `.openhighway-work/<project_id>-<tune_id>-<index>/`, with its layout and its `run.log`. Like those of sweeps, they are not removed with the project's results.
- **After a restart,** an auto-tuner that was active is shown as cancelled.

### 6.5 Command line
`openhighway cosim`, `padring`, `slurm` and `autotune` do the same without a server, each with `--json`. Ctrl-C cancels a co-simulation or an auto-tuner.

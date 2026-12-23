# OpenHIGHWAY v0.3 Shared Contract (`Claude <-> GPT`)

This specification locks the exact HTTP routes, Tauri commands, event streams, and stage IDs for **v0.3** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero field-name or route mismatches.

Shared Rust types live in `crates/openhighway-core/src/v03.rs` (+ `AppEvent::SweepUpdated` in `protocol.rs`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Unified Waveform Viewer (Digital `VCD`/`FST` + Analog SPICE `.raw`/`.csv`) & RTL Simulation

- **Performance invariant (same principle as GDSII):** Raw millions-of-samples waveforms NEVER cross IPC. The Rust backend (`crates/openhighway-waveform`) parses & caches files by `(path, mtime)`, and answers viewport queries with downsampled `DigitalTransition[]` (coalescing dense toggles into `is_multi: true`) and lossless min/max `AnalogBucket[]` bounded by `max_buckets` (`64..=4096`).
- **Built-in Demo Document:** `document_id = "demo_waveform"` is ALWAYS available without running external tools, exposing both digital signals (`tb.clk`, `tb.rst_n`, `tb.dut.count` [8-bit], `tb.dut.valid`) and analog signals (`tran1.v(in)`, `tran1.v(out)` in `V`) so users and UI tests can immediately exercise mixed-signal viewing.
- **Discovery:** `list_waveforms` discovers `.vcd`, `.fst`, `.raw`, and `.csv` waveform files inside `.openhighway-work/<project_id>/` and the workspace (skipping `.git`, `node_modules`, `target`, `.venv`).
- **RTL Simulation (`run_rtl_sim`):** Runs `iverilog` (`iverilog` + `vvp`) or `verilator` (via the project's `ExecutionRuntime` — Local, Docker, or SSH Remote) against `project.source_files` + `testbench_file` + `extra_sources`, captures stdout/stderr, and returns the workspace-relative `.vcd` / `.fst` `waveform_path` if generated.

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Discover project waveforms | `GET /api/waveforms/{project_id}` | `list_waveforms { projectId }` | `WaveformArtifact[]` |
| Describe waveform signals & bounds | `GET /api/waveform/info?id=` | `describe_waveform { documentId }` | `WaveformInfo` |
| Query downsampled viewport series | `POST /api/waveform/query` (`WaveformQueryRequest`) | `query_waveform { req }` | `WaveformQueryResponse` |
| Run RTL testbench simulation | `POST /api/sim/rtl` (`RtlSimRequest`) | `run_rtl_sim { req }` | `RtlSimResult` |

---

## 2. Parameter Sweep & Pareto Front Explorer

- **Execution:** Expands `SweepRequest.axes` as a Cartesian product (backend enforces a safety cap of `<= 64` points and rejects empty axes with `400`). Runs points concurrently up to `max_parallel` using the existing `ExecutionRuntime` & `FlowBackend`, supporting optional partial `target_node_id`.
- **Live Streaming:** Every point status/metric update and sweep completion publishes `AppEvent::SweepUpdated { sweep: SweepRecord }` over the existing `/api/events` WebSocket and Tauri `app-event` stream (no new WebSocket needed). Late subscribers receive active sweeps in snapshot replay.
- **Persistence:** Completed and in-progress `SweepRecord`s are atomically persisted to `.openhighway-work/<project_id>/sweeps.json` (sorted oldest-first, latest last).
- **Pareto Frontier:** Backend marks `SweepPoint.is_pareto = true` for non-dominated succeeded points under default objectives (Digital: maximize `fmax_mhz`, minimize `die_area_um2` and `total_power_mw` while `drc_violations == 0` when available; Analog: maximize worst-case `dc_gain_db`, minimize `power_mw`). The UI may also recompute Pareto dynamically when the user picks custom X/Y scatter axes.

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Start parameter sweep | `POST /api/sweep/run` (`SweepRequest`) | `run_sweep { req }` | `{ sweep_id: string }` |
| Cancel running sweep | `POST /api/sweep/cancel` `{ sweep_id }` | `cancel_sweep { sweepId }` | `{ cancelled: true }` |
| List persisted sweeps | `GET /api/sweeps/{project_id}` | `list_sweeps { projectId }` | `SweepRecord[]` |

---

## 3. LibreLane 6-Stage Flow Split

Replace LibreLane's single `classic_flow` node with 6 canonical stages matching ORFS's Flow Navigator UX (`LIBRELANE_STAGE_IDS` in `crates/openhighway-core/src/v03.rs`):

| Order | `node_id` | Display Label | Group | LibreLane Step Range (`--from` .. `--to`) |
| :--- | :--- | :--- | :--- | :--- |
| 1 | `synth` | Synthesis | Frontend | `Yosys.Synthesis` .. `Checker.YosysSynthChecks` |
| 2 | `floorplan` | Floorplan | Physical | `OpenROAD.Floorplan` .. `OpenROAD.TapEndcapInsertion` |
| 3 | `place` | Placement | Physical | `OpenROAD.GlobalPlacementSkipIO` .. `OpenROAD.DetailedPlacement` |
| 4 | `cts` | Clock Tree Synthesis | Physical | `OpenROAD.CTS` .. `OpenROAD.ResizerTimingPostCTS` |
| 5 | `route` | Routing | Physical | `OpenROAD.GlobalRouting` .. `OpenROAD.DetailedRouting` |
| 6 | `signoff` | Signoff (DRC / LVS / GDSII) | Signoff | `OpenROAD.FillInsertion` .. end of Classic flow |

- Supports partial execution (`target_node_id`, e.g., run up to `place`), incremental reuse of unchanged completed stages, per-stage `.def` checkpoints via `list_checkpoints`, and per-stage metric updates.
- Starter template `counter_sky130_librelane` and LibreLane tests continue working seamlessly with the 6-stage graph.

---

## 4. Rule-Based Error Diagnostics & 1-Click Quick-Fix

- Pure, deterministic, fast (`< 5ms`) Rust rule analyzer over `logs`, `metrics`, `project`, and `failed_node_id`.
- Must detect at least these core high-frequency EDA issues and emit actionable `QuickFix` actions:
  1. `routing.congestion` — Detailed/global routing overflow or DRC congestion → `SetConfig` lowering `core_utilization` / `FP_CORE_UTIL` (or `place_density` / `PL_TARGET_DENSITY_PCT`) with `rerun_from_node: "floorplan"`.
  2. `timing.setup_violation` — `wns_ns < 0` or STA setup failure → `SetConfig` relaxing `clock_period_ns` / `CLOCK_PERIOD` with `rerun_from_node: "synth"`.
  3. `rtl.syntax_or_port_error` — Yosys/Verilator/iverilog syntax or missing clock/top port error (extracting `file_path` + `line_number` when present) → `OpenFile { path, line }`.
  4. `drc.violations_present` — `drc_violations > 0` or LVS mismatch → summary + suggestion to inspect markers in Layout or relax density.
  5. `spice.convergence_or_model` — ngspice timestep-too-small / missing PDK model → `RunCommandHint` or `OpenFile`.
  6. `env.missing_tool_or_shell` — missing `sh` on Windows / missing Docker image / missing PDK → `SwitchTarget` (to Docker) or `RunCommandHint` (`docker pull ...`).

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Analyze logs & metrics | `POST /api/diagnostics/analyze` (`AnalyzeDiagnosticsRequest`) | `analyze_diagnostics { req }` | `AnalyzeDiagnosticsResponse` |

---

## 5. Error & Compatibility Notes

- **HTTP status codes:** Keep v0.2 conventions (`400` invalid input/paths/empty sweep, `403` workspace escape, `404` missing waveform/project/sweep, `409` conflict).
- **Ownership boundaries (`AGENTS.md`):**
  - Claude implements Rust crates (`crates/openhighway-waveform`, `crates/openhighway-backend-librelane`, `crates/openhighway-executor`, `crates/openhighway-workspace`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`) without touching `apps/desktop/ui/**`.
  - GPT implements `apps/desktop/ui/**` (Waveforms tab + 120fps canvas, Sweep & Pareto explorer, Diagnostics Quick-Fix bar, 6-stage LibreLane mock/UI polish) without touching Rust files.
  - Neither agent changes `crates/openhighway-core/src/v03.rs` or `apps/desktop/ui/src/contracts/protocol.ts` without coordinating first.

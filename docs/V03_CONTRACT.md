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

---

## 6. Implementation Notes (Backend)

What the types do not say. Nothing here changes them.

**Waveforms**
- `list_waveforms` returns the files in the run directory of the project and in the workspace, latest first. `demo_waveform` is not listed. `.raw` and `.csv` files are listed only if their content is a waveform.
- `max_buckets` is clamped to 64..=4096. At most 1024 signals can be queried at once (`400`). An unknown signal is a `404`.
- `initial_value` is the value at `x_range[0]`, and `null` before the first change.
- There is at most one transition per bucket. If a signal changes more often than that, the bucket has one with `is_multi: true`, at the first change and with the last value. Draw the busy pattern up to the next transition. If the signal is quiet after it, a transition with `is_multi: false` follows at the end of the bucket.
- Analog buckets have the position of their first sample. The first and last one are interpolated at the edges of `x_range`. If `x_is_log`, buckets are distributed logarithmically, so draw on a logarithmic axis.
- Time is scaled to a readable unit, see `x_unit`. AC results are listed three times: magnitude, `db(...)` and `phase(...)`. `real` signals of a VCD are analog.

**RTL simulation**
- The request is answered when the simulation has ended. Failures of the tools are `200` with `succeeded: false` and `error`, along with the output. `4xx` means that the request itself is wrong.
- A project can have one simulation at a time (`409`).

**Sweeps**
- `POST /api/sweep/run` and `/api/sweep/cancel` answer `202`, like `/api/flow/run`. A project can have one active sweep (`409`). A normal run may be active at the same time.
- Everything is checked before anything is started: unknown keys, keys given twice and invalid values of any point are refused.
- The runs of the points send no `run_started`, `log_batch` or other events. Only `sweep_updated` tells about them, always with the whole record.
- Every sweep ends with one `sweep_updated` with `completed: true`, also after a cancellation (then with `cancelled: true`). Points that did not run are `cancelled`.
- `max_parallel` is 2 if it is `null`.
- `is_pareto` is updated after each point. A point without a value for one of the objectives counts as the worst there.
- `metrics.extra.overlay_markers` is left out. `run_id` is not in the run history.
- Sweeps that were interrupted by the end of the application are listed as completed and cancelled, without `finished_at`.

**LibreLane stages**
- The step ranges are larger than in the table of section 3, whose ranges leave out steps between the stages, such as the power grid (`OpenROAD.GeneratePDN`): `synth` starts at the beginning and ends with `OpenROAD.STAPrePNR`, `floorplan` ends with `Odb.AddRoutingObstructions`, `cts` with `OpenROAD.STAMidPNR-2`, and `route` with `Checker.WireLength`. `--from` of the others is as in the table.
- Unchanged stages go through `running` to `succeeded` at once, with their metrics and a line in the log.
- The last checkpoint is called `signoff`. For ORFS it is still `finish`.
- `classic_flow` does not exist any more. `target_node_id: "classic_flow"` is a `404`.

**Diagnostics**
- `diagnostics` is empty if no rule applies. The order is that in which problems should be solved.
- `node_id` is that of the log line, or `failed_node_id`. For metrics of a successful run it is `null`.
- Send `metrics` if there are any: they decide about timing, DRC and LVS, and logs are used only without them. Of logs, the last megabyte is read.
- `SetConfig` values are numbers. `RunCommandHint` with the id `relax_solver` is a line for a SPICE netlist, all others are for a terminal.

---

## 7. v0.3.1 Addendum — Real-World Multi-File SystemVerilog Support

Added to support real modular `.sv` designs (packages, `typedef enum`, high pin-count floorplans, and Xcelium/Verilator testbenches with plusargs):

1. **RTL Simulation `plusargs` & `$dumpfile` directories (`RtlSimRequest.plusargs`)**:
   - `RtlSimRequest.plusargs: string[]` (optional, defaults to `[]`). Each item must start with `+` and contain only safe plain characters (no whitespace or shell metacharacters; invalid entries return `400`).
   - Backend forwards `plusargs` to both `vvp` (`iverilog`) and `./simv` (`verilator`).
   - Backend extracts any relative `$dumpfile("...")` path (including multi-line `$dumpfile(\n "..." \n)`) from the testbench and creates its parent directory (`mkdir -p`) before launching the simulator.
   - When `simulator: "auto"` and any source file is `.sv`/`.svh` (or uses SV constructs like `package`/`import`/`assert property`), backend prefers `verilator` if installed, falling back to `iverilog`.
2. **ORFS SystemVerilog (`slang`) & Explicit `DIE_AREA` / `CORE_AREA`**:
   - New `ConfigSchema` fields on `orfs`:
     - `hdl_frontend` (`enum`: `"auto"` [default — emits `export SYNTH_HDL_FRONTEND = slang` when any source is `.sv`/`.svh`], `"default"`, `"slang"`).
     - `die_area` (optional `string`, `"x0 y0 x1 y1"` in µm, e.g. `"0 0 800 800"`). When set, emits `export DIE_AREA` (and `export CORE_AREA`, either from `core_area` or auto-inset cleanly when omitted) and **omits** `CORE_UTILIZATION`.
     - `core_area` (optional `string`, `"x0 y0 x1 y1"` in µm; rejected with `400` if set without `die_area`).
3. **LibreLane SystemVerilog (`USE_SLANG`) & Explicit `DIE_AREA` / `CORE_AREA`**:
   - New `ConfigSchema` fields on `librelane`:
     - `USE_SLANG` (`enum`: `"auto"` [default — emits `"USE_SLANG": true` when any source is `.sv`/`.svh`], `"true"`, `"false"`; backend also accepts legacy boolean `true`/`false`).
     - `DIE_AREA` (optional `string`, `"x0 y0 x1 y1"` in µm). When set, emits `"FP_SIZING": "absolute"`, `"DIE_AREA": [x0, y0, x1, y1]`, optional `"CORE_AREA": [cx0, cy0, cx1, cy1]`, and omits `FP_CORE_UTIL`.
     - `CORE_AREA` (optional `string`, `"x0 y0 x1 y1"` in µm; rejected with `400` if set without `DIE_AREA`).
4. **UI Ownership (`apps/desktop/ui/**`, GPT)**:
   - Editable **`Top Module`** input in `Flow Config` (updates `project.top_module` with live preview).
   - Ordered **Project Sources (Compile Order)** list in `Sources` with Up/Down/Remove controls and a 1-click **"Packages First"** button (moves `*_pkg.sv` / `*.svh` to the top).
   - Enhanced **`Run RTL Sim`** modal in `Waveforms` with **Plusargs** input (space-separated, e.g. `+DUMP_VCD +N_CYCLES=1000`), optional **Top module** override, and **Extra simulation files (`extra_sources`)** multi-checkbox picker.
5. **Implementation Notes (Backend)**:
   - Areas are refused with `400` unless they are four finite numbers separated by spaces with `0 <= x0 < x1` and `0 <= y0 < y1`, and `core_area` is inside of `die_area`.
   - Without `core_area`, ORFS gets a margin of 5 % of the shorter side, at most 10 µm, and 17.5 µm for `ihp-sg13g2`. If that leaves no core, the answer is `400`.
   - If there are headers among the sources, their directories are passed on (`VERILOG_INCLUDE_DIRS`), and slang reads all files as one unit (`--single-unit`). Otherwise a `.svh` that is both listed and included would define its package twice.
   - A Verilator before version 5 is not preferred for SystemVerilog, because it cannot run testbenches.
   - Verilator runs with `--assert`. Without it, versions before 5.038 ignore assertions, and a failing testbench would pass.
   - `$dumpfile` paths that are absolute, contain `..` or are not a plain string are left alone.
   - `lower_utilization` is not offered as a quick fix if a die area is set.
   - LibreLane 2 does not know `USE_SLANG` and stops with an error. Projects with `.sv` files need LibreLane 3 or `USE_SLANG: "false"`.

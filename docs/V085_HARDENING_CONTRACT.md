# OpenHIGHWAY v0.8.5 Final Isolation, Analog/Mixed-Signal & Real-Flow Hardening Contract

This contract locks the shared schema extensions, endpoints, ownership boundaries, and verification gates for **v0.8.5**, resolving all **44 remaining items** from the full 101-item real-server and real-EDA-tool (ORFS, LibreLane, ngspice, Magic/Netgen, Verilator, Icarus) end-to-end audit (8 pass-1 remainders + 18 isolation/integrity items `#66–83` + 18 real-tool Digital/Analog/Mixed-Signal items `#84–101`).

---

## 0. Shared Contract Extensions (Locked on `origin/main` in `openhighway-core` & `protocol.ts`)

### 0.1 Additive Struct Fields (100% Backwards-Compatible via `#[serde(default)]`)
1. `AnalogCornerMetrics` (`crates/openhighway-core/src/metrics.rs` & `protocol.ts`):
   - `failed_specs: Vec<String>` — human-readable failure details for every failed/missing spec on this corner (e.g. `"dc_gain_db: 52.1 < 60"`, `"gian_db: not measured (did you mean dc_gain_db?)"`).
   - `warnings: Vec<String>` — corner-level warnings (e.g. `"Fixed 1.8V supply ignored corner VDD (1.62V)"`).
2. `RunRecord` (`crates/openhighway-core/src/metrics.rs` & `protocol.ts`):
   - `report_snapshot_path: Option<String>` — workspace-relative path to per-run archived `design_report.json` so selecting historical Run #1 loads Run #1's Design Report.
   - `sim_view: Option<AnalogSimView>` — `"schematic"` vs `"post_layout_pex"` recorded on analog runs for clear Pre/Post PEX run labels.
3. `AnalogSetupConfig` (`crates/openhighway-core/src/v050.rs` & `protocol.ts`):
   - `top_cell: Option<String>` — optional analog subcircuit/schematic top cell name kept distinct from digital `project.top_module` in mixed-signal projects.

### 0.2 Additive Wire Endpoints (100% Backwards-Compatible)
1. **Per-run Design Report (`#75`):**
   - HTTP: `GET /api/project/{project_id}/report` accepts optional query parameter `?run_id=<run_id>`.
   - Tauri: `get_design_report(project_id: String, run_id: Option<String>)` (accepting `runId` / `run_id` optionally, defaulting to `None`).
   - Behavior: When `run_id` is supplied and that run has an archived `report_snapshot_path` (or `.openhighway-work/<project_id>/runs/<run_id>/report.json`), return that snapshot; otherwise return the latest project report as before.
2. **Persisted Latest Analog Verify Result (`#98`):**
   - HTTP: `GET /api/analog/verify/{project_id}` → `Option<AnalogVerifyResult>` (`null` if none saved yet).
   - Tauri: `get_analog_verify(project_id: String)` → `Option<AnalogVerifyResult>`.
3. **Persisted Latest Mixed-Signal Co-Simulation Result (`#101`):**
   - HTTP: `GET /api/ams/cosim/{project_id}` → `Option<MixedSignalCosimResult>` (`null` if none saved yet).
   - Tauri: `get_mixed_signal_cosim(project_id: String)` → `Option<MixedSignalCosimResult>`.

*(Note: Analog PEX settings `sim_view`, `layout_path`, `pex_netlist_path`, and `pex_mode` already live on `ProjectManifest.analog_setup` and persist via `.ohw`.)*

---

## 1. Backend Hardening (`feat/v085-hardening-backend` — Claude, Rust Backend ONLY)

Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §5 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 Project Isolation & Import Completeness (`#68, #70, #99`)
- **`#68` & `#70` — Strict Project Isolation:**
  - Ensure `list_checkpoints(project_id)` returns ONLY checkpoints/DEF/GDS artifacts belonging to `project_id` — NEVER falling back to sibling projects' DEFs/GDSs in the same workspace when a fresh project has never run!
  - Ensure `scan_rtl` / file discovery respects the requested project directory scope cleanly (and returns empty rather than scanning unrelated sibling projects when scoped to a directory).
- **`#99` — Include `.gds` / `.mag` on Project Creation Folder Import (`create.rs`):**
  - When importing a folder during `Create New Project`, do NOT silently drop `.gds` or `.mag` layout files! Route them cleanly into `macros/` (digital/mixed-signal) or `sources/analog/` (analog) — and for analog/mixed-signal projects, if a single `.gds`/`.mag` is imported and `analog_setup.layout_path` is unset, pre-populate `analog_setup.layout_path` (or list all imported/skipped files transparently).

### 1.2 Simulation Failure Detection & Per-Run Report Snapshots (`#73, #75`)
- **`#73` — Detect Testbench `FAIL:` / `ERROR:` Output (`rtl_sim.rs`):**
  - Extend `recognizes_reported_errors` in `crates/openhighway-executor/src/rtl_sim.rs` so testbenches that print standard failure lines (`FAIL:`, `ERROR:`, `[FAIL]`, `*** FAIL`, `TEST FAILED`, `ASSERTION FAILED`) and exit `0` are marked **failed** with the matching line surfaced in diagnostics/summary.
  - Guard carefully against false positives such as `0 failures`, `0 errors`, `FAIL_COUNT = 0`, `PASS`, or `NO ERRORS`.
- **`#75` — Per-Run `design_report` Snapshot & `run_id` Query (`snapshots.rs`, `run.rs`, `server/rtl.rs`, `src-tauri/rtl.rs`):**
  - When a digital run completes (or reaches a layout/STA stage), archive its `DesignReport` JSON into `.openhighway-work/<project_id>/runs/<run_id>/report.json` and store its workspace-relative path in `RunRecord.report_snapshot_path`.
  - Wire optional `?run_id=` on `GET /api/project/{project_id}/report` and optional `run_id` on Tauri `get_design_report` so historical runs return their own archived report.
  - Also ensure run snapshots preserve `.gds.markers.json` / timing overlay metadata cleanly per run and clean them up alongside layout snapshots on full clean / 200-run eviction.

### 1.3 Analog & Mixed-Signal Trust, Diagnostics & Persistence (`#84, #85, #86, #87, #88, #97, #98, #101`)
- **`#84` & `#85` — Spec Metric Validation, Typo Suggestions & Per-Corner `failed_specs` (`openhighway-backend-spice`, `preflight.rs`):**
  - Validate every configured spec metric name against known built-in KPIs (`dc_gain_db`, `ugbw_hz`, `phase_margin_deg`, `gain_margin_db`, `power_mw`, `integrated_noise_uvrms`, `non_sat_mosfets`, plus common aliases if supported) and declared `analog_setup.measurements[].name`.
  - Report unknown/misspelled spec names (e.g. `gian_db`) as a Preflight error/warning with a Levenshtein closest-match hint (`Did you mean 'dc_gain_db'?`).
  - Populate `AnalogCornerMetrics.failed_specs` on every failed corner with exact reasons (e.g. `"dc_gain_db: 52.1 < 60"`, `"gian_db: not measured (did you mean dc_gain_db?)"`) and log the specific failed specs clearly.
- **`#86` — SPICE / Analog Diagnostic Rules (`openhighway-diagnostics`):**
  - Add diagnostic rules in `crates/openhighway-diagnostics` for ngspice / analog failures (missing/unmatched `.subckt`, convergence / timestep too small, missing model/PDK library, syntax error, empty/unmeasured spec, `"nothing to simulate"`, missing testbench/circuit) so `"Open Diagnostics"` is populated with actionable causes instead of `"No diagnostics for this run"`.
- **`#87` — Promote Fixed-VDD Warning onto `AnalogCornerMetrics.warnings`:**
  - Whenever the SPICE backend detects a hardcoded/fixed voltage supply that prevents corner VDD variation (e.g. fixed `1.8V` ignoring `1.62V` / `1.98V`), populate `AnalogCornerMetrics.warnings` on affected corners (not just buried in logs!) so the UI can flag them clearly instead of showing an unqualified green `Pass`.
- **`#88` — Mixed-Signal SPICE Analog Top Support (`openhighway-backend-spice`):**
  - Resolve the analog circuit top cell using `analog_setup.top_cell` (when set) before falling back to `project.top_module` or auto-detected `.subckt`/`.sch` top in SPICE/analog source files!
  - If a mixed-signal project switches to SPICE while `top_module` only matches a Verilog module (and no `analog_setup.top_cell` is set), auto-select a unique `.subckt`/`.sch` if unambiguous, or return a clear Preflight/runtime error listing detected analog subcircuits/schematics and guiding the user to set the analog top cell.
- **`#97` — Record `RunRecord.sim_view` on Analog Runs:**
  - Populate `RunRecord.sim_view = Some(project.analog_setup.map(|s| s.sim_view).unwrap_or_default())` on every analog run so Pre-Layout (`schematic`) and Post-Layout (`post_layout_pex`) runs are unmistakably tagged.
- **`#98` & `#101` — Persist Latest `AnalogVerifyResult` & `MixedSignalCosimResult`:**
  - Persist the latest completed `AnalogVerifyResult` under `.openhighway-work/<project_id>/analog_verify.json` and latest `MixedSignalCosimResult` under `.openhighway-work/<project_id>/cosim_result.json` (cleaned when `keep_history = false`).
  - Expose `GET /api/analog/verify/{project_id}` + Tauri `get_analog_verify(project_id)` and `GET /api/ams/cosim/{project_id}` + Tauri `get_mixed_signal_cosim(project_id)` returning `Option<T>`.

---

## 2. Frontend Batch 1 — Isolation, Integrity, Digital & Core UX (`feat/v085-isolation-ui`)

Strict ownership: `apps/desktop/ui/**` ONLY. Never modify Rust files, `protocol.ts`, `WaveViewer.tsx`, or core canvas/pan-zoom/offscreen-reprojection/LOD/Ruler rendering in `Layout.tsx`. Zero case-insensitive filename collisions under `apps/desktop/ui/src/**`.

### 2.1 Data & Project Isolation (`#66, #67, #68, #69, #70, #71, #72, #81`)
- **`#66` — `.ohw` Disk Conflict Detection & Multi-Window Sync (`App.tsx`, `panelSync.ts`, `projectFile.ts`):**
  - Track the last-loaded/last-saved serialized `.ohw` disk baseline for the active project path. Before writing `.ohw` via `saveProject`, re-read the current `.ohw` on disk (via `readWorkspaceFile` when in workspace, or safe read); if changed externally or by another window, prompt **Overwrite disk / Reload from disk / Cancel**.
  - On successful save, broadcast `{ type: "project_saved", projectPath, project }` over `BroadcastChannel` so sibling windows stay synced (auto-reloading when clean, or showing a Reload/Keep conflict banner when dirty).
- **`#69` — `Save As` Generates a Brand-New `project.id` (`App.tsx`, `ProjectTools.tsx`):**
  - Whenever saving a copy via `Save As`, generate a fresh unique `project.id` (e.g. `crypto.randomUUID()` or slug + random hex) so the copy has completely independent `.openhighway-work/<new_id>/` run history and never mutates or outdates the original project!
- **`#68` & `#70` — Project-Scoped Auto-Detect, Floorplan Default & Simulation File List (`SourceTools.tsx`, `FloorplanEditor.tsx`, `SimulationRunner.tsx`):**
  - Scope `Auto-Detect RTL` to the active project's directory (passing `paths: [projectDir]` when the project lives in its own subdirectory, or `[...project.source_files, ...importedPaths]`) so sibling projects' RTL files (`blinky.v`, etc.) are NEVER merged in!
  - In `FloorplanEditor.tsx`, only auto-select a default layout document from checkpoints/runs belonging to the active `project.id` (leave empty if this project has never run).
  - In `SimulationRunner.tsx`, filter the simulation file checklist to files inside the active project's directory (plus files explicitly listed in `project.source_files` / `project.sim_files`).
- **`#71` & `#72` — Die Area Single-Source Sync & Floorplan Undo Isolation (`FloorplanEditor.tsx`, `Config.tsx`, `App.tsx`):**
  - Keep Floorplan `die_area_um` and Flow Config `die_area`/`DIE_AREA` synchronized (or show an explicit amber warning & `"Sync from Flow Config"` / `"Sync from Floorplan"` control when both are set and differ).
  - Restrict `FloorplanEditor`'s Undo/Redo snapshots strictly to `project.floorplan` and `project.macros` — NEVER reverting unrelated `project.config` values edited in Flow Config!
- **`#67` & `#81` — Confirm + 1-Click Undo on `Restore Settings` & `Sweep Apply Config` (`Dashboard.tsx`, `Sweep.tsx`, `App.tsx`):**
  - Require confirmation before `Restore Settings` or `Sweep` `Apply Config` overwrites modified/unsaved settings, AND display a non-blocking `"Settings applied — Undo"` banner (restoring the exact pre-apply `project.config` snapshot on 1 click).

### 2.2 Accuracy, Logs, Waveforms, Sources & Pass-1 Remainders (`#74–80, #82–83, #90–95`, + `#7/54, #10, #20, #21, #28, #35, #58`)
- **`#74` — Local Timezone for Log Timestamps (`FlowPanels.tsx`):** Format all log entry timestamps in the user's local timezone (matching the Run Comparison table, eliminating the 9-hour UTC offset in KST).
- **`#75` — Historical Run Design Report & Overlay Integrity (`Dashboard.tsx`, `Layout.tsx`, `client.ts`):**
  - Wire optional `run_id` parameter into `client.getDesignReport(projectId, runId?)` (HTTP `?run_id=`, Tauri `{ projectId, runId }`).
  - When a historical run is selected, fetch its `run_id` Design Report; if the run has no `report_snapshot_path`, display a prominent amber notice (`Showing latest project report — no archived report for Run #N`).
- **`#76` — Partial Run Window Title & Tapeout Guard (`App.tsx`, `DigitalSignoff.tsx`, `jobStatus.ts`):**
  - When a partial run finishes (`target_node_id` set, e.g. `synth`), show `"Stage finished (synth)"` in the window title and footer (NOT `"Flow finished"`).
  - When the latest run was partial (or `isOutdated`), warn clearly before `Export Tapeout ZIP` (`#58` + `#76`) that the exported GDSII comes from an older run or outdated sources!
- **`#77`, `#78`, `#94` — Waveform Persistence, Cross-Hierarchy Search & Smart Default Signals (`Waveforms.tsx`):**
  - Persist open waveform file path and selected signal IDs in `sessionStorage` keyed by `project.id` so page refresh restores them.
  - Make signal search recursively search ALL modules/scopes in the waveform hierarchy (not only the currently selected module), displaying full `scope.signal` labels.
  - Deduplicate default auto-added signals by leaf name across TB/DUT hierarchy (never adding `clk` and `rst_n` twice!) and prioritize primary DUT output signals (`count`, `out`, etc.).
- **`#79` & `#80` — Dirty File Switch 3-Way Choice & Live External Edit Detection (`Sources.tsx`):**
  - When switching away from a file with unsaved edits, offer **Save & Switch / Discard / Cancel** (instead of only Discard).
  - On window `focus` (and when returning to `Sources`), check the active open file on disk against `buffer.saved`: if changed externally and buffer is clean, auto-reload with a brief notice (`Reloaded external change`); if dirty, show a prominent banner (`File changed on disk — Reload / Keep mine`).
- **`#82` & `#83` — Keyboard-Navigable Run Comparison & Copy/Save Logs (`Dashboard.tsx`, `FlowPanels.tsx`):**
  - Make Run Comparison table rows focusable (`tabIndex={0}`), selectable via `Enter`/`Space`, navigable via `ArrowUp`/`ArrowDown`, with clear focus styling.
  - Add **`Copy logs`** (clipboard) and **`Save log`** (download `.txt`) buttons to the Logs panel toolbar.
- **`#90` & `#91` — Smarter `"Apply & run"` & Preflight `"Run in Docker"` (`App.tsx`, `Diagnostics.tsx`, `Preflight.tsx`):**
  - `"Apply & run"` on a stage failure (e.g. Floorplan utilization failure during `Run to GDSII`) re-runs to the **originally requested target** (full flow when started via `Run to GDSII`), not only up to the failed stage!
  - Preflight's `"Run in Docker"` switches target to Docker, saves/syncs cleanly, and re-runs Preflight (or starts the run directly without forcing a redundant save confirmation modal).
- **`#92`, `#93`, `#95` — Layout Default Overlays, `1440×900` Layers Panel & SI Power Units (`Layout.tsx` overlay toggle default, `style.css`, `Dashboard.tsx` / engineering formatter):**
  - Default timing path overlay to **OFF** on layout open (or show only violating negative-slack paths by default; user toggles all paths on demand) so 15 positive-slack paths don't obscure the layout.
  - Give the Layout sidebar `Layers` list a usable `min-height` / flexible scroll budget at `1440×900` so 30 layers don't collapse to 1 line.
  - Format sub-milliwatt power values in SI engineering units (`61 µW`, `850 nW`, `1.24 mW`) instead of rounding to `0.1 mW` / `0.0 mW`.
- **Pass-1 Remainders (`#35, #58, #7/54, #10, #20, #21, #28`):**
  - `#35`: On backend roundtrip (`ORFS 7ns → LibreLane 5ns → ORFS`), translate and prioritize the **currently modified equivalent keys** (`5ns`) over stale cached keys from the previous visit.
  - `#58`: Confirm before `Export Tapeout ZIP` whenever `isOutdated` is true.
  - `#7/54`: Add an explicit **`Open ORFS Location setting`** jump button on ORFS-missing diagnostics/Preflight (auto-navigating to `Flow Config`, enabling `Advanced`, and focusing `orfs_root`).
  - `#10`: Prevent `Backend` and `Target` dropdowns from truncating (`OR…`, `Lo…`) at `1366×768`.
  - `#20`: Strip `backend '<id>' error:` prefixes in `friendlyError.ts`.
  - `#21`: Show human-readable Flow Config schema labels (`Clock Period`, `Core Utilization`) in `AutoTune.tsx` knob lists/selectors.
  - `#28`: Allow continuous arrow-key hold nudging in `FloorplanEditor.tsx` (do not block `event.repeat` on arrow keys; keep `event.repeat` guard on rotate/flip).

---

## 3. Frontend Batch 2 — Analog & Mixed-Signal Real-Flow UX (`feat/v085-ams-ux-ui`)

Branch from latest `origin/main` right after Batch 1 merges. Strict ownership: `apps/desktop/ui/**` ONLY (zero Rust, `protocol.ts`, `WaveViewer.tsx`, or core `Layout.tsx` rendering changes; zero case-insensitive filename collisions).

- **`#84` & `#85` — Spec Metric Validation, Typo Hints & Corner Failure Details (`AnalogSetup.tsx`, `Dashboard.tsx`, `FlowPanels.tsx`):**
  - Validate spec metric names inline against known built-in KPIs + configured `.meas` names, showing an inline warning + closest-match suggestion (e.g. `Unknown metric 'gian_db' — did you mean 'dc_gain_db'?`) before running.
  - Display each failed corner's `failed_specs` directly in the PVT Corner table (expandable/inline detail + tooltip) so engineers immediately see which spec failed and by how much.
- **`#86` — Analog `"Open Diagnostics"` Routing (`App.tsx`, `FlowPanels.tsx`, `Diagnostics.tsx`):**
  - Surface backend SPICE diagnostic rules cleanly; if a failed run still has 0 structured diagnostics but has Errors/corner failures, show a synthesized error summary card in Diagnostics with a 1-click button to view full Errors/Logs instead of a dead-end `"No diagnostics for this run"`.
- **`#87` — Honest Fixed-VDD Corner Warning (`Dashboard.tsx`, `AnalogSetup.tsx`):**
  - Whenever `corner.warnings` is non-empty (e.g. fixed `1.8V` supply ignoring `1.62V`/`1.98V`), show an **amber warning badge** (`Warning · Fixed VDD` / tooltip showing exact warning) instead of an unqualified green `Pass`!
- **`#88` — Mixed-Signal SPICE Analog Top Selector (`App.tsx`, `AnalogSetup.tsx`, `Config.tsx`):**
  - In Mixed-Signal projects when switching to the `SPICE` backend, expose an explicit **`Analog Top Cell`** input (`analog_setup.top_cell`, pre-populated/suggested from detected `.subckt`/`.sch` files) and clear inline banner so `project.top_module` (`sar`) stays untouched for digital while SPICE runs cleanly!
- **`#89` — Co-Simulation Unconnected Bridge Warning Status (`Cosim.tsx`):**
  - When a `MixedSignalCosimResult` succeeds with warnings (such as an unconnected bridge node like `dac`), display an **amber `"Completed with warnings"`** status badge and highlight the unconnected bridge warning prominently instead of green `"Succeeded"`.
- **`#96` — Bode View Default Signal Selection (`Waveforms.tsx`, `CornerOverlay.tsx`):**
  - Prefer `analog_setup.output_node` (and voltage signals matching `v(out)` / `v(vout)` / `v(tb_out)` over inductor/branch currents `i(l...)`) as the default Bode View trace!
- **`#97` — Pre/Post PEX Table Custom `.meas` & `[Post-Layout PEX]` Run Labels (`AnalogSignoff.tsx`, `Dashboard.tsx`):**
  - Include ALL user-defined `custom_specs` / `.meas` keys (e.g. `tphl`, `tplh`, `slew_rate`) in the Pre-Layout vs Post-Layout corner comparison table (never showing all `"—"` for custom circuits!).
  - Clearly label analog runs in the Run selector and comparison table with `[Schematic]` vs `[Post-Layout PEX]` using `run.sim_view`.
- **`#98` & `#101` — Persist Analog DRC/LVS, PEX Selection & Co-Sim Results Across Refresh + Dashboard Co-Sim Card (`client.ts`, `AnalogSignoff.tsx`, `Cosim.tsx`, `Dashboard.tsx`):**
  - Wire `client.getAnalogVerify(projectId)` (`GET /api/analog/verify/{project_id}` / Tauri `get_analog_verify`) and `client.getMixedSignalCosim(projectId)` (`GET /api/ams/cosim/{project_id}` / Tauri `get_mixed_signal_cosim`) so F5/refresh restores the latest DRC/LVS and Co-Sim results immediately!
  - Auto-save `.ohw` after PEX extraction completes so `analog_setup.sim_view` and `pex_netlist_path` survive refresh without re-extracting.
  - Display a concise **Co-Simulation summary card** on the Mixed-Signal Dashboard when a Co-Sim result exists, and **disable `Run Co-Sim`** with an inline hint whenever required `Tran Stop` is empty.
- **`#99` — Project Creation `.gds` / `.mag` Feedback (`CreateProject.tsx`):**
  - Surface imported `.gds`/`.mag` files cleanly in the creation preview/summary (matching backend §1.1 routing into `macros/` or `sources/analog/`).
- **`#100` — Co-Sim Autocomplete & Bus Naming Hint (`Cosim.tsx`):**
  - Provide `<datalist>` autocomplete for both digital RTL ports (`top_ports`) AND analog subcircuit nodes/pins (parsed from the selected analog netlist/schematic), plus a clear pre-run inline helper note explaining bus node naming (`For multi-bit buses like dac[3:0], connect analog nodes named dac_0, dac_1, …`).

---

## 4. Verification Gates
- **Backend (`Claude`):** `RUSTFLAGS="-D warnings" cargo test --workspace` + `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` + live verification (project-scoped checkpoints, `FAIL:` sim detection, per-run `report.json` + `?run_id=`, misspelled spec suggestion + `failed_specs`, fixed-VDD `corner.warnings`, SPICE diagnostic rules, `.gds` folder import, persisted `get_analog_verify` & `get_mixed_signal_cosim`).
- **Frontend (`Batch 1` & `Batch 2`):** `npm run typecheck`, `npm run build` (ZERO Vite chunk-size warnings!), all existing + new Node tests, all existing + new Chromium regression suites (0px overflow at `1366×768` & `1440×900` & desktop/split/detached, 0 extra Layout renders for Ruler/Heatmap/Inspect, pan/zoom reprojection preserved).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be strictly in **English**.

---

## 5. Backend Notes

What section 1 does not tell, and where the tools needed something else than planned. Checked with ORFS in `openroad/orfs`, and with ngspice, Xschem, Magic, Netgen, Icarus Verilog and Verilator in `hpretl/iic-osic-tools`.

### 5.1 Projects and imports (§1.1)
- **Checkpoints** come only from the run directory of the project. One that has never run has none. Paths that point out of that directory are left out as well.
- **`scan_rtl`** already kept to the directory that is asked for. Without one, it still scans the whole workspace, so that a project-scoped scan has to send its directory.
- **Layouts:** all `.gds` and `.mag` files of an imported folder are kept, in `macros/` for digital and mixed-signal projects, and in `sources/analog/` for analog ones. LEF and Liberty files next to a layout come along as the views of that macro.
- `analog_setup.layout_path` is only set if there is **exactly one** layout. With several, the user has to choose.

### 5.2 Simulations and reports (§1.2)
- **Failures of testbenches (`#73`):** the first line that reports one is in `RtlSimResult.error`, as `the testbench reported an error: FAIL: ...`. These forms count: `FAIL: ...` and `ERROR: ...`, also after the time or the name of a module, `[FAIL]`, `*** FAIL`, a line that is only `FAIL`, and `TEST`, `ASSERTION` or `SIMULATION FAILED`. Summaries without failures do not, such as `FAILED: 0 of 12 tests`, `PASS/FAIL: 12/0` or `0 of 5 tests failed`.
- **Not recognized**, since they can mean something else: counters with another word in front, such as `Total errors: 3`. Counters at the start of a line and UVM messages count since the addendum, see 5.7.
- **Report of a run (`#75`):** `report.json` has the stages that the run has reached, including one that failed. If a run ends before the first report, `report_snapshot_path` is empty.
- `?run_id=` of a run without a snapshot, such as one from before this version, returns the latest report. An invalid ID is a `400`. `?runId=` works, too, and so do both spellings in the Tauri command.
- `openhighway report project.json --run <run_id>` prints the report of a run.
- Snapshots of reports are deleted together with those of layouts.

### 5.3 Specifications (§1.3, `#84`, `#85`)
- The issue has the code `unknown_spec`, with a Quick Fix that renames the specification if there is a similar name. It is an **error** if there is one, or if all netlists could be read. It is a **warning** if something else may still measure it: a schematic, whose symbols can bring measurements, or an included file that is not in the workspace.
- Names that a netlist or schematic gives a value with `.meas`, `print`, `let` or `echo` count as known, so that own testbenches keep working.
- Forms of `failed_specs`: `dc_gain_db: 52.1 < 60`, `power_mw: 2 > 1.5`, `gian_db: not measured (did you mean dc_gain_db?)`, `phase_margin_deg: not measured`, and `slew: the measurement failed` for a measurement without a limit. If the simulation itself fails, its problem comes first.

### 5.4 Fixed supplies (`#87`)
- The warning is `Fixed 1.8V supply ignored corner VDD (1.62V)`, and only corners whose supply differs have it. `passed` is still about the specifications, so a corner can have passed **and** have warnings. The log says how many corners that are.
- The supply counts as fixed if a source connects a node with the name of a supply to the ground, and nothing in the circuit uses the `VDD` parameter of the corner. If its value cannot be told, because it is an expression for example, it is taken as the nominal supply, and the warning is `Fixed supply ignored corner VDD (1.62V)`.

### 5.5 Circuit to simulate (`#88`)
- **Order:** `analog_setup.top_cell`, `project.top_module`, and then the only subcircuit or schematic that no other one uses. The log says so if it was found in the last way. A `top_cell` that does not exist is an error, and never replaced by another circuit.
- If it is not clear, Preflight has an `invalid_config` error that lists the names, and `POST /api/flow/run` is refused with a `400`.
- Netlists that are complete testbenches need no top cell. The top module may be empty, as in new analog projects.
- `top_cell` is also the default cell of DRC, LVS, parasitic extraction and co-simulation.

### 5.6 Diagnostics and results (`#86`, `#97`, `#98`, `#101`)
- **Rules:** `spice.missing_subcircuit`, `spice.subcircuit_ports`, `spice.unbalanced_subcircuit`, `spice.syntax_error`, `spice.convergence_or_model`, `spice.nothing_to_simulate`, `spice.unmeasured_spec` and `spice.spec_not_met`.
- **`sim_view`** is empty for runs without a SPICE simulation.
- **Latest DRC, LVS and co-simulation:** both endpoints return `null` as long as there is no result. Failed co-simulations are kept, too. Cancelled ones, and requests that were refused, leave the previous result as it is. If a file of a result was deleted, its path is `null`.

### 5.7 Addendum (§6.2)
- **Conflicts (`#66`):** `expected_file_hash` is compared with the bytes of the file, so that a change of its formatting is a conflict, too. HTTP and Tauri both accept `expected_file_hash` and `expectedFileHash`. `null` is the same as leaving it out, and anything else that is not a string is an error instead of an overwrite.
- If several windows save the same version at the same time, only the first one succeeds.
- **Overwrite disk** also replaces an `.ohw` file that is not readable as a project anymore, for example because of the conflict markers of Git. A `.json` file that is not a project is still never replaced. `save_project_as` does not check a hash.
- The HTTP server only opens and saves projects inside its workspace, so that conflicts outside of it can only occur in the desktop application.
- **Counters (`#73`):** `Errors`, `Fails` and `Failures`, and `Error`, `Fail` or `Failure` with `count` or `cnt`, in any case and with spaces, `_` or nothing in between, followed by `:` or `=` and a whole number above 0. `Errors: 3 expected` and `Errors: 3 (expected 3)` do not count. Neither does `error = 1`, which can be a signal.
- **UVM (`#73`):** `UVM_ERROR` in the forms of 6.2 only. A line that starts with `UVM_FATAL` counts in any form that does not say 0.
- **Report of a run (`#75`):** checked with two ORFS runs of a counter, at 10 ns and 2 ns, started from the UI against the real server. Run #1 shows its own report with `?run_id=`, and the latest run shows the current one.

---

## 6. Addendum: External `.ohw` Optimistic Concurrency (`#66`) & Counter/UVM Sim Failure Detection (`#73`)

### 6.1 Shared Contract Extensions (Locked on `origin/main`)
1. `OpenedProject` (`crates/openhighway-core/src/workspace.rs` & `protocol.ts`):
   - `file_hash: Option<String>` — lowercase hex SHA-256 of the `.ohw` file bytes on disk when opened or created (`open_project`, `create_project`, `create_from_template`).
2. `SaveProjectResponse` (`crates/openhighway-core/src/workspace.rs` & `protocol.ts`):
   - `file_hash: Option<String>` — lowercase hex SHA-256 of the `.ohw` file bytes written by `save_project` / `save_project_as`, so consecutive saves never self-conflict.
3. Optional optimistic concurrency parameter on `save_project`:
   - HTTP `POST /api/project/save`: optional `expected_file_hash?: string | null` alongside `path` and `project`.
   - Tauri `invoke("save_project", { path, project, expectedFileHash? })` (also accepting `expected_file_hash` if deserialized via alias/request).
   - Behavior:
     - When `expected_file_hash` is `Some(expected)`, the backend reads the current `.ohw` file bytes on disk (whether inside OR outside the workspace!) and computes its lowercase hex SHA-256 before writing. If the file exists and its SHA-256 differs from `expected` (or if the file was deleted externally when a hash was expected), abort without writing and return `CoreError::Conflict("PROJECT_CONFLICT: project file changed on disk since it was loaded")`.
     - HTTP returns `409 Conflict` with `"PROJECT_CONFLICT: ..."` in the error payload; Tauri returns `Err("conflict: PROJECT_CONFLICT: ...")` so BOTH transports identify the conflict identically via the `PROJECT_CONFLICT:` token.
     - When `expected_file_hash` is `None` / omitted, write unconditionally (this is how the UI's **Overwrite disk** action forces a save).

### 6.2 Backend Addendum (`feat/v085-addendum-backend` — Claude)
- **`#66` — Content-Hash `.ohw` Optimistic Concurrency:**
  - Populate `OpenedProject.file_hash` on `open_project`, `create_project`, and `create_from_template`, and `SaveProjectResponse.file_hash` on `save_project` and `save_project_as`.
  - Enforce `expected_file_hash` check in `ProjectStore::save` (works for both in-workspace and outside-workspace `AnyLocation` `.ohw` files!) returning `CoreError::Conflict("PROJECT_CONFLICT: ...")` on mismatch.
  - Add unit + server + Tauri tests covering: matching hash succeeds & returns new hash for consecutive saves; external modification causes conflict without clobbering disk; omitting `expected_file_hash` overwrites unconditionally; outside-workspace `.ohw` conflict works in `AnyLocation` mode.
- **`#73` — Safe Start-of-Line Counter & UVM Failure Detection (`testbench_output.rs`):**
  - Extend `testbench_output.rs` to detect non-zero (`> 0`) counter lines ONLY when anchored at the **start of a line** (ignoring leading whitespace), such as `Errors: 3`, `Error count: 2`, `FAIL_COUNT = 3` (case-insensitive), AND UVM failure lines (`UVM_ERROR : <N>0`, `UVM_FATAL : <N>0`, or line-start `UVM_ERROR @` / `UVM_ERROR <file>(<line>)` / `UVM_FATAL`).
  - Explicitly add regression tests asserting that `Errors: 0`, `FAIL_COUNT = 0`, `UVM_ERROR :    0`, `Expected errors: 3`, `Injected errors: 3`, and `Bit errors: 3` ALL pass with zero false positives.
- **`#75` — Live Verification:**
  - Verify against the merged UI + real server that running twice and selecting Run #1 displays Run #1's archived `DesignReport` via `?run_id=`.

### 6.3 Frontend Addendum (`feat/v085-addendum-ui` — UI Only)
- **`#66` — Wire `file_hash` & `PROJECT_CONFLICT:` Across HTTP, Tauri & Mock (`client.ts`, `App.tsx`, `panelSync.ts`, `ProjectConflict.tsx`):**
  - Store the active project's `file_hash` from `OpenedProject` / `SaveProjectResponse` (and sync it via `BroadcastChannel` `{ type: "project_saved", projectPath, project, fileHash }`).
  - Pass `expected_file_hash` (`expectedFileHash` on Tauri, `expected_file_hash` on HTTP) on normal `saveProject` calls (including auto-saves of `.ohw`); omit it ONLY when the user explicitly chooses **Overwrite disk** in `ProjectConflict`.
  - Detect `PROJECT_CONFLICT:` errors from BOTH HTTP (`409`) and Tauri so external `.ohw` edits outside the workspace trigger the exact same **Overwrite disk / Reload from disk / Cancel** modal!


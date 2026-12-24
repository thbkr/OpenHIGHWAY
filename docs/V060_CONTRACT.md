# OpenHIGHWAY v0.6.0 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, formal LEC flow, multi-TB Verilator regression & coverage rules, multi-corner STA / IR Drop parsing, tapeout ZIP handoff archive structure, and UI behaviors for **v0.6.0 (Advanced Digital Signoff)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v060.rs` (plus additive `#[serde(default)]` fields `DesignReport.{sta_corners, ir_drop}`, `TimingPath.corner` in `v032.rs`, and `AppEvent::RegressionUpdated` in `protocol.rs`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

> **Design Principle:** Zero starter templates or fake sample data in live (`http` / `tauri`) modes. All multi-word Tauri command arguments MUST use `#[tauri::command(rename_all = "snake_case")]` so JS/TS `invoke` envelopes match this contract verbatim.

---

## 1. Formal Logic Equivalence Checking — LEC (`eqy` / Yosys `equiv_*`)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Run Formal LEC (RTL vs Gate Netlist) | `POST /api/digital/lec` (`LecRequest`) | `run_formal_lec { req }` | `LecResult` |
| Cancel active Formal LEC | `POST /api/digital/lec/cancel` (`{ project_id }`) | `cancel_formal_lec { project_id }` (`rename_all = "snake_case"`) | `CancelLvsResponse` |

### 1.1 Backend Semantics (`openhighway-executor`, `apps/server`, `apps/desktop/src-tauri`)
- At most one active LEC job per `project_id` (`409 Conflict` on overlap); cancellation kills active `eqy`/`yosys` child processes or containers cleanly (and blocks `clean_project_work` with `409` while running).
- Streams live milestone/tool output via `AppEvent::LogBatch { run_id: format!("lec-{project_id}"), node_id: Some("lec"), ... }` to all subscribed windows.
- **Netlist Resolution:**
  - When `req.netlist_path` is provided, validate it is workspace-jailed.
  - Otherwise auto-resolve from the project's work directory according to `req.target_stage`:
    - `PostSynth`: ORFS `1_synth.v` / `1_2_yosys.v` or LibreLane synthesis `.nl.v`
    - `PostPnr`: ORFS `6_final.v` or LibreLane final post-PnR `.nl.v`
  - Fail cleanly (`400`) if the target gate netlist does not exist yet (telling the user to run Synthesis or Finish/Signoff first).
- **Engine Tiering (100% Real-Tool Support Across ORFS & LibreLane):**
  1. Prefer `eqy` if available in the active target (`Local` / `Docker` / `SshRemote`) — returning `engine: "eqy"`.
  2. Otherwise run Yosys native SAT equivalence (`read_verilog`/`read_slang` golden RTL + `read_verilog` gate netlist + PDK stdcell functional Verilog models + macro blackbox stubs if present → `prep -top <top>` → `equiv_make gold gate equiv` → `equiv_simple` → `equiv_induct` → `equiv_status -assert`) — returning `engine: "yosys_equiv"`.
- **Report & Parsing:**
  - Persist full raw log/report to `.openhighway-work/<project_id>/lec/lec_<post_synth|post_pnr>.rpt` (and return its workspace-relative `report_path`).
  - Populate `checked_points`, `unproven_points`, `mismatches` (signal + reason for any unproven/failing cell or output), `passed` (`unproven_points == 0 && checked_points > 0` and tool exit 0), `duration_ms`, and concise `detail`.

---

## 2. Multi-TB RTL Regression Runner & Verilator Code Coverage

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Start Multi-TB RTL Regression | `POST /api/rtl/regression/start` (`RegressionRequest`) | `start_rtl_regression { req }` | `RegressionRecord` |
| Cancel active Regression | `POST /api/rtl/regression/:reg_id/cancel` | `cancel_rtl_regression { reg_id }` (`rename_all = "snake_case"`) | `RegressionRecord` |
| List persisted Regressions | `GET /api/rtl/regression?project_id=...` | `list_rtl_regressions { project_id }` (`rename_all = "snake_case"`) | `RegressionRecord[]` |

### 2.1 Streaming Event & Lifecycle
- `AppEvent::RegressionUpdated { run: RegressionRecord }` (`event: "regression_updated"`), broadcast to all WebSocket clients and Tauri windows (single listener on UI).
- At most one active regression per `project_id` (`409 Conflict` on overlap); `clean_project_work` returns `409` while active.
- Persisted to `.openhighway-work/<project_id>/regressions.json` (retaining last 20 regressions, preserved on clean-keep-history).

### 2.2 Backend Semantics (`openhighway-executor`, `openhighway-workspace`)
- **Testbench Resolution:**
  - If `req.tests` is non-empty, run those items in order.
  - If `req.tests` is empty, expand from `project.sim_profiles` (if non-empty), else from detected testbench files in `project.sim_files` (error `400` if none exist).
- **Parallel Execution & Cancellation:**
  - Executes testbenches in parallel waves bounded by `req.max_parallel.unwrap_or(2).clamp(1, 16)`, streaming incremental `RegressionUpdated` snapshots as each TB starts/finishes.
  - Cancellation stops active simulator processes/containers cleanly, marks unfinished tests `"cancelled"`, and emits a final `RegressionUpdated` (`completed: true, cancelled: true`).
- **Verilator Code Coverage (`collect_coverage: true`):**
  - Invokes Verilator with `--coverage-line --coverage-toggle` writing per-TB coverage data files (`coverage_<index>.dat`) under `.openhighway-work/<project_id>/regressions/<reg_id>/`.
  - After all passing Verilator TBs finish, merges all `.dat` files via `verilator_coverage --write merged.dat` (or parses single `.dat`), maps hit counts back to workspace-relative RTL files in `project.source_files` (excluding testbenches/sim helpers), and computes `CoverageSummary`:
    - Per-file `lines_hit`, `lines_total`, `line_pct`, `toggles_hit`, `toggles_total`, `toggle_pct`, and sorted 1-based `uncovered_lines: Vec<u32>`.
    - Project totals `total_lines_hit`, `total_lines`, `line_coverage_pct`, `total_toggles_hit`, `total_toggles`, `toggle_coverage_pct`.
    - If any test ran on Icarus Verilog (no Verilator coverage), include a clear `coverage.warning`.

---

## 3. Multi-Corner STA Matrix & IR Drop (PSM) Signoff Report (`DesignReport`)

Extends existing `GET /api/reports/:project_id` / `get_design_report { project_id }` with zero new endpoints!

### 3.1 Backend Semantics (`crates/openhighway-reports`)
- **`DesignReport.sta_corners: Vec<StaCornerSummary>`:**
  - **LibreLane:** Iterate every corner directory under the latest `openroad-sta*` step (e.g. `nom_tt_025C_1v80`, `max_ss_100C_1v60`, `min_ff_n40C_1v95`, ...), extracting per-corner `setup_wns_ns`, `setup_tns_ns`, `hold_wns_ns`, `hold_tns_ns`, `max_slew_violations`, `max_cap_violations`, `total_power_mw`, and `passed` (`setup_wns >= 0 && hold_wns >= 0` and zero slew/cap violations when reported). Also tag each parsed `TimingPath.corner` with the corner directory name!
  - **ORFS:** Populate a corner entry (e.g. `"typical"` or platform corner name from `metadata.json` / `6_finish.rpt`) with setup/hold WNS/TNS, slew/cap violations (when present), and total power so ORFS projects also render cleanly in the STA table.
- **`DesignReport.ir_drop: Vec<IrDropNetSummary>`:**
  - **LibreLane:** Parse `OpenROAD.IRDropReport` outputs (`metrics.json` keys `design_powergrid__voltage__worst__net:*`, `design_powergrid__drop__worst__net:*`, `design_powergrid__drop__average__net:*` and/or `irdrop.rpt` text) per power/ground net (`VPWR`/`VGND`/`VDD`/`VSS`) and corner.
  - **ORFS:** Parse `analyze_power_grid` lines in `6_finish.rpt` and/or `metadata.json` (`finish__power__worst_ir_drop`, `VDD`/`VSS` worst & average voltage drops).
  - Compute `drop_pct = (worst_drop_mv / (supply_v * 1000.0)) * 100.0` when `supply_v > 0`, and `passed = drop_pct.map_or(true, |pct| pct <= 5.0)`.

---

## 4. One-Click Foundry Tapeout Package (`.zip`)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Export signed-off tapeout `.zip` archive | `POST /api/digital/tapeout-export` (`TapeoutExportRequest`) | `export_tapeout_package { req }` | `TapeoutExportResponse` |

### 4.1 Backend Semantics (`openhighway-executor`, `openhighway-workspace`, `apps/server`, `apps/desktop/src-tauri`)
- Uses pure-Rust `zip` (`deflate`, zero external `zip` CLI dependency — works identically on Windows/macOS/Linux!).
- Resolves `output_path` (workspace-jailed, must end with `.zip`; default `outputs/<top_module>_tapeout_<YYYYMMDD_HHMMSS>.zip`, creating parent directory if needed).
- **Collected Deliverables (inside archive):**
  - `gds/<top>.gds` (final GDSII — required; if missing, still exports archive OR fails cleanly? Fail with `400` if no final GDSII exists so we never hand out an empty tapeout archive! Document clearly.)
  - `lef/` (macro LEFs / final LEF if present)
  - `netlists/` (when `include_netlists: true`: final gate `.v`, `.nl.v`, `.spice`, `.sdf`, `.spef` when present)
  - `reports/` (when `include_reports: true`: DRC, LVS, Antenna, STA, IR Drop, LEC reports + `design_report.json` + latest `run_metrics.json`)
  - `sources/` (when `include_sources: true`: frozen copy of `project.source_files`, `.ohw`, custom `.sdc`, generated `config.mk`/`config.json`)
  - `tapeout_manifest.json` (project metadata, PDK, backend, tool versions if known, full `checklist`, and `files` list with SHA-256!)
  - `SHA256SUMS.txt` (standard `<sha256>  <archive_path>` for every file inside the archive!)
- **Signoff Checklist (`TapeoutChecklistItem`):**
  - Evaluates available evidence into explicit `"pass" | "warn" | "fail" | "missing"` items:
    1. `Final GDSII` (`pass` / `fail`)
    2. `DRC Clean` (`pass` when 0, `fail` when > 0, `missing` if not run)
    3. `LVS Clean` (`pass` when 0/passed, `fail` when > 0, `missing` if not run)
    4. `Antenna Clean` (`pass` when 0, `fail` when > 0, `missing` if not run)
    5. `Timing Signoff (STA)` (`pass` when all corners setup/hold >= 0, `fail` when negative slack, `missing` if unavailable)
    6. `IR Drop (PSM <= 5%)` (`pass` when all nets <= 5%, `warn`/`fail` when > 5%, `missing` if unavailable)
    7. `Formal LEC` (`pass` if latest LEC passed, `fail` if failed, `missing` if not run)
  - `ready_for_tapeout` is `true` iff Final GDSII is `pass` and NO checklist item has status `"fail"`.

---

## 5. Frontend UI Contract (`GPT` — `apps/desktop/ui/**` ONLY)

1. **Transport Client (`client.ts` + HTTP / Tauri IPC / Mock):**
   - `runFormalLec(req)` (`POST /api/digital/lec` / `run_formal_lec { req }`)
   - `cancelFormalLec(projectId)` (`POST /api/digital/lec/cancel` `{ project_id }` / `cancel_formal_lec { project_id: projectId }`)
   - `startRtlRegression(req)` (`POST /api/rtl/regression/start` / `start_rtl_regression { req }`)
   - `cancelRtlRegression(regId)` (`POST /api/rtl/regression/${encodeURIComponent(regId)}/cancel` / `cancel_rtl_regression { reg_id: regId }`)
   - `listRtlRegressions(projectId)` (`GET /api/rtl/regression?project_id=...` / `list_rtl_regressions { project_id: projectId }`)
   - `exportTapeoutPackage(req)` (`POST /api/digital/tapeout-export` / `export_tapeout_package { req }`)
   - Handle `AppEvent` `regression_updated` on the existing single event listener (no duplicate listeners in Tauri).
   - Provide realistic Mock implementations for all 6 APIs + extended `DesignReport` (`sta_corners`, `ir_drop`).
2. **Digital Signoff Hub (`Dashboard` + `Design Report` for digital & mixed-signal projects):**
   - **Formal LEC Card (alongside LVS):** Target stage selector (`Post-Synthesis` | `Post-PnR`), `Run LEC` / `Cancel`, live progress indicator (from `lec-<project_id>` logs), pass/fail badge, engine (`eqy` / `yosys_equiv`), checked/unproven counts, mismatch table, and `Open LEC Report`.
   - **Multi-Corner STA Matrix & IR Drop (PSM) Section (inside `Design Report`):**
     - **Multi-Corner STA Table:** Corner, Status badge, Setup WNS/TNS, Hold WNS/TNS, Max Slew/Cap violations, Power (mW) + corner column on Critical Paths table!
     - **IR Drop (PSM) Table:** Supply Net, Corner, Nominal VDD, Worst Drop (mV), Avg Drop (mV), Drop %, Status badge (`<= 5%` green / `> 5%` red).
   - **One-Click Tapeout Package Modal/Drawer (`Export Tapeout ZIP` button on `Dashboard`):**
     - Checkboxes (`Include Netlists & Parasitics`, `Include Signoff Reports`, `Include Frozen Sources`), optional output path, **`Export Tapeout ZIP`** button.
     - Displays `Ready for Tapeout` / `Signoff Issues Found` banner, full 7-item Signoff Checklist (`pass`/`warn`/`fail`/`missing` badges), archived file manifest with SHA-256 preview, and 1-click **`Reveal ZIP in File Manager`** (`revealInFileManager(res.zip_path)`).
3. **Multi-TB Regression & Code Coverage Panel (inside `Waveforms` / RTL Verification area alongside `SimulationRunner`):**
   - Mode toggle or expandable **Regression & Coverage** suite: select multiple testbenches (from `sim_profiles` / `sim_files`), toggle **`Collect Coverage (Verilator)`**, set `Parallel Jobs`, click **`Run Regression`** / **`Cancel`**, view live progress (`completed_tests / total_tests`), per-TB Pass/Fail table with duration + 1-click **`Open Waveform`** on any completed TB, and historical regression selector.
   - **Code Coverage View:** Overall Line % & Toggle % progress bars + per-file coverage table (`File`, `Line %`, `Toggle %`, `Uncovered Lines`) where clicking an uncovered line pill jumps straight to that file & line in `Sources` CodeMirror!
4. **Ownership & Invariants:**
   - **Claude (`feat/v060-digital-signoff-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/cli`, `apps/desktop/src-tauri`) and `docs/V060_CONTRACT.md` §6 Backend Implementation Notes if needed. Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v060.rs`.
   - **GPT (`feat/v060-digital-signoff-ui`):** `apps/desktop/ui/**` only. Never touches Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, `Layout.tsx` core rendering, or `WaveViewer.tsx` core rendering.
   - **Language Policy:** Write ALL commits, PR text, docs, and code comments strictly in **English**.

# OpenHIGHWAY v0.9.2 Contract — Dynamic Power/IR Drop, Native OASIS & Pre-v1.0.0 QA Polish

> **Status:** Contract locked on `main` (Final Feature Freeze before 3-machine hardware testing & `v1.0.0` GA).
> **Scope:**
> 1. **VCD/SAIF Dynamic Power & Activity-Weighted Dynamic IR Drop** (OpenSTA `read_vcd` / `read_saif` + OpenROAD PDNSim + `HeatmapKind::DynamicIrDrop`).
> 2. **Native OASIS (`.oas`, SEMI P39) Layout Support & Non-Flattened Hierarchy Metadata** (`openhighway-viz-core` + viewer/checkpoint/KLayout/tapeout integration).
> 3. **Post-v0.9.1 Live QA Polish (`#148`–`#152`)** — LEC `Outdated` badge, ECO/finish-LEC diagnostics, blocking Save/Run on invalid extra variables, corrupted `.ohw` alert banner, and `nangate45` macro-room calibration.

---

## §0. Shared Wire Contract (Locked — Do Not Modify Without Architect Approval)

Shared Rust types live in:
- `crates/openhighway-core/src/v092.rs` (re-exported from `openhighway-core`)
- `crates/openhighway-core/src/v060.rs` (`LecResult.sources_fingerprint`)
- `crates/openhighway-core/src/v070.rs` (`HeatmapKind::DynamicIrDrop`)
- `crates/openhighway-workspace/src/fingerprint.rs` (`FingerprintResponse.lec_post_synth_fingerprint`, `FingerprintResponse.lec_post_pnr_fingerprint`)
- `crates/openhighway-viz-core/src/document.rs` (`LayoutInfo.format`, `LayoutInfo.cell_count`, `LayoutInfo.instance_count`)

Mirrored 1:1 in `apps/desktop/ui/src/contracts/protocol.ts`.

### §0.1 New & Extended Types

| Type | Location | Fields / Variants |
|---|---|---|
| `ActivityFormat` | `v092.rs` / `protocol.ts` | `"vcd" \| "saif"` |
| `DynamicPowerRequest` | `v092.rs` / `protocol.ts` | `project`, `activity_path`, `format?`, `scope?`, `time_window_ns?: [number, number]`, `run_dynamic_ir_drop: boolean`, `supply_net?` |
| `DynamicPowerResult` | `v092.rs` / `protocol.ts` | `project_id`, `engine`, `activity_path`, `format`, `scope?`, `stage?`, `dynamic_power: PowerBreakdown`, `static_power?: PowerBreakdown`, `toggle_coverage_pct?`, `annotated_nets?`, `total_nets?`, `dynamic_ir_drop?: IrDropNetSummary[]`, `heatmap?: LayoutHeatmap`, `report_path?`, `sources_fingerprint?`, `warnings?`, `duration_ms` |
| `DynamicPowerCancelResponse` | `v092.rs` / `protocol.ts` | `{ cancelled: boolean }` |
| `HeatmapKind` | `v070.rs` / `protocol.ts` | `"ir_drop" \| "dynamic_ir_drop" \| "congestion" \| "density"` |
| `LecResult` | `v060.rs` / `protocol.ts` | Added `sources_fingerprint?: string \| null` (`#[serde(default, skip_serializing_if = "Option::is_none")]`) |
| `FingerprintResponse` | `fingerprint.rs` / `protocol.ts` | Added `lec_post_synth_fingerprint?: string \| null`, `lec_post_pnr_fingerprint?: string \| null` |
| `LayoutInfo` | `document.rs` / `protocol.ts` | Added `format?: string \| null` (`"gds" \| "oasis" \| "def"`), `cell_count?: number \| null`, `instance_count?: number \| null` |

### §0.2 HTTP Routes & Tauri Commands

| Operation | HTTP Endpoint (`apps/server`) | Tauri Command (`apps/desktop/src-tauri`) | Request / Response |
|---|---|---|---|
| Run dynamic power / IR drop | `POST /api/digital/dynamic-power` | `run_dynamic_power(req: DynamicPowerRequest)` | `DynamicPowerRequest` → `DynamicPowerResult` |
| Load persisted dynamic power | `GET /api/digital/dynamic-power/{project_id}` | `get_dynamic_power(project_id: String)` | `Option<DynamicPowerResult>` (HTTP returns `200 null` when none persisted) |
| Cancel running dynamic power | `POST /api/digital/dynamic-power/cancel` | `cancel_dynamic_power()` | `DynamicPowerCancelResponse` |

Persistence path: `.openhighway-work/<project_slug>/power/dynamic_power.json` (and raw text report at `.openhighway-work/<project_slug>/power/dynamic_power.rpt`).

---

## §1. Backend Scope (`feat/v092-power-oasis-backend`)

Allowed paths: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, optional Backend Notes section in `docs/V092_CONTRACT.md`.
Protected paths (do NOT touch): `crates/openhighway-core/**`, `apps/desktop/ui/**`.

### §1.1 VCD/SAIF Dynamic Power & Dynamic IR Drop (`openhighway-executor`, `openhighway-reports`, `apps/server`, `src-tauri`)
1. **Activity file validation & scope resolution:**
   - Reject missing or outside-workspace `activity_path` cleanly (`CoreError::NotFound` / `CoreError::Config`).
   - Infer `ActivityFormat` from extension (`.vcd` → `Vcd`, `.saif` → `Saif`) when `req.format` is `None`.
   - When `req.scope` is omitted, inspect the `.vcd` header (`$scope module <name> $end` tree) or `.saif` `(INSTANCE <name> ...)` tree to auto-detect the DUT hierarchy path matching `project.top_module` (e.g. `tb/u_dut`, preferring an exact module/instance match over root testbench). Record the resolved scope in `DynamicPowerResult.scope`.
2. **Checkpoint discovery (ORFS & LibreLane):**
   - Locate the latest routed/finished design artifacts (`.odb` / routed `.v` + `.sdc` + `.spef` + PDK Liberty `.lib`, falling back to post-synth `.v` + `.sdc` + `.lib` with a clear warning if PnR has not run yet).
   - Run OpenSTA / OpenROAD (`openroad -no_init -exit` or `sta -exit`) through the existing execution runner (Local / Docker warm container pool / SSH), supporting cancellation (`cancel_dynamic_power`, clean process-group/container termination matching LEC/run cancel semantics).
3. **OpenSTA Dynamic Power execution:**
   - Read Liberty, netlist/ODB, SDC, and parasitics (SPEF when present).
   - Capture vectorless baseline `report_power` → `static_power`.
   - Load switching activity:
     - For VCD: `read_vcd -scope <scope> <activity_path>` (and apply `-min_time` / `-max_time` if `time_window_ns` is specified and supported by the installed OpenSTA build; otherwise warn cleanly without failing).
     - For SAIF: `read_saif -scope <scope> <activity_path>` (with safe fallback warning if the installed OpenSTA build does not support `read_saif` or specific flags).
   - Run `report_power` → parse `PowerBreakdown` into `dynamic_power`.
   - Parse annotated vs total net/pin counts from OpenSTA output (or `report_power -instances` / VCD header signal overlap) to compute `toggle_coverage_pct`, `annotated_nets`, `total_nets`. If `toggle_coverage_pct` is `0.0` (e.g. scope mismatch), add an actionable warning suggesting the detected VCD scopes.
4. **Optional Activity-Weighted Dynamic IR Drop (`req.run_dynamic_ir_drop == true`):**
   - When a routed `.odb` and PDK power-grid config are available, run OpenROAD PDNSim (`analyze_power_grid -net <supply_net> -voltage_file <out.volt>` after activity annotation) using the activity-annotated power state.
   - Parse `IrDropNetSummary` entries into `dynamic_ir_drop` and construct a `LayoutHeatmap` with `kind: HeatmapKind::DynamicIrDrop`, `label: format!("Dynamic IR Drop ({net})")`, `unit: "mV"`.
   - If the design only has a post-synth netlist (no routed `.odb`) or PDNSim is unsupported/fails for a PDK, do **not** fail the whole dynamic-power request: return the OpenSTA `dynamic_power` result and include a clear warning explaining why Dynamic IR Drop was skipped.
5. **Persistence & Signoff Overlays Integration:**
   - Persist `DynamicPowerResult` to `.openhighway-work/<project_slug>/power/dynamic_power.json` and raw log/report to `power/dynamic_power.rpt`.
   - Stamp `sources_fingerprint` with `openhighway_workspace::sources_fingerprint(workspace_root, &req.project)`.
   - Serve persisted results via `GET /api/digital/dynamic-power/{project_id}` and Tauri `get_dynamic_power`.
   - In `openhighway-reports` (`GET /api/projects/{project_id}/overlays`), if `.openhighway-work/<project_slug>/power/dynamic_power.json` exists and contains `heatmap: Some(h)` (and matches the project's active design/PDK), append `h` (`HeatmapKind::DynamicIrDrop`) to `LayoutSignoffOverlays.heatmaps` so the Layout Viewer's Heatmap selector can display it immediately!

### §1.2 Native OASIS (`.oas`, SEMI P39) Layout Parser & Hierarchy Stats (`openhighway-viz-core`, `openhighway-workspace`, `openhighway-executor`)
1. **Native Rust OASIS parser (`crates/openhighway-viz-core/src/oasis.rs`):**
   - Implement a pure-Rust SEMI P39 OASIS binary parser outputting the exact same `crate::gds::Library` (`RawCell`, `RawRef`, `ArraySpec`, `DbuRect`, `um_per_dbu`) so OASIS files automatically benefit from the existing non-flattened `Hierarchy` + per-cell `PackedTree` + `rayon` parallel indexing + `wgpu` rendering!
   - Support:
     - Magic header `%SEMI-OASIS\r\n` + `START` (record 1) + `END` (record 2) + database unit scaling (`unit` real value → `um_per_dbu`).
     - Unsigned & signed LEB128 integers, OASIS real encodings (types 0–7), ASCII/name strings, name tables (`CELLNAME` 3/4, `TEXTSTRING` 5/6, `PROPNAME` 7/8, `PROPSTRING` 9/10, `LAYERNAME` 11/12, `XNAME` 30/31 — both explicit and implicit numbering, plus `START` offset table when tables appear at end of file).
     - `CBLOCK` (record 34) RFC-1951 raw DEFLATE decompression (use existing `flate2` crate if already in workspace dependencies, or add minimal `flate2` dep).
     - `CELL` (records 13/14), `XYABSOLUTE` (15), `XYRELATIVE` (16), modal state machine (`last_layer`, `last_datatype`, `last_x`, `last_y`, `last_geometry_w`, `last_geometry_h`, `last_placement_x/y`, `last_placement_cell`, `last_repetition`, `last_polygon_point_list`, `last_path_halfwidth`, `last_path_extensions`, etc.).
     - Geometry records: `RECTANGLE` (20), `POLYGON` (21), `PATH` (22), `TRAPEZOID` (23/24/25), `CTRAPEZOID` (26), `CIRCLE` (27 — bounding box approximation).
     - Hierarchical cell instancing: `PLACEMENT` (17 & 18 with magnification, angle, flip-x) and OASIS `Repetition` types (1–11: regular 2D grids → `ArraySpec`, irregular/delta repetitions → expanded `RawRef`s / `DbuRect`s).
     - `PROPERTY` (28/29), `XELEMENT` (32), `XGEOMETRY` (33), `TEXT` (19) gracefully skipped without failing parse.
2. **LayoutDocument, LayoutStore & LayoutInfo hierarchy metadata:**
   - Accept `.oas` and `.oasis` (case-insensitive) alongside `.gds`, `.gdsii`, and `.def` in `LayoutDocument::open`, `LayoutDocument::from_oas`, and `LayoutStore::open` (also update error message to mention `.gds`, `.oas`, or `.def`).
   - Populate `LayoutInfo` fields on every opened document:
     - `format`: `Some("gds" | "oasis" | "def")`
     - `cell_count`: `Some(self.hierarchy.cell_count())` (unique `Cell` definitions in `Hierarchy`)
     - `instance_count`: `Some(self.hierarchy.instance_count())` (sum of placement refs across all cells, counting `ArraySpec` rows × cols)
   - Keep `synthetic_demo()` populating `format: Some("gds")`, `cell_count`, `instance_count` cleanly.
3. **Ecosystem `.oas` support:**
   - Allow `.oas` / `.oasis` in `open_external_viewer` (KLayout opens `.oas` natively), `stage_checkpoints` / artifact discovery when an ORFS/LibreLane/custom flow emits `.oas`, and `tapeout` physical layout detection (fallback to `.oas` when `.gds` is absent, or include alongside if configured).
   - Add unit tests in `openhighway-viz-core` that construct valid binary OASIS payloads (including `CBLOCK` compressed cells, `RECTANGLE`, `POLYGON`, `PATH`, `TRAPEZOID`, `PLACEMENT` with flip/rotation, 2D grid `Repetition`, and end-of-file name tables), parse them into `LayoutDocument`, verify `bounds_um`, `format == Some("oasis")`, `cell_count`, `instance_count`, and render a viewport scene without flattening.

### §1.3 Post-v0.9.1 Live QA Fixes (`#148`, `#149`, `#152`)
1. **`#148` — Stage-scoped LEC Fingerprints:**
   - Implement `lec_fingerprint(workspace_root, project, stage)` in `crates/openhighway-workspace/src/fingerprint.rs` (hashing RTL sources + included headers + Yosys RTL read options + macro `.bb.v` stubs + the resolved `post_synth` or `post_pnr` gate netlist bytes on disk for the active backend/PDK/top_module; return `None` if no target netlist exists for that stage yet, or compute a deterministic hash including `"netlist": None` when RTL exists — prefer returning `Some(sha256)` whenever the project is digital/mixed-signal so editing RTL or running an ECO that modifies `6_final.v` ALWAYS changes `lec_post_pnr_fingerprint`!).
   - Populate `FingerprintResponse.lec_post_synth_fingerprint` and `FingerprintResponse.lec_post_pnr_fingerprint` in `fingerprint_now()`.
   - Stamp `LecResult.sources_fingerprint` when LEC completes (both in the returned `LecResult` and inside `.openhighway-work/<slug>/lec/lec_<stage>.json`).
2. **`#149` — ECO Tcl & ORFS `make finish` Built-In LEC Diagnostics:**
   - Add dedicated high-priority diagnostic rules in `crates/openhighway-diagnostics/`:
     - **ORFS built-in finish LEC failure:** match ORFS `make finish` / `yosys` / `eqy` equivalence failure patterns (e.g. `Equivalence check failed`, `ERROR: Equivalence successfully proven: 0`, `lec` / `finish` make failure after ECO) → clear title (`"ECO broke logical equivalence"` / `"Finish equivalence check failed"`), explanation that the ECO script altered logic behavior, and `QuickFixAction::OpenPanel { panel: "config" }` or opening the ECO / diagnostics view.
     - **ECO Tcl syntax / unknown cell / unknown master / invalid command errors:** match OpenROAD Tcl errors during ECO execution (e.g. `Error: ... not found`, `can't find master`, `unknown command`, `Error: eco.tcl`, `invalid command name`) → clear title (`"ECO Tcl script error"`), extract the failing command/master/cell name and line if present, and suggest fixing the ECO Tcl snippet.
   - Ensure these rules win over generic `make finish failed` / `No diagnostic rule matched` fallbacks.
3. **`#152` — `nangate45` Macro-Room Preflight Calibration:**
   - Audit `crates/openhighway-rtl/src/macro_room.rs` (`needs("nangate45", ...)` and `is_too_small()`). Measure against actual ORFS `nangate45` macro floorplan failures (where a macro fails in seconds without a preflight warning while `sky130hd` warns beforehand), calibrate `nangate45` `channel_um` / `core_um` / minimum die heuristic accordingly, and add regression unit tests verifying `nangate45` warns before run with the `"Set die area"` Quick Fix.

---

## §2. Frontend Scope (`feat/v092-power-oasis-ui`)

Allowed paths: `apps/desktop/ui/**` ONLY.
Protected paths (do NOT touch): `apps/desktop/ui/src/contracts/protocol.ts`, `apps/desktop/ui/src/WaveViewer.tsx`, core `Frame` / `Viewer` canvas/camera/pan-zoom/reprojection/LOD/Ruler rendering in `apps/desktop/ui/src/Layout.tsx`, and any Rust/non-UI files.

### §2.1 VCD/SAIF Dynamic Power & Dynamic IR Drop UI
1. **Transport layer (`apps/desktop/ui/src/transport/`):**
   - Add `runDynamicPower(req: DynamicPowerRequest): Promise<DynamicPowerResult>`, `getDynamicPower(projectId: string): Promise<DynamicPowerResult | null>`, `cancelDynamicPower(): Promise<DynamicPowerCancelResponse>` to `OpenHighwayClient`, `TauriClient`, `HttpClient`, and `MockClient`.
   - In `MockClient`, return a realistic `DynamicPowerResult` (including `dynamic_power`, `static_power`, `toggle_coverage_pct`, `dynamic_ir_drop`, `heatmap` with `kind: "dynamic_ir_drop"`, `sources_fingerprint`), persist it in mock state for `getDynamicPower`, and surface its `dynamic_ir_drop` heatmap in `getLayoutOverlays` once run.
2. **Digital Signoff Panel (`apps/desktop/ui/src/DigitalSignoff.tsx` + dedicated modular helper/component so bundle stays cleanly code-split with 0 Vite chunk warnings):**
   - Add a **Dynamic Power & IR Drop (VCD/SAIF)** section inside Digital Signoff (available for Digital and Mixed-Signal projects):
     - Activity file selector (auto-lists `.vcd` and `.saif` files in the workspace / latest simulation waveforms, plus manual workspace-relative input).
     - Optional `Scope` input (placeholder e.g. `Auto-detect (e.g. tb/u_dut)`), optional `Time Window (ns)` (`start` / `end`), checkbox `"Run Dynamic IR Drop (PDNSim)"`, optional `Supply Net` input (placeholder `Auto (VDD/VPWR)`).
     - `Run Dynamic Power` and `Cancel` buttons (disabled cleanly when no activity path is entered).
     - Auto-load persisted result on project open via `getDynamicPower(project.project_id)`.
     - Results view:
       - Side-by-side **Dynamic vs Static (Vectorless) Power** table (`Internal`, `Switching`, `Leakage`, `Total` in mW, with delta percentage).
       - **Toggle Coverage** KPI (`toggle_coverage_pct%`, `annotated_nets / total_nets`), plus `engine`, `scope`, `stage`, and any `warnings`.
       - **Dynamic IR Drop** table (net, supply V, worst mV, avg mV, drop %, Pass/Fail badge) + **`"View Dynamic IR Heatmap"`** button that opens the Layout tab and pre-selects the `dynamic_ir_drop` heatmap!
       - **`Outdated`** amber badge when `result.sources_fingerprint` differs from current `fingerprints.sources_fingerprint`.
       - Button to open `result.report_path` in Sources editor when present.

### §2.2 Native OASIS (`.oas`) & Layout Hierarchy Metadata UI
1. **Accept `.oas` / `.oasis` everywhere layouts are picked or displayed:**
   - Update layout extension checks in `apps/desktop/ui/src/Layout.tsx` (`/\.(def|gds|gdsii|oas|oasis|mag)$/i`), `apps/desktop/ui/src/floorplan.ts`, `apps/desktop/ui/src/FloorplanEditor.tsx`, and any file filter helpers so `.oas` files open in the native `wgpu` Layout Viewer and appear in layout pickers.
2. **Compact Hierarchy & Format Metadata Badge in Layout Toolbar:**
   - When `LayoutInfo` includes `format`, `cell_count`, or `instance_count`, display a compact, non-wrapping metadata pill in the Layout header/sidebar (e.g. `OASIS · 42 cells · 12,840 insts` or `GDS · 18 cells · 1,024 insts`), preserving 0px horizontal overflow at 900/1280/1600px and zero extra `renderFrame` calls.
3. **Dynamic IR Drop Heatmap Support (`LayoutSignoff.tsx` / `signoffCanvas.ts`):**
   - Ensure `HeatmapKind` `"dynamic_ir_drop"` renders cleanly in `LayoutSignoff.tsx` and can be focused/selected when jumping from the Dynamic Power panel (`"View Dynamic IR Heatmap"`).

### §2.3 Post-v0.9.1 Live QA Fixes (`#148`, `#150`, `#151`)
1. **`#148` — LEC Panel `Outdated` Badge:**
   - Compare `lec.result.sources_fingerprint` against `fingerprints.lec_post_synth_fingerprint` (when `target_stage === "post_synth"`) or `fingerprints.lec_post_pnr_fingerprint` (when `target_stage === "post_pnr"`).
   - When the current stage fingerprint is present and `lec.result.sources_fingerprint !== currentStageFingerprint` (including after ECO or RTL edits, and after reloading saved `lec_*.json`), show an amber **`Outdated`** badge on the LEC card/header with a concise hint (`"RTL or target netlist changed since this proof — rerun LEC."`) so stale green `"Pass"` results can never be mistaken for current proofs.
   - Refresh fingerprints after flow/ECO completion and workspace file changes so the badge updates immediately without reloading the page.
2. **`#150` — Block/Surface Invalid Extra Variables (`extra_mk_vars` / `extra_json`) on Save & Run:**
   - Lift or validate extra-variable parse errors (from `configMap.ts`) at the `App.tsx` / shared project-state level so invalid `extra_mk_vars` / `extra_json` text is **never** silently dropped on Save or Run:
     - When `extraVarsError` is active, clicking **Save** does NOT say `"All changes are already saved."` — instead it surfaces the validation error clearly and offers jumping to Flow Config.
     - Clicking **Run** blocks execution (or surfaces the exact validation error banner and navigates to Flow Config) until the invalid extra variable input is fixed or cleared.
     - Ensure dirty-state tracking (`dirty`) reflects unparsed extra-variable draft edits!
3. **`#151` — Alert Banner for Corrupted `.ohw` on Disk (e.g. Git Merge Conflict Markers):**
   - When the file watcher (`WorkspaceFilesChanged`) or reload path sees the active `.ohw` file change on disk and parsing/loading it fails (corrupted JSON, Git `<<<<<<<` conflict markers, truncated file), do NOT silently swallow the error and keep running stale in-memory settings:
     - Surface a prominent amber/red alert banner (e.g. `"Project file on disk cannot be parsed (possible Git merge conflict). Current view is showing the last loaded settings."`) with direct actions: **`Open .ohw in Sources`**, **`Overwrite disk with current settings`**, and **`Dismiss`** (re-appears if file changes again or user attempts to Run while broken, or show a clear pre-run warning).

---

## §3. Verification Gates (Required Before Opening PRs)

### Backend Gate
1. `RUSTFLAGS="-D warnings" cargo test --workspace` (0 warnings, all tests passing)
2. `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` (0 warnings, all tests passing)
3. Real-EDA container verification (ORFS & LibreLane):
   - Run real OpenSTA `read_vcd` dynamic power (and PDNSim Dynamic IR Drop where supported) on a real digital design VCD and verify non-zero dynamic power + toggle coverage + persisted JSON + overlays heatmap.
   - Generate or test a real binary `.oas` file (e.g. via KLayout / OpenROAD `write_oasis` or Rust OASIS writer) and verify `LayoutDocument::open` + `extract_scene` + `LayoutInfo` (`format: "oasis"`, `cell_count`, `instance_count`).
   - Verify `#148` (ECO modifies `6_final.v` → `lec_post_pnr_fingerprint` changes), `#149` (broken ECO Tcl & broken ECO finish LEC match dedicated rules), and `#152` (`nangate45` macro preflight warns before run).

### Frontend Gate
1. `npm run typecheck` (0 errors)
2. `npm run build` (0 Vite chunk-size warnings)
3. `npm test` (all Node tests passing, including new `v092` unit tests for dynamic power transport, `.oas` acceptance, `#148`, `#150`, `#151`)
4. Full Chromium regression suite (all existing suites + new `v092` Chromium suite covering Dynamic Power panel, `.oas` layout badge, `#148` LEC Outdated badge, `#150` invalid extra vars Save/Run guard, `#151` corrupted `.ohw` alert banner)
5. Zero horizontal overflow (`900px`, `1280px`, `1600px`), zero extra `Layout` renders, preserved pan/zoom reprojection, zero case-insensitive filename collisions under `apps/desktop/ui/src/**`.

---

## §4. Backend Notes

What §1 does not tell, and where the tools needed something else than planned. Checked with ORFS (OpenROAD 26Q4) in `openroad/orfs`, and with LibreLane and KLayout in `hpretl/iic-osic-tools`. SSH targets, Slurm, Windows, macOS and a real desktop window have not been tried.

### §4.1 Dynamic Power & Dynamic IR Drop
- `stage` is the id of the node whose result was used: `finish` or `route` of ORFS, `signoff` or `route` of LibreLane, or `synth` if there is no layout yet. IR drop needs a routed layout. Without one, `warnings` says so and the power is still there.
- **IR drop is a static solve with the power that the activity causes**, which is what PDNSim offers. It is an average over the window and has no peaks within a clock cycle.
- A net that follows from the activity of the annotated ones still counts as not annotated, so an RTL simulation covers the ports and registers only. That is about 10 % of the nets of a small design. A gate-level simulation covers nearly all.
- `time_window_ns` only applies to VCD files, and is cut to the end of the file. SAIF files have no times.
- The clock network follows the constraints and not the simulation. If both have different periods, `warnings` has both.
- LibreLane has an OpenROAD of its own, whose static power can differ from the report of the flow by a constant factor for some cells. The supply voltage of a PDK without default operating conditions (`gf180mcuD`) is that of its Liberty file.
- For IR drop, LibreLane takes the via resistances of its worst corner for `gf180mcuD`. This analysis takes the nominal ones of the PDK, so its values are lower.
- The heatmap is part of the existing route for overlays, `GET /api/viz/overlays/{project_id}`, which the UI uses already.

### §4.2 OASIS
- Layers have the names of the PDK, as in GDSII. The names in the file, such as `met1.drawing`, are only used for layers that no known PDK has.
- `instance_count` is the number of placements in all cells, with each cell taken once. Every element of an array or of a repetition counts.
- Circles and slanted edges are drawn as in GDSII, by rectangles. Files that need an external table (`XELEMENT`, `XGEOMETRY`) open without those elements.
- ORFS only writes `6_final.oas` with `STREAM_SYSTEM` = `OASIS` **and** `OAS_FILES` in the extra make variables. Its platforms have no OASIS files of their cells, but KLayout also takes the GDSII file there: `OAS_FILES` = `/OpenROAD-flow-scripts/flow/platforms/sky130hd/gds/sky130_fd_sc_hd.gds`.

### §4.3 LEC Fingerprints (`#148`)
- They cover the RTL with its headers, the settings that change how the RTL is read, the stubs of macros, and the netlist of the stage. Only netlists of the active backend and PDK count.
- For a netlist that the user has chosen, the fingerprint in the result is about that file. It differs from the one of the stage, so the UI calls such a proof outdated.
- On SSH targets, the id of the latest run stands for the netlist, because the files are on the server.

### §4.4 ECO Diagnostics (`#149`)
- ORFS checks the logic with Kepler Formal and not with `eqy`. It prints `Global output failed lec test`. The patterns of older versions are known as well.
- An ECO runs before the first stage. If it fails, there is only this one diagnostic, since everything else in the log is a consequence.
- **`replace_cell` with a master that does not exist only prints a warning, and the run goes on without the change.** That has a diagnostic as well, as a warning.
- An ECO that is meant to change the logic cannot pass the check of ORFS. `LEC_CHECK` = `0` in the extra make variables turns it off, and the quick fix opens that field.

### §4.5 Room for Macros (`#152`)
- One macro on `nangate45` did get a warning. **Two or more did not**, because only their area was compared.
- The placer keeps half of `RTLMP_MIN_CHANNEL_SIZE` free beside each side of a macro that has signal pins, and nothing beside the others. The check does the same now, with the pins of the LEF. The channels are 44.8 x 30.24 µm on `nangate45`, 80 µm on `sky130*` and `ihp-*`, and 20 µm on `gf180` and `asap7`.
- The cells need a place of their own that is not more than three times as long as wide. Without it, ORFS stops with `MPL-0040`, although the macro fits. The suggested die areas include it: 170 x 170 µm for a macro of 40 x 40 µm on `sky130hd`, where 150 x 150 µm failed.
- Measured with `nangate45` and `sky130hd`. The other platforms follow the same rule with their own channels. Versions of ORFS without `RTLMP_PIN_AWARE_CHANNELS` need the full channel at all sides, so they may fail without a warning if a macro has pins on one side only.

### §4.6 Results with the Real Tools
A small multiplier with an accumulator (37 registers), with the VCD of an RTL simulation.

| Design | With activity / vectorless | Annotated | Largest IR drop |
| --- | --- | --- | --- |
| ORFS `sky130hd` | 0.598 / 0.584 mW | 55 of 486 nets | 0.069 mV (VDD), 0.076 mV (VSS) |
| ORFS `nangate45` | 0.452 / 0.544 mW | 71 of 536 nets | 1.77 mV, 2.68 mV |
| ORFS `asap7` | 0.180 / 0.232 mW | 39 of 719 nets | 0.65 mV, 0.56 mV |
| LibreLane `sky130A` | 1.204 / 1.113 mW | 55 of 805 nets | 1.00 mV, 0.73 mV |
| LibreLane `gf180mcuD` | 21.42 / 19.74 mW | 55 of 910 nets | 1.01 mV, 1.01 mV |
| ORFS and LibreLane after synthesis only | 0.355 / 0.368 mW, 0.629 / 0.620 mW | 55 of 451, 55 of 680 nets | Skipped with a warning |

| Check | Result |
| --- | --- |
| 16 OASIS files (one of ORFS, 15 of KLayout from five PDKs, with and without `CBLOCK` and strict mode) against the GDSII files | Same cells, instances, layers and shapes. The rendered frames are the same, except for 35 of 810 000 pixels in one of 64 views that differ by 1 of 255 |
| ECO that swaps NAND for NOR gates on `sky130hd` | `make finish` fails, "ECO broke logical equivalence". With `LEC_CHECK` = `0`, the LEC finds 3 of 37 registers that differ, and `lec_post_pnr_fingerprint` changes |
| 13 other broken ECO scripts with ORFS and LibreLane | Each has the diagnostic with the line, the command and the reason |
| 113 floorplans with macros on `nangate45` and `sky130hd` | The check says the same as ORFS for 102. Without a warning, 8 fail: 3 cores that are too low by less than a row of cells, 2 larger designs that nearly fit, and 3 with macros of 6 x 6 µm, which are too small for their own power grid. With a warning, 3 pass by a few µm. All 11 suggested die areas pass |

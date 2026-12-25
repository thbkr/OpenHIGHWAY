# OpenHIGHWAY v0.7.0 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, layout cross-probing & heatmap semantics, structural CDC/RDC auditing, SDC timing constraint auditing, TRR HTML report generation, and UI contracts for **v0.7.0 (Visual Signoff Debugging, CDC/SDC Audit & TRR Report)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v070.rs`, mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

> **Design Principle & Hard Invariants:**
> 1. Zero starter templates or fake sample data in live (`http` / `tauri`) modes.
> 2. **NEVER degrade `Layout.tsx`'s 0ms offscreen pan/zoom reprojection or Ruler 0-extra-render performance!** Draw all signoff markers, Critical Path flight-lines, heatmaps, and clicked-cell highlights on the client overlay canvas without triggering extra backend `renderLayoutFrame` requests during mouse hover/click/measure.
> 3. Annotate every multi-word Tauri command argument with `#[tauri::command(rename_all = "snake_case")]`.

---

## 1. Layout Signoff Cross-Probing, Heatmaps & Click Inspector

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Fetch signoff overlays & spatial heatmaps | `GET /api/viz/overlays/:project_id` | `get_layout_overlays { project_id }` (`rename_all = "snake_case"`) | `LayoutSignoffOverlays` |
| Inspect cell/instance/pin/shape at `(x_um, y_um)` | `POST /api/viz/inspect-point` (`LayoutInspectRequest`) | `inspect_layout_point { req }` | `LayoutInspectResponse` |

### 1.1 `get_layout_overlays` Backend Semantics (`openhighway-viz-core`, `openhighway-reports`, `apps/server`, `apps/desktop/src-tauri`)
- Scans the latest ORFS, LibreLane, or Analog work artifacts under `.openhighway-work/<project_id>/`:
  - **DRC Violation Markers (`kind: DrcViolation`):** Parse exact µm bounding boxes & rule names from ORFS `5_route_drc.rpt`, LibreLane Magic/KLayout DRC reports (`drc.magic.rpt`, `drc_violations.magic.rpt`, `drc.klayout.lyrdb`, `drc_violations.klayout.xml`), and Analog `analog-verify/drc.rpt`.
  - **Antenna Violation Markers (`kind: AntennaViolation`):** Parse antenna violations and resolve instance/pin locations from the latest `.def` when available.
  - **Critical Timing Path Flight-Lines (`kind: TimingPath`):** Match `DesignReport.critical_paths` startpoint/endpoint (and intermediate cell instances when present in OpenSTA reports) against cell/pin coordinates in the latest `.def` (`6_final.def` / `5_route.def` / `3_place.def` / LibreLane final `.def`) to populate `waypoints_um: Vec<[f64; 2]>` and enclosing `bounds_um`.
  - **Spatial Heatmaps (`heatmaps: Vec<LayoutHeatmap>`):**
    - Row-major `rows * cols` grid (16×16 up to 64×64; row 0 = bottom `min_y`, row `rows - 1` = top `max_y`).
    - **`Density` / `Congestion`:** Computed deterministically in Rust from `.def` `COMPONENTS` (placement density %) and `NETS` half-perimeter bounding-box RUDY congestion estimate — works on EVERY ORFS and LibreLane placed/routed layout!
    - **`IrDrop`:** Parsed from OpenROAD PSM voltage/drop map files when present (e.g. `irdrop` CSV/grid outputs), in `mV`.
- Returns empty `markers: []` / `heatmaps: []` cleanly (HTTP `200`, never `500`) when no layout/reports exist yet.

### 1.2 `inspect_layout_point` Backend Semantics (`openhighway-viz-core`, `apps/server`, `apps/desktop/src-tauri`)
- Looks up the indexed `LayoutDocument` by `req.document_id` (returning `404` if unknown).
- Queries the spatial hierarchy around `(req.x_um, req.y_um)` within `req.radius_um` (default adaptive small tolerance, e.g. `0.5` µm) filtered by `req.visible_layers` (when non-empty).
- When the document is a DEF (or sibling `.def` exists for `req.project_id`), enriches hits with real DEF `COMPONENTS` instance names, cell types, orientations, connected `NETS` (`nets`), and cross-referenced `worst_slack_ns` from `DesignReport.critical_paths`!
- Caps returned `hits` at 20 (ordered most specific first: `pin` → `instance`/`macro` → `cell` → `shape`).

---

## 2. Structural CDC & RDC Auditor (Open-Source SpyGlass CDC)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Run structural CDC/RDC audit | `POST /api/rtl/cdc-audit` (`CdcAuditRequest`) | `run_cdc_audit { req }` | `CdcAuditResponse` |

### 2.1 Backend Semantics (`openhighway-rtl`, `openhighway-executor`)
- **Tiered Execution:**
  1. **Synthesized Netlist Graph (`engine: "yosys_netlist"`):** When a Yosys JSON netlist exists in `.openhighway-work/<project_id>/` (e.g. from synthesis), trace FF→combo→FF clock & async reset domains directly from the elaborated netlist graph (retaining `src` file:line locations).
  2. **Pure-Rust Structural SV/Verilog Analyzer (`engine: "rust_structural"`):** Always available in `< 50ms` with ZERO external tools! Scans `project.source_files` `always_ff` / `always @(posedge/negedge ...)` processes, maps each assigned register/signal to its `(clock_domain, reset_domain, bit_width, file_path, line)`, and traces signal reads across domains.
- **4 Rules Checked:**
  - `cdc_unsync_single_bit` (`Error`): 1-bit signal crossing `src_clock -> dst_clock` without a ≥ 2-stage FF synchronizer chain in `dst_clock`.
  - `cdc_unsync_multi_bit` (`Error`): Multi-bit bus (`bit_width > 1`) crossing `src_clock -> dst_clock` without recognized Gray-code/FIFO/handshake synchronization.
  - `cdc_combo_before_sync` (`Warning`): Combinational expression feeding the first stage of a synchronizer FF across clock domains.
  - `rdc_async_reset_crossing` (`Warning`): Signal launched by a register with one async reset domain sampled by a register in a different async reset domain.
- Populates `clocks`, `resets`, `matrix: Vec<CdcMatrixCell>` (`src_clock`, `dst_clock`, `crossing_count`, `synced_count`, `violation_count`), `violations`, and `passed` (`true` iff zero `Error` violations). Single-clock designs return `passed: true` cleanly with `clocks.len() <= 1` and empty `violations` (unless RDC applies).

---

## 3. SDC Timing Constraint Completeness Audit

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Audit SDC timing constraint completeness | `POST /api/digital/sdc-audit` (`SdcAuditRequest`) | `run_sdc_audit { req }` | `SdcAuditResponse` |

### 3.1 Backend Semantics (`openhighway-rtl`, `openhighway-reports`)
- Resolves the project's active `.sdc` file (`custom_sdc_file` for ORFS, `PNR_SDC_FILE` for LibreLane, or generated `constraint.sdc` in `.openhighway-work/<project_id>/`).
- Parses `create_clock` / `create_generated_clock`, `set_input_delay`, `set_output_delay`, `set_clock_groups`, `set_false_path`, and `set_max_delay` commands (handling Tcl line continuations and `[get_ports ...]` / `[all_inputs]` / `[all_outputs]`!).
- Cross-references against the top module's actual RTL ports (`openhighway-rtl::module_ports` / cached `slang` scan):
  - Flags `unconstrained_inputs` (non-clock, non-reset input ports lacking `set_input_delay` when `[all_inputs]` is not used).
  - Flags `unconstrained_outputs` (output ports lacking `set_output_delay` when `[all_outputs]` is not used).
  - Flags `missing_clock_groups: true` (`Warning`) when `defined_clocks.len() >= 2` and neither `set_clock_groups` nor inter-clock `set_false_path` is defined.
  - Flags `no_clocks_defined` (`Error`) when an `.sdc` exists (or sequential design detected) with zero `create_clock` definitions.
- Cross-references latest OpenSTA `check_setup` / unconstrained endpoint counts from ORFS/LibreLane reports into `unconstrained_endpoints`.

---

## 4. 1-Click Tapeout Readiness Review (TRR) Report (HTML / Print-PDF)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Generate self-contained HTML/Print-PDF TRR report | `POST /api/digital/trr-report` (`TrrReportRequest`) | `generate_trr_report { req }` | `TrrReportResponse` |

### 4.1 Backend Semantics (`openhighway-executor`, `openhighway-renderer`, `openhighway-reports`)
- Resolves `output_path` (workspace-jailed, must end with `.html`; default `outputs/<top_module>_trr_<YYYYMMDD_HHMMSS>.html`, creating `outputs/` if needed, atomic write).
- Renders a **100% self-contained, offline, XSS-safe HTML document** (inline CSS + `@media print` page-break styling so any browser prints a crisp PDF!) containing:
  - Executive Summary & full Signoff Checklist (`Final GDSII`, `DRC`, `LVS`, `Antenna`, `Timing Signoff`, `IR Drop`, `Formal LEC`, plus `CDC/RDC Audit` when `include_cdc_audit`, plus `SDC Audit` when `include_sdc_audit`).
  - **Embedded Layout Snapshot PNG** (when `include_layout_snapshot: true` and a GDS/DEF layout exists): rendered headlessly via `openhighway-renderer`'s `CpuTileBackend` (e.g. `1024×768`) and embedded as a `data:image/png;base64,...` image!
  - PPA KPIs, Multi-Corner STA table, Top Critical Paths, Static IR Drop table, Hierarchy Area breakdown, Formal LEC summary, latest RTL Regression & Coverage summary, CDC/RDC matrix & violations, SDC audit summary, and (for analog/mixed-signal projects) Analog PVT corner matrix & latest Monte Carlo yield summary.
- Escapes all dynamic text strictly (`&`, `<`, `>`, `"`, `'`) to prevent HTML injection.
- **Tapeout ZIP Integration (updated in v0.8.1, `docs/V081_WAVE1_CONTRACT.md`):** TRR lookup MUST be scoped by `project_id` (plus matching backend/PDK), never by `top_module` alone, so two projects sharing the same top module name can never leak a TRR report into another project's Tapeout ZIP! When a matching TRR report exists for the current project, automatically include the latest TRR `.html` as `reports/trr_signoff_report.html` inside the Tapeout ZIP archive.

---

## 5. Frontend UI Contract (`GPT` — `apps/desktop/ui/**` ONLY)

1. **Transport Client (`client.ts` + HTTP / Tauri IPC / Mock):**
   - `getLayoutOverlays(projectId)` (`GET /api/viz/overlays/${encodeURIComponent(projectId)}` / `get_layout_overlays { project_id: projectId }`)
   - `inspectLayoutPoint(req)` (`POST /api/viz/inspect-point` / `inspect_layout_point { req }`)
   - `runCdcAudit(req)` (`POST /api/rtl/cdc-audit` / `run_cdc_audit { req }`)
   - `runSdcAudit(req)` (`POST /api/digital/sdc-audit` / `run_sdc_audit { req }`)
   - `generateTrrReport(req)` (`POST /api/digital/trr-report` / `generate_trr_report { req }`)
   - Provide realistic Mock implementations for all 5 APIs (multi-marker DRC/Antenna/Timing flight-lines, IR Drop & Congestion heatmaps, click hit-testing, multi-clock CDC matrix + violations, SDC audit issues, and mock TRR HTML report).
2. **Layout Signoff Cross-Probing, Heatmaps, Inspector & Camera Sync (`Layout.tsx` overlay helper + companion panel — DO NOT regress 0ms pan/zoom or Ruler 0-extra-render!):**
   - **Overlay Controls in Layout Toolbar/Sidebar:**
     - Toggleable **Signoff Overlays** (`DRC`, `Antenna`, `Timing Paths`) + **Heatmap selector** (`None` | `IR Drop` | `Congestion` | `Density`, with translucent color-bar legend `min → max` drawn on the client overlay canvas — **0 extra backend render requests!**).
     - Draw Critical Path `waypoints_um` as high-contrast glowing polylines with numbered hop dots on the overlay canvas!
     - **Inspect Mode (`Inspect` button alongside `Ruler`):** Clicking on the layout calls `inspectLayoutPoint` (no backend re-render!), highlights the hit box on the overlay canvas, and displays a compact **Instance/Cell Inspector** card (`name`, `cell_type`, `layer`, `orientation`, `nets`, `worst_slack_ns`).
     - **Split / Detached Layout `Sync Camera` toggle:** Synchronizes `{ x, y, zoom }` via `BroadcastChannel` / shared state between two Layout views so engineers can compare `place` vs `route` or `Run #1` vs `Run #2` side-by-side!
   - **Cross-Probing from `Design Report` & `Dashboard`:**
     - Clicking a Critical Path in `Design Report` or a DRC/Antenna marker in the Signoff Overlay list opens `Layout` and smoothly focuses/zooms directly onto that marker's `bounds_um`!
3. **CDC / RDC Auditor & SDC Constraint Audit Panels (`Dashboard` / `Design Report` / `Verification` for digital & mixed-signal projects):**
   - **CDC / RDC Audit Panel:** `Run CDC Audit` button, engine badge, `Source Clock × Dest Clock` matrix table, filterable violations table (`Rule`, `Severity`, `Src → Dst`, `Signal [width]`, `Recommendation`) with click-to-jump directly to `file_path:line` in `Sources` CodeMirror!
   - **SDC Constraint Audit Panel:** `Audit SDC` button, defined clocks table, unconstrained input/output port badges, unconstrained endpoint count, missing clock-groups warning (linking directly to existing `Generate Multi-Clock SDC`!), and issues list.
4. **1-Click TRR Signoff Report Button (in `Dashboard` next to `Export Tapeout ZIP`):**
   - Modal/popover with options (`Include Layout Snapshot`, `Include CDC Audit`, `Include SDC Audit`, optional `.html` path) → **`Generate TRR Report`**.
   - Shows `Ready for Tapeout` status, included sections badges, checklist preview, and 1-click **`Reveal Report in File Manager`** (`revealInFileManager(res.html_path)`).
5. **Ownership & Invariants:**
   - **Claude (`feat/v070-visual-signoff-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/cli`, `apps/desktop/src-tauri`) and `docs/V070_CONTRACT.md` §6 Backend Implementation Notes if needed. Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v070.rs`.
   - **GPT (`feat/v070-visual-signoff-ui`):** `apps/desktop/ui/**` only. Never touches Rust files or `apps/desktop/ui/src/contracts/protocol.ts`. When extending `Layout.tsx` for overlays/inspect/camera-sync, **MUST preserve 0ms offscreen canvas reprojection pan/zoom, interactive LOD, and 0 extra backend render requests for Ruler, heatmap toggles, and click inspection** (verified by Chromium regression tests!).
   - **Language Policy:** Write ALL commits, PR text, docs, and code comments strictly in **English**.

---

## 6. Implementation Notes (Backend)

What the types do not tell, and where the tools needed something else than planned above. Checked with ORFS in `openroad/orfs` and LibreLane 3 in `hpretl/iic-osic-tools` (both `sky130`), and with the UI of this version against a real server.

### 6.1 Overlays
- **Markers of the latest run only.** A report that is older than the input of its stage is left from an earlier run and is not shown. The layout is the DEF of the last stage that was reached.
- **Critical paths** have `rule` `setup` or `hold`. They are errors if their slack is negative, and otherwise `info`. Waypoints are the centers of the cells along the path, with those of its ports at the ends. Cells that are not in the DEF are left out.
- **Antennas:** the reports of both flows have no positions, so a marker has the box of the cell whose gate is at risk. ORFS only lists the violations that the router could not repair (`drt_antennas.log`).
- **LibreLane** lists the violations that Magic and KLayout found, and those of the router. The same place may therefore have several markers, whose `source_file` differs.
- At most 2,000 violations of each tool are listed. `warnings` tells how many there are.
- `source_file` and `source_line` point to the report.

### 6.2 Heatmaps
- **Order:** `density`, `congestion`, then one `ir_drop` map for each supply net, the net with the worst drop first. A client that shows one map for each kind should take the first.
- **Resolution:** a bin is about two rows of cells high, within the limits of 16 to 64 bins on each side.
- **Density** does not count the cells that the tools add to fill gaps, such as fill and tap cells (`SOURCE DIST`). With them, the whole core would always be full.
- **Congestion** is the RUDY estimate in percent of the routing tracks of all layers. It is not what the router measured. Without tracks in the DEF, its unit is `µm/µm²`.
- **Cell sizes are not in a DEF.** Both backends write them next to it (`*.def.cells`). A DEF from elsewhere has no density map if there is no LEF for it.
- **IR drop** needs the voltage maps of OpenROAD. LibreLane writes them. ORFS does not, so our backend asks OpenROAD for them after the last stage (`6_openhighway_voltage_<net>.csv`). Runs of earlier versions have no such map until they run again. The map of a ground net shows how much it is lifted above 0 V. Bins without a cell have the value of the closest bin with one.

### 6.3 Inspector
- `400` for a radius that is negative or above 1,000 µm, and for positions that are not finite. `404` for an unknown document.
- **A GDS has the names of the DEF next to it** if both have the same design name. Without `project_id`, the project is taken from the path of the document.
- `visible_layers` only filters shapes and pins. Instances and cells have no layer.
- Nets of a shape are those of the DEF wires that it touches on its layer. Shapes inside of cells have none.
- `worst_slack_ns` is only known for cells and ports on one of the reported critical paths. All others are `null`, which does not mean that they have no timing problem.

### 6.4 CDC and RDC audit
- **Netlist:** ORFS does not write one before the mapping to cells, so our backend does (`1_openhighway_rtl.json`). LibreLane has one of its own (`yosys-jsonheader`). `<name>.yosys.json` in the directory of the project is used as well. A netlist that is older than a source of the project, or than a header next to one, does not count. The sources are read then, and `warnings` says so.
- **Both engines apply the same rules** and agree on the designs that were tried, except for registers that the synthesis removes since nothing reads them.
- **Speed:** 11,000 lines take about 20 ms. A processor with 165,000 lines in one file takes about 6 s.
- **Clocks** behind buffers, gates and dividers count as the clock that they are made from, since they have a fixed relationship. Two ports are always two clocks.
- **`crossing_count`** counts signals of the sending clock, a bus as one. A signal that is synchronized in one place and read directly in another is a violation.
- **Accepted buses:** Gray counters behind synchronizers, memories whose pointers are synchronized, and registers with an enable or selection that was synchronized (handshake). An enable does not make a single bit safe, since it is the usual way to forget a synchronizer.
- **Modules without code** (such as memories and IP) are named in `warnings`. Crossings in them are not found.
- **RDC** compares sets of asynchronous resets. A flip-flop pair that releases a reset synchronously belongs to the reset that it gets. Crossings between clocks are only checked by the CDC rules.
- **Clocks that the constraints call synchronous** are still reported. This audit does not read the `.sdc`.
- `400` if the project has no Verilog sources, or if its top module does not exist.

### 6.5 SDC audit
- **The `.sdc` is run,** not only searched: variables, conditions, loops, procedures, `expr`, `source` and lists work as in Tcl. Values that only the flow knows are kept as unknown. What was not understood is listed as `not_understood` (`info`), and issues that depend on it are warnings instead of errors.
- **Without an own file,** the constraints that the flow would generate are checked. `sdc_path` is then `null`, or the generated file if there is one, and `default_constraints` (`info`) says so. A file that is set but does not exist is `404`.
- **Codes:**

| Code | Severity | Meaning |
| :--- | :--- | :--- |
| `no_clocks_defined` | error | There is no `create_clock` at all. |
| `undefined_clock` | error | Registers use a port as their clock that has no `create_clock`. |
| `unclocked_registers` | error | OpenSTA found registers without a clock. |
| `missing_input_delay`, `missing_output_delay` | error | Ports without a delay. `set_false_path` and `set_max_delay` count, too. |
| `missing_clock_groups` | warning | The relationship of clocks is not given. |
| `undefined_generated_clock` | warning | Registers divide a clock, but there is no `create_generated_clock`. |
| `unknown_object` | warning | A port in the file does not exist. |
| `unconstrained_endpoints`, `combinational_loops` | warning | Found by OpenSTA. |
| `default_constraints`, `unknown_ports`, `not_understood`, `outdated_report` | info | What the audit is based on. |

- **`passed`** is `true` without errors.
- **`missing_clock_groups`** only counts clocks at ports. A generated clock is related to its source, and a virtual one has no registers.
- **Bidirectional ports** are not flagged, since they often are pads.
- **OpenSTA:** LibreLane writes `checks.rpt`. For ORFS, our backend writes `6_openhighway_check_setup.rpt` after the last stage. If the RTL or the constraints are newer than the report, it is ignored, and `outdated_report` says so. `unconstrained_endpoints` is 0 without a report.
- `400` for backends other than ORFS and LibreLane.

### 6.6 TRR report
- **`409`** as for the tapeout package: while a run of the project is active, or while another export or report is written. `400` if `output_path` is outside of the workspace or does not end with `.html`.
- **A report can be written at any time.** Without a final layout, `Final GDSII` is `missing`, and `ready_for_tapeout` is `false`. Otherwise, the first seven checks are the same as those of the tapeout package.
- **`CDC/RDC Audit` and `SDC Audit`** are `fail` with an error, `warn` with warnings only, and `missing` with the reason if the audit is not possible. Projects with `domain: "analog"` do not have them.
- **`ready_for_tapeout` of the package** does not depend on the two audits, so the two answers can differ. The report is the stricter one.
- **Picture:** the final GDS, or else the layout of the last stage that can be drawn.
- **Sections without any results are left out.** `sections_included` has the titles of all others, in their order. Tables end after 200 rows.
- **Nothing in the file can run or load anything.** On top of the escaping, a content security policy in the file forbids it. It has no user names, host names or absolute paths of its own.
- **Tapeout ZIP:** the newest report for the top module in `outputs/` is packed if `include_reports` is set. That is a file with the default name, or any `.html` that says in its `openhighway-trr` tag which top module it is about, so reports with a name of their own are found as well. `warnings` tells if it is older than the layout.

### 6.7 Command line
`openhighway overlays`, `inspect`, `cdc`, `sdc` and `trr` do the same without a server, each with `--json`. `cdc`, `sdc` and `trr` end with exit code 1 if the check has failed.

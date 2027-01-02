# OpenHIGHWAY v1.2.0 Contract — Critical Path & Gate-Level Schematic Viewer, Run Diff, and Ubuntu 22.04 Container CI

> **Status:** Locked Shared Contract  
> **License Update:** Repository officially licensed under **AGPL-3.0-only** with root `LICENSE` and `NOTICE` (AGPL-3.0 Section 7(b) copyright and author attribution preservation).  
> **Scope:**
> 1. **Interactive Critical Path & Gate-Level Schematic Viewer:** Reconstructs stage-by-stage OpenSTA timing schematics (IEEE gate symbols, cell/net delays, slew, cap, fanout, bottleneck highlights, DEF coordinates, Manhattan distances, and best-effort RTL file/line cross-probing) plus synthesized gate-level module connectivity graphs.
> 2. **Digital & Analog Run Diff with Automatic Seed-Noise Band:** Compares any two persisted runs (`Base` vs `Compare`) across PPA/Signoff metrics, per-corner Setup/Hold timing, endpoint-to-endpoint critical path ΔSlack, Analog PVT corner spec margins, and Config/Floorplan diffs, automatically calibrating an empirical `Within noise` confidence band when peer same-fingerprint runs exist.
> 3. **Linux Release CI Container Migration:** Migrates `.github/workflows/release.yml` off deprecated `ubuntu-22.04` runners onto `ubuntu-latest` + `ubuntu:22.04` containers ahead of the March 23 / April 17, 2027 runner shutdown while preserving `GLIBC_2.35` compatibility.

---

## §0. Shared Wire Contract (Locked — Do Not Modify Without Architect Approval)

Shared Rust types live in:
- `crates/openhighway-core/src/v120.rs` (re-exported from `openhighway-core`)

Mirrored 1:1 in:
- `apps/desktop/ui/src/contracts/protocol.ts`

### §0.1 Locked Types

| Type | Fields / Variants |
|---|---|
| `GateSymbolKind` | `"port_in" \| "port_out" \| "dff" \| "latch" \| "buf" \| "inv" \| "and" \| "nand" \| "or" \| "nor" \| "xor" \| "xnor" \| "mux" \| "aoi_oai" \| "adder" \| "macro" \| "combo"` |
| `SchematicStageNode` | `index`, `instance_name`, `cell_type`, `symbol`, `input_pin?`, `output_pin?`, `transition?`, `cell_delay_ns`, `net_delay_ns`, `arrival_ns`, `slew_ns?`, `cap_pf?`, `fanout?`, `delay_share_pct`, `is_bottleneck`, `layout_bounds_um?`, `rtl_file?`, `rtl_line?` |
| `SchematicNetEdge` | `from_index`, `to_index`, `net_name`, `net_delay_ns`, `fanout?`, `cap_pf?`, `slew_ns?`, `manhattan_um?` |
| `TimingPathSchematic` | `path_id`, `rank`, `path_type`, `startpoint`, `endpoint`, `clock_group?`, `corner?`, `slack_ns`, `arrival_ns?`, `required_ns?`, `data_path_delay_ns`, `logic_levels`, `report_file?`, `report_line?`, `layout_document?`, `nodes`, `edges` |
| `PathSchematicsRequest` / `PathSchematicsResponse` | Request: `project_id`, `run_id?`, `max_paths?` (default 12, clamped `1..=30`); Response: `project_id`, `run_id?`, `stage?`, `layout_document?`, `paths`, `warnings` |
| `ModuleSchematicRequest` / `ModuleSchematicResponse` | Request: `project_id`, `module_name?`, `focus_instance?`, `max_nodes?` (default 80, clamped `10..=250`); Response: `project_id`, `module_name`, `netlist_path?`, `layout_document?`, `total_cells`, `truncated`, `nodes: ModuleSchematicNode[]`, `edges: ModuleSchematicEdge[]`, `warnings` |
| `DeltaVerdict` | `"improved" \| "regressed" \| "unchanged" \| "within_noise" \| "changed"` |
| `MetricDelta` | `key`, `label`, `unit`, `base_value?`, `compare_value?`, `delta?`, `delta_pct?`, `higher_is_better?`, `noise_band?`, `verdict` |
| `CornerTimingDelta` | `corner_name`, `base/compare/delta` for `setup_wns_ns`, `hold_wns_ns`, `setup_tns_ns`, `power_mw`, `verdict` |
| `PathSlackDelta` | `path_type`, `startpoint`, `endpoint`, `corner?`, `base_slack_ns?`, `compare_slack_ns?`, `delta_slack_ns?`, `status` |
| `AnalogCornerDelta` | `corner_name`, `base_passed?`, `compare_passed?`, `metrics: MetricDelta[]` |
| `ConfigDiffEntry` | `section` (`"config" \| "floorplan" \| "project"`), `key`, `base_value?`, `compare_value?` |
| `SeedNoiseEstimate` | `sample_count`, `run_ids`, `wns_band_ns?`, `area_band_um2?`, `wirelength_band_um?`, `power_band_mw?` |
| `RunDiffRequest` / `RunDiffResponse` | Request: `project_id`, `base_run_id`, `compare_run_id`; Response: run metadata, `same_sources_fingerprint`, `digital_metrics`, `corner_timing`, `path_deltas`, `analog_corners`, `config_diffs`, `seed_noise?`, `warnings` |

### §0.2 HTTP Routes, Tauri Commands & CLI Subcommands

| Operation | HTTP (`apps/server`) | Tauri (`apps/desktop/src-tauri`) | CLI (`apps/cli`) |
|---|---|---|---|
| Critical path schematics | `POST /api/reports/path-schematics` | `get_path_schematics(req: PathSchematicsRequest)` | `openhighway path-schematic <project> [--run-id <id>] [--max-paths 12] [--json]` |
| Synthesized module schematic | `POST /api/reports/module-schematic` | `get_module_schematic(req: ModuleSchematicRequest)` | — |
| Digital + Analog Run Diff | `POST /api/runs/diff` | `diff_runs(req: RunDiffRequest)` | `openhighway diff <project> <base_run_id> <compare_run_id> [--json]` |

---

## §1. Backend & CI Scope (`feat/v120-schematic-diff-backend`)

**Allowed paths:** `crates/**` (excluding `crates/openhighway-core/**`), `apps/cli/**`, `apps/server/**`, `apps/desktop/src-tauri/**`, `.github/workflows/release.yml`.  
**Protected paths (DO NOT touch):** `crates/openhighway-core/**`, `apps/desktop/ui/**`, `LICENSE`, `NOTICE`.

### §1.1 Critical Path Schematic Parser & Cross-Probing (`crates/openhighway-reports/src/schematic.rs`, `sta.rs`)
1. **Rich OpenSTA Path Parsing (`sta.rs`):**
   - Extend `sta.rs` (without breaking any existing `sta::timing_paths` callers or tests!) to parse full per-pin stage rows from OpenSTA `report_checks` output (`Fanout`, `Cap`, `Slew`, `Delay`, `Time`, `^`/`v`, `instance/pin`, `(cell_type)` and intermediate `net_name (net)` lines), skipping launching clock-tree lines before the data-path startpoint.
   - Pair each cell's input pin row (incoming wire delay = `net_delay_ns`, `input_pin`) with its output pin row (`output_pin`, `cell_delay_ns`, `arrival_ns`, `slew_ns`, `cap_pf`, `fanout`, `transition`), and handle top-level input/output ports (`(in)` / `(out)` / `(inout)`) cleanly as `PortIn` / `PortOut` nodes.
   - Scale all time values to nanoseconds using the report's time unit (reusing `units.rs`).
2. **Standard Cell Symbol Classification (`GateSymbolKind`):**
   - Deterministic classifier supporting SKY130 (`sky130_fd_sc_hd__*`), IHP SG13G2 (`sg13g2_*`), GF180MCU (`gf180mcu_fd_sc_*`), ASAP7 (`*x*_ASAP7_*`), Nangate45 (`*_X*`), and generic Yosys cells (`$_DFF_*`, `$_NAND_*`, etc.):
     - `dff` (`dff`, `dfr`, `dfs`, `dfx`, `sdff`, `edff`), `latch` (`dlx`, `dlr`, `latch`), `mux` (`mux`), `xor`/`xnor`, `nand`/`and`, `nor`/`or`, `aoi_oai` (`aoi`, `oai`, `a21`, `a22`, `o21`, `o22`), `adder` (`fa`, `ha`, `add`), `inv` (`inv`, `clkinv`), `buf` (`buf`, `clkbuf`, `dly`), `macro` (hard macros / SRAMs), fallback `combo`.
3. **Bottleneck Detection & Cross-Probe Enrichment:**
   - Compute `data_path_delay_ns = sum(cell_delay_ns + net_delay_ns)` across data-path stages (or `last.arrival_ns - first.arrival_ns` fallback when non-negative).
   - Compute `delay_share_pct` (`0.0..=100.0`) per stage; mark the top stage(s) as `is_bottleneck = true` when a stage accounts for `>= 20%` of `data_path_delay_ns` (or mark the single highest-delay stage if `nodes.len() >= 2` and `data_path_delay_ns > 0`).
   - Load the project's placed DEF (`PlacedDesign`) when available (resolving `layout_document` from run snapshot or latest checkpoint) to attach `layout_bounds_um` per instance and `manhattan_um` per connecting `SchematicNetEdge`.
   - Best-effort RTL cross-probing: scan project `.v`/`.sv` sources to match register/signal/submodule identifiers derived from `instance_name` (stripping Yosys synthesis suffixes like `$_DFFE_PN0P_`, `_reg`, `[0]`, `place140`) to `(rtl_file, rtl_line)`. Never fail if no RTL match is found.
   - Assign deterministic `path_id` (`"setup-1"`, `"setup-2"`, ..., `"hold-1"`, ...) matching existing `SignoffOverlayMarker` timing path IDs!
   - Support optional `req.run_id`: when `run_id` refers to a historical run with an archived report directory/snapshot, inspect its timing reports if present (falling back cleanly with a clear warning if only summary `design_report.json` was archived).

### §1.2 Synthesized Gate-Level Module Schematic (`crates/openhighway-reports/src/module_schematic.rs`)
1. Locate the latest synthesized Verilog netlist (`1_synth.v`, `1_2_yosys.v`, `1_1_yosys.v`, or LibreLane `*.nl.v` inside `.openhighway-work/<slug>`).
2. Parse the target `module <name> (...) ... endmodule` (defaulting to the top module):
   - Extract module ports (`input`/`output`/`inout`) as `PortIn`/`PortOut` nodes and standard-cell/submodule instantiations (`<cell_type> <inst_name> ( .PIN(net), ... );`) as gate nodes.
   - Infer signal direction on standard-cell pins (output pins: `Y`, `X`, `Q`, `QN`, `ZN`, `Z`, `CO`, `COUT`, `SUM`, `S`, `O`, `OUT`, `LO`, `HI`; all other non-power pins as inputs, skipping power rails `VPWR`/`VGND`/`VPB`/`VNB`/`VDD`/`VSS`) to construct directed `ModuleSchematicEdge` records.
   - When `total_cells > max_nodes` (default `80`, clamped `10..=250`), if `focus_instance` is provided perform a BFS neighborhood around it up to `max_nodes`; otherwise select top ports + connected sequential/logic cells up to `max_nodes` and set `truncated = true`.
   - Enrich nodes with DEF `layout_bounds_um` and best-effort RTL `(rtl_file, rtl_line)` when available.

### §1.3 Digital & Analog Run Diff + Auto Seed-Noise Band (`crates/openhighway-reports/src/run_diff.rs`)
1. Look up `base_run_id` and `compare_run_id` in the project's persisted run list (`RunRecord`). Return `CoreError::NotFound` if either run ID does not exist.
2. Load each run's `DesignReport` from its `report_snapshot_path` when present (or from the project's latest `design_report` when the run is the latest run). If one run lacks a detailed report snapshot, still compute full `digital_metrics`, `analog_corners`, and `config_diffs` from `RunRecord` and add an informational warning.
3. **Automatic Seed-Noise Estimation (`SeedNoiseEstimate`):**
   - Inspect all succeeded runs of the project for a peer cluster of `>= 3` runs sharing identical `(backend_id, pdk, sources_fingerprint, floorplan_snapshot, non-seed config)` where `sources_fingerprint` is `Some(...)` (matching either `base` or `compare`, or any peer cluster on the same `backend_id` + `pdk` when comparing two runs with the same `pdk`/`backend_id`). Treat config keys containing `SEED` (case-insensitive, e.g. `PL_RANDOM_SEED`, `GRT_SEED`, `SYNTH_SEED`, `SEED`) as seed keys.
   - Compute empirical half-range `(max - min) / 2.0` across the cluster for `wns_ns`, `die_area_um2`, `total_wirelength_um`, and `total_power_mw`.
4. **Metric, Corner, Path, Analog & Config Diffs:**
   - **`digital_metrics`:** Diff all numeric `DigitalMetrics` fields (`wns_ns`, `hold_wns_ns`, `tns_ns`, `fmax_mhz`, `die_area_um2`, `synth_area_um2`, `utilization_pct`, `instance_count`, `sequential_count`, `total_wirelength_um`, `total_power_mw`, `drc_violations`, `lvs_errors`, `antenna_violations`). Verdict rules:
     - `|delta| <= 1e-9` → `Unchanged`
     - `noise_band` present and `|delta| <= noise_band` → `WithinNoise`
     - `higher_is_better == Some(true)`: `delta > 0` → `Improved`, else `Regressed`
     - `higher_is_better == Some(false)`: `delta < 0` → `Improved`, else `Regressed`
     - `higher_is_better == None`: `Changed`
   - **`corner_timing`:** Union of `sta_corners` from both runs' reports, computing Setup WNS, Hold WNS, Setup TNS, and Power deltas per corner (applying `wns_band_ns` when available).
   - **`path_deltas`:** Match `critical_paths` by `(path_type, startpoint, endpoint)`. Classify status:
     - `base >= 0 && compare < 0` → `"new_violation"`
     - `base < 0 && compare >= 0` → `"fixed_violation"`
     - Only in compare → `"added"`, only in base → `"removed"`
     - Both present: `|delta| <= 1e-9` → `"unchanged"`, `|delta| <= wns_band_ns` → `"within_noise"`, `delta > 0` → `"improved"`, `delta < 0` → `"regressed"`.
     - Sort with worst regressions & `"new_violation"` first.
   - **`analog_corners`:** Match `analog_corners` by `corner_name`, comparing `passed` status and all numeric analog metrics (`dc_gain_db`, `ugbw_hz`, `phase_margin_deg`, `gain_margin_db`, `power_mw`, `integrated_noise_uvrms`, `non_sat_mosfets`, plus union of `custom_specs`).
   - **`config_diffs`:** Flatten and diff `config_snapshot`, `floorplan_snapshot` (die/core bounds, macro placements, IO pins), and project run attributes (`pdk`, `backend_id`, `target_node_id`, `sim_view`).

### §1.4 Linux Release CI Container Migration (`.github/workflows/release.yml`)
1. Migrate BOTH Linux `ubuntu-22.04` release jobs (`build-binaries` Linux `x86_64` and `build-desktop` Linux `x86_64`) off the deprecated `ubuntu-22.04` hosted runner onto `runs-on: ubuntu-latest` using `container: ubuntu:22.04` (preserving `GLIBC_2.35` binary compatibility for Ubuntu 22.04 and Ubuntu 24.04 users).
2. Ensure container jobs install the minimal base prerequisites that hosted runners normally preinstall (`ca-certificates`, `curl`, `git`, `build-essential`, `pkg-config`, `cmake`, `ninja-build`, `python3`, `nodejs` 22 / `npm`, `file`, `tar`, `gzip`, `libssl-dev`, plus Tauri GTK/WebKit/AppImage dependencies for the desktop job) and configure `git config --global --add safe.directory "$GITHUB_WORKSPACE"` as needed inside the container.
3. Verify zero occurrences of `ubuntu-22.04` runner remain in `.github/workflows/`, and validate YAML syntax + `actionlint` (if installed).

### §1.5 Server, Tauri & CLI Wiring
1. **`apps/server`:** Register `POST /api/reports/path-schematics`, `POST /api/reports/module-schematic`, `POST /api/runs/diff`.
2. **`apps/desktop/src-tauri`:** Register `get_path_schematics`, `get_module_schematic`, `diff_runs` (with Tauri mock-runtime integration test covering exact UI argument names!).
3. **`apps/cli`:** Add `openhighway path-schematic <project> [--run-id <id>] [--max-paths 12] [--json]` and `openhighway diff <project> <base_run_id> <compare_run_id> [--json]`, both conforming to v0.9.17 `--json` error output (`{"error": "..."}` on stdout + exit code `1`).

---

## §2. Frontend Scope (`feat/v120-schematic-diff-ui`)

**Allowed paths:** `apps/desktop/ui/**` (EXCLUDING `apps/desktop/ui/src/contracts/protocol.ts` and `apps/desktop/ui/src/WaveViewer.tsx`).  
**CRITICAL INVARIANT:** Do **NOT** modify the existing 2D `Frame` component's pan/zoom reprojection loop in `apps/desktop/ui/src/Layout.tsx`.

### §2.1 Client Transport & Mock Client (`transport/client.ts`, `transport/mockClient.ts`)
1. Add to `OpenHighwayClient`:
   - `getPathSchematics(req: PathSchematicsRequest): Promise<PathSchematicsResponse>`
   - `getModuleSchematic(req: ModuleSchematicRequest): Promise<ModuleSchematicResponse>`
   - `diffRuns(req: RunDiffRequest): Promise<RunDiffResponse>`
2. Implement across `TauriTransport`, `HttpTransport`, and `MockTransport` (realistic multi-stage SKY130 critical timing paths with `DFF → NAND → AOI → BUF → DFF`, bottleneck stage, DEF coordinates & RTL line hints; synthesized module gate connectivity graph; and realistic digital + analog Run Diff including a calibrated `seed_noise` / `within_noise` case!).

### §2.2 Interactive Critical Path & Gate-Level Schematic Viewer (`PathSchematicViewer.tsx`, `schematicSymbols.tsx`, `schematic.css`)
1. **Seamless Navigation & Entry Points:**
   - Upgrade `NetlistInspector.tsx` (Layout → `Netlist Inspector`) with a compact 3-view tab strip: **`Summary`** | **`Critical Path Schematic`** | **`Module Schematic`**.
   - In `Dashboard.tsx` / `DigitalSignoff.tsx` Critical Paths table, add a compact **`Schematic`** button on each path row that navigates to `Layout` → `Netlist Inspector` → `Critical Path Schematic` with that exact path selected!
2. **Interactive Critical Path Schematic Canvas:**
   - Path selector strip/list showing setup/hold badge, rank, slack (`ns`), corner, logic levels, and `startpoint → endpoint`.
   - Interactive pan/zoom/fit SVG schematic canvas rendering crisp IEEE logic symbols (`schematicSymbols.tsx`) in left-to-right signal-flow order:
     - Distinct recognizable vector shapes for `PortIn`, `PortOut`, `DFF` (with clock triangle), `Latch`, `BUF`, `INV` (with bubble), `AND`/`NAND`, `OR`/`NOR`, `XOR`/`XNOR`, `MUX`, `AOI/OAI`, `Adder`, `Macro`, and `Combo`.
     - Per-node delay label (`+0.54 ns`), arrival time (`1.34 ns`), proportional delay-share bar, and clear **red/amber bottleneck highlight** when `is_bottleneck == true`.
     - Per-edge net label, net delay, fanout badge, and Manhattan length (`µm`) when placed.
   - **Selected Stage Inspector & 4-Way Cross-Probing:**
     - Clicking any node displays full instance name, cell type, input/output pins, transition, cell delay, net delay, slew, cap, fanout, delay share %, and clickable cross-probe buttons:
       - **`Open RTL`** (when `rtl_file` is present → jumps to `Sources` at `rtl_file:rtl_line`)
       - **`Locate in 2D`** & **`Inspect in 3D`** (when `layout_bounds_um` is present → jumps to `Layout` focused on that cell's physical bounds in 2D or 3D!).
3. **Gate-Level Module Schematic Sub-View:**
   - Module dropdown + focus-instance filter + Refresh button rendering `ModuleSchematicResponse` as a clean layered left-to-right SVG gate graph with pan/zoom/fit, node click inspection, and RTL/Layout cross-probing.

### §2.3 Digital & Analog Run Diff Panel (`RunDiffPanel.tsx`, `runDiff.css`)
1. Integrated cleanly into `Dashboard.tsx` alongside the Run History / Comparison table (via a compact **`Run Diff`** mode/toggle visible whenever a project has `>= 2` runs — supports BOTH Digital and Analog projects!).
2. **Run Pickers & Header:**
   - `Baseline Run` and `Compare Run` dropdowns (defaulting to previous run vs selected/latest run) + **`Swap ⇄`** button.
   - Status pills: `Same sources` / `Sources changed`, PDK/Backend mismatch warning when applicable, and **`Seed noise band (N=...)`** info badge whenever `seed_noise` is present.
3. **Digital Diff Views:**
   - **PPA & Signoff Delta Cards/Table:** Base → Compare, signed Δ & Δ%, and color-coded verdict pill (`Improved`, `Regressed`, `Within noise`, `Unchanged`, `Changed`).
   - **Multi-Corner STA Timing Diff Table** (when `corner_timing` is non-empty).
   - **Critical Path ΔSlack Table** (filterable by `All`, `Regressions`, `New Violations`, `Fixed`) with clickable status badges.
4. **Analog Diff View:**
   - Per-PVT-corner pass/fail transition pills (`PASS → FAIL`, `FAIL → PASS`, `PASS`, `FAIL`) and metric delta tables (`DC Gain`, `UGBW`, `Phase Margin`, `Gain Margin`, `Power`, `Noise`, `Non-Sat MOSFETs`, custom specs).
5. **Config & Floorplan Diff Table:**
   - Collapsible/scrollable table showing every changed `config`, `floorplan`, or `project` parameter side-by-side (`Base` vs `Compare`).

---

## §3. Verification Gates

### Backend (`feat/v120-schematic-diff-backend`)
1. `cargo test --workspace` — 0 failures, 0 warnings (must include new unit & integration tests for OpenSTA stage/net schematic parsing across ORFS & LibreLane fixtures, cell symbol classification across PDKs, bottleneck detection, DEF coordinate & RTL line enrichment, synthesized Verilog module schematic parsing, Digital + Analog Run Diff, auto Seed-Noise band & `WithinNoise` verdict, HTTP endpoints, and CLI `path-schematic` & `diff` `--json` success/error tests).
2. `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` — 0 failures, 0 warnings (including `v120` command argument test).
3. `.github/workflows/release.yml` YAML validation passes and contains zero `ubuntu-22.04` hosted runner references.

### Frontend (`feat/v120-schematic-diff-ui`)
1. `npm run typecheck` — 0 errors.
2. `npm run build` — 0 chunk-size warnings.
3. All Node unit tests pass (including new `v120.test.mjs`).
4. All Chromium E2E regression scripts pass (including new `v120_browser.py` covering Critical Path Schematic, Module Schematic, RTL & 2D/3D Layout cross-probing, Digital + Analog Run Diff, `Swap`, Seed-Noise `Within noise` badge, and Config Diff).
5. `0px` horizontal overflow at `900px`, `1280px`, `1440px`, and `1600px`.
6. `0` extra 2D Layout renders; 2D pan/zoom reprojection preserved; `0` case-insensitive filename collisions.

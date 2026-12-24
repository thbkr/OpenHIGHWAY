# OpenHIGHWAY v0.4.0 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, config generation rules, and UI behaviors for **v0.4.0 (Interactive Macro & IO Pin Floorplan Editor, Multi-Clock Preflight & SDC Generator, High-Speed `slang` Deep RTL Scan, Liberty/PDK Cell Classification, Windows Docker Registry Lookup, & External Viewer Probe)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v040.rs` (+ additive `#[serde(default)]` `ProjectManifest.floorplan` and `RtlScanReport.detected_clocks`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Interactive Macro (SRAM/IP) & IO Pin Floorplan Editor

### 1.1 New APIs

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Parse `.lef` macro size & pins | `POST /api/floorplan/inspect-lef` (`InspectMacroLefRequest`) | `inspect_macro_lef { req }` | `MacroLefInfo` |
| Validate macro & IO floorplan | `POST /api/floorplan/validate` (`FloorplanValidationRequest`) | `validate_floorplan { req }` | `FloorplanValidationResponse` |

### 1.2 Backend Semantics (`crates/openhighway-viz-core`, `openhighway-backend-orfs`, `openhighway-backend-librelane`)
- **`inspect_macro_lef`:**
  - Parses standard LEF `MACRO <name>`, `CLASS`, `SIZE <w> BY <h> ;`, and `PIN <name>` (`DIRECTION`, `PORT` → `LAYER` + `RECT` bounding box) from a workspace-jailed `.lef` file.
  - Rejects path traversal outside workspace (`400`/`403`) or malformed/non-LEF files (`400`).
- **`validate_floorplan`:**
  - Pure, fast (`< 20ms`) geometric validator over `project.macros` and `project.floorplan`:
    - Verifies every `macro_placements[i].macro_name` exists in `project.macros` (`missing_macro_ref`, error) and referenced `.lef`/`.gds`/`.lib` paths exist in workspace (`missing_macro_file`, error).
    - Computes rotated macro bounding boxes (`N`/`S`/`FN`/`FS` keep `w × h`; `E`/`W`/`FE`/`FW` swap to `h × w`) and checks:
      - Macro outside core/die bounds (`macro_out_of_bounds`, error)
      - Overlapping macros or macro+halo keepout violations (`macro_overlap`, error)
      - Excessive macro coverage `> 70%` of core area (`high_macro_coverage`, warning)
      - Duplicate IO pin pattern assigned to multiple edges (`duplicate_pin_pattern`, warning)
      - Invalid orientation string (`invalid_orientation`, error)
    - Computes `macro_area_um2`, `core_area_um2`, and `macro_coverage_pct`.
- **ORFS `generate_config` integration (`crates/openhighway-backend-orfs`):**
  - When `project.macros` is non-empty: emit `ADDITIONAL_LEFS`, `ADDITIONAL_GDS`, and `ADDITIONAL_LIBS` in `config.mk` (validating safe paths).
  - When `project.floorplan` specifies `die_area_um` / `core_area_um`: honor them alongside/overwriting `die_area`/`core_area` config if unset.
  - When `floorplan.macro_placements` is non-empty: generate `macro_placement.tcl` in the config bundle (`place_macro -macro_name <inst> -location {<x> <y>} -orientation <orient>` + halo command when `halo_um` is set) and export `MACRO_PLACEMENT_TCL` in `config.mk`.
  - When `floorplan.io_pin_groups` is non-empty: generate `io_constraints.tcl` (`set_io_pin_constraint -region top/bottom/left/right:* -pin_names {...}`) and export `IO_CONSTRAINTS` in `config.mk`.
- **LibreLane `generate_config` integration (`crates/openhighway-backend-librelane`):**
  - When `project.macros` and/or `floorplan.macro_placements` are non-empty: emit LibreLane's `"MACROS"` object mapping each macro to its `gds`, `lef`, optional `lib`, and `instances` (`{ "<inst>": { "location": [x, y], "orientation": "<orient>" } }`), plus `"PL_MACRO_HALO"` when halo is specified.
  - When `floorplan.io_pin_groups` is non-empty: generate `pin_order.cfg` (`#N`, `#S`, `#E`, `#W` sections with patterns and optional `#@min_distance` / spacing) in the bundle and set `"FP_PIN_ORDER_CFG": "pin_order.cfg"` in `config.json`.

---

## 2. Multi-Clock Preflight Warning & Starter Multi-Clock `.sdc` Generator

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Generate starter multi-clock `.sdc` | `POST /api/rtl/generate-sdc` (`GenerateSdcRequest`) | `generate_starter_sdc { req }` | `GenerateSdcResponse` |

### Semantics (`crates/openhighway-rtl`)
- **`RtlScanReport.detected_clocks`:**
  - Populate ALL clock-like scalar input ports on `suggested_top_module` (ranked by `top::clock_port` priority: `clk`, `clock`, `clk_i`, `*_clk`, `aclk`, `spi_clk`, etc., excluding enables/resets/selects). `suggested_clock_port` remains `detected_clocks.first().cloned()`.
- **`preflight_project` Multi-Clock Warning:**
  - When `detected_clocks.len() >= 2` on `top_module` and neither `custom_sdc_file` (ORFS) nor `PNR_SDC_FILE` (LibreLane) is set:
    - Emit `PreflightIssue { severity: Warning, code: "multiple_clocks_without_sdc", title: "Multiple clock inputs detected without a custom SDC file", detail: "Detected clocks: <list>. Single-clock auto-generated SDC only constrains one clock; generate a multi-clock SDC file to define periods and async clock groups.", quick_fix: None }`.
- **`generate_starter_sdc`:**
  - Resolves `clock_ports` (from `req.clock_ports` or auto-detected clocks on `top_module`; errors cleanly with `400` if empty).
  - Writes a clean, well-commented starter `.sdc` to `req.output_path` (default `constraints/<top_module>.sdc`, jailed inside workspace, creating `constraints/` if needed; refuses overwrite only if invalid path, or overwrites safely if explicitly targeting starter path — document overwrite policy in §6).
  - Includes `create_clock -name <clk> -period <period> [get_ports {<clk>}]` for every clock, basic IO delay placeholders, and a commented `set_clock_groups -asynchronous -group ...` CDC section ready for the engineer to tune.

---

## 3. High-Speed `slang` Deep RTL Scan & Liberty/PDK Cell Classification

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Run compiler-accurate `slang` Deep Scan | `POST /api/rtl/deep-scan` (`DeepScanRequest`) | `deep_scan_rtl { req }` | `DeepScanResponse` |

### Semantics (`crates/openhighway-executor`, `crates/openhighway-rtl`, `crates/openhighway-reports`)
- **Tiered Speed-First Execution:**
  1. **SHA-256 Cache (`~1ms`):** Hash ordered source/header file contents + `top_module` + `verilog_defines`/`VERILOG_DEFINES` + `verilog_top_params`. If `.openhighway-work/<project_id>/rtl-scan-cache/<hash>.json` exists and `!req.force_refresh`, return immediately with `cache_hit: true`!
  2. **Native / Sidecar `slang` (`~20–50ms`, zero Docker!):** Check next to the running executable (bundled sidecar `slang` / `slang.exe`) and on host `PATH` (using `locate` helper + `hide_console_window` on Windows). If present, invoke `slang --ast-json - --top <top>` (or equivalent fast elaboration flags) directly on the host!
  3. **Docker / SSH `slang` Fallback:** If no native `slang` exists, invoke `slang` inside `project.target` (checking `openroad/orfs` and `hpretl/iic-osic-tools` which already ship `slang`), then cache the JSON result.
  4. **Rust Fallback:** If `slang` is unavailable anywhere, fall back to `openhighway-rtl::scan_files` returning `engine: "rust_fallback"` with a clear warning explaining how to enable compiler-accurate `slang` Deep Scan.
- **What `slang` Deep Scan resolves accurately:**
  - Expands all preprocessor macros (`define`, function-like macros) and `` `include `` files.
  - Resolves `typedef struct packed`, package parameters, `$clog2`, and `generate` blocks for **exact `estimated_io_pins`**, `top_parameters`, `detected_modules`, and `detected_clocks`.
- **Liberty / PDK Cell Classification (`crates/openhighway-reports` + `schemas/pdk/*.yaml`):**
  - Prefer Liberty-backed OpenROAD/Yosys `design__instance__count__seq` for `NetlistSummary.sequential_count` when present in `metadata.json`.
  - Allow optional declarative `cell_categories` patterns in `schemas/pdk/*.yaml` (e.g. `sequential`, `buffer`, `macro`) so custom PDKs classify cells accurately without changing Rust code.

---

## 4. Windows Docker Path Lookup & External Viewer Availability Probe

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Check locally installed external viewers | `GET /api/viewers/status` | `check_external_viewers` | `ExternalViewerStatus[]` |

### Semantics
1. **Windows Docker Desktop & Live Registry `Path` Fallback (`crates/openhighway-runtime/src/locate.rs`):**
   - Add **`%LOCALAPPDATA%\Programs\DockerDesktop\resources\bin\docker.exe`** (real per-user Docker Desktop Windows install path!) to `docker_locations` ahead of legacy guesses.
   - On `#[cfg(windows)]`, when `docker.exe` or `ssh.exe` is not found in the current process `PATH` (for example right after launching from the MSI installer!), also read the live Windows Registry `Path` values (`HKCU\Environment` and `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`, expanding `%...%` env vars safely, with `hide_console_window` if using `reg.exe` or via Win32 API) and search those directories before falling back to static locations!
2. **External Viewer Probe (`crates/openhighway-workspace` + `server` + `src-tauri`):**
   - `check_external_viewers` checks all 4 `ExternalViewerKind`s (`open_road_gui`, `k_layout`, `surfer`, `xschem`) locally on the host machine (using `PATH` + standard Windows/macOS install locations for KLayout, Surfer, Xschem, OpenROAD — never blocking or spawning GUI windows) and returns `Vec<ExternalViewerStatus>` with `available`, `path`, and a helpful `hint` (e.g., for `open_road_gui` when unavailable on Windows: `"OpenROAD runs inside Docker — use built-in Layout Viewer or Netlist Inspector"`).

---

## 5. Interactive Floorplan Editor, Multi-Clock SDC & Deep Scan UI Rules (`GPT`)

1. **Transport Client Updates (HTTP / Tauri IPC / Mock):**
   - `inspectMacroLef(req)` (`POST /api/floorplan/inspect-lef` / `inspect_macro_lef { req }`)
   - `validateFloorplan(req)` (`POST /api/floorplan/validate` / `validate_floorplan { req }`)
   - `generateStarterSdc(req)` (`POST /api/rtl/generate-sdc` / `generate_starter_sdc { req }`)
   - `deepScanRtl(req)` (`POST /api/rtl/deep-scan` / `deep_scan_rtl { req }`)
   - `checkExternalViewers()` (`GET /api/viewers/status` / `check_external_viewers`)
2. **Interactive Floorplan Editor (inside `Layout` tab mode toggle: `GDS/DEF Viewer` | `Floorplan Editor` | `Netlist Inspector`):**
   - **Never disturb `DocumentView`'s 0ms offscreen pan/zoom/Ruler** when switching modes or rendering GDS/DEF!
   - **Floorplan Canvas (2D interactive SVG/Canvas in µm coordinates):**
     - Shows Die rectangle, Core rectangle, snap grid, placed Macros (exact `width_um × height_um` from `inspectMacroLef`, orientation corner marker + pin ticks, translucent halo keepout box, red outline on overlap/out-of-bounds), and 4-edge IO Pin markers (`North`, `South`, `East`, `West`).
     - **Drag-to-move macros** with grid snap (`snap_grid_um`), **Rotate (`R`) / Flip (`H`/`V`)** cycling valid orientations (`N`, `S`, `FN`, `FS`, `E`, `W`, `FE`, `FW`), Lock toggle, and numeric `X / Y / Halo` inspector inputs.
     - **Macro Library Panel:** Add/remove `ProjectManifest.macros` (`.lef`, `.gds`, `.lib` file pickers; automatically calls `inspectMacroLef` on `.lef` selection) and `+ Place Instance` button.
     - **IO Pin Edge Editor:** Assign top-level ports (or regex patterns) to `North` / `South` / `East` / `West` edges, reorder within each edge, and adjust spacing multiplier.
     - **Live Validation Bar:** Debounced `validateFloorplan({ project })` showing macro coverage %, error/warning badges (`macro_overlap`, `macro_out_of_bounds`, etc.), and live preview of generated `macro_placement.tcl`/`io_constraints.tcl` (ORFS) or `pin_order.cfg`/`config.json` (LibreLane) in `Flow Config`!
     - Saves cleanly into `project.macros` + `project.floorplan` (marks project dirty → saved in `.ohw`).
3. **Multi-Clock Preflight & One-Click Starter SDC UI:**
   - When `preflight_project` returns `multiple_clocks_without_sdc` (or `RtlScanReport.detected_clocks.length >= 2` with no custom SDC), show a prominent **`Generate Multi-Clock SDC`** button.
   - Clicking it calls `generateStarterSdc({ project })`, binds `custom_sdc_file` (ORFS) or `PNR_SDC_FILE` (LibreLane) to the generated path, refreshes workspace files, and opens the new `.sdc` file directly in `Sources` CodeMirror!
4. **High-Speed `Deep Scan (slang)` Button (`Sources` / `Flow Config`):**
   - Add a **`Deep Scan (slang)`** button alongside `Auto-Detect RTL` calling `deepScanRtl({ project })`.
   - Displays a subtle engine/speed badge (`slang native · 28 ms` / `slang docker · cached` / `Rust fallback`), exact elaborated IO pin count, detected clocks list, and offers to apply updated top module / parameters / clock warnings.
5. **External Viewer Availability Cleanup (`Layout.tsx`):**
   - Call `checkExternalViewers()` once on mount.
   - Disable unavailable external viewer buttons (e.g. `OpenROAD GUI` when OpenROAD is only in Docker on Windows) with a clear `title` tooltip (`status.hint`) instead of letting users click them and hit `not found: OpenROAD is not installed on this computer` error banners!

---

## 6. Ownership Boundaries & Language Policy (`AGENTS.md`)
- **Claude (`feat/v040-floorplan-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`, `schemas/pdk/*.yaml`). Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v040.rs`.
- **GPT (`feat/v040-floorplan-ui`):** `apps/desktop/ui/**` only. Never touches Rust files or `apps/desktop/ui/src/contracts/protocol.ts`.
- **Language Policy:** Write ALL commit messages, PR titles/descriptions, documentation updates, and code comments strictly in **English**.

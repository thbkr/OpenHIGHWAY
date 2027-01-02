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

---

## 7. Implementation Notes (Backend)

What the types do not tell.

### Floorplan validation
- `DIE_AREA`/`CORE_AREA` in `project.config` win over `floorplan.die_area_um`/`core_area_um`. If both are set and differ, there is the warning `die_area_conflict`. The core area of the plan only counts together with the die area that it belongs to. Without a core area, macros are checked against the die, and `core_area_um2` is the area of the die.
- `[x_um, y_um]` is the lower-left corner of the macro **after** turning it. `halo_um` is `[left, bottom, right, top]` of the die, and does not turn with the macro.
- A macro inside of the halo of another one is a `macro_overlap`. Halos may overlap each other. Every overlap is reported twice, once for each instance, so that both can be marked.
- Codes beyond those in §1.2. Errors: `invalid_die_area`, `duplicate_instance`, `invalid_instance_name`, `invalid_halo`, `invalid_macro_name`, `duplicate_macro`, `invalid_macro_lef`, `invalid_pin_spacing` and `invalid_pin_pattern`. Warnings: `missing_die_area`, `die_area_conflict` and `macro_name_mismatch`.
- `missing_macro_file` is only a warning if the GDS path is empty, or if the path is absolute, such as a file of a PDK in a container, which cannot be checked from here.
- `MacroReference.name` has to be the name of the module in the RTL, which is the name after `MACRO` in the LEF. If a LEF has several macros, `inspect_macro_lef` returns the one that is named like the file, or else the first one.
- `generate_config` rejects what the validator calls an error if it could not be written safely, such as special characters in names. It does not check whether macros overlap.

### Pin patterns
- They are for whole names, and one of: a port (`data` stands for all of its bits), a bit or a range (`data[3]`, `data[7:0]`, `data[*]`), a glob (`data_*`), or else a regular expression (`data_[io]`).
- A port that matches several patterns goes to the most specific one, and among equals to the first one. Ports without a pattern may be placed anywhere (ORFS), or go to the first free edge in the order south, north, west, east (LibreLane).

### ORFS files
- `macro_placement.tcl` has the names that OpenROAD uses for orientations (`N` is `R0`, `FN` is `MY`, `FS` is `MX`, and so on). OpenROAD snaps macros to the routing tracks, so they may end up a few nanometers away.
- Instances in other modules or generate blocks may be written as in RTL (`g_bank[0].u_ram`) or with slashes (`u_bank/u_ram`). The script looks for the name that synthesis has given them.
- Macros that are not in `macro_placements` are placed by OpenROAD.
- `spacing_multiplier` is a multiple of the default distance of two tracks. OpenROAD has one distance for all edges, so the largest one counts.
- Moving macros or pins keeps the synthesis. Only the stages from the floorplan on run again.

### LibreLane files
- The configuration has `"FP_PIN_ORDER_CFG": "dir::pin_order.cfg"`, since a path without `dir::` would be relative to the project. The distance is `@min_distance`, because LibreLane takes `#@min_distance` for the name of an edge.
- LibreLane has one halo for all macros. The largest one counts, as `PL_MACRO_HALO` and, for LibreLane 3, as `FP_MACRO_HORIZONTAL_HALO` and `FP_MACRO_VERTICAL_HALO`.
- `ERRORS_ON_UNMATCHED_IO` is `none`, and the last section of `pin_order.cfg` has a pattern for all other ports: `io_place.py` of LibreLane 3.1 crashes if a port has no edge.
- Every macro needs a GDS file, and an instance in RTL needs a module. Add a file with an empty `(* blackbox *)` module to the sources if there is no Verilog view.

### What the user still has to do for macros
- **Since v0.4.1, the power connections of macros are generated**, see `docs/V041_CONTRACT.md`, §5. The following is only for macros without `power` settings.
- **Connecting the power of macros is not generated.** Whether the power grid of the platform fits depends on the macro. For ORFS, set `PDN_TCL` in `extra_mk_vars`. For LibreLane, set `PDN_MACRO_CONNECTIONS` in `extra_json`, and the straps if they do not cross the macro. Otherwise, the flow may end in the power grid (`PDN-0217`) or in the IR drop report.

### Starter SDC
- **Overwriting:** if the file exists with another content, it is first renamed to `<path>.bak`, or `.bak2` and so on. Nothing is lost if an edited file is generated again. The same content is not written again.
- `output_path` must end with `.sdc` and have no spaces or special characters. Everything else fails with `400`.
- Times are in the unit of the libraries, which is ps for `asap7`. The period is `default_period_ns`, or that of the project, or 10 ns, for every clock.
- `set_clock_groups` is a comment: until it is enabled, paths between the clocks are checked like all others.
- `multiple_clocks_without_sdc` also stays away if `SDC_FILE` is in `extra_mk_vars` or `PNR_SDC_FILE` is in `extra_json`.

### Deep Scan
- `rtl_files`, `package_files`, `testbench_files` and `sim_helper_files` come from the Rust scan with every engine.
- `engine` is `slang_native` for a `slang` next to the application, in `tool_root` of a local target, or on `PATH`. It is `slang_docker` for the execution target, **also over SSH**. A cached result has the engine that made it, and `duration_ms` of the lookup.
- `openroad/orfs` has slang only as a plugin of Yosys, which cannot read designs with macros that have no Verilog. Projects with that image use `hpretl/iic-osic-tools` for the scan if it is installed, and the Rust fallback otherwise.
- Results of a design with errors are returned with a warning, but not cached. The Rust fallback is not cached either, so that a newly installed slang is used at once. If slang does not get as far as the top module, the result is the Rust fallback with the message of slang.
- Files that are only named by `` `include `` count for the hash as well. If a source is only on the SSH server, nothing is cached.
- `default_value` is the evaluated value (`32` for `` `BUS_W(4) ``). For parameters in `verilog_top_params`, it is the value that the project sets, so that the values can be written back there. `estimated_io_pins` is for the same values. Text and structures are shown as slang prints them, and cannot be used in `verilog_top_params`.
- Ports that are interfaces are not counted, and there is a warning that lists them. Modules without a definition, such as memories, are not an error.
- slang writes all of the design before it is read. A small design takes about 10 ms, or 0.5 to 1 s in a container. CVA6 with 166 files takes 4.5 s, and 50 ms from the cache.

### Cell classification
- `NetlistSummary.sequential_count` is, in this order: `design__instance__count__seq` or the sequential class in `metadata.json` (ORFS) or `state_out.json` (LibreLane), if that is newer than the netlist; or the number of cells with the category `sequential`. The first one is only there after later stages have run, so the number may change slightly between them.
- `cell_categories` in `schemas/pdk/*.yaml` has lists of patterns for `sequential`, `macro`, `buffer`, `other` and `combinational`. `*` is any text, `?` is one character, and case does not matter. The first category in this order counts. Cells without a pattern are classified by their name as before.
- **Custom PDKs:** the application reads `schemas/pdk/*.yaml` in the workspace first, and then the included ones. `id` or one of the `aliases` has to be the PDK of the project. A file that is not valid makes the netlist summary fail with a message that names it.

### Docker, SSH and viewers
- Programs are looked for on `PATH`, then on the current `Path` in the registry (machine, then user), and then at the known locations. The registry is read with the Win32 API, so no process is started. On macOS, the directories of Homebrew take the place of the registry.
- `check_external_viewers` returns all four viewers in the order of `ExternalViewerKind`, and starts nothing. `open_external_viewer` uses the same search. The server answers for its own computer.

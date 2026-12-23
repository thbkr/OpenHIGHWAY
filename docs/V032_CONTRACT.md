# OpenHIGHWAY v0.3.2 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend configuration knobs, HTTP routes, Tauri commands, and response shapes for **v0.3.2 (Pro ASIC Controls, Deep PPA Reports, Layout PDK Layers/Ruler, & Real-World RTL Ergonomics)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v032.rs` (+ optional `name` and `category` on `LayerInfo` in `crates/openhighway-viz-core/src/document.rs`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Pro ASIC Flow Controls & Escape Hatches (`ORFS` + `LibreLane`)

All new knobs live inside each backend's `ConfigSchema` so they render automatically in `Flow Config` and preview live in `config.mk` / `config.json`.

### 1.1 ORFS (`crates/openhighway-backend-orfs`)
| Key | Type | Advanced | Generated Output / Semantics |
| :--- | :--- | :--- | :--- |
| `verilog_top_params` | `string` (opt) | true | Space-separated `NAME=VALUE` pairs → `export VERILOG_TOP_PARAMS = ...` (validated against shell/Make injection). |
| `verilog_defines` | `string` (opt) | true | Space-separated `NAME` or `NAME=VALUE` defines → `export VERILOG_DEFINES = -D...`. |
| `synth_hierarchical` | `boolean` (default `false`) | true | When `true`, emits `export SYNTH_HIERARCHICAL = 1`. |
| `custom_sdc_file` | `string` (opt) | true | Workspace-relative `.sdc` path; when set, `export SDC_FILE = <path>` and omit auto-generated `constraint.sdc` from bundle. |
| `core_aspect_ratio` | `float` (`0.2..5.0`, opt) | true | Emits `export CORE_ASPECT_RATIO = ...` when `die_area` is unset. |
| `core_margin` | `float` (`0.0..500.0` µm, opt) | true | Emits `export CORE_MARGIN = ...` when `die_area` is unset. |
| `min_routing_layer` / `max_routing_layer` | `string` (opt) | true | Validated layer identifiers → `export MIN_ROUTING_LAYER` / `MAX_ROUTING_LAYER`. |
| `routing_layer_adjustment` | `float` (`0.0..0.95`, opt) | true | Emits `export ROUTING_LAYER_ADJUSTMENT = ...`. |
| `tns_end_percent` | `integer` (`0..100`, opt) | true | Emits `export TNS_END_PERCENT = ...`. |
| `setup_slack_margin` / `hold_slack_margin` | `float` (`0.0..50.0` ns, opt) | true | Emits `export SETUP_SLACK_MARGIN` / `HOLD_SLACK_MARGIN` (converted to PDK SDC time unit). |
| `extra_mk_vars` | `key_value_map` (opt) | true | **Escape Hatch**: validated `KEY = VALUE` pairs (uppercase identifier keys, single-line safe values without shell command substitution `$()` / backticks / newlines) emitted at the end of `config.mk`. |

### 1.2 LibreLane (`crates/openhighway-backend-librelane`)
| Key | Type | Advanced | Generated Output / Semantics |
| :--- | :--- | :--- | :--- |
| `VERILOG_DEFINES` | `string` (opt) | true | Space-separated defines → `"VERILOG_DEFINES": [...]` JSON array. |
| `SYNTH_NO_FLAT` | `boolean` (default `false`) | true | When `true`, emits `"SYNTH_NO_FLAT": true`. |
| `SYNTH_STRATEGY` | `enum` (opt) | true | `""` (PDK default), `"AREA 0"`..`"AREA 3"`, `"DELAY 0"`..`"DELAY 4"`. |
| `PNR_SDC_FILE` | `string` (opt) | true | Workspace-relative `.sdc` path → `"PNR_SDC_FILE": "<path>"`. |
| `FP_ASPECT_RATIO` | `float` (`0.2..5.0`, opt) | true | Emitted when `DIE_AREA` is unset. |
| `GRT_ADJUSTMENT` | `float` (`0.0..0.95`, opt) | true | Emits `"GRT_ADJUSTMENT": <num>`. |
| `RT_MIN_LAYER` / `RT_MAX_LAYER` | `string` (opt) | true | Validated layer identifiers → `"RT_MIN_LAYER"` / `"RT_MAX_LAYER"`. |
| `GRT_REPAIR_ANTENNAS` | `enum` (`"default"`, `"true"`, `"false"`) | true | When `"true"`/`"false"`, emits boolean `"GRT_REPAIR_ANTENNAS"`. |
| `RUN_MAGIC_DRC` / `RUN_KLAYOUT_DRC` / `RUN_LVS` | `enum` (`"default"`, `"true"`, `"false"`) | true | Fast DSE signoff toggle; emits boolean override when not `"default"`. |
| `extra_json` | `key_value_map` (opt) | true | **Escape Hatch**: validated top-level JSON key-value overrides merged into `config.json` (must not overwrite `DESIGN_NAME` or `VERILOG_FILES` with invalid types). |

---

## 2. Deep PPA Design Reports (Critical Paths Top-N, Hierarchy Area, 3-Way Power)

- Backend parses OpenSTA timing/power reports and Yosys `stat` / hierarchy reports from `.openhighway-work/<project_id>/` (supporting both ORFS and LibreLane report formats) and returns `DesignReport`.
- When a digital run finishes, backend may also attach summary `design_report` inside `RunMetrics.extra["design_report"]` (optional; `get_design_report` is the canonical API and works even after app restart).
- Returns an empty `DesignReport` (`critical_paths: []`, `hierarchy_area: []`, `power: null`) with HTTP `200` if no run reports exist yet.

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Fetch detailed PPA report | `GET /api/project/{project_id}/report` | `get_design_report { projectId }` | `DesignReport` |

---

## 3. Layout Viewer — PDK Layer Names, Categories & Ruler

- `LayerInfo` (`GET /api/viz/document`, Tauri `describe_layout`) now includes optional `name?: string | null` and `category?: string | null`:
  - Backend populates human-readable names & categories for SKY130 (`li1`, `met1`..`met5`, `via`..`via4`, `poly`, `diff`, `prBoundary`, etc.), ASAP7, IHP SG13G2, GF180, Nangate45, and DEF virtual layers (`10000/0..4`: `Core area`, `Fill / tap`, `Cells`, `Macros`, `Pins`).
  - `category` values: `"routing"`, `"via"`, `"device"`, `"cells"`, `"boundary"`, `"other"`.
- UI (`Layout.tsx`) displays `name` alongside `layer/datatype`, adds 1-click layer presets (`All`, `Routing`, `Cells`, `Boundary`), and adds an interactive **Ruler (`R`)** measurement tool (`Δx`, `Δy`, Euclidean distance in `µm`) drawn on the overlay canvas without disturbing the 0ms pan/zoom reprojection path.

---

## 4. Real-World RTL Ergonomics (Auto-Scan, Filelist `.f`, Batch Import, Preflight, Clean & Reveal)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Auto-scan RTL hierarchy & suggestions | `POST /api/rtl/scan` (`RtlScanRequest`) | `scan_rtl_project { req }` | `RtlScanReport` |
| Parse `.f` filelist into ordered sources | `POST /api/rtl/import-filelist` (`ImportFilelistRequest`) | `import_filelist { req }` | `ImportFilelistResponse` |
| Batch-copy files/folders into workspace | `POST /api/files/import` (`ImportFilesRequest`) | `import_files_to_workspace { req }` | `ImportFilesResponse` |
| Run instant pre-flow Preflight checks | `POST /api/project/preflight` (`PreflightRequest`) | `preflight_project { req }` | `PreflightResponse` |
| Clean `.openhighway-work/<project_id>` artifacts | `POST /api/project/{project_id}/clean?keep_history=true` | `clean_project_work { projectId, keepHistory }` | `CleanWorkResponse` |
| Reveal path in OS Explorer / Finder | `POST /api/files/reveal` `{ path }` | `reveal_in_file_manager { path }` | `RevealPathResponse` |

### Semantics & Security Rules
- **`scan_rtl_project`:**
  - Scans `.v`, `.sv`, `.svh`, `.vh` files under `req.paths` (or the active workspace when empty; skips `.git`, `.openhighway-work`, `node_modules`, `target`, `.venv`).
  - Classifies files into `package_files` (`package ...;`, `*_pkg.sv`, `*.svh`), `testbench_files` (`tb_*`, `*_tb.*`, `*testbench*`, or 0-port modules using `initial` + `$finish`/`$dumpvars`), `sim_helper_files` (`*assertion*`, `*scoreboard*`, or files containing `assert property`), and `rtl_files` (packages ordered first, followed by remaining synthesizable RTL!).
  - Infers `suggested_top_module` (RTL module not instantiated by any other RTL module), `suggested_clock_port` (input port matching `clk`/`clock`/`i_clk`/`*_clk`), `top_parameters`, `estimated_io_pins`, and `detected_modules`.
- **`import_filelist`:**
  - Parses standard `.f` files relative to the `.f` file's parent directory (or workspace root), strips `//` and `#` comments, handles `+incdir+<dir>`, `+define+<def>`, `-D<def>`, and rejects path escapes outside the workspace (`400`/`403`).
- **`import_files_to_workspace`:**
  - In Tauri desktop mode (`ProjectScope::AnyLocation`), copies selected host files and directories (recursively, skipping hidden/build dirs) into jailed `target_dir` inside the active workspace without overwriting unrelated files unless matching name (or returns `skipped` with reason / safe copy). In HTTP mode, jails both source and destination to workspace.
- **`preflight_project`:**
  - Pure, fast (`< 20ms`) pre-run validation checking: missing source files (`error`), testbench/assertion/scoreboard accidentally in `source_files` (`warning`), package file ordered after referencing modules (`warning`), `top_module` not found in `source_files` (`error` for digital), `clock_port` not found on `top_module` (`warning`), and high estimated IO pin count (`>= 250` pins) with no explicit `die_area`/`DIE_AREA` (`warning`).
- **`clean_project_work`:**
  - Deletes build artifacts under `.openhighway-work/<project_id>` (preserving `runs.json` and `sweeps.json` when `keep_history` is `true`, default `true`). Rejects with `409` if a run or sweep for that project is currently active.
- **`reveal_in_file_manager`:**
  - Opens the workspace-relative path (or workspace root when `""`) in the OS file manager (`explorer` on Windows, `open -R` / `open` on macOS, `xdg-open` on Linux), strictly jailed inside the active workspace.

---

## 5. Ownership Boundaries (`AGENTS.md`)
- **Claude (`feat/v032-pro-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`). Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v032.rs`.
- **GPT (`feat/v032-pro-ui`):** `apps/desktop/ui/**` only (Editable Project Name + Top Module datalist, Batch Import + `.f` Import + Auto-Detect RTL wizard/bar, Preflight warnings, Clean Work & Open in Explorer buttons, Deep PPA Report panels for Critical Paths / Module Area / 3-Way Power, Layout PDK Layer names + Presets + Ruler tool). Never touches Rust files or `apps/desktop/ui/src/contracts/protocol.ts`.

# OpenHIGHWAY v0.3.3 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, file layouts, data contracts, and UI behaviors for **v0.3.3 (Vivado-Grade Project Manager, Persistent Logs, Silent Windows Execution, Transparent RTL Sim, Built-in Synthesis/ODB Inspector, & Zero-Noise UX)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v033.rs` (+ additive backward-compatible fields on `ProjectManifest.sim_files`, `DigitalMetrics.{synth_area_um2, sequential_count}`, and `RtlSimRequest.source_files_override`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Vivado-Style Self-Contained Project Folder & Persistent Logs

### 1.1 Standard Project Folder Structure
Every project created via `create_project` owns a clean, user-chosen folder (`destination_dir`):

```text
<destination_dir>/
  <slug>.ohw               # Project manifest envelope (format_version = 1)
  sources/                 # Design RTL / SPICE sources (copied when copy_sources = true)
  sim/                     # Testbenches & simulation helpers (listed in project.sim_files)
  constraints/             # Custom SDC / pin constraints
  logs/                    # Persistent per-run logs:
                           #   <run_id>.jsonl (structured LogLine records, 1 JSON object/line)
                           #   <run_id>.log   (human-readable timestamped text log)
  outputs/                 # Key deliverables synced after runs (latest GDS, DEF, reports)
  .openhighway-work/       # Internal EDA scratch/tool workdir & runs.json/sweeps.json
```

### 1.2 New APIs: `create_project` & `get_run_logs`

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Create Vivado-style project | `POST /api/project/create` (`CreateProjectRequest`) | `create_project { req }` | `OpenedProject` |
| Load persisted logs for a run | `GET /api/runs/{project_id}/{run_id}/logs` | `get_run_logs { projectId, runId }` | `LogLine[]` |

### 1.3 Semantics & Security Rules
- **`create_project`:**
  - Validates `name` (non-empty) and `destination_dir`:
    - In desktop mode (`ProjectScope::AnyLocation`), allows creating `<destination_dir>` anywhere on disk (creating parent dirs as needed, rejecting system temp dirs or invalid paths) and switches the active workspace root to `<destination_dir>` just like `open_project`.
    - In HTTP mode, jails `destination_dir` inside the server workspace root.
  - Creates subdirectories `sources/`, `sim/`, `constraints/`, `logs/`, `outputs/`.
  - Generates a clean unique `project.id` from `<slug>` (NEVER reuses `demo-picorv32` or any template ID!).
  - When `import_paths` is non-empty:
    - Scans the provided files/folders (recursively skipping `.git`, `.openhighway-work`, `node_modules`, `target`).
    - Classifies files using `openhighway-rtl` (`package_files` + `rtl_files` → `sources/`, `testbench_files` + `sim_helper_files` → `sim/`, `.sdc`/`.xdc`/`.pcf` → `constraints/`).
    - When `copy_sources` is `true` (default): copies each file into its respective project subfolder (`sources/`, `sim/`, `constraints/`, preserving relative sub-paths on name collision) and records project-relative paths in `project.source_files` (packages ordered first!) and `project.sim_files`, plus setting `custom_sdc_file`/`PNR_SDC_FILE` if exactly one `.sdc` constraint was imported.
    - When `copy_sources` is `false`: references accessible paths in place (or copies only if outside workspace in HTTP mode).
    - Auto-fills `top_module` and `clock_port` from `openhighway-rtl` scan if omitted in `CreateProjectRequest`.
  - Default `target` when `req.target` is `None`:
    - On Windows: `ExecutionTargetConfig::Docker { image: "", mounts: [] }` (auto-selects backend image).
    - Elsewhere: `ExecutionTargetConfig::Local { tool_root: None }`.
  - Writes `<destination_dir>/<slug>.ohw`, registers in recent projects, and returns `OpenedProject { path, project, runs: [] }`.
- **Persistent Run Logs (`logs/` + `get_run_logs`):**
  - During `RunManager` flow execution (and RTL simulation if associated with a project), stream/flush every `LogLine` into `<workspace>/logs/<run_id>.jsonl` AND append a human-readable line (`[HH:MM:SS] [node_id] [severity] text`) to `<workspace>/logs/<run_id>.log`.
  - Also copy key final artifacts (final `.gds`, latest `.def`, `metadata.json` / key timing & DRC reports) into `<workspace>/outputs/<run_id>/` (or update `<workspace>/outputs/latest/`), best-effort without failing the run if absent.
  - `get_run_logs`: reads `<workspace>/logs/<run_id>.jsonl` (validating `run_id` has no path traversal), returning `Vec<LogLine>` (or `[]` with HTTP `200` if no log file exists for an older run).
  - `clean_project_work` with `keep_history = true` MUST preserve `logs/` and `runs.json`/`sweeps.json` (only deletes tool scratch inside `.openhighway-work/<project_id>`).

---

## 2. Silent Windows Subprocess Execution (`CREATE_NO_WINDOW`)

- On `#[cfg(windows)]`, every non-GUI child process spawned via `tokio::process::Command` or `std::process::Command` MUST set `.creation_flags(0x0800_0000)` (`CREATE_NO_WINDOW`) using `std::os::windows::process::CommandExt`.
- Covered crates & binaries:
  - `crates/openhighway-runtime` (`local`, `docker`, `ssh` — `docker info`, `docker inspect`, `docker run`, `docker rm`, `ssh`, `sh`, etc.)
  - `crates/openhighway-workspace` (`doctor.rs` probes and non-GUI tool checks)
  - `crates/openhighway-executor` (if any direct child processes exist)
- **Exception:** Interactive GUI launchers (`open_external_viewer`, `reveal_in_file_manager`) MUST NOT hide the launched GUI window (`explorer.exe`, `klayout`, etc.).
- Provide a small shared helper (e.g. `hide_console_window(cmd)`) so no callsite is missed.

---

## 3. Transparent Testbench → DUT Inspection & Explicit RTL Sim Sources

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Inspect testbenches & DUT mapping | `POST /api/sim/inspect` (`InspectTestbenchesRequest`) | `inspect_testbenches { req }` | `InspectTestbenchesResponse` |

### Semantics
- **`inspect_testbenches`:**
  - Discovers candidate testbench files from `project.sim_files`, `extra_paths`, and workspace RTL scan (`sim/`, `tb/`, `rtl/`, etc.).
  - Parses each testbench with `openhighway-rtl` to determine:
    - `top_module`: module declared inside the testbench file.
    - `instantiated_modules`: modules instantiated inside the testbench body.
    - `target_dut`: primary instantiated module that matches a synthesizable RTL module in the project (excluding sim helpers like scoreboards/assertions).
    - `recommended_sources`: **exact minimal dependency-ordered RTL closure** for `target_dut` (packages first, followed by `target_dut` and its transitive child modules, **eliminating duplicate-module conflicts** such as legacy stubs or unrelated modules). Falls back to `project.source_files` if DUT cannot be matched.
    - `recommended_helpers`: simulation helper files (e.g., `scoreboard`, `assertions`) whose modules are actually instantiated by this testbench.
    - `is_legacy`: `true` if path contains `legacy`, `old`, `stub`, `deprecated`, or `bak` (case-insensitive path segment/stem match).
    - `has_dumpfile`: `true` if the testbench references `$dumpfile` or `$dumpvars`.
    - `detected_plusargs`: unique plusarg names extracted from `$test$plusargs("NAME")` and `$value$plusargs("NAME=...", ...)`.
  - **Sorting order:** Non-legacy testbenches FIRST, with testbenches targeting `project.top_module` at the very top, followed by other active testbenches, and `is_legacy == true` testbenches LAST.
- **`RtlSimRequest.source_files_override`:**
  - In `crates/openhighway-executor/src/rtl_sim.rs`:
    - When `req.source_files_override` is `Some(list)` (even if empty, e.g., self-contained TB): compile `list` + `req.extra_sources` + `req.testbench_file` (deduplicated, preserving order) instead of `project.source_files`.
    - When `req.source_files_override` is `None`: keep existing behavior (`project.source_files` + `req.extra_sources` + `req.testbench_file`).

---

## 4. Built-in Synthesis / Netlist Inspector & Automatic `.odb` → `.def` Extraction

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Inspect synthesized gate netlist (`1_synth`) | `GET /api/project/{project_id}/netlist` | `get_netlist_summary { projectId }` | `NetlistSummary` |
| Extract physical `.odb` checkpoint to `.def` | `POST /api/viz/extract-odb` (`ExtractOdbDefRequest`) | `extract_odb_def { req }` | `ExtractOdbDefResponse` |

### Semantics
- **`get_netlist_summary`:**
  - Reads Yosys synthesis outputs in `.openhighway-work/<project_id>/` (ORFS `reports/**/synth_stat.txt`, `results/**/1_synth.v`, `metadata.json`; LibreLane `06-yosys-synthesis/reports/stat.json` / `stat.rpt` & netlist).
  - Populates `NetlistSummary`:
    - `total_instances`, `sequential_count` (FFs/latches: cells matching `df`, `dl`, `ff`, `latch`, `sdff`, or Yosys `$dff`/`$sdff` stats), `combinational_count = total_instances.saturating_sub(sequential_count)`, `cell_area_um2`.
    - `cell_types`: standard cell counts sorted descending by `count`, categorized as `"sequential"`, `"combinational"`, `"buffer"` (`buf`/`clkbuf`/`inv`/`dly`), `"macro"`, or `"other"`.
    - `modules`: hierarchical module breakdown (reusing `ModuleAreaEntry` from `openhighway-reports`).
    - `ports`: top-level input/output/inout ports with bit widths (from `1_synth.v` or RTL scan fallback).
  - Returns an empty `NetlistSummary` (`total_instances: 0`, `cell_types: []`, `modules: []`, `ports: []`) with HTTP `200` when no synthesis output exists yet.
- **`extract_odb_def`:**
  - Given a workspace-relative `.odb` checkpoint (`2_floorplan.odb` .. `6_final.odb`), first checks if a sibling `.def` already exists and is at least as new as the `.odb` — if so, returns it immediately (0ms cache hit!).
  - Rejects `1_synth.odb` (or any synth-only `.odb` with no physical die/floorplan) with a clear `400` message telling the user synthesis has no physical geometry and to use the built-in Netlist Inspector.
  - Otherwise runs OpenROAD headless on `req.project.target` (Local / Docker / SSH — silently without console popups on Windows!) executing `read_db <odb>; write_def <cached_def>` into `.openhighway-work/<project_id>/odb-cache/<stem>.def`, and returns `ExtractOdbDefResponse { def_path }`.

---

## 5. Synthesis Metrics in Overview & Run Comparison

- `DigitalMetrics` now includes:
  - `synth_area_um2: Option<f64>`
  - `sequential_count: Option<u64>`
- **ORFS (`crates/openhighway-backend-orfs/src/reports.rs`):**
  - Populate `synth_area_um2` from `synth__design__instance__area__stdcell` (or `synth__design__instance__area` / `design__instance__area` / `synth_stat.txt` chip area fallback).
  - Populate `instance_count` already right after `synth` (`synth__design__instance__count__stdcell` or `design__instance__count` or `synth_stat.txt`).
  - Populate `sequential_count` from `synth__design__instance__count__seq` / `design__instance__count__seq` or by summing FF/latch cell counts in `synth_stat.txt`.
- **LibreLane (`crates/openhighway-backend-librelane/src/reports.rs`):**
  - Populate `synth_area_um2` from `design__instance__area` / `design__instance__area__stdcell` after `synth`.
  - Populate `sequential_count` from `design__instance__count__seq` or Yosys `stat.json` sequential cell count.
- **UI (`Dashboard.tsx`):**
  - In **Overview KPI cards**: display `Synth Cell Area (µm²)`, `Instances`, and `Sequential (FFs)` prominently whenever present (even when `die_area_um2`, `WNS`, and `Fmax` are `null` right after `Synthesis`-only runs!).
  - In **Run Comparison** table: include `Instances`, `FFs`, and `Cell Area` (or fallback to `Synth Area` when `Die Area` is `null`) so synthesis-only runs are meaningful and comparable side-by-side!

---

## 6. Environment Doctor — Optional RTL Simulator Image Check

- In `crates/openhighway-workspace/src/doctor.rs`:
  - When `project.target` is `Docker` and `project.backend_id == "orfs"`, add an extra check:
    - `id: "docker_sim_image"`
    - `label: "RTL Simulator Image (optional)"`
    - If `hpretl/iic-osic-tools:latest` (or any `hpretl/iic-osic-tools:*` image) is installed locally: `status: "ok"`, detail noting `iverilog`/`Verilator`/`LibreLane`/`ngspice` are available.
    - If NOT installed: `status: "warning"` (MUST NOT set `report.ready = false`!), detail explaining that `openroad/orfs` handles synthesis/P&R, while `Run RTL Sim`, `LibreLane`, and `SPICE` require `hpretl/iic-osic-tools:latest`, with `command_hint: Some("docker pull hpretl/iic-osic-tools:latest")`.

---

## 7. Zero-Noise UX & Vivado-Style UI Rules (`GPT`)

1. **Eliminate Fake Demo Data in Live Modes (`tauri` and `http`):**
   - Do **NOT** auto-load `PicoRV32` (`demo-picorv32`), fake 10-run PPA history, `demo_soc`, or `demo_waveform` when the app starts in `tauri` or `http` mode with no open project!
   - Instead, show a clean **Vivado-style Start / Project Manager view** when no project is open:
     - **Create New Project** (primary CTA)
     - **Open Project (`.ohw`)**
     - **Recent Projects** list (with path, backend, PDK, last opened; click to open)
     - **Environment Doctor** quick button
   - Keep `mock` mode functional for offline browser development and automated UI tests (guarded strictly behind `mode === "mock"`).
2. **Replace `New from Template` with `Create New Project` Wizard Modal:**
   - Remove the `New from Template` button/modal.
   - Add a crisp **Create New Project** modal calling `createProject(req)`:
     - Project Name & Location folder picker (native folder picker in Tauri; relative path input in HTTP) with live preview of the resulting folder layout (`<dir>/<slug>.ohw`, `sources/`, `sim/`, `constraints/`, `logs/`, `outputs/`).
     - Domain (`Digital` / `Analog`), Backend (`ORFS` / `LibreLane` / `SPICE`), PDK, Execution Target (`Docker` default on Windows).
     - Optional initial RTL/Sim/Constraint file or folder import list + **"Copy sources into project" checkbox (checked by default)**.
     - On submit: creates the project, auto-detects `top_module`/`clock_port`, opens it immediately, and switches to the clean workbench with zero stale `PicoRV32` state!
3. **Vivado-Style 3-Group Sources Sidebar:**
   - In the `Sources` tab, organize project files clearly into:
     - **Design Sources** (`project.source_files`, with compile-order up/down + `Packages First`)
     - **Simulation Sources** (`project.sim_files`, with `+ Add Sim Files`)
     - **Constraints** (e.g. `custom_sdc_file` / `PNR_SDC_FILE` / files in `constraints/`)
   - Plus a collapsible/tabbed **Project Folder Browser** (`sources/`, `sim/`, `constraints/`, `logs/`, `outputs/`) and `Reveal in Explorer/Finder`.
4. **Redesigned `Run RTL Sim` Modal:**
   - Calls `inspectTestbenches({ project })` on open.
   - Shows each Testbench with its **Target DUT badge** (`tb_aer_frontend_a1.sv → aer_frontend_a1`), `legacy` badge (muted & sorted last), `$dumpfile` badge, and clickable `detected_plusargs` chips.
   - Displays an explicit **Compile Sources Checklist** (packages + DUT RTL + sim helpers) with checkboxes and a 1-click **"Auto-select DUT files"** button (populating `source_files_override` from `recommended_sources` and `extra_sources` from `recommended_helpers`), preventing accidental duplicate-module compilation!
5. **Built-in Synthesis Netlist Inspector & `.odb` Handling in `Layout` Tab:**
   - Clicking `1_synth` checkpoint (or opening Netlist Inspector) fetches `getNetlistSummary(project.id)` and renders a built-in **Synthesis Netlist Inspector** directly inside OpenHIGHWAY (KPI summary: Total Instances, Sequential FFs, Combinational, Cell Area; Standard Cell Type breakdown bar/table; Module Hierarchy table; Top Ports table) — no broken "Open in OpenROAD GUI" dead-end!
   - Clicking `2_floorplan.odb` .. `6_final.odb` when no `.def` is present automatically calls `extractOdbDef({ project, odb_path })` with a loading indicator and immediately renders the extracted `.def` on the high-speed canvas (retaining external viewer buttons as optional secondary actions).
   - **CRITICAL:** Preserve `Layout.tsx`'s 0ms offscreen canvas reprojection pan/zoom, non-dropping render pump, interactive LOD, and zero-extra-render Ruler!
6. **Persistent Run Logs in UI:**
   - Clicking any past run in `Dashboard` / `Run History` (or reopening a project after restart) calls `getRunLogs(project.id, run.run_id)` so the user can inspect the full log of any previous run inside the bottom Logs dock.

---

## 8. Ownership Boundaries (`AGENTS.md`)
- **Claude (`feat/v033-ux-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`). Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v033.rs`.
- **GPT (`feat/v033-ux-ui`):** `apps/desktop/ui/**` only. Never touches Rust files or `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 9. Implementation Notes (Backend)

### Projects
- The slug has lower-case letters, digits and `_`. The project id is `<slug>-<time>`, so it differs even if a project is created again with the same name.
- `create_project` never replaces a file. It answers `409` if `<slug>.ohw` exists, or if an imported file would replace one with other content. Everything is checked before the first file is written. An import path that does not exist is a `404`.
- Imported files are put directly into `sources/`, `sim/` and `constraints/`. Sub-directories are kept if two files have the same name (also if they only differ in case), if a source includes a file with a directory in front, or if the directory is named like `legacy` or `old`.
- A design file named like something old (`legacy`, `old`, `stub`, `deprecated`, `bak`) is copied but not listed in `source_files` if other imported files define all of its modules. With both, no tool compiles the design.
- `.h` and `.inc` files in imported folders are only taken if a source mentions them. A file that the user has chosen by itself is always copied to `sources/`, but only listed if it is a source.
- With `copy_sources = false`, files in the workspace are referenced in place. In the application, design sources from elsewhere are referenced by absolute path if the target is `Local`. Everything else is copied, because containers, SSH hosts and simulations only see the workspace.
- In HTTP mode, import paths have to be in the workspace of the server.
- Analog projects take netlists and schematics (`.spice`, `.sp`, `.cir`, `.sch`, ...) as sources. `top_module` is the name of the subcircuit if there is only one.

### Logs and outputs
- `logs/` and `outputs/` are in the workspace root. In the application, that is the directory of the project. The HTTP server has one workspace for all projects, so there they are next to the project directories. In both cases the paths in `project` are relative to the workspace root.
- Every run has its own `outputs/<run_id>/`. There is no `latest/`. It has the results of the stages that succeeded in this run: GDS, latest DEF, and reports. Points of a sweep have logs but no outputs.
- Next to a DEF there may be a file `<name>.def.cells` with the sizes of the cells. The viewer needs it.
- Nothing deletes old logs and outputs, also not `clean_project_work` with `keep_history = false`.
- Logs of simulations are in `logs/sim-<time>-<n>.*`. They are not in the list of runs.
- `get_run_logs` answers with at most 200,000 lines, the latest ones. A log that cannot be written is reported once in the log of the run, and does not stop it.

### Testbenches
- `detected_plusargs` are names without `+`. `RtlSimRequest.plusargs` needs the `+`, e.g. `+DUMP_VCD` or `+N_CYCLES=5`.
- `recommended_sources` is empty for a testbench that needs no other file. It is `project.source_files` only if modules are missing and there is no DUT.
- If several files define a module, the one in `project.source_files` and the one without a name like `legacy` are preferred. Headers are in the list as well, so that the simulator finds their directories.
- All testbenches in the workspace are listed, also those of other projects. Those in `project.sim_files` come first within their group.

### Netlist and layout databases
- Current ORFS versions call the netlist `1_2_yosys.v`, and older ones `1_synth.v`. Both are read.
- `ports` come from the netlist, so parameters are already applied.
- Inverters are in the category `buffer`, as in the table above. Latches are `sequential`, and clock gates are not.
- `odb-cache/` has `<stem>.def` for ORFS and `<step>-<stem>.def` for LibreLane, whose databases all have the same name. The cache is made again if the `.odb` changes. `clean_project_work` deletes it, and answers `409` during an extraction.
- A database with an empty die is refused with `400` as well, whatever its name.
- An extraction needs a target with OpenROAD. For a LibreLane project, that is `hpretl/iic-osic-tools`.

### Synthesis metrics
- `instance_count` is that of the synthesis only until later stages report theirs, which include fill and tap cells. `sequential_count` and `synth_area_um2` stay.

### Windows and Doctor
- The programs that `open_external_viewer` and `reveal_in_file_manager` start are not hidden. A test looks for other processes that are started without `hide_console_window`.
- The checks of the Environment Doctor are in `openhighway-executor`, because they use the runtimes. `docker_sim_image` only appears if the Docker daemon answers.

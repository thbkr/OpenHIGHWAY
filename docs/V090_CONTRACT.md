# OpenHIGHWAY v0.9.0 Master Architecture & Shared Contract

This document locks the shared core types, wire endpoints, ownership boundaries, wave schedule, and verification gates for **OpenHIGHWAY v0.9.0 — Hierarchical SoC, Native External Tools & Incremental ECO**.

---

## 0. Shared Core & Wire Contract (Locked on `origin/main` in `openhighway-core` & `protocol.ts`)

All new fields on existing structs use `#[serde(default, skip_serializing_if = "...")]` so existing `.ohw` files, persisted run histories, and exact JSON tests remain 100% backwards-compatible.

### 0.1 New Shared Types (`crates/openhighway-core/src/v090.rs` & `protocol.ts`)
- `MacroKind`: `"digital" | "analog" | "memory"` (`#[serde(rename_all = "snake_case")]`)
- `MacroReference.kind?: MacroKind | null` (`skip_serializing_if = "Option::is_none"`)
- `PackageDigitalMacroRequest` / `PackageDigitalMacroResponse`:
  - HTTP: `POST /api/digital/package-macro`
  - Tauri: `invoke("package_digital_macro", { req })`
- `FlowResumeOptions` (`from_node_id?`, `eco_tcl?`, `eco_sdc_path?`):
  - Extended additively onto `POST /api/flow/run`, Tauri `run_flow`, and `AppCommand::RunFlow`.
- `ExternalViewerLaunchOptions` (`pdk?`, `cell_name?`, `line?`):
  - Extended additively onto `POST /api/viewer/open` and Tauri `open_external_viewer`.
  - `ExternalViewerKind` extended with `"magic"` and `"vs_code"` (alongside `"open_road_gui"`, `"k_layout"`, `"surfer"`, `"xschem"`).
- `SchematicProbeKind` (`"device" | "net"`) & `SchematicProbeTarget` (`kind`, `name`, `spice_name?`, `bbox: [f64; 4]`):
  - Attached additively as `SchematicPreviewResponse.probes` (`skip_serializing_if = "Vec::is_empty"`).
- `LecRequest` additive fields: `hierarchical_blackbox?: boolean | null`, `use_svf_guidance?: boolean | null`.
- `LecResult` additive fields: `blackboxed_macros?: string[]`, `svf_guidance_used?: boolean | null`.
- `QuickFixAction::OpenPanel { panel: string, field?: string | null }`:
  - Stable panel IDs: `"analog_setup"`, `"macro_packager"`, `"cosim"`, `"floorplan"`, `"config"`, `"signoff"`, `"sources"`.
- `AppEvent::WorkspaceFilesChanged { paths: string[], timestamp: string }`:
  - Debounced (~150ms) notification broadcast on `/api/events` and Tauri event bus when external tools modify workspace files.

---

## 1. Wave 1 — Hierarchical SoC, Incremental ECO & Carried-Over Polish (`#138–#140`)

### 1.1 Wave 1 Backend (`feat/v090-w1-soc-eco-backend` — Claude, Rust Backend ONLY)
Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §4 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

1. **Digital Block Hard Macro Packager (`POST /api/digital/package-macro`, Tauri `package_digital_macro`):**
   - Package a completed digital run (ORFS `generate_abstract` / `write_abstract_lef` + `write_timing_model` or LibreLane `OpenROAD.WriteViews` / OpenROAD Tcl) into `<project_dir>/macros/<macro_name>/` (or custom `output_dir`) containing:
     - Abstract `.lef`, final `.gds`, extracted Liberty `.lib` file(s) (`lib_paths`), and clean Verilog blackbox stub `.bb.v` (with `(* blackbox *)` and accurate RTL/netlist port directions).
     - Ready-to-attach `MacroReference` with `kind: Some(MacroKind::Digital)` and auto-detected routable power/ground pins (`VPWR`/`VGND`, never `VPB`/`VNB`).
   - **Unified `MacroKind` in Mixed-Signal Tapeout (`#129` completion):**
     - When `MacroReference.kind == Some(MacroKind::Digital)` or `Some(MacroKind::Memory)`, Mixed-Signal Tapeout does NOT require Analog DRC/LVS for that macro (only macros with `kind == Some(MacroKind::Analog)` or unclassified non-memory analog macros require Analog DRC/LVS).
     - `PackageAnalogMacroResponse.macro_reference` sets `kind: Some(MacroKind::Analog)`.
2. **SVF Synthesis Guidance & Hierarchical Formal LEC (`crates/openhighway-executor/src/lec/`):**
   - **Hierarchical Blackbox Mode (`hierarchical_blackbox`, default `true` when `project.macros` is non-empty):**
     - Automatically blackboxes attached hard macros (digital & analog) using their `.bb.v` stubs (or generated module headers from LEF/netlist when `.bb.v` is absent) in both golden RTL and gate-level netlist so top-level SoC LEC proves glue logic and interconnect in seconds without flattening sub-macros.
     - Populate `LecResult.blackboxed_macros`.
   - **SVF / FSM Encoding Guidance (`use_svf_guidance`, default `true`):**
     - During ORFS/LibreLane synthesis (and when inspecting synthesis logs/artifacts), capture Yosys FSM recoding / register-mapping guidance (`fsm_recode -encfile` / synthesis guidance artifacts in `.openhighway-work/<project_id>/lec/`) and feed it into `eqy` / `yosys_equiv` to reduce unproven register/FSM points.
     - Populate `LecResult.svf_guidance_used`.
3. **Incremental ECO & Stage Resume (`from_node_id`, `eco_tcl`, `eco_sdc_path` on `/api/flow/run` & Tauri `run_flow`):**
   - Validate that the requested `from_node_id` is a valid digital stage (`floorplan`, `place`, `cts`, `route`, `finish`) and that its required predecessor checkpoint (`.odb` / `.def` / `.sdc` in `.openhighway-work/<project_id>/`) exists for the active backend & PDK; return a clear `400` error if missing.
   - **ORFS:** Execute Make from `from_node_id` through `target_node_id` (skipping earlier stages while preserving prior `.odb` and reports), applying optional `eco_sdc_path` and/or executing `eco_tcl` cleanly before resuming.
   - **LibreLane:** Execute LibreLane with `--from <step>` (and `--to <step>`) + `--with-initial-state` pointing to the predecessor stage state, applying optional `eco_sdc_path` / `eco_tcl`.
   - Record resumed runs cleanly in `RunRecord` & snapshots without clobbering prior runs.
4. **Carried-Over Polish (`#138`, `#139`, `#140`):**
   - **`#139` (Auto-Tune Small Designs):** In `crates/openhighway-executor/src/auto_tune/`, consult `openhighway_rtl::small_design_utilization` when initializing/recovering utilization trials so small designs on `nangate45` (`5%`), `gf180` (`10%`), and `sky130hd` (`15%`) converge immediately instead of stopping at `20%`.
   - **`#140` (Macro Pin Direction Inference & LibreLane Diagnostic):**
     - In `crates/openhighway-executor/src/analog/package.rs`, infer default pin roles (`DigitalIn` / `DigitalOut` vs `AnalogIo`) from project RTL instantiations and standard pin naming conventions when explicit `pins` are omitted, preventing LibreLane `inout` synthesis failures.
     - In `crates/openhighway-diagnostics/`, detect LibreLane macro `inout` pin-direction synthesis failures (do NOT misattribute them as `"Error in the RTL"`) and emit a clear diagnostic with `QuickFixAction::OpenPanel { panel: "macro_packager", field: None }`.
   - **`#138` (`OpenPanel` Quick Fix):** In `spice.unknown_source`, emit `QuickFixAction::OpenPanel { panel: "analog_setup", field: Some("noise_input_source" | "dc_source") }` when the missing source is configured in Analog Setup (keeping `OpenFile` when written inside a netlist file).

### 1.2 Wave 1 Frontend (`feat/v090-w1-soc-eco-ui` — Codex or Claude, UI ONLY)
Strict ownership: `apps/desktop/ui/**` ONLY. **Never modify Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, `WaveViewer.tsx`, or core canvas / pan-zoom / offscreen reprojection / LOD / Ruler rendering in `Layout.tsx`.** Zero case-insensitive filename collisions under `apps/desktop/ui/src/**`.

1. **Client Transport & Mock Support (`client.ts`, `mockClient.ts`):**
   - Add `packageDigitalMacro(req: PackageDigitalMacroRequest)` on `OpenHighwayClient` (HTTP `POST /api/digital/package-macro`, Tauri `package_digital_macro`, and mock implementation).
   - Extend `runFlow(project, targetNodeId?, resume?: FlowResumeOptions)` on `OpenHighwayClient` (HTTP `/api/flow/run`, Tauri `run_flow`, and mock implementation).
   - Extend `lec` request/mock response with `hierarchical_blackbox`, `use_svf_guidance`, `blackboxed_macros`, and `svf_guidance_used`.
2. **Digital Block Hard Macro Packager UI (`DigitalSignoff.tsx`, `MacroDialog.tsx`, `Floorplan.tsx`):**
   - Add a `"Package Digital Macro"` action in Digital Signoff / Results (enabled when a completed digital run / GDS exists) that opens a clean dialog to configure `macro_name`, `output_dir` (default `<project_dir>/macros/<name>`), `generate_liberty`, and `include_blackbox_stub`, displays generated `.lef`/`.gds`/`.lib`/`.bb.v` artifacts & dimensions, and allows 1-click attach/copy for top-level SoC projects.
   - Display `MacroKind` badges (`Digital`, `Analog`, `Memory`) cleanly in the Floorplan / Macros list.
3. **Hierarchical LEC & SVF Guidance UI (`DigitalSignoff.tsx`):**
   - Add toggles for `"Hierarchical blackbox sub-macros"` (default ON when `project.macros.length > 0`) and `"Use SVF synthesis guidance"` (default ON) in the LEC panel/modal.
   - Show `blackboxed_macros` chips and `"SVF guided"` badge on `LecResult`.
4. **Incremental ECO & `"Resume from stage"` UI (`FlowPanels.tsx`, `App.tsx`, `useFlow.ts`):**
   - In the Flow Navigator, offer `"Resume from <Stage>"` on digital stages (`floorplan`, `place`, `cts`, `route`, `finish`) whenever a valid predecessor `StageCheckpoint` exists for the current project.
   - Add an `"Incremental ECO & Resume"` modal/drawer allowing the user to pick the starting stage, optionally specify an updated SDC file (`eco_sdc_path`) or inline OpenROAD ECO Tcl (`eco_tcl`), and launch `runFlow(project, targetNodeId, { from_node_id, eco_tcl, eco_sdc_path })`.
5. **`QuickFixAction::OpenPanel` Wiring (`App.tsx`, `Diagnostics.tsx`, `FlowPanels.tsx`, `Preflight.tsx`):**
   - Handle `action.kind === "open_panel"` cleanly across failure banners, Diagnostics, and Preflight:
     - `"analog_setup"` → navigate to Flow Config / Analog Setup section (and focus `field` if provided).
     - `"macro_packager"` → open the Hard Macro Packager dialog (`#140`).
     - `"cosim"`, `"floorplan"`, `"config"`, `"signoff"`, `"sources"` → navigate directly to the corresponding tab/panel.

---

## 2. Wave 2 — Native-Feeling External Tool Integration (`Xschem` · `KLayout` · `Magic` · `VS Code`)

### 2.1 Wave 2 Backend (`feat/v090-w2-native-tools-backend` — Claude, Rust Backend ONLY)
Strict ownership: Rust backend files only (zero `apps/desktop/ui/**` or breaking `openhighway-core` edits).

1. **Real-Time Workspace File Watcher (`crates/openhighway-workspace/src/watcher.rs`, `apps/server`, `apps/desktop/src-tauri`):**
   - Use Rust `notify` (`notify-debouncer-mini` or ~150ms debounce) watching the active workspace root while ignoring high-churn build internals (`.git/`, `node_modules/`, `target/`, `.openhighway-work/*/logs/`).
   - Emit `AppEvent::WorkspaceFilesChanged { paths, timestamp }` (workspace-relative normalized POSIX paths) over the existing `/api/events` WebSocket and Tauri event bus within `<200ms` of an external save.
2. **PDK-Context-Aware External Tool Launcher (`crates/openhighway-workspace/src/viewer.rs`, `apps/server`, `src-tauri`):**
   - Support `ExternalViewerKind::Magic` and `ExternalViewerKind::VsCode` in `external_viewers()` and `open_external_viewer(..., options: ExternalViewerLaunchOptions)`.
   - Auto-inject PDK context when launching:
     - `Xschem`: resolve PDK `xschemrc` (`PDK_ROOT/<pdk>/libs.tech/xschem/xschemrc`) and pass `--rcfile` + target `.sch`.
     - `KLayout`: resolve PDK `.lyp` (`PDK_ROOT/<pdk>/libs.tech/klayout/tech/<pdk>.lyp`) and pass `-l <lyp>` + target `.gds`/`.def`.
     - `Magic`: resolve PDK `.magicrc` (`PDK_ROOT/<pdk>/libs.tech/magic/<pdk>.magicrc`) and pass `-rcfile <magicrc>` + target `.mag`/`.gds`.
     - `VsCode`: invoke `code -g <abs_path>:<line>` (or `code <abs_path>` when `line` is omitted), probing standard Linux/macOS/Windows install locations.
3. **Interactive Xschem SVG Probing Metadata (`crates/openhighway-executor/src/analog/schematic.rs`):**
   - Parse `.sch` component instances (`C {sym} x y ... {name=M1 ...}`) and net labels (`lab_pin.sym` / `ipin`/`opin`/`iopin` + `lab=<net>`) and map their coordinates into the exported SVG `viewBox` to populate `SchematicPreviewResponse.probes`.
4. **Docker Warm-Container Session Reuse (`crates/openhighway-runtime/src/docker.rs`):**
   - Maintain a thread-safe warm container pool keyed by `(image, canonical_workspace, mounts)` that starts a detached sleeping container once (`docker run -d --init ... sleep infinity`) and runs subsequent EDA commands via `docker exec` (cutting cold boot overhead from 3–5s down to ~0.3–0.5s).
   - Enforce strict cancellation (killing the `docker exec` process group cleanly), idle TTL reaping (e.g. 15 min), clean `Drop`/shutdown container removal (`docker rm -f`), and an `OPENHIGHWAY_DISABLE_WARM_DOCKER=1` opt-out env var.

### 2.2 Wave 2 Frontend (`feat/v090-w2-native-tools-ui` — Codex or Claude, UI ONLY)
Strict ownership: `apps/desktop/ui/**` ONLY. Protected files (`protocol.ts`, `WaveViewer.tsx`, core `Layout.tsx` canvas/pan-zoom/reprojection/LOD/Ruler) MUST remain untouched.

1. **Live `workspace_files_changed` Auto-Reload (`App.tsx`, `useFlow.ts`, `Sources.tsx`, `AnalogSetup.tsx`, `Layout.tsx`):**
   - Subscribe to `event === "workspace_files_changed"` over the existing event stream.
   - Within `<200ms` of an external save:
     - If an active Xschem `.sch` changed → auto-refresh Xschem SVG preview (`force_refresh: true`).
     - If an active `.gds`/`.def`/`.mag` changed → refresh Layout document cleanly without losing pan/zoom camera state.
     - If an open editor source changed → auto-reload cleanly when the buffer is clean, or show the non-destructive `"Changed on disk · Reload"` banner when dirty.
     - Recompute the live `Outdated` fingerprint badge automatically without requiring window focus or manual refresh.
2. **Contextual External Tool Buttons (`Sources.tsx`, `AnalogSignoff.tsx`, `SchematicPreview`, `Layout.tsx`):**
   - Extend `openExternalViewer(viewer, artifactPath, options?: ExternalViewerLaunchOptions)` on `OpenHighwayClient`.
   - Add `"Open in VS Code"` in Sources (passing active `line` cursor) & Diagnostics error jump, `"Edit in Xschem"` on `.sch` preview (passing `pdk`), `"Edit in Magic"` on `.mag`/`.gds` Analog Signoff (passing `pdk`), and pass `pdk` when opening `"Edit in KLayout"`.
   - Respect `ExternalViewerStatus.available` tooltips when a tool is not installed locally.
3. **Interactive Xschem SVG Probing (`SchematicPreview` / `AnalogSignoff.tsx`):**
   - Render transparent interactive overlays over `SchematicPreviewResponse.probes` aligned to the SVG `viewBox`.
   - Clicking a `device` probe opens a crisp floating `.op` operating-point card (`gm`, `id`, `vgs`, `vds`, `vth`, `region`) matched from the latest OP report (or `"Run OP analysis to inspect bias"` if unavailable).
   - Clicking a `net` probe offers `"Plot v(<name>) in Waveforms"` to jump to Waveforms with that signal selected.

---

## 3. Verification Gates
- **Backend (each Wave):**
  - `RUSTFLAGS="-D warnings" cargo test --workspace`
  - `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
  - Real-EDA container verification where tools exist (ORFS/LibreLane digital macro packaging, hierarchical LEC, stage resume from `cts`/`route`, ngspice/Xschem probe coords, Docker warm-container reuse & cancellation).
- **Frontend (each Wave):**
  - `npm run typecheck`
  - `npm run build` (ZERO Vite chunk-size warnings)
  - `node --test tests/*.test.mjs` (all 211+ existing + new tests passing)
  - All Chromium regression suites (29+ existing + new suites, 0px horizontal overflow, 0 extra Layout renders, pan/zoom reprojection preserved, 0 case-insensitive filename collisions under `apps/desktop/ui/src/**`).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be strictly in **English**.

---

## 4. Backend Notes (Wave 1)

What section 1.1 does not tell, and where the tools needed something else than planned. Checked with ORFS in `openroad/orfs`, and with LibreLane 3.1 in `hpretl/iic-osic-tools`, on `sky130`. Runs on SSH targets have only been checked with stand-ins for the tools.

### 4.1 Digital macros
- A macro can be made of the latest layout, or of an earlier run (`run_id`), since runs now keep the files that this needs. The response warns if the sources have changed since that run, or if the run ended with violations.
- `lib_paths` has one file per corner of the run, and `macro_reference.lib_path` the nominal one. Without any timing, the macro has no Liberty file, and the response tells that.
- **The block must leave the top metal free.** With the default settings of both flows, its straps are on `met5`, where the chip has its own, so the power grid of the chip cannot reach the macro (ORFS: `PDN-0233`, LibreLane: `PSM-0069`). The packager warns about it. Blocks that are hardened up to `met4` work in both flows:
  - ORFS: `extra_mk_vars` with `MAX_ROUTING_LAYER` = `met4`, and a `PDN_TCL` of the project whose grid ends there.
  - LibreLane: `extra_json` with `"PDN_MULTILAYER": false, "RT_MAX_LAYER": "met4"`.
- ORFS makes the modules of macros from their Liberty files, which know no parameters. If the chip sets one (`blk #(.W(8)) u_blk`), its synthesis stops, unless slang reads the sources. The macro has the parameters that it was hardened with.
- `#129`: `kind` decides if it is set. Macros without one are judged by their name and origin, as before.

### 4.2 LEC with macros (`hierarchical_blackbox`)
- `true`: a macro is a black box even if the sources have a module for it, such as the RTL of the block. Its ports come from the `.bb.v` next to its LEF if that has all of them, or else from its Liberty file, the module of the sources, or the LEF. What drives its inputs is compared like an output.
- `false`: a macro whose module is in the sources and in the netlist (`SYNTH_HIERARCHICAL`) is compared as well. If one of the two does not have it, there is nothing to compare, so it stays a black box.
- If the synthesis has used the module of the sources instead of the macro, the netlist only has its logic. That is compared then, `detail` tells it, and the macro is not in `blackboxed_macros`.
- `blackboxed_macros` only names macros of the project. `detail` also has other black boxes, such as pads.

### 4.3 LEC with guidance of the synthesis (`use_svf_guidance`)
- Yosys writes to its log how it codes the states of state machines. LibreLane keeps all of that log. ORFS only keeps the headings, so the backend now sets `YOSYS_FLAGS` to have the whole log in `logs/<pdk>/<top>/base/1_2_yosys.txt`. **Syntheses of earlier versions have no such file**, and projects that set `YOSYS_FLAGS` themselves get none. LEC works as before then.
- LEC copies the codes to `.openhighway-work/<project_id>/lec/lec_<stage>.fsm`, in the format of `fsm_recode -encfile`. For a netlist that somebody has chosen (`netlist_path`), it reads such a file with the same name (`top.v`, `top.fsm`).
- The guidance is never trusted: the codes are proven to do the same as those of the RTL. Wrong ones can only make a proof fail.
- It decides if the codes have changed at all, which names alone cannot tell if a machine has as many bits as before, and it gives codes that Yosys does not choose by itself. Examples: a machine with three states of three bits and `SYNTH_ARGS` = `-nofsm` (without guidance, 8 of 8 signals were not proven), and two machines with binary codes (20 of 24).
- `svf_guidance_used` is `true` if the codes of at least one state machine come from the synthesis. It is `false` for designs without state machines.

### 4.4 Runs that start in the middle
- `from_node_id` takes the ids of the flow graph. LibreLane has `signoff` as its last one, and `finish` means the same there.
- The results of the stages before that are used as they are, also if the sources or settings have changed since. The log warns about that, and the next run from the beginning repeats them.
- A missing checkpoint is a `400` with the stage to run first. On SSH targets, only the run itself can find that out, so it fails with the same message.
- An ECO changes the result of the stage before `from_node_id`. It always starts from the original result of that stage: a second ECO at the same place replaces the first one and does not add to it. An ECO at a later place builds on the earlier one. **The next run from the beginning undoes all of them**, so a change that must stay belongs into the sources.
- `eco_tcl` is OpenROAD Tcl. After `replace_cell` or `insert_buffer`, timing commands need `estimate_parasitics -placement` (or `-global_routing`) first. If the script fails, later results of the last run stay. From `cts` on, cells are placed legally again after the script.
- After the detailed routing (`finish`), an ECO must not change cells, since their wires would not fit. The run stops with a message that tells to start from `route`.
- `eco_sdc_path` replaces the constraints. In LibreLane, that is both `PNR_SDC_FILE` and `SIGNOFF_SDC_FILE`. Resumed runs after that keep them.
- The record of a run tells about it in `metrics.extra.flow_resume`. The files are in `.openhighway-work/<project_id>/resume/` (ORFS), and in `runs/eco-<stage>/` (LibreLane).

### 4.5 Polish (`#138`, `#139`, `#140`)
- `#139`: the search starts with the utilization that a small design needs, if that is lower than the one of the project. If the limits of the request do not allow it, the reason of the trial tells the value.
- `#140`: a pin gets its role from its use in the RTL first (an input of the design, or a wire that only this macro drives), then from its name, and is `AnalogIo` otherwise. Pins in the response tell what was chosen, so that the UI can show it.

---

## 5. Backend Notes (Wave 2)

What section 2.1 does not tell. Checked on Linux with Xschem 3.4.8 and Magic in `hpretl/iic-osic-tools`, Xschem 3.4.4 on the computer itself, and complete ORFS runs in `openroad/orfs`. Windows and macOS have only been type-checked.

### 5.1 Changes of files (`workspace_files_changed`)
- What is saved within 150 ms is one event, counted from the first change. While a run writes results all the time, there is one event per second for them.
- `paths` can name directories as well: a new one together with the files in it, and one that was deleted or renamed for everything that was in it.
- If more happens than the system can keep, the files that were modified in the meantime are looked up and reported. Of a workspace with more than 50,000 directories, or more than Linux allows (`fs.inotify.max_user_watches`), only the upper levels are watched. The log warns about it.
- Never reported: `.git`, `.venv`, `node_modules` and `target` at any level, `.openhighway-work/.scripts`, `.openhighway-work/*/logs`, other `*.log` files of runs, cached previews of schematics, and files that programs only write to replace another one (`*~`, `*.tmp`, swap files of Vim, lock files of Emacs).
- The workspace may be missing at first, or be deleted and created again. The watcher goes on with the new directory after at most a second.
- Links to directories are not followed. Network file systems do not tell what other computers save.

### 5.2 External tools
- `GET /api/viewers/status` lists all six tools. A tool is searched in `PATH` first, then where its installers put it.
- PDKs are searched in `PDK_ROOT`, `~/.ciel`, `~/.volare`, `/usr/local/share/pdk` and `/usr/share/pdk` of this computer. `pdk` can have any name that projects use, such as `sky130hd`. **A PDK that is only in a Docker image or on an SSH target is not found**: the tool then opens the file without its settings, which is no error.
- KLayout gets the `.lyp` that is called like the PDK, or else the only one in its directory (`gf180mcu.lyp`, `sg13g2.lyp`). Reports (`.lyrdb`) are opened without one.
- `PDK_ROOT` and `PDK` are set for the tool, because the settings of the PDKs need them.
- `cell_name` is used by Magic for GDS files, whose cells it has to be told. Names with other characters than letters, digits, `_` and `-` are left out, because Magic would take them for files.
- `line` begins with 1. Without one, or with 0, VS Code opens the file where it was.

### 5.3 Probes of schematics
- `bbox` surrounds the symbol without its texts, in all eight orientations. Xschem tells the sizes of the symbols. Versions that cannot do that get boxes of a usual size around the origins.
- Nets are where they have a name: labels, ports and supplies. Wires have no probe. A bus (`D[3:0]`) and ground have no `spice_name`, since there is no single voltage for them.
- `spice_name` is the name in the netlist in lower case: `xm1` for a transistor that is a subcircuit of the PDK, `m1` for one that is not. For `M1[3:0]`, it is the first one.
- **ngspice reports the transistor within that subcircuit** (`m.xm1.msky130_fd_pr__nfet_01v8`). `probeDevice` of the UI looks for that name alone or at the end of a longer one (`x1.xm1`), so it does not find transistors of PDKs yet. It would have to accept `.xm1.` as well.
- The probes are stored in the file of the cached drawing, so they are as old as that. Drawings of earlier versions are made again once.

### 5.4 Containers that stay
- The first command starts a container that only sleeps (label `openhighway.warm=1`). Commands with the same image, workspace, mounts and user run in it, also at the same time. Measured here: 0.19 s instead of 0.6 s for `hpretl/iic-osic-tools`. The entrypoint of the image still runs for every command, so the variables are the same as before.
- When a command ends or is cancelled, everything that it has started is stopped, also in the background or in sessions of its own. After `SIGTERM`, it has 5 seconds. Other commands in the container go on. If something cannot be stopped, the container gets no new commands and is removed.
- Every command has a `TMPDIR` of its own, which is deleted after it. Other files outside of the workspace, such as `HOME`, are shared until the container ends.
- A container is removed 15 minutes after its last command, when the application ends, and when another image was pulled or a mounted directory was replaced. If the application crashes, the next one that starts removes it.
- A container that has ended or was paused is replaced by the next command. If that happens while a command runs, the command fails and is not repeated, because it may have written results already.
- Images without `sh`, `env` or `grep` get a container for every command, as before. `OPENHIGHWAY_DISABLE_WARM_DOCKER=1` does that for all images.

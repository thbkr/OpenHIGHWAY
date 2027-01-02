# OpenHIGHWAY v0.8.4 Master Windows & UX Hardening Contract

This contract locks the shared schema extensions, behavioral specifications, ownership boundaries, and verification gates for **v0.8.4**:
**Windows Critical Fix (`os error 206`), Run Snapshot Integrity, Vivado-Style Organized Project Folders, Extension-Filtered Native File Pickers, and Full 64-Item UX Hardening.**

---

## 0. Shared Contract Extensions (Locked on `origin/main` in `openhighway-core` & `protocol.ts`)

Four additive, 100% backwards-compatible `#[serde(default)]` fields have been added to `RunRecord`:
1. `config_snapshot: Option<ConfigValues>` — snapshot of `project.config` used for the run (Run Comparison + 1-click Restore Settings).
2. `sources_fingerprint: Option<String>` — SHA-256 fingerprint of project sources, top module, PDK, and config at run start (Outdated detection).
3. `target_node_id: Option<String>` — populated when a run targeted an intermediate stage (e.g. `"place"`), `None` for full-flow runs.
4. `layout_snapshot_path: Option<String>` — workspace-relative path to a per-run archived/hardlinked layout file (`.gds` / `.def`) so selecting historical Run #1 opens Run #1's actual layout instead of Run #2's overwritten file.

No new HTTP routes or Tauri commands are required.

---

## 1. Backend Hardening (`Claude` — Rust Backend ONLY)

Target branch: `feat/v084-hardening-backend` (branched from `origin/main`).
Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §4 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 `[P0 Windows]` Eliminate `os error 206` Command-Line Overflow (`script.rs`)
- In `crates/openhighway-executor/src/script.rs`, stop passing large shell scripts (such as 58 KB `lec.sh` or `rtl_sim.sh`) inline via `sh -c "<entire script>"` on the host `docker run` / local process command line, which overflows Windows `CreateProcessW`'s 32,767-character limit (`os error 206`).
- Write the composed script atomically to a run-scoped file inside the mounted workspace (e.g. `.openhighway-work/.scripts/<id>.sh`, with LF line endings `\n`, never CRLF!), execute `sh .openhighway-work/.scripts/<id>.sh` (keeping command lines < 500 chars on all OSes!), and clean up the temp script file on completion/cancellation/drop (and clean stale `.scripts/` on startup/clean).
- Add unit tests verifying that even a 100 KB script executes with a short command line (< 1 KB) and LF line endings.

### 1.2 Vivado-Style Organized Project Folders & Tree Preservation (`create.rs`, `templates.rs`, `openhighway-rtl`)
- Organize copied project sources cleanly under `sources/` (preserving `is_project_dir` compatibility):
  - Synthesizable RTL (`.v`, `.sv`) → `sources/rtl/`
  - Headers (`.svh`, `.vh`, `.h`, `.inc`) → `sources/include/` (automatically included in RTL/synthesis/sim `-I` include directories!)
  - Analog / SPICE / Xschem (`.spice`, `.sp`, `.cir`, `.ckt`, `.sch`, `.sym`) → `sources/analog/`
  - Testbenches & sim helpers → `sim/`
  - Constraints (`.sdc`, `.xdc`, `.pcf`) → `constraints/`
  - Hard macros (`.lef`, `.gds`, `.oas`, `.lib`, `.lib.gz`) → `macros/`
  - Logs & outputs → `logs/`, `outputs/`
- **Folder vs File Import Semantics:**
  - When importing a directory (`Add Folder`, `!import.is_chosen`): preserve the user's internal subdirectory tree under `sources/rtl/` (e.g. `A/foo.sv` → `sources/rtl/A/foo.sv`, `B/bar.sv` → `sources/rtl/B/bar.sv`) rather than flattening unique filenames! (If headers are referenced via relative subdir `` `include ``, preserve them in place alongside their RTL tree; otherwise place headers in `sources/include/`.)
  - When importing individual files (`Add Files`, `import.is_chosen`): organize cleanly flat into the role-based folders above (with conflict-safe subdir prefixing on duplicate filenames).
- **Non-ASCII Project Names (`UX-53`):** Ensure `file_stem` / project slug generation produces unique, collision-free slugs for non-ASCII names (e.g. `"내 칩"` vs `"다른 칩"` -> `project-<short_hash>` instead of both collapsing to `"project"` and failing with `already exists`).
- **ORFS & LibreLane Config Schemas:** Declare `custom_sdc_file`, `PNR_SDC_FILE`, `PDN_TCL`, `FOOTPRINT_TCL` as proper `ConfigFieldType::FilePath { extensions }` in backend schemas so UI pickers automatically know their accepted extensions.

### 1.3 Run Snapshots (`#49, #57, #58, #59, #60`)
- In `crates/openhighway-executor/src/run.rs` (and `openhighway-workspace`):
  - Populate `RunRecord.config_snapshot = Some(project.config.clone())`.
  - Compute and populate `RunRecord.sources_fingerprint = Some(<sha256>)` from project sources, top module, PDK, backend, and config at run start.
  - Populate `RunRecord.target_node_id` whenever `target_node` was specified (partial run).
  - When a run succeeds (or reaches a layout stage), snapshot its primary layout artifact (final `.gds` or latest stage `.def`) into `.openhighway-work/<project_id>/runs/<run_id>/<filename>` using `std::fs::hard_link` with `std::fs::copy` fallback (0 extra bytes when hardlinks are supported!) and store the workspace-relative path in `RunRecord.layout_snapshot_path`.
  - Clean `.openhighway-work/<project_id>/runs/` on full clean (`keep_history = false`), preserve when `keep_history = true`.

### 1.4 Pre-Run Correctness, Doctor, Sweep, Analog `.meas`, SSH Diagnostics & File Move
- **`UX-2` — Preflight checks execution target & required tools:** In `preflight` (server/Tauri/executor), run the target/tool readiness check (matching `Doctor`) so running on Local without ORFS/LibreLane/ngspice or Docker without a running daemon returns `ready: false` with actionable errors instead of passing Preflight and crashing immediately.
- **`UX-54` — Deduplicate Doctor root causes:** When a top-level runtime/suite (like ORFS or Docker daemon) is missing, do not repeat the same missing-ORFS error 4 times across Yosys, OpenROAD, KLayout, etc. — report the root cause once as `error` and mark dependent checks cleanly as `warning`/`skipped` referencing the root cause, with a complete copyable setup/docs command hint.
- **`UX-14` — Sweep duplicate-point deduplication (`sweep.rs`):** Deduplicate identical parameter values (e.g. `8, 8` -> `[8]`) before launching sweep points so users never waste hours running identical flows twice.
- **`#65` & `UX-45` — Analog `Setup::of` `.meas` validation:** Never silently ignore configured `.meas` measurements when `analog_setup.analyses` is empty! Reject empty `.meas` names/expressions with HTTP `400`, and if `.meas` entries exist without any matching analysis enabled, either auto-enable/validate or return a clear `400` error telling the user which analysis must be enabled.
- **`UX-38` — SSH connection failure diagnostics:** Add diagnostic rules in `openhighway-diagnostics/src/rules.rs` for SSH connection failures (`Permission denied`, `Could not resolve hostname`, `Connection refused`, `Connection timed out`, host key verification) with clear actionable hints.
- **`UX-46` — Missing parent directory on `rename_workspace_file`:** Either create missing parent directories automatically inside the workspace (still strictly workspace-jailed!) or return an explicit `"parent directory '<dir>' does not exist"` error instead of a misleading `not found: .../newdir/x.v`. (Preferred: auto-create missing parent directories inside the workspace safely when moving/renaming!)

---

## 2. Frontend UX Hardening Batch 1 (`feat/v084-ux-core-ui` — Pillars 1, 2 & 3)

Strict ownership: `apps/desktop/ui/**` ONLY. Never modify Rust files, `protocol.ts`, `WaveViewer.tsx`, or `Layout.tsx` core canvas/pan-zoom/LOD/Ruler rendering.

### Pillar 1 — Disk ↔ Project State Integrity
- **`UX-1` & `UX-50` (`App.tsx`):** Before starting any flow/sim/signoff run, if there are unsaved source edits OR unsaved project manifest changes (`.ohw`), prompt with **Save & Run** (saves dirty sources + `.ohw`, then runs), **Run without saving**, or **Cancel** so results always match what is on disk.
- **`UX-11` (`App.tsx`, `Sources.tsx`):** Make `Ctrl+S` consistent: save the active dirty source file (if on `Sources`) AND persist dirty project manifest changes (`.ohw`) together, showing a clear brief status confirmation.
- **`UX-22` (`Sources.tsx`):** Before writing a source file to disk, check the current disk content via `readWorkspaceFile(path)` against `buffer.saved`; if modified externally (e.g. VS Code / `git pull`), prompt **Overwrite disk / Reload from disk / Cancel** instead of silently clobbering external changes.
- **`UX-23` (`Sources.tsx`, `panelSync.ts`):** Broadcast `{ type: "file_saved", path, content }` over `BroadcastChannel` on save so popout & main `Sources` windows stay synchronized (auto-reload when clean; show Reload/Keep conflict banner when dirty).
- **`UX-42` (`Sources.tsx`):** When deleting a file referenced by `project.source_files`, `sim_files`, `config`, or `macros`, warn explicitly in the confirmation dialog; immediately auto-save `.ohw` after renaming/deleting any referenced project file so disk and `.ohw` never diverge on refresh.

### Pillar 2 — Destructive Action Safety, Undo & Modal Accessibility
- **`UX-3` (`Config.tsx`):** Add explicit `"Reset defaults"` text label alongside the icon and require `window.confirm` before resetting Flow Config.
- **`UX-4` (`App.tsx`):** Require `window.confirm` before cancelling an active long-running flow (`Run to GDSII`).
- **`UX-17` (`CreateProject.tsx`, `Modal.tsx`):** Confirm before discarding non-empty input when pressing `Esc` or closing the `Create New Project` modal.
- **`UX-24` (`FloorplanEditor.tsx`, `Padring.tsx`):** Add Undo/Redo history stacks (`Ctrl+Z`, `Ctrl+Shift+Z` / `Ctrl+Y`) and toolbar Undo/Redo buttons for macro placement and padring edits, plus confirmation (or instant Undo notice) on deletions.
- **`UX-33` & `UX-34` (`SourceTools.tsx`):** After importing files/folders, offer **`Add imported files to project`** as the primary action (preserving existing sources and `top_module`), and in `Auto-Detect RTL` clearly separate **`Merge into existing sources`** (default) from **`Replace all sources`**.
- **`UX-37` & `UX-40` (`Modal.tsx`, `CreateProject.tsx`):** Save `document.activeElement` when opening any modal and restore focus to it on `Esc`/close; focus the first interactive input (not the `×` close button) when opening dialogs; make SSH `User` optional across both `CreateProject` and Target settings (`Optional — uses ~/.ssh/config`).

### Pillar 3 — Unified Live State, Tab Keep-Alive, Logs & Event Isolation
- **`UX-5` (`Sources.tsx`):** While a flow is running (`locked`), keep workspace tree browsing, opening files, and reading code fully enabled — only lock destructive writes/saves/renames/deletes.
- **`UX-6` & `UX-56` (`App.tsx`, `FlowPanels.tsx`):** Reflect run completion/failure/timing-violation clearly in the window title, footer status (`Run failed`, `Flow finished · Timing violation (WNS ...)`), and surface the first actionable Quick Fix button (e.g. `Run in Docker`) right in the failure banner without requiring a hidden tab click.
- **`UX-12` (`App.tsx`):** Keep mounted tab panels alive via CSS visibility (`hidden` / `display: none`) after first visit so switching tabs never resets `Sweep` inputs, `Layout` zoom/camera, `Floorplan Editor` open state, or `Flow Config` `Advanced` toggle & scroll position (preserve 0ms pan/zoom & ResizeObserver handling on `Layout` reveal!).
- **`UX-13` & `UX-27` (`App.tsx`, `useFlow.ts`):** Display live progress in the footer for ALL background jobs (`Sweeping · X / Y`, `Regression · X / Y`, `Monte Carlo · X / Y`, `Auto-Tuning · X / Y`) and lock conflicting `Run` triggers consistently.
- **`UX-15` (`App.tsx`, `client.ts`):** Show a clear top-level **`Server disconnected — reconnecting…`** banner when HTTP event stream drops, and translate network/500 disconnects during save into a friendly error message.
- **`UX-19`, `UX-25`, `UX-26` (`FlowPanels.tsx`):** Hide `"No live logs yet in this session"` when viewing an archived run log; auto-disable `Follow latest` when the user manually scrolls up in Logs; keep `Diagnostics` intact when clicking `Clear logs` and label cleared view accurately (`Logs cleared from view; saved log intact`).
- **`#64` (`useFlow.ts:203`):** Strictly filter ALL incoming job/error events (including Monte Carlo, Sweep, Regression, Auto-Tune) by `project_id === project.id` so errors from one project never leak into another open project window.

---

## 3. Frontend UX Hardening Batch 2 (`feat/v084-ux-polish-ui` — Pillar 4: Native `Browse…`, Run Snapshots & Polish)

Strict ownership: `apps/desktop/ui/**` ONLY. Never modify Rust files, `protocol.ts`, `WaveViewer.tsx`, or `Layout.tsx` core canvas/pan-zoom/LOD/Ruler rendering.

1. **Extension-Filtered `Browse…` Across 6 UI Areas (`client.ts`, `filePick.ts`, `Config.tsx`, `Layout.tsx` bar, `FloorplanEditor.tsx`, `Waveforms.tsx` bar, `Cosim.tsx`, `PhysicalFields.tsx`):**
   - Extend `TauriTransport.pickImportPaths(directory, { title, multiple, filters })` to pass native OS extension filters to `openDialog` (stripping leading `.`, handling `.lib.gz` via `["lib", "gz"]`, appending `All Files` fallback, handling single `string` vs `string[]`).
   - Support both schema `file_path`/`file_list` AND known path keys (`custom_sdc_file`, `PNR_SDC_FILE`, `PDN_TCL`, `FOOTPRINT_TCL`) in `Config.tsx`.
   - Use each tool's actual supported extensions: Flow Config (`field.field_type.extensions`), Layout (`["gds", "def", "odb"]`), Floorplan macros (`["lef"]`, `["gds"]`, `["lib", "gz"]`), Waveforms (`["vcd", "fst", "raw", "csv"]`), Co-Sim (`["spice", "sp", "cir", "ckt", "net", "sch"]` & `["v", "sv", "vh", "svh"]`), PhysicalFields (`["gds", "mag"]` & `["sch", "spice", "sp", "cir", "ckt"]`).
2. **Run Snapshot UX (`#57, #58, #59, #60, #61, #63` — `Dashboard.tsx`, `Layout.tsx`, `FlowPanels.tsx`):**
   - Prefer `run.layout_snapshot_path` when opening any historical run's layout so Run #1 opens Run #1's actual layout!
   - Display **`Outdated`** warning badge when sources/config were modified after the latest run.
   - Display `run.config_snapshot` summary, execution timestamp, **`Partial (<stage>)`** badge (`run.target_node_id`), sort/filter controls, and a 1-click **`Restore Settings`** button in Run Comparison.
   - When the latest run failed, show a **`View last successful run (#N)`** 1-click link next to the failure notice.
3. **Isolated Example Project Entry (`UX-51` — Option ①, `ProjectTools.tsx`):**
   - Keep `Create New Project` 100% clean (zero starter files!).
   - Wire existing `listTemplates` / `createFromTemplate` APIs into a separate, unobtrusive **`File → Open Example Project…`** menu item and a small secondary link at the bottom of the Project Manager start screen for first-install performance demos.
4. **Pre-Run Validation, Controls & Polish:**
   - `UX-7` & `UX-55`: Clicking a diagnostic/Quick Fix targeting a config field auto-switches to `Flow Config`, enables `Advanced` if hidden, and scrolls/focuses that exact input.
   - `UX-8`: Show inline range validation message (`Allowed range: min–max`) instead of silently snapping out-of-range numbers back.
   - `UX-9`: Use a logarithmic scale for the `Clock Period` slider so `0.5–20 ns` adjusts precisely.
   - `UX-10` & `UX-35`: Ensure PDK selector never clips (`sky13…`) and charts stay readable at `1366×768`; replace 8 empty KPI cards before the first run (and empty-project errors) with a clean onboarding card (`Add sources in Sources` / `Run to GDSII`).
   - `UX-14` & `UX-21`: Deduplicate Sweep values in UI with notice, and show human-readable schema labels (`Clock Period`) in Sweep dropdowns.
   - `UX-18`: Disable `Run LEC` (until synthesis exists) and `Export Tapeout ZIP` (until GDSII exists) with clear tooltips, matching `Run LVS`.
   - `UX-20`: Strip internal prefixes (`Error:`, `configuration error:`, `runtime execution error:`) via a shared friendly error formatter.
   - `UX-28`: Support arrow keys (`1 µm`, `Shift` = `10 µm`) to nudge the selected macro in `FloorplanEditor.tsx`.
   - `UX-29`: Show clear Left/Right active tab indicators in the top tab bar when `Split View` is active.
   - `UX-30`: Fix Padring disabled-state copy (`Enable Full-Chip Padring above...`) and seed initial die size from `FloorplanEditor` bounds (`die_area_um`).
   - `UX-31` & `UX-57`: Block empty/whitespace project names with validation; `autoFocus` input on `Edit Top Module`.
   - `UX-32`: Add a lightweight filename search filter (`Filter files…`) at the top of the `Workspace` tree sidebar.
   - `UX-36`: Map equivalent ORFS ↔ LibreLane config keys (`clock_period_ns ↔ CLOCK_PERIOD`, `clock_port ↔ CLOCK_PORT`, `core_utilization ↔ FP_CORE_UTIL`, `custom_sdc_file ↔ PNR_SDC_FILE`, `die_area ↔ DIE_AREA`, `core_area ↔ CORE_AREA`) on backend switch.
   - `UX-38` & `UX-39`: Add `Test SSH Connection` button in Target settings (calls `runDoctor`) and validate Docker mount syntax (`host:container[:ro|rw]`).
   - `UX-41`: Add `RtlScanReport.top_ports` `<datalist>` autocomplete (auto-filling direction & bit width) to Co-Sim bridge `Port` inputs.
   - `UX-43`: Show Auto-Tune's actual default knobs explicitly (`Clock Period, Core Utilization`) and add a **`Lock Clock Period`** checkbox so `Close Timing` can optimize without relaxing frequency when requested.
   - `UX-44`: Expose the **`Keep run history`** checkbox in the `Clean Build` modal matching its Auto-Tune trial warning.
   - `UX-45`: Disable `Run PVT` with clear validation message when any `.meas` entry has an empty name or expression.
   - `UX-47` & `UX-48`: Add cell search, sort, and numeric Share `%` to `Netlist Inspector`, and hide the 3 empty 0-row tables before synthesis.
   - `UX-49`: Mark `Layout file *` required and explain why `Package Hard Macro` is disabled when empty.
   - `UX-52` & `UX-53`: Default `New File` directory to `sources/rtl/` (or `sources/analog/`) with a default-ON `Add to Design Sources` checkbox; generate collision-free slugs for non-ASCII project names (`project-<hash>`).
   - `#62`: Render inline CodeMirror diagnostics/underlines on source lines with active Lint/compile errors.

---

## 4. Verification Gates
- **Backend (`Claude`):** `RUSTFLAGS="-D warnings" cargo test --workspace` + `apps/desktop/src-tauri` + live container checks (100 KB script short CLI test, `sources/{rtl,include,analog}` + `Add Folder` tree preservation, Run Snapshot hardlink/config/fingerprint, Preflight missing-tool fail, Sweep dedup, Analog empty/unmatched `.meas` 400).
- **Frontend (`Batch 1` & `Batch 2`):** `npm run typecheck`, `npm run build` (zero chunk-size warnings!), all existing + new Node tests, all existing + new Chromium regression suites (0px overflow at `1366×768` & desktop/split/detached, 0 extra Layout renders).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be written strictly in **English**.

---

## 5. Backend Notes

What section 1 does not tell, and where the tools needed something else than planned. Checked with ORFS in `openroad/orfs`, with LibreLane 3.1, Verilator 5.054, Icarus Verilog and ngspice in `hpretl/iic-osic-tools`, and with a real SSH server.

### 5.1 Scripts as files (§1.1)
- The file holds the arguments and the variables of a script as well, because a project may have hundreds of sources. What is left on the command line is `sh .openhighway-work/.scripts/<id>.sh`. The longest `docker run` of a complete flow with LEC, simulation and a sweep has 519 characters.
- On an SSH server, a script deletes its own file as soon as the shell has opened it, because nobody else could if the connection breaks.
- Files of applications that no longer run are deleted at the start, when the workspace is changed, and by a clean. Files of another computer that uses the same workspace are left alone for a week.

### 5.2 Project folders (§1.2)
- **Which folders:** a project gets the folders of its domain: `sources/rtl`, `sources/include`, `sim` and `macros` for digital ones, `sources/analog` for analog ones, and all of them for mixed-signal ones. `constraints`, `logs` and `outputs` are always there. Projects from before keep their folders.
- **`Add Folder`:** RTL and circuits keep their directories below `sources/rtl/` and `sources/analog/`. All headers of the directory stay in place with them if any `` `include `` in it names a directory, or if two of its headers have the same name. Otherwise they go to `sources/include/`.
- **Two headers with the same name** in different directories: Yosys, slang and Icarus Verilog take the one next to the source file. Icarus does since this version (`-grelative-include`). **Verilator always takes the first one**, and has no option to change that, so its lint and simulations can use another header than the synthesis. Rename one of them, or simulate with Icarus.
- **Names (`UX-53`):** a name with letters outside of ASCII gets the 32-bit FNV-1a of its trimmed UTF-8 text as eight hex digits: `내 칩` is `project-663b34f6`, `다른 칩` is `project-c05b1cc5`, and `Chip 칩` is `chip-<hash>`. A preview in the UI has to compute the same.
- **`PDN_TCL` and `FOOTPRINT_TCL`** are only in the schema of ORFS. LibreLane has no variables of these names. `PNR_SDC_FILE` is only in that of LibreLane. Preflight reports `missing_script` for a script that does not exist. With an own `PDN_TCL`, it no longer asks for the power connections of macros.

### 5.3 Run snapshots (§1.3)
- **The hard link goes to the copy in `outputs/<run_id>/`**, not to the result of the flow. ORFS writes `6_final.gds` with `cp` into the existing file, so a link to the result would show the layout of run #2 for run #1, which is what the snapshot is there to prevent. The copy exists anyway, so the snapshot takes no extra space. It stays if `outputs/` is deleted. If there is no such copy, or no hard links, it is a copy.
- A program that writes into the file in `outputs/<run_id>/` changes the snapshot as well.
- `.gds.markers.json` and `.def.cells` are next to the layout, so the viewer shows the violations and cells of that run.
- `layout_snapshot_path` is empty if no stage with a layout has succeeded, for circuits, and for the points of sweeps and of the auto-tuner. A run to `synth` has none.
- **`sources_fingerprint`** covers more than the sources, top module, PDK, backend and config: also macros, floorplan and analyses, and the content of all files that these name, such as an own SDC, or that the sources include, even if the project does not list them. The name of the project, its target and its testbenches make no difference, and neither do the order of keys, or `10` instead of `10.0`. See 5.5 for the fingerprint of the current state.
- `config_snapshot` is `project.config` as it was sent, without defaults.
- **Cleaning:** LibreLane has its results in `runs/openhighway`, next to the snapshots. With `keep_history=true`, these are deleted and the snapshots stay. When a run leaves the history (200 runs), its snapshot is deleted.

### 5.4 Before a run (§1.4)
- **Preflight (`UX-2`)** runs the checks of the Doctor on the target. New codes: `target_not_ready` (no Docker daemon, no login), `missing_tool`, and the warning `target_not_checked` if the target has not answered after 45 s, for example on a slow network. Quick Fixes switch to Docker, or give a command.
- **Doctor (`UX-54`):** what depends on something that is missing is a `warning` that says `Not checked, because it needs '…', which is not ready`.
- **Sweeps (`UX-14`):** `8`, `8.0` and `"8"` are the same value.
- **Measurements (`#65`, `UX-45`):** nothing is enabled automatically. A measurement without a name, an expression or a matching analysis is a `400` that names it, and an error in Preflight. **Projects that have run with such measurements before now have to be corrected**, since these were ignored.
- **SSH (`UX-38`):** the rule is `env.ssh_connection`. It tells apart: unknown host, no route, refused, timeout, login not accepted, unknown host key, changed host key, and a missing `ssh`. Doctor and Preflight give the same hints.
- **Moving files (`UX-46`):** missing directories are created. If the move fails, they are removed again.

### 5.5 Fingerprint of the current state (`Outdated` badge)
Added after the contract. It is the same calculation as for `RunRecord.sources_fingerprint`, so the results of a run are outdated if the two differ.

| | Call | Answer |
| --- | --- | --- |
| HTTP | `POST /api/project/fingerprint` with `{ "project": ProjectManifest }` | `{ "sources_fingerprint": string }` |
| Tauri | `invoke("fingerprint_project", { req: { project } })` | the same |

```ts
const { sources_fingerprint } = await client.fingerprintProject({ project });
const outdated = run.sources_fingerprint != null && run.sources_fingerprint !== sources_fingerprint;
```

- Send the same manifest as for a run, with settings that are not saved yet. Files count as they are on the disk, so edits in an open editor only count once they are saved.
- Runs from before v0.8.4 have no fingerprint. There is nothing to compare then, so show no badge.
- The files are read every time. Ask when a project is opened, when a file or a setting was saved, when a run has finished, and when the window gets the focus, but not in a short interval.
- Missing files are no error. The fingerprint is another one than with them.

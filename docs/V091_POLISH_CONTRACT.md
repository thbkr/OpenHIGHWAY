# OpenHIGHWAY v0.9.1 Post-v0.9.0 QA Polish Contract (`#141–#147`)

This contract locks the shared configuration keys, preflight/floorplan issue codes, ownership boundaries, and verification gates for **OpenHIGHWAY v0.9.1**, resolving all **7 issues (`#141–#147`)** discovered during v0.9.0 live EDA verification (recommended priority order: `#141 → #143 → #142 → #144 → #145/#146 → #147`).

---

## 0. Shared Contract & Locked Conventions (Zero Breaking Wire Changes)

No struct changes to `crates/openhighway-core` or `apps/desktop/ui/src/contracts/protocol.ts` are required — all 7 items build cleanly on the locked v0.9.0 wire contract:

1. **Hard Macro Block Mode Config Key (`#142`):**
   - Key: `"build_as_macro"` (`ConfigFieldType::Boolean`, `default_value: false`, `advanced: false`) on **both** `orfs` and `librelane` schemas (and mirrored in UI mock `mockProConfig.ts`).
   - Label: `"Build as Hard Macro"`.
   - Semantics: configures the block so it leaves the chip's top power-strap layer free and caps routing below it, making the packaged block directly integrable into a parent chip without `PDN-0233`.
2. **Additional Variables Field Visibility & Syntax (`#143`):**
   - `extra_mk_vars` (`orfs`) and `extra_json` (`librelane`) are marked `advanced: false` so users can reach them without toggling **Advanced**.
   - UI `key_value_map` input accepts **both** JSON objects (`{"MAX_ROUTING_LAYER": "met4"}`) and line-by-line `KEY = value` (or `export KEY = value`) assignments, storing a normalized JSON object in `project.config[key]`.
3. **Locked Preflight & Floorplan Issue Codes (`#142`, `#144`):**
   - `"macro_blocks_top_straps"` (Warning) — an attached macro's LEF uses the chip's top power-strap layer (`met5`, `Metal5`, `TopMetal2`, `metal7`, `M6`).
   - `"narrow_macro_channel"` (Warning) — a placed macro leaves a narrow strip (`> 2 µm` and `< 20 µm`) next to the core boundary or another macro where standard cells can be placed without reaching power straps.
   - Diagnostics Quick Fix panel IDs reuse the locked v0.9.0 panel IDs (e.g. `QuickFixAction::OpenPanel { panel: "floorplan", field: None }`).
4. **Workspace File Watcher & `.ohw` / Tree Live Updates (`#145`, `#146`):**
   - Reuses `AppEvent::WorkspaceFilesChanged { paths, timestamp }` (workspace-relative normalized POSIX paths, ~150 ms debounce).
   - `.ohw` project files, newly created files/directories, and deleted files/directories are emitted in `paths` without filtering them out.
5. **ECO Run History Metadata (`#147`):**
   - Reuses `RunRecord.metrics.extra["flow_resume"]` serialized as `FlowResumeOptions`:
     ```json
     {
       "from_node_id": "route",
       "eco_tcl": "replace_cell ...",
       "eco_sdc_path": "constraints/updated.sdc"
     }
     ```
   - Backend preserves `metrics.extra["flow_resume"]` on **both** succeeded and failed resumed/ECO runs.

---

## 1. Backend Implementation (`feat/v091-polish-backend` — Claude, Rust Backend ONLY)

Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §4 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 `#141` — Digital Macro LEF `OBS` Must Not Cover `PIN` Geometry (P0 — Tapeout Blocker)
- **Root cause:** `write_abstract_lef -bloat_occupied_layers` emits full-macro cover `OBS` rectangles (`RECT 0 0 W H`) on every occupied routing layer, directly overlapping `PIN` `PORT` rectangles on the same layer. When Magic runs `lef read macros.lef` during ORFS LVS (`lvs.sh`), overlapping/touching `OBS` metal shorts every pin on that layer together, producing dozens of LVS mismatches (e.g. 40 mismatches) on an otherwise clean chip and blocking Tapeout.
- **Required fix (`crates/openhighway-executor/src/digital_macro.rs`):**
  - When writing the packaged macro LEF in `DigitalMacro::write`, carve every `PIN` `PORT` shape (handling `RECT`, `ITERATE`, `POLYGON`) out of same-layer `OBS` rectangles with a small PDK-appropriate clearance margin (strictly `> 0` so Magic never merges `OBS` into adjacent pin metal, yet `<=` minimum metal spacing so internal routing remains obstructed — e.g. `sky130*: 0.14 µm`, `gf180*: 0.23 µm`, `ihp-*: 0.18 µm`, `nangate45: 0.07 µm`, `asap7: 0.02 µm`, fallback `0.05 µm`).
  - Use an exact, non-exploding 2D scanline subtraction that outputs clean disjoint rectangles (and preserves layers without pin overlap verbatim; omits a layer from `OBS` if fully cleared).
  - Verify with unit/integration tests in `digital_macro.rs` / `tests/digital_macro.rs` (and real ORFS hierarchical chip LVS + Tapeout if Docker/ORFS + Magic/Netgen containers are available).

### 1.2 `#142` — `"Build as Hard Macro"` Mode, Chip Preflight Warning & `PDN-0233` Diagnostic (P0)
- **Block-side `"Build as Hard Macro"` option:**
  - **ORFS (`crates/openhighway-backend-orfs/src/{lib,config,floorplan,power}.rs`):**
    - Add boolean field `"build_as_macro"` (`label: "Build as Hard Macro"`, `default_value: false`, `advanced: false`) in the `floorplan` section.
    - When `build_as_macro == true`:
      - Automatically cap `MAX_ROUTING_LAYER` below the platform's top power-strap layer (`sky130hd`/`sky130hs` → `met4`, `gf180` → `Metal4`, `ihp-sg13g2` → `TopMetal1`, `nangate45` → `metal6`, `asap7` → `M5`) unless explicitly overridden by `max_routing_layer` or `extra_mk_vars`.
      - Automatically generate a macro-block PDN script (e.g. `pdn_macro_block.tcl`, or apply the same top-layer exclusion inside `pdn_macros.tcl` if the block itself contains sub-macros) that sources the platform's default `PDN_TCL` while omitting straps/rings/connections on the top strap layer (`met5` / `Metal5` / `TopMetal2` / `metal7` / `M6`) and placing block power pins on the strap layer below (`met4` / `Metal4` / `TopMetal1` / `metal4` / `M5`). User-provided `PDN_TCL` continues to take precedence.
      - Update `top_straps` packaging warning text to recommend enabling `"Build as Hard Macro"` in Flow Config first.
  - **LibreLane (`crates/openhighway-backend-librelane/src/{lib,config,power}.rs`):**
    - Add boolean field `"build_as_macro"` (`label: "Build as Hard Macro"`, `default_value: false`, `advanced: false`) in the `physical` section.
    - When `build_as_macro == true`, emit `"PDN_MULTILAYER": false` and set `"RT_MAX_LAYER"` below the PDK's top strap layer (`sky130*` → `"met4"`, `gf180mcu*` → `"Metal4"`, `ihp-*` → `"TopMetal1"`) unless explicitly overridden by `RT_MAX_LAYER` or `extra_json`.
    - Update `top_straps` packaging warning text to recommend enabling `"Build as Hard Macro"` in Flow Config first.
- **Chip-side Preflight & Floorplan Validation (`crates/openhighway-rtl/src/{lib,macro_checks,preflight}.rs`):**
  - Add `blocked_strap_problems(workspace, project)` checking every attached macro whose LEF can be read in the workspace (when `connect_pdn != false` and the project does not use custom PDN connections/grid): if the LEF declares any `LAYER <top_strap_layer>` (for `sky130*`, `gf180*`, `ihp-*`, `nangate45`, `asap7`), emit Warning `"macro_blocks_top_straps"` explaining that chip floorplan will likely fail with `PDN-0233`/`PSM-0069` and advising to rebuild the block with `"Build as Hard Macro"` enabled and re-package it.
  - Wire this check into both `preflight()` and `placement_problems()` (so Floorplan validation surfaces it too).
- **Chip-side `PDN-0233` / `PSM-0069` Diagnostic (`crates/openhighway-diagnostics/src/macros.rs`):**
  - In `power_grid(cx)`, inspect attached macro LEFs for usage of the PDK's top strap layer. When detected, lead the diagnostic summary with the exact blocking macro name(s) and instruct the user to rebuild the block with `"Build as Hard Macro"` enabled and re-package it (rather than only recommending 90° rotation or wider pins). Even when LEFs cannot be read, mention `"Build as Hard Macro"` alongside rotation/pin-width guidance.

### 1.3 `#143` (Backend Schema Half) — Surface Additional Variables Without Advanced
- In `crates/openhighway-backend-orfs/src/lib.rs` (`extra_mk_vars`) and `crates/openhighway-backend-librelane/src/lib.rs` (`extra_json`):
  - Set `advanced: false`.
  - Update field descriptions to note that both JSON objects and `KEY = value` lines are accepted.

### 1.4 `#144` — Narrow Macro Channel Preflight Warning & Fixed-Die Diagnostic Fix (P1)
- **Preflight & Floorplan Validation (`crates/openhighway-rtl/src/{macro_checks,preflight}.rs`):**
  - Add `narrow_channel_problems(workspace, project)` for `orfs` and `librelane` projects with placed macros and a known core (or inferred core from die area):
    - Check gaps between each placed macro's keepout (`outline` expanded by `halo_um`) and the 4 core edges, as well as gaps between non-overlapping macros facing each other.
    - Whenever a gap is strictly wide enough to trap standard cells (`> 2.0 µm`) yet too narrow for reliable power-strap coverage (`< 20.0 µm`), emit Warning `"narrow_macro_channel"` advising the user to move the macro flush against the core edge / abut macros, increase its halo to block cells there, or leave at least `20 µm`.
    - Wire into both `preflight()` and `placement_problems()` (keeping existing floorplan tests passing — warnings do not flip `valid` to `false`).
- **Diagnostics Fixed-Die Check (`crates/openhighway-diagnostics/src/{fixes,rules}.rs`):**
  - Fix `relax_layout()` in `fixes.rs`: right now it only checks `project.config.get(knobs.die_area).and_then(Value::as_str)`, so projects whose die area is fixed via `project.floorplan.die_area_um`, a JSON array, or `extra_json`/`extra_mk_vars` (`DIE_AREA`) erroneously receive `"Lower core utilization to 40%"`. Check `project_die_size(project)`, config string/array, and `extra_json`/`extra_mk_vars` so utilization Quick Fixes are NEVER offered when die size is fixed.
  - In `rules.rs` (`drc(cx)`): when DRC/LVS violations occur on a project with placed macros and `narrow_channel_problems` finds narrow channels, explain the unpowered-cell narrow-gap cause in the summary and offer `QuickFixAction::OpenPanel { panel: "floorplan", field: None }` (`"Open Floorplan Editor"`).

### 1.5 `#145`, `#146`, `#147` (Backend Verification)
- Add/verify unit tests confirming:
  - `WorkspaceWatcher` emits `WorkspaceFilesChanged` for external `.ohw` edits (`#145`), deleted workspace files, and newly created workspace files (`#146`).
  - Failed resumed/ECO runs retain `metrics.extra["flow_resume"]` (with `from_node_id`, `eco_tcl`, `eco_sdc_path`) in `RunRecord` (`#147`).

---

## 2. Frontend Implementation (`feat/v091-polish-ui` — GPT / Codex, UI ONLY)

Strict ownership: `apps/desktop/ui/**` ONLY. **Never modify Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, `WaveViewer.tsx`, or core canvas / pan-zoom / offscreen reprojection / LOD / Ruler rendering in `Layout.tsx`.** Zero case-insensitive filename collisions under `apps/desktop/ui/src/**`.

### 2.1 `#143` — Extra Variables Field: Parse `KEY = value` & JSON, Never Silently Drop Input (P0)
- Add a clean pure helper (e.g. `apps/desktop/ui/src/configMap.ts`) `parseKeyValueMap(text: string)`:
  - Blank input → `{ value: {} }`.
  - Valid JSON object (`{ ... }`) → `{ value: parsed }`.
  - Non-JSON text → parse line-by-line `KEY = value` (supporting optional `export ` prefix, ignoring blank lines and `#` comments; coercing `true`/`false`, finite numbers, and JSON strings/arrays/objects, otherwise keeping trimmed string value so `MAX_ROUTING_LAYER = met4` produces `{"MAX_ROUTING_LAYER": "met4"}`).
  - Any invalid JSON, JSON array/primitive, missing `=`, invalid variable name, or missing value → return `{ error: "..." }`.
- Update `Config.tsx` (`Field` for `key_value_map`):
  - Use `parseKeyValueMap(draft)` on change; only call `update(result.value)` when valid.
  - **NEVER clear `draft` on `onBlur` while `error` is present** — keep the user's text visible, set `aria-invalid={true}`, and render an inline `role="alert"` error message underneath. Only clear `draft` on blur when valid (normalizing cleanly).
  - Show a permanent inline format hint beneath the textarea (e.g. `Enter a JSON object or KEY = value (one per line).`) plus a clear `placeholder` so format guidance is not hidden in a hover tooltip.
  - Reset local field drafts cleanly when switching projects or backends (e.g. key `<fieldset>` by `project.id + ":" + project.backend_id + ":" + revision`).
- Update `apps/desktop/ui/src/transport/mockProConfig.ts`:
  - Mark `extra_mk_vars` / `extra_json` with `advanced: false`.
  - Add `"build_as_macro"` (`label: "Build as Hard Macro"`, `boolean`, default `false`, `advanced: false`) and mirror its config preview output in `orfsSettings` / `libreSettings` (`#142` mock parity).

### 2.2 `#145` — Live External `.ohw` Change Detection & Reload/Notification (P1)
- Add `matchesPath(paths, target)` in `workspaceChanges.ts` (matching both workspace-relative and absolute `projectPath` endings).
- In `App.tsx`:
  - Watch `live.current.projectPath` inside `useWorkspaceChanges` (and also recheck on window `focus`).
  - When `.ohw` changes on disk (ignoring our own writes by comparing `file_hash` / `sameProject` against `disk.current`, `live.current.manifest`, and `live.current.snapshot`):
    - If the project has **no unsaved edits** (`clean`), same `project.id`, valid backend, and `!locked`: automatically reload via `follow(opened.project, opened.file_hash)` (syncing detached windows) and show a status notice (`"Reloaded <name>.ohw, which changed on disk."`) so both the UI and subsequent runs immediately use the updated disk values.
    - If the project has **unsaved edits**, is **locked** by a running job, or changed ID: surface `<ProjectNotice>` with `source="disk"` (`"<path> changed on disk."`) offering `"Reload project"` and `"Keep my settings"`.
    - If the `.ohw` file is deleted/moved on disk (404 / not found): show a clear non-destructive alert banner with `"Save again"` / `"Dismiss"`.
- Update `ProjectConflict.tsx` (`ProjectNotice`) to accept `source?: "window" | "disk"` with accurate copy.

### 2.3 `#146` — Deleted Open-File Indicator & Auto-Refreshing Folder Tree (P2)
- In `Sources.tsx` & `workspaceChanges.ts`:
  - **Deleted open file:** In `recheck`, when `readWorkspaceFile(open.path)` fails with `gone(e)` (404 / not found), do NOT silently return — track `missing` state for the open buffer path (cleared on `open`, `write`, successful `recheck`, or project switch). Display an inline `"Deleted on disk"` badge in the editor strip and an alert notice (`"<path> was deleted or moved on disk."`) with `"Save again"` (re-creating the file from the editor buffer) and `"Close file"`. Also trigger `recheck(true)` if any parent directory of the open file appears in `workspace_files_changed` paths.
  - **Auto-refresh folder browser:** In `Sources.tsx`'s `useWorkspaceChanges`, whenever any changed path is outside `.openhighway-work/` (`affectsWorkspaceTree(paths)`), automatically increment `revision` so `WorkspaceTree` updates newly created, renamed, or deleted files without requiring the user to click **Refresh** (and without flicker or losing `expanded`/`selected`).

### 2.4 `#147` — Preserve ECO Tcl/SDC Draft on Failure & Show ECO Commands in Run History (P2)
- **Preserve ECO draft (`FlowPanels.tsx`, `App.tsx`):**
  - Lift `ecoDraft: { sdc: string; tcl: string }` out of the unmounted `ResumeDialog` into `Navigator` (keyed/reset by `projectId` passed from `App.tsx`), using controlled inputs for `eco_sdc_path` and `eco_tcl`.
  - Submitting or closing `ResumeDialog` keeps `ecoDraft` intact so if an ECO fails (or is cancelled), reopening the dialog restores the user's exact Tcl and SDC path immediately. Include a `"Clear"` button inside `ResumeDialog` when non-empty.
  - If `ecoDraft` is empty when opening `ResumeDialog` after a failed ECO run (e.g. after a page reload), seed `ecoDraft` from the latest failed run's `metrics.extra.flow_resume`.
- **Inspect past ECO commands (`flowResume.ts`, `Dashboard.tsx`, `transport/simulate.ts`):**
  - Add `runResume(run?: RunRecord): FlowResumeOptions | undefined` and `ecoSummary(resume?: FlowResumeOptions): string` in `flowResume.ts`.
  - In `Dashboard.tsx`:
    - When a selected run has `flow_resume` with `eco_tcl` or `eco_sdc_path`, display a clean `"ECO from <stage>"` panel in Run Overview showing the SDC path (if any), the full formatted `<pre><code>` Tcl script, and a 1-click `"Copy Tcl"` button.
    - In the Run Comparison table, show a concise inline preview (`ecoSummary`) with full Tcl/SDC tooltip on ECO rows so users can distinguish past ECO runs at a glance.
  - In `transport/simulate.ts`, populate `metrics.extra.flow_resume` (and `(ECO from <stage>)` label) on mock ECO runs so unit and browser tests exercise the exact production data shape.

---

## 3. Verification Gates
- **Backend (`Claude`):**
  - `RUSTFLAGS="-D warnings" cargo test --workspace`
  - `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
  - Focused tests covering `#141` (LEF OBS avoids PINs with clearance), `#142` (`build_as_macro` ORFS `pdn_macro_block.tcl` + `MAX_ROUTING_LAYER` & LibreLane `PDN_MULTILAYER: false` + `RT_MAX_LAYER`, chip preflight `macro_blocks_top_straps`, `PDN-0233` diagnostic), `#143` (`advanced: false`), `#144` (`narrow_macro_channel` preflight + floorplan, fixed-die `relax_layout` skips core utilization, DRC/LVS narrow-gap diagnostic), and `#145–#147` backend watcher/resume invariants.
  - Real-EDA verification in containers if available (especially `#141` ORFS hierarchical chip LVS = 0 + Tapeout green, and `#142` block built with `build_as_macro` passing chip floorplan cleanly).
- **Frontend (`GPT / Codex`):**
  - `npm run typecheck`
  - `npm run build` (ZERO Vite chunk-size warnings)
  - `node --test tests/*.test.mjs` (all 223+ existing + new Node unit tests passing)
  - All Chromium regression suites (existing + new tests for `#143`, `#145`, `#146`, `#147`, 0px horizontal overflow, 0 extra Layout renders, pan/zoom preserved, 0 case-insensitive filename collisions under `apps/desktop/ui/src/**`).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be strictly in **English**.

---

## 4. Backend Notes

What section 1 does not tell, and where the tools needed something else than planned. Checked with ORFS in `openroad/orfs`, and with LibreLane 3.1, Magic and Netgen in `hpretl/iic-osic-tools`. SSH targets, Windows and macOS have not been tried.

### 4.1 Packaged LEF (`#141`)
- **The room around a pin is the least spacing of its layer**, and not one value for each PDK. With 0.14 µm on all layers of `sky130hd`, the router reports every wire that leads to a pin on `met3`, where wires need 0.30 µm.

  | PDK | Room in µm |
  | --- | --- |
  | `sky130*` | `li1` 0.17, `met1`–`met2` 0.14, `met3`–`met4` 0.30, `met5` 1.60 |
  | `gf180*` | `Metal1` 0.23, `Metal2`–`Metal4` 0.28, `Metal5` 0.46 |
  | `ihp-*` | `Metal1` 0.18, `Metal2`–`Metal5` 0.21, `TopMetal1` 1.64, `TopMetal2` 2.00 |
  | `nangate45` | `metal1` 0.065, `metal2`–`metal3` 0.07, `metal4`–`metal6` 0.14, `metal7`–`metal8` 0.40, `metal9`–`metal10` 0.80 |
  | `asap7` | `M1`–`M3` 0.018, `M4`–`M5` 0.024, `M6`–`M7` 0.032, `M8`–`M9` 0.04 |
  | others | 0.05 |

- **Layers that were cut also state that room as their `SPACING`** (`LAYER met2 SPACING 0.14 ;`). OpenROAD takes an obstruction for one wide wire otherwise, which has to be further away: 68 violations stayed on `sky130hd` without it, and the router found no way to a pin on `asap7` (`DRT-0073`).
- Macros that were packaged by an earlier version have to be packaged again. The block does not have to run again for that.

### 4.2 Build as Hard Macro (`#142`)
- **Blocks for `nangate45` have pins on `metal4` and `metal6`.** Its chips have no straps between `metal4` and `metal7`, and the wires of the block on `metal5` and `metal6` would be in the way down to `metal4` (`PDN-0006`). The block gets straps on both layers, 20 µm apart.
- The platforms `nangate45` and `sky130hs` set `MAX_ROUTING_LAYER` without a look at what the design wants. It is written as `override export` there. The fields and additional variables for the lowest and the highest layer had no effect on these platforms before.
- On `ihp-sg13g2`, ORFS only uses the layers up to `Metal5` for wires by default. The option raises that to `TopMetal1`. The block has no ring, so a `core_area` does not have to leave space for one.
- The script replaces the commands of the power grid while that of the platform is read, so changes of the platform are kept.
- A block may have macros of its own, if they stay below the layer of its pins. The check before a run looks at that layer then. A design with a padring, or with a PDK whose power grid is not known, is refused with an explanation.

### 4.3 Narrow strips and dies of a fixed size (`#144`)
- Without a halo in the floorplan, macros in LibreLane count with its default of 10 µm, and those of `asap7` in ORFS with 2 µm. Without a core area, the one that the flow would make is used. Nothing is reported if the size of the die follows from the cells.
- There is one warning for each macro with all of its edges, and one for each pair of macros, but not more than 20.
- A die also counts as fixed if it comes from a DEF file, from `FP_SIZING` = `absolute`, or from a padring.
- **Macros that fill the whole width of the core together with their halos split the power grid**, and ORFS stops with `PSM-0069`. That is not checked. At least 20 µm at one side avoid it.

### 4.4 Files and runs (`#145`–`#147`)
- All of it worked already, and has tests now. Of a directory that was deleted, `paths` names the directory.

### 4.5 Results with the real tools
All blocks are the same small accumulator, unless noted otherwise, and each chip has two of them.

| Chip | Result |
| --- | --- |
| ORFS: `sky130hd`, `sky130hs`, `gf180`, `ihp-sg13g2`, `nangate45`, `asap7`, blocks with the option | Power grid complete, 0 violations after routing |
| LVS of `sky130hd`, `gf180`, `ihp-sg13g2` | Match |
| LEC and tapeout of `sky130hd` | All 54 registers and outputs proven, "Ready for tapeout" |
| The same `sky130hd` chip with the LEF of v0.9.0 | LVS does not match: 172 of 291 nets |
| `sky130hd` with a block that was built without the option | `PDN-0233` after 10 s. The warning before the run and the diagnostic name the block |
| `sky130hd` with strips of 7 and 12 µm | 69 cells in the strips, 0 violations after routing, LVS does not match |
| The same with a halo of 10 µm, which covers both strips | No cells in the strips, LVS matches |
| `nangate45` block with the option and a memory inside | Power grid complete, 0 violations |
| LibreLane blocks with the option: `sky130A`, `gf180mcuD`, `ihp-sg13g2` | 0 violations of DRC, LVS and the antenna rules |
| LibreLane chip with two of the `sky130A` blocks | Power grid complete, LVS matches, 2 violations of DRC (see below) |

The two violations are gaps of 0.13 µm on `met2`, where 0.14 µm are needed, between the wire of the chip to a pin and the wire of the block behind that pin. Both belong to the same net. They do not come from the packager: LibreLane already keeps the obstructions off the pins, and the chip has the same two with the LEF of LibreLane itself. A router cannot see them, because the LEF does not have the wires of the block.

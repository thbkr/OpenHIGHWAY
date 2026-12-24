# OpenHIGHWAY v0.5.1 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, Magic/Netgen signoff & PEX rules, Mixed-Signal Hard Macro Packager format, and UI behaviors for **v0.5.1 (Analog Physical Signoff, Post-Layout PEX & Mixed-Signal Bridge)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v051.rs` (plus additive `#[serde(default)]` fields on `AnalogSetupConfig.{sim_view, layout_path, pex_netlist_path, pex_mode}` in `v050.rs`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

> **Design Principle:** Do **NOT** add starter circuit templates or fake sample data in live modes (`http` / `tauri`). Never silently mutate a user's GDSII streamout tool behind their back — use transparent Preflight warnings + explicit 1-click Quick-Fix actions.

---

## 1. Analog Physical Verification (`Magic DRC` + `Netgen Schematic-vs-Layout LVS`)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Run Analog DRC and/or LVS | `POST /api/analog/verify` (`AnalogVerifyRequest`) | `run_analog_verify { req }` | `AnalogVerifyResult` |
| Cancel active Analog Verify | `POST /api/analog/verify/cancel` (`{ project_id }`) | `cancel_analog_verify { project_id }` (`rename_all = "snake_case"`) | `CancelLvsResponse` |

### 1.1 Backend Semantics (`openhighway-executor`, `openhighway-backend-spice`, `apps/server`, `apps/desktop/src-tauri`)
- At most one active analog verify/PEX job per `project_id` (`409 Conflict` if already running); cancellation stops active Magic/Netgen child processes or containers cleanly.
- Streams real-time milestone & tool output via `AppEvent::LogBatch { run_id: format!("analog-verify-{project_id}"), node_id: Some("analog_verify"), ... }` to all subscribed windows.
- **PDK Support:** Supports real foundry PDKs (`sky130*`, `gf180mcu*`, `ihp-sg13g2`) via Local tools or Docker (`hpretl/iic-osic-tools` with Windows `--user 0:0` and container-local `/tmp` Magic extraction just like digital LVS). Returns `supported: false` cleanly for unsupported/virtual PDKs.
- **Inputs:**
  - `layout_path`: workspace-jailed `.gds` or `.mag` file.
  - `cell_name`: defaults to `project.top_module`.
  - `schematic_path`: when omitted, exports/collects the schematic netlist from `project.source_files` (running headless Xschem export if `.sch` is present, otherwise using `.spice`/`.sp`/`.cir` sources).
- **Magic DRC (`run_drc: true`):**
  - Loads `.gds` (`gds read`) or `.mag` (`load`), runs `drc catchup; drc check; drc count total; drc why`, writes full text report to `.openhighway-work/<project_id>/analog-verify/drc.rpt`, parses rule counts into `AnalogDrcResult.rules` and `violation_count`.
- **Netgen Analog LVS (`run_lvs: true`):**
  - Extracts LVS-clean layout SPICE (`extract all; ext2spice lvs; ext2spice`) and compares schematic subcircuit vs extracted subcircuit with Netgen (`-batch lvs`) using the PDK's official Netgen setup file (`*_setup.tcl`).
  - Writes raw report to `.openhighway-work/<project_id>/analog-verify/lvs.rpt` and returns `LvsResult` (`passed`, `error_count`, `matched_nets`, `matched_devices`, `mismatches`, `report_path`, `detail`).
- `AnalogVerifyResult.passed` is `true` iff every requested check (`drc` if `run_drc`, `lvs` if `run_lvs`) passed.

---

## 2. Post-Layout Parasitic Extraction (`PEX`) & `Schematic <-> Post-Layout` View Switch

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Extract parasitic SPICE netlist (`C-only` / `R+C`) | `POST /api/analog/pex` (`AnalogPexRequest`) | `extract_analog_pex { req }` | `AnalogPexResult` |
| Cancel active PEX extraction | `POST /api/analog/pex/cancel` (`{ project_id }`) | `cancel_analog_pex { project_id }` (`rename_all = "snake_case"`) | `CancelLvsResponse` |

### 2.1 Extraction & Automatic `.subckt` Port-Order Matching
- Validates `layout_path` (`.gds` or `.mag`, workspace-jailed) and `output_path` (defaults to `.openhighway-work/<project_id>/pex/<cell>_pex_<c_only|rc>.spice`).
- Streams progress via `AppEvent::LogBatch { run_id: format!("analog-pex-{project_id}"), node_id: Some("analog_pex"), ... }`.
- **Extraction Modes (Magic headless):**
  - `PexMode::COnly`: `extract all`, `ext2sim labels on`, `ext2sim`, `extresist tolerance ...` skipped, `ext2spice lvs`, `ext2spice cthresh <cthresh_ff>` (default `0.01`), `ext2spice extresist off`, `ext2spice -o <out>`.
  - `PexMode::Rc`: `extract all`, `ext2sim labels on`, `ext2sim`, `extresist tolerance 10`, `extresist`, `ext2spice lvs`, `ext2spice cthresh <cthresh_ff>`, `ext2spice rthresh <rthresh_ohm>` (default `10.0`), `ext2spice extresist on`, `ext2spice -o <out>`.
- Counts extracted parasitic capacitors (`C*`) and resistors (`R*`) into `parasitic_caps` and `parasitic_resistors`.
- **Automatic `.subckt` Port-Order Matching (Critical for Zero-Edit Testbench Switching):**
  - Inspects the schematic's `.subckt <cell> <schematic_ports...>` and the extracted PEX `.subckt <cell> <extracted_ports...>`.
  - If the two port sets match case-insensitively (even in a different order!), automatically wraps or reorders the `.subckt <cell>` header in the PEX output so its pin order matches `schematic_ports` 1-to-1 and sets `port_order_matched = true`!
  - If a port is missing or extra (e.g. layout forgot a label or substrate pin), leaves extracted order intact, sets `port_order_matched = false`, and emits a clear actionable warning listing the mismatched pins.

### 2.2 `Schematic <-> Post-Layout PEX` View Switch (`openhighway-backend-spice`)
- When `project.analog_setup.sim_view == AnalogSimView::PostLayoutPex`:
  - Requires `analog_setup.pex_netlist_path` to be set and present in the workspace (otherwise fails cleanly in `generate_config` / `preflight` with `CoreError::Config`).
  - Keeps the **exact same testbench, analyses, measurements, and PVT corners**, substituting the DUT `.subckt <top_module>` definition with the PEX netlist (avoiding duplicate `.subckt <top_module>` errors when schematic sources also define `<top_module>`!).
  - Stamps `RunMetrics.extra["sim_view"] = "post_layout_pex"` (and `"schematic"` for standard pre-layout SPICE runs) so historical runs in `runs.json` record which view produced them for **Pre-Layout vs Post-Layout Delta Comparison**.

---

## 3. Analog-to-Digital Hard Macro Packager & `Mixed-Signal` Integration

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Package analog layout into PnR hard macro bundle | `POST /api/analog/package-macro` (`PackageAnalogMacroRequest`) | `package_analog_macro { req }` | `PackageAnalogMacroResponse` |

### 3.1 Backend Semantics (`openhighway-executor`, `openhighway-viz-core`, `apps/server`, `apps/desktop/src-tauri`)
- Generates a complete, PnR-ready hard macro directory under `output_dir` (default `macros/<macro_name>`, workspace-jailed):
  1. **`<macro_name>.lef`:** Generated via Magic headless `lef write` (with `-hide` / `OBS` obstructions over active & internal routing layers when `add_obstructions: true`, shielding analog transistors from digital over-the-cell routing!). Parsed via `inspect_macro_lef` to verify exact `width_um`, `height_um`, and pin geometries.
  2. **`<macro_name>.gds`:** Copied from `layout_path` (if `.gds`) or streamed out via Magic `gds write` (if `.mag`).
  3. **`<macro_name>.bb.v`:** Clean Yosys/OpenROAD Verilog blackbox stub (`(* blackbox *) module <macro_name> (...);`) declaring `input` (`digital_in`), `output` (`digital_out`), `inout` (`digital_inout`, `analog_io`, `power`, `ground` with `USE_POWER_PINS` guard or clean port list matching `.lef` pins).
  4. **`<macro_name>.lib`:** Valid starter Liberty `.lib` containing `library (<macro_name>)`, unit definitions (`1ns`, `1mW`, `1pF`, `1V`), `pg_pin` entries for `Power` (`primary_power`) and `Ground` (`primary_ground`), pin directions & `capacitance` (`capacitance_pf` default `0.02`), `cell_leakage_power` (`leakage_power_mw` default `0.1`), and clean blackbox timing arcs so OpenSTA/OpenROAD parses it without errors.
- **Pin Classification:** Uses `req.pins` overrides first; any remaining pins discovered in the `.lef` are classified heuristically (`vdd`/`avdd`/`vpwr`/`vccd*` → `Power`, `vss`/`avss`/`vgnd`/`vssd*` → `Ground`, `LEF DIRECTION INPUT/OUTPUT/INOUT` → `DigitalIn`/`DigitalOut`/`AnalogIo`) with a warning recommending review if ambiguous.
- Returns a ready-to-attach `macro_reference: MacroReference` (with `power: Option<MacroPowerConfig>` auto-populated when `Power` & `Ground` pins exist, ready for `Floorplan Editor` + v0.4.1 Auto-PDN!).

---

## 4. Signoff & UX Polish (Carried from v0.4.1 & v0.5.0)

1. **LibreLane `sky130*`/`gf180mcu*` Macro Streamout Preflight Warning + 1-Click Quick-Fix (`openhighway-rtl`):**
   - In `preflight_project`: when `project.backend_id == "librelane"`, `project.pdk` starts with `sky130` or `gf180mcu`, `!project.macros.is_empty()`, and `extra_json` does NOT already set `"PRIMARY_GDSII_STREAMOUT_TOOL"`:
     - Emit `PreflightIssue { severity: Warning, code: "librelane_macro_streamout_tool", title: "LibreLane macro streamout may stall KLayout.Render with default Magic GDSII", detail: "...", quick_fix: Some(QuickFix { id: "set_librelane_klayout_streamout", label: "Use KLayout as Primary GDSII Streamout", action: QuickFixAction::SetConfig { key: "extra_json", value: <merged JSON string with "PRIMARY_GDSII_STREAMOUT_TOOL": "klayout">, rerun_from_node: None }, ... }) }`.
   - Must preserve any existing keys already inside `project.config["extra_json"]`!
2. **Bode View Default Output Signal (`CornerOverlay.tsx`):**
   - When opening Bode View (`bode === true`), prefer the `db(...)` signal matching `analog_setup` AC `output_node` (or `project.config.output_node`, case-insensitive `v(<node>)` match) before falling back to the first `db(...)` signal.

---

## 5. Frontend UI Contract (`GPT` — `apps/desktop/ui/**` ONLY)

1. **Transport Client (`client.ts` + HTTP / Tauri IPC / Mock):**
   - `runAnalogVerify(req)` (`POST /api/analog/verify` / `run_analog_verify { req }`)
   - `cancelAnalogVerify(projectId)` (`POST /api/analog/verify/cancel` `{ project_id }` / `cancel_analog_verify { project_id: projectId }`)
   - `extractAnalogPex(req)` (`POST /api/analog/pex` / `extract_analog_pex { req }`)
   - `cancelAnalogPex(projectId)` (`POST /api/analog/pex/cancel` `{ project_id }` / `cancel_analog_pex { project_id: projectId }`)
   - `packageAnalogMacro(req)` (`POST /api/analog/package-macro` / `package_analog_macro { req }`)
   - Provide realistic Mock implementations for all 5 APIs (including cancellable DRC/LVS & PEX progress logs, Pre vs Post-Layout corner degradation fixtures, and mock macro packaging).
2. **Analog Signoff & PEX Panel (in `Dashboard` for analog projects + `Flow Config` view toggle):**
   - Layout file selector (`analog_setup.layout_path`, supporting `.gds`/`.mag` workspace paths & file picker).
   - **Analog DRC + LVS Card:** Checkboxes (`DRC`, `LVS`), `Run Verify` / `Cancel` button, live progress bar, DRC violation breakdown + `Open DRC Report`, LVS match summary + mismatch list + `Open LVS Report`.
   - **Post-Layout PEX Card:** Mode selector (`C-only (Fast)` vs `R+C (Signoff)`), `cthresh` (fF) / `rthresh` (Ω), `Extract PEX` / `Cancel`, extracted C/R counts, port-order match badge (`Matched` green / `Mismatch` amber with pin diff), and **`Simulation View: Schematic (Pre-Layout) | Post-Layout (PEX)`** segmented toggle persisted in `project.analog_setup.sim_view`!
   - **Pre-Layout vs Post-Layout Delta Table (`Dashboard`):** When run history contains both a `schematic` run and a `post_layout_pex` run, display a clean side-by-side comparison table per matching corner (`DC Gain Δ`, `UGBW Δ%`, `Phase Margin Δ`, `Gain Margin Δ`, `Power Δ%`, `Noise Δ%`) highlighting significant degradation (`> 10%` bandwidth loss or `> 5°` PM drop).
3. **Hard Macro Packager Modal/Panel (`Analog` & `Mixed-Signal`):**
   - Accessible from analog signoff panel (and from `Floorplan Editor` macro library): select analog `.gds`/`.mag`, macro name, output folder (`macros/<name>`), `Include OBS obstructions` checkbox, leakage power (mW), editable pin role table (`Digital In` / `Digital Out` / `Digital Inout` / `Analog IO` / `Power` / `Ground` + cap pF), and **`Package Hard Macro`** button.
   - Displays all 4 generated files (`.lef`, `.gds`, `.bb.v`, `.lib`) with copy/open links and a 1-click **`Attach to Project Macros`** button (appending `macro_reference` into `project.macros` + adding `.bb.v` option for digital/mixed-signal projects).
4. **`CreateProject.tsx` `Mixed-Signal` Domain + Bode Default Signal + LibreLane Quick-Fix:**
   - Enable **`Mixed-Signal`** (`mixed_signal`) in `CreateProject.tsx` domain dropdown (filters backends supporting `mixed_signal`: `ORFS`, `LibreLane`, `SPICE`).
   - Fix `CornerOverlay.tsx` Bode View to default to the signal matching `analog_setup` AC `output_node` or `project.config.output_node`.
   - Ensure `Preflight` cleanly applies the `librelane_macro_streamout_tool` `SetConfig` Quick-Fix (`extra_json`).
5. **Ownership & Invariants:**
   - **Claude (`feat/v051-pex-ams-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`) and `docs/V051_CONTRACT.md` §6 Backend Notes if needed. Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v051.rs`.
   - **GPT (`feat/v051-pex-ams-ui`):** `apps/desktop/ui/**` only. Never touches Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, `Layout.tsx` core rendering, or `WaveViewer.tsx` core rendering.
   - **Language Policy:** Write ALL commits, PR text, docs, and code comments strictly in **English**.

---

## 6. Implementation Notes (Backend)

What the types do not tell, and where the tools needed something else than planned above. Checked with Magic 8.3.715, Netgen 1.5.336, ngspice 47, Xschem 3.4.8RC, Yosys 0.71, OpenSTA 3.2.0 and LibreLane 3 in `hpretl/iic-osic-tools`, with the PDKs `sky130A`, `gf180mcuD` and `ihp-sg13g2`.

### 6.1 Jobs
- **Overlap:** a project can have one verification or extraction at a time (`409` for both kinds). Packaging is counted on its own, and has no endpoint for cancelling. It takes a few seconds, and stops if the client disconnects or the application is closed.
- **Logs:** packaging also has one, as `run_id: "analog-package-<project_id>"` with `node_id: "analog_package"`. All three end with a line that tells the result.
- **Cancelling** answers when the tools are stopped and the next job can start. The pending request then fails with `cancelled`, which is `400` over HTTP, as for LVS of digital designs.
- **Projects cannot be cleaned** while one of the jobs is active (`409`).
- Magic works in a directory in `/tmp` of the target. Only the results are copied to the workspace.
- PDKs without files for Magic: verification and extraction answer with `supported: false`. Packaging has no such field, so it fails with `400`.

### 6.2 Layouts and schematics
- **Cells are flattened** before anything is extracted. Magic looks at each cell on its own, and a well often has its contacts in another cell than its devices. They would not be connected.
- **Ports:** labels that are drawn on another layer than that for pins are no ports in Magic. Labels with the name of a port of the schematic become ports. If there are none, all labels do.
- `.mag` files can use others in the same directory. The cell has the name that is asked for, whatever the file is called. In a `.gds` file, the name has to exist, and the error lists the top cells.
- **The schematic** is, in this order: `schematic_path`, `<cell>.sch` among the sources, `<cell>.sch` next to one of them (a project may only have the testbench), netlists among the sources, and other schematics. Xschem exports the cell as a subcircuit, and leaves out what is only for simulations (`lvs_ignore`).
- The schematic is looked for before the rules are checked, so that mistakes are reported at once.
- The parameter `mm_ok` of `ihp-sg13g2`, which only is for Monte Carlo analyses, is not compared.

### 6.3 Extraction of parasitics
- **Resistances:** Magic only extracts nets with a delay above a threshold, and leaves out most of the supply. With `extresist mindelay 0` and `extresist minres <rthresh>`, `rthresh_ohm` alone decides. Magic does this as a part of `extract all`. Versions without that get the commands of §2.1.
- `parasitic_caps` and `parasitic_resistors` only count elements with a value, and not devices of the PDK.
- `extracted_ports` has the order of Magic, even if the netlist has that of the schematic. The names stay those of the layout. SPICE does not distinguish upper and lower case.
- `port_order_matched` is `false` if there is no schematic, with a warning.
- `VSUBS` among the ports means that the substrate has no contact on a labeled net. `<name>_uq1` is a second net with the same label that is not connected to the first one. The warnings say so.
- `output_path` cannot be one of the sources of the project.
- Extracted devices of `ihp-sg13g2` have no `mm_ok`, so a Monte Carlo analysis of the post-layout view does not vary their mismatch.

### 6.4 Post-layout view
- The circuit is the top module if the extracted netlist has it. Otherwise it is the only top cell of the netlist, if the design uses it. So a project can have a testbench as its top module.
- ngspice silently takes the first of two subcircuits with the same name. The extracted netlist is included first, and the definition of the schematic is removed from copies of the netlists in the run directory (`without_<n>_<file>`), also if it comes from an included file. Sources are never changed.
- Cells inside of the extracted netlist are moved into its subcircuit, so that they do not replace those with the same name in the schematic.
- Ports are put into order again. Other ports than those of the schematic are an error, because the testbench would connect the wrong nets.
- **Checks:** `generate_config` checks that the path is set and valid. That the file exists is checked by preflight (`invalid_config`) and when a run, a sweep or a Monte Carlo analysis starts.
- Each run has `extra["sim_view"]`, also while it is active.
- `.control` lines of a testbench that save values inside of devices by their path in the schematic only give warnings, because the extracted netlist has other names. Terminals of the circuit stay the same.
- Five-transistor amplifier in `sky130A` with its own Xschem testbench, `tt_25c`: UGBW 15.95 MHz and phase margin 87.0° (schematic), 15.70 MHz and 85.9° (`c_only`), 15.68 MHz and 85.8° (`rc`). Delay of three gates, `tt_25c`: 100 ps and 137 ps in `gf180mcuD`, 106 ps and 117 ps in `ihp-sg13g2`.

### 6.5 Hard macros
- **`add_obstructions: true`** covers everything but the pins on all layers that the layout uses (`lef write -hide`). With `false`, the obstructions are the real shapes. Routing may then cross free areas, but does not cause shorts.
- **Origin:** tools do not agree on LEF files with an `ORIGIN` other than (0, 0). They place the layout elsewhere than its pins. The macro always begins at (0, 0), and the layout is moved in the `.gds` file by the same distance.
- **Outline:** LibreLane refuses macros without a boundary for placement and routing in the `.gds` file (`Failed to extract PR boundary`). If the cell has none, a rectangle with the size of the LEF is added (layer 235/4, 0/0 or 189/4). All other records of a `.gds` layout stay as they are.
- If the macro would replace its own layout by one that was changed like this, there is an error.
- **`.lib`:** there are no timing arcs. Nothing is known about them, and arcs that are made up would make timing reports look better than they are. OpenSTA and OpenROAD accept that, and there is a warning if a pin is a digital output. Analog pins are `inout` with `is_analog`, and `USE ANALOG` in the LEF.
- The nominal voltage is `vdd_v` of the project, or that of the PDK (1.8 V, 3.3 V, 1.2 V).
- **`.bb.v`:** supply pins are inside of `USE_POWER_PINS`. The pins `a[0]`, `a[1]` become a bus.
- **Again:** `.lib` and `.bb.v` have a checksum in the first line. If someone has changed them, the old version is kept as `.bak`, with a warning.
- `power` has the first power and the first ground pin. Others are listed in a warning, and need `PDN_MACRO_CONNECTIONS` or `PDN_TCL`.
- **Small macros and the power grid:** straps have to cross the supply pins, and these have to be high enough for a via. In `sky130A` with straps of 1.6 µm on `met5`, pins of 1 µm on `met4` got no vias, and pins of 2 µm did. A macro of 32 µm also needs `PDN_HPITCH` and `PDN_HOFFSET` in `extra_json` that fit to the position of its pins. Otherwise, LibreLane stops with `PDN-0233` or `PSM-0069`.
- Cells inside of different macros can have the same name, such as `nfet$1` from KLayout. Give them a prefix before two such macros are used in the same design.
- Checked from end to end: a counter with the amplifier above as a macro, whose supply pins were made 2 µm high, got through LibreLane to GDSII with no violations in routing, no antenna violations and a clean LVS.

### 6.6 Preflight for LibreLane
- The check applies to digital and mixed-signal projects.
- **The value of the quick fix is an object** and no JSON text, because `extra_json` is a `key_value_map`, and the UI stores it as an object. If a project has it as text, the value is text as well. The backend now accepts both.
- If `extra_json` cannot be read, the warning has no quick fix, because it would delete the setting.
- With the macro of §6.5 and without the setting, LibreLane does stop in `KLayout.Render`.

### 6.7 Command line
`openhighway analog verify|pex|package <project> <layout>` does the same as the endpoints. `verify` ends with exit code 1 if a check fails.

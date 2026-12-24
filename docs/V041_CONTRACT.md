# OpenHIGHWAY v0.4.1 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend, CI/packaging, and UI refinements for **v0.4.1 (Digital Production Polish: Automatic Macro PDN Generation, Native `slang` Sidecar Bundling, Floorplan Editor Bounds Sync, & Modal Close-Icon Fix)** before transitioning to **v0.5.0 (Analog & Mixed-Signal)**.

Shared Rust types live in `crates/openhighway-core/src/v041.rs` (+ additive `#[serde(default)]` `MacroReference.power` and `MacroLefInfo.{power_pins, ground_pins}`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Automatic Macro Power Grid (PDN) Generation (`PDN_TCL` & `PDN_MACRO_CONNECTIONS`)

### 1.1 LEF Power/Ground Pin Detection (`crates/openhighway-viz-core/src/floorplan/lef.rs`)
- Extend `inspect_macro_lef` to parse `USE POWER` and `USE GROUND` statements inside LEF `PIN <name> ... END <name>` blocks and populate:
  - `MacroLefInfo.power_pins: Vec<String>` (e.g. `["vccd1"]`, `["VPWR"]`, `["VDD"]`)
  - `MacroLefInfo.ground_pins: Vec<String>` (e.g. `["vssd1"]`, `["VGND"]`, `["VSS"]`)
- Fallback heuristic ONLY if a LEF omits `USE POWER`/`USE GROUND`: match canonical supply pin names (`vccd1`/`VPWR`/`VDD`/`VDDCE` and `vssd1`/`VGND`/`VSS`/`VSSE`) case-insensitively.

### 1.2 ORFS Auto-PDN (`crates/openhighway-backend-orfs`)
- When `project.macros` has at least one macro with `power` (`connect_pdn != false` and non-empty `vdd_pin` & `gnd_pin`) AND `extra_mk_vars` does NOT explicitly define `PDN_TCL`:
  - Generate `pdn_macros.tcl` inside the config bundle and export `export PDN_TCL = ...` in `config.mk`.
  - `pdn_macros.tcl` must:
    - Source or replicate the platform's standard-cell PDN grid cleanly using the PDK's supply net names (`VPWR`/`VGND` for `sky130hd`/`sky130hs`, `VDD`/`VSS` for `gf180`/`ihp-sg13g2`/`nangate45`/`asap7`).
    - Emit `add_global_connection -net <vdd_net> -inst_pattern {<inst_pattern>} -pin_pattern {^<vdd_pin>$} -power` and `-net <gnd_net> ... -pin_pattern {^<gnd_pin>$} -ground` for every macro (matching placed instances or all instances of that macro).
    - Emit macro PDN grid (`define_pdn_grid -macro ...` with halo/orientation & `add_pdn_connect` connecting macro power rings/pins to top-level PDN straps without failing with `PDN-0217`).
  - Keep strict validation against Tcl/Make injection on `vdd_pin` / `gnd_pin` identifiers.

### 1.3 LibreLane Auto-PDN (`crates/openhighway-backend-librelane`)
- When placed macros have `power` (`connect_pdn != false` and non-empty `vdd_pin` & `gnd_pin`) AND `extra_json` does NOT explicitly override `PDN_MACRO_CONNECTIONS`:
  - Emit `"PDN_MACRO_CONNECTIONS": ["<inst_name> <vdd_net> <gnd_net> <vdd_pin> <gnd_pin>", ...]` in `config.json` (using `VPWR`/`VGND` for `sky130A`, `VDD`/`VSS` for `gf180mcuD` and `ihp-sg13g2`).
  - If a macro has `power` configured on `MacroReference` without explicit instance overrides, emit an instance regex matching its placed instances (or `.*` fallback).

### 1.4 Validation (`validate_floorplan`)
- Add non-blocking warning `macro_missing_power_pins` when a placed macro has no `power` config AND no `PDN_TCL`/`PDN_MACRO_CONNECTIONS` override is present, hinting that macro power connections should be configured before running PDN.

---

## 2. Native `slang` Sidecar Bundling (~10–30 ms Zero-Docker Deep Scan)

### 2.1 Bundled Sidecar Discovery (`crates/openhighway-executor/src/deep_scan.rs`)
- Extend native `slang` binary resolution priority (before Docker fallback):
  1. Tauri bundled sidecar / resource directories relative to `std::env::current_exe()`:
     - `<exe_dir>/slang(.exe)`
     - `<exe_dir>/resources/slang(.exe)`
     - `<exe_dir>/../Resources/slang` (macOS `.app/Contents/Resources`)
     - `<exe_dir>/../lib/OpenHIGHWAY/slang` and `<exe_dir>/../share/openhighway/slang` (Linux `.deb` / AppImage)
  2. Explicit `tool_root` (Local target) and host `PATH` / Windows Registry `Path` (`locate.rs`).
  3. Docker / SSH container `slang` fallback (`hpretl/iic-osic-tools`), then Rust fallback.
- Ensure `hide_console_window` (`CREATE_NO_WINDOW`) is applied on Windows so native `slang.exe` never flashes a console window!

### 2.2 Release Workflow Bundling (`.github/workflows/release.yml` & `apps/desktop/src-tauri/tauri.conf.json`)
- Build or fetch MIT-licensed `slang` CLI (`MikePopoloski/slang`, pinned release tag) for `windows-x86_64`, `macos-aarch64`, and `linux-x86_64` in `release.yml` (cached across runs!) and stage it into the Tauri bundle (e.g. via `--config` overlay adding `bundle.resources` or `externalBin` ONLY during release packaging — **CRITICAL: never break local `cargo test` or `tauri dev` when `slang` binary is not pre-built in the repo!**).
- Also include `slang(.exe)` inside the CLI/Server release archives (`build-binaries`) when available.

---

## 3. UI Polish (`GPT`)

1. **Fix Missing `×` Icon in `Deep Scan (slang)` Modal (and All Modals Inside Toolbars):**
   - Root cause: `<Modal>` rendered inside `.source-tools` / toolbar containers inherits button/icon CSS overrides that hide or crush the `<X />` icon inside `.modal h2 button.push`.
   - Fix CSS specificity (and/or modal close button styling in `Modal.tsx` / `style.css`) so the close `×` icon is ALWAYS clearly visible (`16×16px`, proper contrast, hover state) regardless of which parent container mounts `<Modal>`.
2. **Floorplan Editor — Auto-Populate Existing `die_area` / `core_area` + Import from Latest Layout:**
   - When opening `Floorplan Editor` on a project without `project.floorplan.die_area_um`:
     - First check `project.config` (`die_area`/`core_area` for ORFS, `DIE_AREA`/`CORE_AREA` for LibreLane) and parse numeric `[llx, lly, urx, ury]` automatically instead of falling back to `1000 × 1000 µm`!
     - If still unset and a layout document (`6_final.def` / `5_route.def` / `2_floorplan.def` / `6_final.gds`) exists, automatically fetch or offer a 1-click **"Import Bounds from Layout"** button in `Floorplan Editor → Bounds` that populates `die_area_um` from `LayoutInfo.bounds_um` (and insets `core_area_um` by 5% margin) so existing chips like `389.9 × 389.9 µm` immediately match reality!
3. **Floorplan Editor — Macro Power Pins & Auto-PDN UI:**
   - In `Floorplan Editor → Library`:
     - When `inspectMacroLef` returns `power_pins` / `ground_pins`, auto-populate `macro.power = { vdd_pin: power_pins[0], gnd_pin: ground_pins[0], connect_pdn: true }`.
     - Display compact `VDD Pin`, `GND Pin`, and `Auto-connect PDN` controls per macro so engineers can edit or toggle PDN hookups directly in the Library panel (updating `Flow Config` live preview with `pdn_macros.tcl` / `PDN_MACRO_CONNECTIONS`!).
   - Surface `macro_missing_power_pins` validation warning cleanly in the Floorplan validation bar.
4. **Preserve Performance Invariants:**
   - Keep `Layout.tsx`'s 0ms offscreen canvas reprojection pan/zoom, non-dropping render pump, interactive LOD, and zero-extra-render Ruler (`R`) intact.

---

## 4. Ownership Boundaries & Language Policy (`AGENTS.md`)
- **Claude (`feat/v041-polish-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`, `.github/workflows/release.yml`). Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v041.rs`.
- **GPT (`feat/v041-polish-ui`):** `apps/desktop/ui/**` only. Never touches Rust files or `apps/desktop/ui/src/contracts/protocol.ts`.
- **Language Policy:** Write ALL commit messages, PR titles/descriptions, documentation updates, and code comments strictly in **English**.

---

## 5. Implementation Notes (Backend)

What the types do not tell, and where the tools needed something else than planned above.

### Supply nets
- **ORFS:** the nets of `sky130hd` and `sky130hs` are `VDD` and `VSS`, not `VPWR` and `VGND`. Only the pins of the cells have those names. A connection to `VPWR` creates a second net that is connected to nothing. `pdn_macros.tcl` therefore looks in the design: it takes `VPWR`/`VGND` if these are supply nets, and `VDD`/`VSS` otherwise.
- **LibreLane:** the nets of `ihp-sg13g2` are `VPWR` and `VGND`, not `VDD` and `VSS`. If `extra_json` has `VDD_NETS`/`GND_NETS` or `VDD_PIN`/`GND_PIN`, the first name there counts.

### Which macros are connected
- A macro is connected if both pins in `power` are set and `connect_pdn` is not `false`. Nothing is generated if `extra_mk_vars` (ORFS) has `PDN_TCL`, or if `extra_json` (LibreLane) has `PDN_MACRO_CONNECTIONS` or its old name `FP_PDN_MACRO_HOOKS`.
- Pin names may have letters, digits, `_` and `!`. For anything else, `generate_config` fails, and the validator reports the error `invalid_power_pin`, as it does if both pins are the same.
- The memories of IHP have two power pins for the same net. If `vdd_pin` is one of `VDD!` and `VDDARRAY!`, the other one is connected as well.
- `macro_missing_power_pins` is reported once for each macro, with the name of its first instance. Macros with `connect_pdn: false` do not get it.
- ORFS connects all instances of a macro. LibreLane connects those in the floorplan, or uses `.*` if there are none. The pattern for `g_bank[1].u_ram` also matches the name in the database, which has backslashes before the brackets.

### ORFS: `pdn_macros.tcl`
1. It connects the pins. This has to come first: `PDN-0217` means that the grid for macros in the platform is missing, because no macro was connected when it was defined.
2. It runs the PDN script of the platform, which it finds in `config.mk` of the platform, so the straps of the cells stay as they are.
3. It defines a grid for each macro and orientation. Which layers are connected follows from the pin shapes. This replaces the grid of the platform for macros, which `gf180` and `ihp-sg13g2` do not have. For platforms that are not known, only the first two steps are done.
4. After the grid was made, it checks whether all supply pins are reached, and logs a warning if not. The stage does not fail then.
- The memories of `gf180` have pins at their edges, so they get straps of their own above them. Those of `ihp-sg13g2` get straps on Metal5 between their pins and TopMetal1.
- For `ihp-sg13g2`, the timing libraries of macros are now in `ADDITIONAL_TYP_LIBS`. The platform ignores `ADDITIONAL_LIBS`, so that memories had no timing, and the flow ended in the check of the clock tree stage.

### LibreLane
- `PDN_MACRO_CONNECTIONS` is enough for `sky130A`. The grid of LibreLane for macros only connects the two layers with straps, and the memories of `gf180mcu*` and `ihp-*` have their pins below. For these, there is also `"PDN_CFG": "dir::pdn_macros.tcl"`, which runs the PDN script of LibreLane and adds grids like those for ORFS. It stays away if `extra_json` has `PDN_CFG`.
- Changed connections keep the synthesis.

### Known limits
- **Turned memories of sky130:** if `sky130_sram_*` is turned by 90°, its pins on met4 run along the straps on met5. OpenROAD cannot connect them, and the power grid fails with `PDN-0233`. The log tells to turn the macro.
- **Turned small macros of `nangate45` and `asap7`:** the example memories are so small that a strap may miss them. The check above warns about it.
- **LibreLane 3.1.0.dev8 with memories of `sky130A` and `gf180mcuD`:** the flow gets through the power grid, routing and the IR drop report, and then stops in `KLayout.Render`. This has nothing to do with power: Magic writes a GDSII file with several top cells. `"PRIMARY_GDSII_STREAMOUT_TOOL": "klayout"` in `extra_json` avoids it, and is already the default for `ihp-sg13g2`.

### Native `slang`
- If the bundled program does not work, for example because the system is too old for it, the next one is tried: `tool_root`, then `PATH`, then the container. `engine` is `slang_native` for all programs on this computer.
- Release packages have slang 12.3, built from source by `.github/actions/slang`. It is only built again if a file there changes. The source is the package on PyPI, which is a copy of the repository and has a fixed checksum.
- The program is next to `openhighway-server` in the archives, and in the resource directory of the application in installers. Its licenses are in `slang-LICENSE.txt` beside it.
- `bundle.resources` is only set by the release workflow. `tauri.conf.json` does not mention slang, so other builds do not need it.

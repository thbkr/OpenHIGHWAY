# OpenHIGHWAY v0.8.2 (Wave 2) End-to-End Flow & Performance Contract

This contract locks the shared schema extensions, behavioral requirements, boundaries, and verification gates for **v0.8.2 (Wave 2 QA Hardening)**:
**Zero-Workaround SRAM / Padring / Analog / Mixed-Signal Flows, Preflight & Diagnostics Accuracy, and 3x–20x Core Performance Optimization.**

---

## 0. Shared Contract Extensions (Locked on `origin/main` in `openhighway-core` & `protocol.ts`)

Three additive, 100% backwards-compatible `#[serde(default)]` fields have been added:
1. **`RtlScanReport.top_ports: Vec<RtlPortInfo>`** (`{ name, direction: "input" | "output" | "inout", width }`) — powers one-click **"Import RTL Ports"** in `Padring.tsx` (`P1-39`).
2. **`RtlScanReport.macro_instances: Vec<RtlMacroInstance>`** (`{ instance_name, module_name }`) — powers accurate RTL instance name suggestions in `FloorplanEditor.tsx` and real RTL cross-checking in `validate_floorplan` (`P1-19`).
3. **`ProjectManifest.cosim_setup: Option<MixedSignalCosimSetup>`** — persists Mixed-Signal Co-Sim bridges, `digital_top`, `digital_sources`, `analog_netlist`, `vdd_v`, thresholds, `tran_step_ns`, `tran_stop_ns`, and `corner` inside `.ohw` manifests (`P1-38`).

No new HTTP routes or Tauri commands are introduced in Wave 2.

---

## 1. Backend End-to-End Flows & Performance (`Claude` — Rust Backend ONLY)

Target branch: `feat/v082-wave2-backend` (branched from `origin/main`).
Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §3 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 Populate New `RtlScanReport` Fields
- Populate `RtlScanReport.top_ports` and `RtlScanReport.macro_instances` in both the fast Rust scanner (`openhighway-rtl/src/scan.rs`) and `slang` Deep Scan (`openhighway-executor/src/deep_scan.rs`) for `suggested_top_module` (or the requested `project.top_module`).

### 1.2 SRAM & Full-Chip Padring End-to-End Integration
1. **`P1-9` — LibreLane SRAM Magic DRC false positives:**
   - When a LibreLane project includes registered hard macros (`project.macros` non-empty), configure Magic DRC to exclude/abstract macro interiors (or surface a clear, accurate macro-DRC config/diagnostic instead of reporting millions of false violations inside foundry-verified SRAM GDS cells and misdiagnosing them as routing congestion).
2. **`P1-10` — RTL Lint recognizes registered macros (`lint.rs`):**
   - When running `lint_rtl` (`Verilator --lint-only`), generate or supply blackbox stubs from registered `project.macros` (LEF pin definitions or paired `.bb.v`) so valid SRAM/analog macro instantiations never fail Lint with `MODMISSING`.
3. **`P1-18` — Out-of-the-box SRAM registration in LibreLane & ORFS + Preflight checks:**
   - In `openhighway-backend-librelane`, auto-generate or attach macro blackbox Verilog (`vh`/`nl`) stubs from macro LEFs (when no explicit stub is provided) so registering `(LEF, GDS, LIB)` works without manual `(* blackbox *)` authoring.
   - In `openhighway-rtl/src/preflight.rs`, detect and warn/error on missing macro Verilog blackbox stubs, non-synthesizable PDK behavioral SRAM models (`$time`, syntax errors on ORFS `gf180`), and unplaced macros before flow launch.
   - Add diagnostic rules in `openhighway-diagnostics/src/rules.rs` for `[RSZ-0090]` max-transition violations and macro lint/blackbox failures.
4. **`P1-19` — Floorplan validation checks macro instance names against RTL:**
   - In `openhighway-viz-core/src/floorplan/placement.rs`, cross-check each `MacroPlacement.instance_name` against the RTL's actual `macro_instances` (when RTL sources are readable) and emit a clear `Error` (`unknown_macro_instance`, naming the actual RTL instances found) instead of returning `valid: true` and failing later with `MPL-0020`.
5. **`P1-20` — 90°-rotated `sky130` SRAM PDN validation:**
   - Detect `sky130*` macro rotations (`E` / `W` / `FE` / `FW`) that cause `PSM-0069` power connectivity failures in ORFS `openhighway-backend-orfs/src/power.rs` and `openhighway-viz-core/src/floorplan/placement.rs`: flag an explicit floorplan/preflight error or warning upfront and fail early in floorplan rather than wasting hours until `make finish`, plus add a `PSM-0069` diagnostic rule (never misdiagnose as "Routing congestion").
6. **`P1-21` — `KLayout.Render` multi-top-cell diagnostic rule:**
   - In `openhighway-diagnostics/src/rules.rs`, match `The layout has multiple top cells in Layout.top_cell` (from `KLayout.Render` in LibreLane) and emit an actionable diagnostic pointing directly to the `PRIMARY_GDSII_STREAMOUT_TOOL: "klayout"` fix.
7. **`P1-22` — Project creation from folder detects macro files (LEF/GDS/LIB):**
   - In `openhighway-rtl/src/create.rs` / `openhighway-workspace/src/create.rs`, when creating a project from a directory containing `.lef`/`.gds`/`.lib` macro assets, automatically attach matched macro references (or emit clear warnings listing discovered macro files and excluding non-synthesizable behavioral SRAM models).
8. **`P1-24` — Wire `Enable Full-Chip Padring` into backend config generation:**
   - When `project.floorplan.padring.enabled == true` and padring files have been generated (or configured), wire the generated chip wrapper top module, wrapper Verilog, and `FOOTPRINT_TCL` (`padring.tcl`) into ORFS `config.mk` generation (`openhighway-backend-orfs/src/config.rs`), and emit a clear Preflight/config note for LibreLane Classic explaining its padring integration status rather than silently ignoring `enabled: true`.

### 1.3 Analog & Mixed-Signal End-to-End Integration
9. **`P1-13` — Analog Magic DRC rule names (`drc.sh`):**
   - In `crates/openhighway-executor/src/analog/drc.sh`, supplement `drc listall why` with `drc find` (or full-cell bbox selection before `drc listall why`) so top-edge/boundary violations never fall back to `"violation that Magic did not explain"`.
10. **`P1-23` — Mixed-Signal project creation imports both RTL and SPICE/Xschem sources:**
    - In `crates/openhighway-workspace/src/create.rs`, when `domain == DesignDomain::MixedSignal`, import both `.v`/`.sv` RTL files AND `.spice`/`.sp`/`.cir`/`.sch` analog circuit files into `source_files` (instead of silently dropping analog files!).
11. **`P1-25` & `P1-26` — Analog Macro Packager & ORFS/LibreLane Integration:**
    - In `crates/openhighway-executor/src/analog/package.rs`:
      - Inspect power/ground pin widths/heights in generated `.lef` and emit an explicit warning when a power pin is narrower than standard PDN strap pitch/width (e.g. `< 2.0 µm` on `sky130` where `PSM-0069` occurs).
      - Strip or flatten empty placeholder subcells (like `nfet$4`, `vias_gen$22`) during GDS packaging (or warn explicitly) so ORFS GDS merge never fails with `LEF Cell '...' has no matching GDS/OAS cell`.
    - In `openhighway-rtl/src/preflight.rs` & `openhighway-backend-librelane/src/power.rs`: warn/error upfront when registered macros are unplaced in LibreLane Classic (`PDN-0235`) or missing `.bb.v` in sources (`MODMISSING`), and add diagnostics for `MPL-0048`, `PDN-0233`, `PDN-0235`, `RSZ-0074`.
    - In `openhighway-backend-orfs`: protect analog `inout` macro nets (e.g. `set_dont_touch` on analog/macro inout nets) so repair/resizer does not abort with `RSZ-0074` trying to buffer analog pins.
12. **`P1-28` — Co-Sim multi-source `.spice`/`.sch` inclusion & `post_layout_pex` awareness:**
    - In `crates/openhighway-executor/src/cosim/netlist.rs`, automatically include subcircuit definitions from other `.spice`/`.sch` files listed in `project.source_files` (matching ADE behavior), and honor `project.analog_setup.sim_view == PostLayoutPex` (or emit a clear warning if PEX substitution cannot be applied).
13. **`P1-29` — Allow waveform-only `.tran` SPICE testbenches without `.meas`:**
    - In `crates/openhighway-backend-spice/src/exec.rs`, when ngspice succeeds and writes valid `.raw` waveform file(s) without `.meas` outputs, treat the corner run as succeeded with a gentle informational note/warning instead of failing with `"the simulation measured nothing"`.
14. **`P1-30` — Allow hyphenated cell names (e.g. `ota-5t`) in SPICE/Xschem:**
    - In `crates/openhighway-backend-spice/src/config.rs`, allow hyphens `-` in SPICE/Xschem top cell identifiers (while still blocking shell/Tcl/SPICE injection characters like whitespace, quotes, `;`, `$`, `..`, `/`).
15. **`P1-31` — Rewrite SKY130 `.lib ...sky130.lib.spice.tt.red` model paths:**
    - In `crates/openhighway-backend-spice/src/config.rs` (`is_model_file`), recognize `sky130.lib.spice*.red` / Xschem `$::SKYWATER_MODELS/...` model includes so official SKY130 demos like `tb_inv.sch` run cleanly out of the box.

### 1.4 Preflight, Diagnostics & Multi-Clock SDC Accuracy
16. **`P1-11` — Accurate clock port detection & missing-module preflight check:**
    - Refine `openhighway-rtl/src/top.rs` `clock_ports` so data-sampled inputs (such as SPI `sck` not used in `posedge`/`negedge` sensitivity lists) are not misclassified as clocks.
    - Add a missing-module check in `openhighway-rtl/src/preflight.rs` (excluding registered macros and PDK standard cells) so designs missing a required module/RAM warn/fail in Preflight before synthesis.
17. **`P1-12` — Diagnostics Quick Fix opens the actual failing file from the log:**
    - In `crates/openhighway-diagnostics/src/rules.rs`, parse the filename/line referenced in the error log before falling back to the first Verilog file so `Open <file>` opens the actual offending file (`dmem.v`, not unrelated `adder.v`).
18. **`P1-37` — Multi-Clock SDC generator emits active `set_clock_groups`:**
    - In `crates/openhighway-rtl/src/sdc.rs`, when generating an SDC for 2+ clocks, emit an active (uncommented) `set_clock_groups -asynchronous ...` block (with an explanatory comment telling engineers to customize if clocks are synchronous) so `SDC Audit` immediately clears `missing_clock_groups`.

### 1.5 Core Performance Optimization (3x–20x Speedups)
19. **`P1-32` — LEC multiplier-search timeout & progress reporting (`lec.sh`):**
    - Add a bounded timeout (e.g. configurable or default 180 s per arithmetic/multiplier architecture probe) and explicit progress milestones in `crates/openhighway-executor/src/lec/lec.sh` so large multiplier-heavy designs (like 81k-cell JPEG) never hang indefinitely without progress.
20. **`P1-33` — Fast `slang` Deep Scan (`deep_scan.rs`):**
    - Eliminate the 2 GB AST bloat (`--ast-json-detailed-types` across the entire hierarchy) in `crates/openhighway-executor/src/deep_scan.rs` — scope `--ast-json-scope` to the top module and/or drop `--ast-json-detailed-types` so JPEG Deep Scan drops from ~25 s / 2 GB down to ~1–2 s and minimal disk usage while preserving accurate port widths, parameters, and macro instances.
21. **`P1-35` — Fast SKY130 combined SPICE models (`openhighway-backend-spice/src/config.rs`):**
    - Prefer `libs.tech/combined/sky130.lib.spice` when present in the PDK installation (falling back to `libs.tech/ngspice/sky130.lib.spice` if absent) so SKY130 corners & Monte Carlo run ~3.5x faster (14.9 s → ~4.3 s).

---

## 2. Frontend End-to-End Integration (`GPT` — React/TypeScript UI ONLY)

Target branch: `feat/v082-wave2-ui` (branched from `origin/main`).
Strict ownership: `apps/desktop/ui/**` ONLY. **Never modify Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, `Layout.tsx` core 0ms pan/zoom/Ruler rendering, or `WaveViewer.tsx` core canvas rendering.**

### 2.1 Four Wave 2 UI Deliverables
1. **`P1-19` — Floorplan `Place Instance` uses real RTL macro instance names (`FloorplanEditor.tsx`):**
   - Fetch/use `RtlScanReport.macro_instances` (from `scanRtl` / `deepScanRtl`) when placing a macro instance in `FloorplanEditor.tsx`.
   - When the user clicks `+ Place Instance` for macro `M`, pick the first unplaced matching RTL instance from `macro_instances` (where `module_name === M.name`, e.g. `u_ram` or `u_ota`) instead of fabricating `u_<macro_name>0`, and provide a datalist/dropdown of detected RTL instances so users can pick or edit effortlessly!
   - Also surface any `unknown_macro_instance` or `sky130` rotation issues returned by `validateFloorplan` prominently.
2. **`P1-25` — Hard Macro Packager defaults `Add .bb.v to project sources` to ON (`MacroDialog.tsx`):**
   - Default the `Add .bb.v to project sources` checkbox to `true` in `MacroDialog.tsx` so packaged analog macros immediately resolve in LibreLane/ORFS without `MODMISSING`, and clearly display any power-pin width warnings returned by `packageAnalogMacro`.
3. **`P1-38` — Persist Mixed-Signal Co-Simulation setup in `.ohw` (`Cosim.tsx`, `useFlow.ts` / `App.tsx`):**
   - Hydrate `Cosim.tsx` state (`digital_top`, `digital_sources`, `analog_netlist`, `bridges`, `vdd_v`, `v_il_v`, `v_ih_v`, `t_rise_ns`, `t_fall_ns`, `tran_step_ns`, `tran_stop_ns`, `corner`) from `project.cosim_setup` whenever a project opens or switches.
   - Persist edits back to `project.cosim_setup` (marking the project dirty so `File -> Save` writes it to `.ohw` and reopening restores every bridge row and transient parameter!).
   - Also update `mockClient.ts` / `mockWorkspace.ts` round-trip tests to verify `cosim_setup` survives save/reopen.
4. **`P1-39` — Padring "Import RTL Ports" one-click button (`Padring.tsx`, `padringModel.ts`):**
   - Add an **`Import RTL Ports`** button inside `Padring.tsx` that reads `RtlScanReport.top_ports` (via `scanRtl` / `deepScanRtl`) and populates pads around the N/S/E/W edges automatically:
     - Maps `input` → `digital_in`, `output` → `digital_out`, `inout` → `digital_inout` (expanding multi-bit buses `data[0]..data[w-1]` cleanly with a sensible cap/confirmation if huge), adds baseline `vdd_core`/`vss_core`/`vdd_io`/`vss_io` supply pads if none exist yet, and distributes them cleanly across the 4 edges without overwriting existing manually configured pads unless requested.
   - Also update Mock `scanRtl` / `deepScanRtl` to return realistic `top_ports` and `macro_instances` for unit and browser testing!

---

## 3. Verification Gates
- **Backend (`Claude`):**
  - `RUSTFLAGS="-D warnings" cargo test --workspace`
  - `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
  - Real container verification of SRAM LibreLane/ORFS out-of-the-box flow, Padring wired into ORFS, Analog `ota-5t` & `tb_inv.sch` & `.tran`-only & Magic DRC rule names, Co-Sim multi-source, JPEG Deep Scan speed/disk, SKY130 combined SPICE speed, and Multi-Clock SDC Audit pass.
- **Frontend (`GPT`):**
  - `npm run typecheck && npm run build`
  - `node --test tests/*.test.mjs` (all existing + new Wave 2 unit tests)
  - Existing Chromium regression suites + new Wave 2 Chromium suite (`P1-19` RTL macro instance placement, `P1-25` `.bb.v` default checked, `P1-38` `cosim_setup` save/reopen persistence, `P1-39` Padring "Import RTL Ports", 0px horizontal overflow, 0 extra backend renders on Layout Ruler/Heatmap/Inspect).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be written strictly in **English**.

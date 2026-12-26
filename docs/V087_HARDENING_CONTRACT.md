# OpenHIGHWAY v0.8.7 Hardening Contract (10 Live-Verification Items)

This contract locks the shared schema extensions, ownership boundaries, and verification gates for **v0.8.7**, addressing all **10 items** identified in the v0.8.6 real-EDA-tool verification pass (3 partial remainders `#71, #90, #106` + 7 new findings `#112–118`).

---

## 0. Shared Contract Extensions (Locked on `origin/main` in `openhighway-core` & `protocol.ts`)

Two additive, 100% backwards-compatible `#[serde(default)]` fields have been added:
1. `AnalogVerifyResult.sources_fingerprint: Option<String>` (`crates/openhighway-core/src/v051.rs` & `protocol.ts`) — SHA-256 project/input fingerprint captured when Analog DRC/LVS runs (`#112`).
2. `MixedSignalCosimResult.sources_fingerprint: Option<String>` (`crates/openhighway-core/src/v080.rs` & `protocol.ts`) — SHA-256 project/input fingerprint captured when Mixed-Signal Co-Simulation runs (`#113`).

No new HTTP routes or Tauri commands are required (reuses existing `POST /api/project/fingerprint` / Tauri `fingerprint_project`!).

---

## 1. Backend Hardening (`feat/v087-hardening-backend` — Claude, Rust Backend ONLY)

Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §4 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 Outdated Fingerprints for Analog Verify & Co-Simulation (`#112, #113`)
- Extend `sources_fingerprint()` in `crates/openhighway-workspace/src/fingerprint.rs` so it also hashes:
  - `analog_setup.layout_path` (file content when present) and `analog_setup.pex_netlist_path` (when `PostLayoutPex`),
  - `cosim_setup` (its settings AND the contents of its `analog_netlist` + `digital_sources` + included files when present),
  - while keeping hashes identical for projects where these fields are `None` (no regressions on existing digital tests!).
- Populate `AnalogVerifyResult.sources_fingerprint` at the start of `run_analog_verify` (including the requested `layout_path` / `schematic_path` if overridden) and persist it inside `analog_verify.json`.
- Populate `MixedSignalCosimResult.sources_fingerprint` at the start of `run_mixed_signal_cosim` and persist it inside `cosim_result.json`.

### 1.2 Honest Timing on Missing-Clock Digital Runs (`#114`)
- When an ORFS or LibreLane run finishes but STA/synthesis logs or SDC evaluation report that the configured `clock_port` was not found / no clocks are defined (e.g. `Port '<clk>' not found`, `No clocks defined`, `Clock '<clk>' not found`, or all paths unconstrained):
  - Record an explicit human-readable warning string in `RunMetrics.extra["clock_warning"]` (e.g. `"Configured clock port '<clk>' was not found — timing metrics are unconstrained"`),
  - Do NOT present a deceptive bogus `fmax_mhz` computed from an unconstrained / missing-clock virtual path (or ensure `clock_warning` is always populated so the UI flags WNS/Fmax and the Flow Navigator as amber warning instead of green pass!).

### 1.3 Missing `.include` Pre-Check & Specific Diagnostic Rule (`#115`)
- In SPICE Preflight (`openhighway-backend-spice` / `openhighway-rtl/src/preflight.rs`): inspect `.include` / `.inc` / `.lib` directives in workspace SPICE netlists (skipping PDK library paths loaded externally or absolute system paths) and emit a clear Preflight error (`missing_include`) when a referenced workspace file (e.g. `bias.spice`) does not exist — BEFORE launching ngspice!
- In `crates/openhighway-diagnostics/src/spice.rs`: add a dedicated **`spice.missing_include`** diagnostic rule (matched BEFORE `spice.convergence_or_model`!) when ngspice reports a missing include file (`Could not find include file ...` / `Cannot open ...`). Its title and suggestion must clearly name the missing included file (e.g. `"Included SPICE file is missing: bias.spice"`) and NEVER tell the user to install a PDK!

### 1.4 Misspelled SPICE Device Model Name Suggestions (`#116`)
- In `crates/openhighway-diagnostics/src/spice.rs`: when ngspice reports an unknown device/model name (e.g. `unable to find definition of model nfet_01v9` or `unknown model`), match the misspelled token against known PDK device models (e.g. SKY130 `nfet_01v8`, `pfet_01v8`, `nfet_01v8_lvt`, `pfet_01v8_hvt`, `nfet_g5v0d10v5`, `pfet_g5v0d10v5`, GF180 `nfet_03v3`, `pfet_03v3`, IHP-SG13G2 `sg13_lv_nmos`, `sg13_lv_pmos`, `sg13_hv_nmos`, `sg13_hv_pmos`, etc.) using edit distance!
- When a close match exists, emit a clear suggestion **`Unknown SPICE model 'nfet_01v9' — did you mean 'nfet_01v8'?'`**.
- Only suggest `"Enable Load PDK Models"` when `load_pdk_models` is actually `false` (never tell the user to turn on an option that is already ON!).

---

## 2. Frontend Hardening (`feat/v087-hardening-ui` — Codex or Claude, UI ONLY)

Strict ownership: `apps/desktop/ui/**` ONLY. Never modify Rust files, `protocol.ts`, `WaveViewer.tsx`, or core canvas/pan-zoom/offscreen-reprojection/LOD/Ruler rendering in `Layout.tsx`. Zero case-insensitive filename collisions under `apps/desktop/ui/src/**`.

1. **`#71` — Floorplan `Core Area` Visibility & Auto-Clamp on Die Shrink (`FloorplanEditor.tsx`, `Config.tsx`, `floorplan.ts`):**
   - Display Floorplan's effective `Core Area` in Flow Config just like `Die Area` (so it never appears blank while an invisible old `core_area` causes `'core_area' must be inside of 'die_area'`).
   - Whenever the user shrinks `die_area_um` in `FloorplanEditor` (or edits `die_area` in Flow Config), automatically clamp/inset an out-of-bounds `core_area` inside the new die bounds (or clear/recompute default margin cleanly) with a brief notice so `Run` is never silently blocked by stale invisible core coordinates!
2. **`#90` — Preflight Quick Fix (`Set core utilization to 15%`) Executes Consistently (`Preflight.tsx`, `App.tsx`):**
   - When clicking a Preflight Quick Fix button (such as `"Set core utilization to 15%"`), apply the setting AND immediately re-run Preflight / proceed with the run (matching how the analog spec-typo Quick Fix works!), instead of silently closing the modal without running or giving feedback.
3. **`#106` — Co-Sim Default Waveform Preserves Full Small Buses (`dac_0..dac_3`) (`waveformModel.ts`, `Waveforms.tsx`):**
   - In Co-Sim default trace auto-selection, do NOT slice a multi-bit bridge bus in half (showing only `dac_0`, `dac_1` and dropping `dac_2`, `dac_3`)! Keep all bits of a small bus (`<= 8` bits) together when selecting default traces, prioritizing digital ports & bridge buses (`clk`, `dac_0..3`, `result`, `done`, `v(out)`) ahead of internal currents.
4. **`#112` & `#113` — Live `Outdated` Badge on Analog Verify (DRC/LVS) & Mixed-Signal Co-Simulation (`AnalogSignoff.tsx`, `Cosim.tsx`, `CosimSummary.tsx`, `App.tsx`):**
   - Compare `verifyResult.sources_fingerprint` and `cosimResult.sources_fingerprint` against the active project's live `fingerprintProject` hash (the same hash already tracked for PVT `Outdated`!).
   - When they differ, display a prominent amber **`Outdated`** badge (e.g. `"Outdated — sources changed since last check"`) on Analog DRC/LVS (`AnalogSignoff.tsx`), Co-Simulation (`Cosim.tsx`), AND the Mixed-Signal Dashboard summary card (`CosimSummary.tsx`) so stale green `"Circuits match uniquely"` / `"Succeeded"` badges never mislead engineers.
5. **`#114` — Clock-Missing / Unconstrained Warning on Digital Runs (`FlowPanels.tsx`, `Dashboard.tsx`, `flowHistory.ts`):**
   - When `run.metrics.extra?.clock_warning` is present (or diagnostics report a missing/unconstrained clock), render the Flow Navigator Signoff/STA stage as **amber warning** (not green ✓!), and show an explicit amber **`Clock missing · Unconstrained`** warning badge beside WNS/Fmax on the Dashboard (and in the Run summary).
6. **`#117` — Smart DC Sweep Default Source & Output Waveform Trace (`AnalogSetup.tsx`, `netlistNodes.ts`, `waveformModel.ts`):**
   - When toggling DC sweep ON, prefer signal/input voltage sources (`vin`, `v_in`, `in`, `v1`, `v2`, non-supply sources) over supply rails (`vdd`, `vcc`, `vss`, `vdda`, `vddio`, `vdd_core`, `gnd`) when choosing the default `source`, and default a sensible sweep range (`0` to `1.8` V or nominal).
   - When opening a DC sweep waveform, select the **output voltage node** (`analog_setup.output_node`, `v(out)`, `v(vout)`, `v(tb_out)`) by default instead of the flat swept input voltage trace!
7. **`#118` — Eliminate Co-Sim Port Autocomplete Startup Race (`Cosim.tsx`, `App.tsx`):**
   - Trigger `scanRtlProject` proactively when opening a Mixed-Signal project or entering Co-Sim, show a subtle `"Scanning RTL ports…"` cue while loading, AND whenever `top_ports` finishes loading (`useEffect`), retroactively update any already-typed bridge rows whose `digital_port` matches a scanned port (if still at the default `1-bit input`, auto-fill the actual direction & bit width, e.g. `4-bit output` for `dac`)!

---

## 3. Verification Gates
- **Backend (`Claude`):** `RUSTFLAGS="-D warnings" cargo test --workspace` + `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` + live/unit verification of `#112`, `#113`, `#114`, `#115` (`bias.spice` missing include), and `#116` (`nfet_01v9` → `nfet_01v8`).
- **Frontend (`UI`):** `npm run typecheck`, `npm run build` (ZERO Vite chunk-size warnings!), all existing + new Node tests (`178+`), all existing + new Chromium regression suites (`25/25+`, 0px overflow, 0 extra Layout renders, pan/zoom preserved, 0 filename collisions).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be strictly in **English**.

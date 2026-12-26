# OpenHIGHWAY v0.8.7 Combined Hardening Contract (18 Live-Verification Items)

This contract locks the shared schema extensions, ownership boundaries, and verification gates for **v0.8.7**, addressing all **18 items** identified in the v0.8.6 real-EDA-tool verification passes (3 partial remainders `#71, #90, #106` + 7 findings `#112–118` + 8 signoff/usability findings `#119–126`).

---

## 0. Shared Contract Extensions (Locked on `origin/main` in `openhighway-core`, `openhighway-workspace` & `protocol.ts`)

All extensions are additive and 100% backwards-compatible via `#[serde(default)]`:
1. `AnalogVerifyResult.sources_fingerprint: Option<String>` (`crates/openhighway-core/src/v051.rs` & `protocol.ts`) — SHA-256 analog verification fingerprint (`#112`).
2. `MixedSignalCosimResult.sources_fingerprint: Option<String>` (`crates/openhighway-core/src/v080.rs` & `protocol.ts`) — SHA-256 co-simulation fingerprint (`#113`).
3. `FingerprintResponse` (`crates/openhighway-workspace/src/fingerprint.rs` & `protocol.ts`):
   - `sources_fingerprint: String` — domain-scoped fingerprint for the active backend (`#121`: digital backends exclude `analog_setup`/`cosim_setup`; `spice` excludes digital RTL/floorplan).
   - `analog_verify_fingerprint: Option<String>` — compares against `AnalogVerifyResult.sources_fingerprint` (`#112`, works even while active backend is digital).
   - `cosim_fingerprint: Option<String>` — compares against `MixedSignalCosimResult.sources_fingerprint` (`#113`, works even while active backend is digital).
4. `RtlSimResult` (`crates/openhighway-core/src/v03.rs` & `protocol.ts`):
   - `stale_netlist: bool` — `true` when post-synth/post-PnR simulation ran against a netlist older than current RTL sources (`#120`).
   - `warnings: Vec<String>` — explicit non-fatal simulation warnings (including stale netlist explanation).

No new HTTP routes or Tauri commands are required.

---

## 1. Backend Hardening (`feat/v087-hardening-backend` — Claude, Rust Backend ONLY)

Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §4 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 Mixed-Signal Tapeout Analog Integration Gate (`#119` — Highest Priority)
- In `crates/openhighway-executor/src/tapeout/` (`checklist.rs`, `readiness.rs`, `mod.rs`):
  - For `DesignDomain::MixedSignal` projects that contain analog circuits (`.spice`/`.sp`/`.cir`/`.ckt`/`.sch` sources, `analog_setup`, or `cosim_setup`), add a **required** Tapeout Checklist item **`Mixed-Signal Analog Integration`**:
    - If `project.macros` is empty (no packaged hard macro integrated into the top-level digital GDS), mark the check **`fail`** so `ready_for_tapeout = false` with an actionable message: `"Mixed-signal project has analog circuits but no integrated hard macro in the top-level GDS — package the analog block and add it to Macros before tapeout."`
    - When macros are present, verify at least one macro is actually referenced/instantiated or present in the design (and report pass/warn clearly if analog DRC/LVS has not been run yet).

### 1.2 Stale Netlist Detection in Gate-Level Simulation (`#120`)
- In `crates/openhighway-executor/src/rtl_sim.rs`:
  - When `sim_mode` is `PostSynth` or `PostPnr`: compare the selected netlist file's `mtime` (and/or latest run's `sources_fingerprint` against the current digital `sources_fingerprint`) with the project's RTL sources (and included headers).
  - If RTL sources were modified after the netlist was generated, set `RtlSimResult.stale_netlist = true` and append a clear warning to `RtlSimResult.warnings` (e.g. `"Stale netlist: RTL sources were modified after '<netlist>' was generated — re-run Synthesis/PnR before trusting gate-level results."`).

### 1.3 Domain-Scoped Fingerprints (`#112, #113, #121`)
- In `crates/openhighway-workspace/src/fingerprint.rs`:
  - **Digital backends (`orfs`, `librelane`, etc.):** `sources_fingerprint()` hashes digital inputs ONLY (`backend_id`, `pdk`, `top_module`, digital RTL sources + included headers, digital `config`, `macros`, `floorplan`, SDC/TCL files) — **EXCLUDING** `analog_setup` and `cosim_setup` so toggling `.op` or Co-Sim settings NEVER marks Digital GDSII `Outdated` (`#121`)!
  - **Analog backend (`spice`):** `sources_fingerprint()` hashes analog inputs ONLY (`backend_id`, `pdk`, `analog_setup` + `top_cell` + `pex_netlist_path` when `PostLayoutPex`, analog/SPICE sources + included files, SPICE `config`) — **EXCLUDING** unrelated digital RTL/floorplan.
  - **`analog_verify_fingerprint` (`#112`):** Populate on `FingerprintResponse` and on `AnalogVerifyResult.sources_fingerprint` (persisted in `analog_verify.json`) covering `pdk`, analog/SPICE sources + included files, `analog_setup.top_cell`, and `layout_path` (file content when present).
  - **`cosim_fingerprint` (`#113`):** Populate on `FingerprintResponse` and on `MixedSignalCosimResult.sources_fingerprint` (persisted in `cosim_result.json`) covering `pdk`, `cosim_setup` (and its `analog_netlist` + `digital_sources` + included files), and `top_module`.

### 1.4 Honest Timing on Missing-Clock Runs, Accurate SPICE Diagnostics & Size Estimator (`#114, #115, #116, #123, #125, #126`)
- **`#114` (Missing-Clock Digital Runs):** When ORFS/LibreLane logs or SDC checks report that the configured `clock_port` was not found or no clocks are defined (unconstrained timing), store a human-readable warning in `RunMetrics.extra["clock_warning"]` (e.g. `"Configured clock port '<clk>' was not found — timing metrics are unconstrained"`) and avoid reporting a deceptive passing `fmax_mhz` from an unconstrained virtual path.
- **`#115` (Missing `.include` Pre-Check & Specific Diagnostic Rule):**
  - In SPICE Preflight, inspect workspace `.include` / `.inc` / `.lib` references (skipping external PDK/system library paths) and emit a Preflight error (`missing_include`) naming the missing file (e.g. `bias.spice`) BEFORE launching ngspice.
  - In `crates/openhighway-diagnostics/src/spice.rs`, add a dedicated `spice.missing_include` rule (higher priority than `spice.convergence_or_model`) clearly naming the missing file and NEVER telling the user to install a PDK.
- **`#116` (Misspelled SPICE Device Model Name Suggestions):**
  - In `crates/openhighway-diagnostics/src/spice.rs`, match unknown device/model tokens (e.g. `nfet_01v9`) against known PDK device models (SKY130 `nfet_01v8`/`pfet_01v8`/etc., GF180, IHP-SG13G2) via edit distance and suggest **`Unknown SPICE model 'nfet_01v9' — did you mean 'nfet_01v8'?`**.
  - Only suggest enabling `Load PDK Models` when `load_pdk_models` is actually `false`.
- **`#123` (Missing Analysis vs Missing Testbench):**
  - When a SPICE project has a valid circuit/testbench netlist with NO explicit `.tran`/`.ac`/`.dc`/`.op`/`.noise` card AND `analog_setup.analyses` is empty, detect this in **Preflight** and runtime errors with a clear message (`"No analysis is enabled — enable OP, AC, Tran, DC, or Noise in Analog Setup"`), NEVER misleadingly reporting `"Testbench is missing"`.
- **`#125` (Small-Design Size Estimator Accuracy):**
  - Calibrate `crates/openhighway-rtl/src/structure/size.rs` and `small_design.rs` so sequential/FSM/comparator/datapath designs like `sar` are not underestimated below an 8-bit `counter` — avoiding false small-design warnings on designs that succeed cleanly at 40% utilization while still warning on genuinely tiny counters.
- **`#126` (LibreLane Warning Summary Diagnostics):**
  - In `crates/openhighway-diagnostics` (or run summary metadata), categorize/summarize high-volume routine LibreLane warnings (separating routine PDK/LEF/Liberty library warnings from actionable design warnings) so engineers with `Warnings: 605` and `Diagnostics: 0` immediately see a concise breakdown instead of guessing whether any warning matters.

---

## 2. Frontend Hardening (`feat/v087-hardening-ui` — Codex or Claude, UI ONLY)

Strict ownership: `apps/desktop/ui/**` ONLY. Never modify Rust files, `protocol.ts`, `WaveViewer.tsx`, or core canvas/pan-zoom/offscreen-reprojection/LOD/Ruler rendering in `Layout.tsx`. Zero case-insensitive filename collisions under `apps/desktop/ui/src/**`.

1. **`#71` — Floorplan `Core Area` Visibility & Auto-Clamp on Die Shrink (`FloorplanEditor.tsx`, `Config.tsx`, `floorplan.ts`):**
   - Display Floorplan's effective `Core Area` in Flow Config just like `Die Area` (never blank while an invisible old `core_area` triggers `'core_area' must be inside of 'die_area'`).
   - When shrinking `die_area_um` in `FloorplanEditor` (or editing `die_area` in Flow Config), automatically clamp/recompute an out-of-bounds `core_area` inside the new die bounds with a brief notice.
2. **`#90` — Consistent Preflight Quick Fix Re-Run (`Preflight.tsx`, `App.tsx`):**
   - Clicking a Preflight Quick Fix button (such as `"Set core utilization to 15%"`) applies the change AND immediately re-runs Preflight / proceeds with the run (matching the analog spec-typo Quick Fix UX) instead of silently closing the modal with no feedback.
3. **`#106` — Co-Sim Default Waveform Preserves Full Small Buses (`dac_0..dac_3`) (`waveformModel.ts`, `Waveforms.tsx`):**
   - In Co-Sim default trace auto-selection, keep all bits of a small multi-bit bus (`<= 8` bits, e.g. `dac_0`, `dac_1`, `dac_2`, `dac_3`) together rather than slicing mid-bus after 2 bits, prioritizing digital ports & bridge buses (`clk`, `dac_0..3`, `result`, `done`, `v(out)`) ahead of internal currents.
4. **`#112`, `#113` & `#121` — Domain-Scoped Live `Outdated` Badges (`AnalogSignoff.tsx`, `Cosim.tsx`, `CosimSummary.tsx`, `App.tsx`):**
   - Store the full `FingerprintResponse` (`sources_fingerprint`, `analog_verify_fingerprint`, `cosim_fingerprint`) from `fingerprintProject`.
   - Compare `verifyResult.sources_fingerprint` against `analog_verify_fingerprint` (fallback `sources_fingerprint`) and `cosimResult.sources_fingerprint` against `cosim_fingerprint` (fallback `sources_fingerprint`).
   - Render a prominent amber **`Outdated`** badge on Analog DRC/LVS (`AnalogSignoff.tsx`), Co-Simulation (`Cosim.tsx`), and the Mixed-Signal Dashboard summary card (`CosimSummary.tsx`) when stale, while keeping Digital GDSII unaffected by analog-only edits.
5. **`#114` — Clock-Missing / Unconstrained Warning on Digital Runs (`FlowPanels.tsx`, `Dashboard.tsx`, `flowHistory.ts`):**
   - When `run.metrics.extra?.clock_warning` is present (or diagnostics report a missing/unconstrained clock), mark Flow Navigator Signoff/STA **amber warning** (not green ✓) and display an amber **`Clock missing · Unconstrained`** warning badge beside WNS/Fmax on the Dashboard.
6. **`#117` — Smart DC Sweep Default Source & Output Waveform Trace (`AnalogSetup.tsx`, `netlistNodes.ts`, `waveformModel.ts`):**
   - When toggling DC sweep ON, prefer input/signal sources (`vin`, `v_in`, `in`, `v1`, `v2`, non-supply sources) over supply rails (`vdd`, `vcc`, `vss`, `vdda`, `vddio`, `vdd_core`, `gnd`) as the default source, and default DC sweep waveform traces to the **output node** (`analog_setup.output_node`, `v(out)`, `v(vout)`, `v(tb_out)`) instead of the flat swept input voltage.
7. **`#118` — Eliminate Co-Sim Port Autocomplete Startup Race (`Cosim.tsx`, `App.tsx`):**
   - Proactively trigger `scanRtlProject` when opening a Mixed-Signal project or entering Co-Sim, show a subtle `"Scanning RTL ports…"` cue while loading, and retroactively update any already-typed bridge rows matching a scanned port once `top_ports` arrives (if still at default `1-bit input`, auto-fill actual direction & width, e.g. `4-bit output` for `dac`).
8. **`#120` — Stale Gate-Level Simulation Warning Badge (`SimulationRunner.tsx`, `Verification.tsx`):**
   - When `RtlSimResult.stale_netlist` is true (or `warnings` is non-empty), display a prominent amber **`Outdated netlist`** badge and the warning text alongside simulation results instead of an unqualified green **`Passed`**.
9. **`#122` — Readable Monte Carlo Histogram Scaling & Non-Overlapping σ Labels (`MonteCarlo.tsx`):**
   - Scale the histogram x-axis tightly around the actual sample distribution (`min`..`max` with padding); if a spec limit lies far outside the distribution, show a clear edge indicator (`← Spec ≥ 60 dB (+5.8 dB margin)`) instead of crushing bars into thin lines.
   - Stagger/space `-3σ`, `μ`, and `+3σ` labels cleanly so they never overlap.
10. **`#124` — Auto-Load Nominal Corner Waveform After Analog PVT Finishes (`App.tsx`, `Waveforms.tsx`):**
    - When an Analog PVT run finishes and generates corner `.raw` waveforms, automatically load the nominal corner (`tt_25c` or first available corner) into `Waveforms` so switching to Waveforms immediately shows traces without manual file picking.
11. **`#126` — Grouped Warning Summary in Logs / Diagnostics (`FlowPanels.tsx`, `Diagnostics.tsx`):**
    - When a completed run has many raw log warnings (`Warnings: 605`) and `0` structured diagnostics, render a compact grouped summary (distinguishing repeated routine PDK/tool warnings from unique design warnings) so engineers can immediately verify whether any warning requires action.

---

## 3. Verification Gates
- **Backend (`Claude`):** `RUSTFLAGS="-D warnings" cargo test --workspace` + `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` + live/unit verification of `#112–116`, `#119` (mixed-signal without macro blocked from tapeout), `#120` (stale post-synth netlist warning), `#121` (domain-scoped fingerprints), `#123` (no analysis vs missing testbench), `#125` (`sar` vs `counter`), `#126` (LibreLane warning grouping).
- **Frontend (`UI`):** `npm run typecheck`, `npm run build` (ZERO Vite chunk-size warnings!), all existing + new Node tests (`181+`), all existing + new Chromium regression suites (`25/25+`, 0px overflow, 0 extra Layout renders, pan/zoom preserved, 0 filename collisions).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be strictly in **English**.

# OpenHIGHWAY v0.5.0 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, SPICE deck generation rules, waveform overlay behavior, Monte Carlo statistics, Xschem SVG preview, and UI contracts for **v0.5.0 (Analog ADE Cockpit)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v050.rs` (plus additive `#[serde(default)]` fields on `ProjectManifest.analog_setup`, `AnalogCornerMetrics.{gain_margin_db, integrated_noise_uvrms, non_sat_mosfets}`, and `AppEvent::MonteCarloUpdated`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

> **Design Principle (Explicit User Requirement):** Do **NOT** add starter circuit templates, "New from Template" flows, or fake sample data in live modes (`http` / `tauri`). Keep live UI cleanly empty until the user imports real `.spice`/`.sch` files and runs real simulations. Synthetic fixtures belong strictly in `mock` mode and automated tests.

---

## 1. Declarative Analog Analysis & Measurement Setup (`ProjectManifest.analog_setup`)

### 1.1 Persistence & Backward Compatibility
- Stored directly on `ProjectManifest.analog_setup: Option<AnalogSetupConfig>` (`#[serde(default)]`) so `.ohw` project files persist structured analyses, `.meas` specs, and Monte Carlo defaults cleanly without stringified JSON inside `config`.
- **Backward Compatibility Rule:**
  - When `project.analog_setup` is `None` or `analog_setup.analyses` is empty, `openhighway-backend-spice` MUST preserve existing v0.1–v0.4 behavior unchanged (honor user `.control` / analysis cards in netlists, or auto-generate the op-amp testbench for bare subcircuits).
  - When `analog_setup.analyses` is non-empty:
    - If user netlists ALREADY contain a `.control` section, do **not** inject a conflicting `.control` block; log a non-fatal warning noting that `analog_setup.analyses` was skipped because the netlist defines its own `.control` section.
    - Otherwise, generate the structured `.control` runner in `testbench.spice` executing every configured analysis sequentially (`op`, `ac`, `tran`, `dc`, `noise`) and writing `op.raw`, `ac.raw`, `tran.raw`, `dc.raw`, `noise.raw` (with ASCII `ac.raw` for fast Bode parsing and binary for large `tran.raw`/`dc.raw`/`noise.raw`).
    - Emit every entry in `analog_setup.measurements` as `.meas <analysis> <name> <expression>` after validating safe identifiers and rejecting newlines/control characters.
- **Validation (`generate_config` & preflight):**
  - Reject invalid identifiers, non-positive frequency/time steps (`start_hz <= 0`, `stop_hz <= start_hz`, `step_ns <= 0`, `stop_ns <= 0`, `step == 0`), or unsafe characters in node/source/measurement names with `CoreError::Config`.
- **Extended `AnalogCornerMetrics` (additive `#[serde(default)]`):**
  - `gain_margin_db`: computed from `ac.raw` at the first `-180°` phase crossover (positive dB means stable gain margin) or parsed from `.meas` (`gain_margin_db` / `gain_margin` / `gm_db`).
  - `integrated_noise_uvrms`: parsed from `.noise` integrated output/input noise (`inoise_total` / `onoise_total` converted to `µVrms`) or `.meas` (`integrated_noise_uvrms` / `noise_uvrms`).
  - `non_sat_mosfets`: count of NMOS/PMOS devices in `Cutoff` or `Linear` operating region when `.op` device table extraction runs in that corner.

---

## 2. Per-Transistor DC Operating Point (`.op`) Inspector

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Fetch per-device DC operating point table | `POST /api/analog/op-report` (`AnalogOpReportRequest`) | `get_analog_op_report { req }` | `AnalogOpReport` |

### 2.1 Backend Semantics (`openhighway-backend-spice`, `apps/server`, `apps/desktop/src-tauri`)
- **Capturing Device Bias During `.op`:**
  - Whenever an `.op` analysis runs (either via `AnalogAnalysisSpec::Op { include_device_table: true }`, the auto-generated amplifier testbench, or a generated analysis runner containing `.op`), emit ngspice commands to dump active MOSFET/BJT/diode operating-point parameters into `devices_op.txt` inside each corner directory (`sim_<corner>/devices_op.txt`).
  - Handle real PDK model parameter names across `sky130A` (BSIM4), `gf180mcuD` (BSIM3/BSIM4), and `ihp-sg13g2` (PSP103 OSDI + HBT) cleanly:
    - Normalize sign conventions consistently (`id_ua`, `vgs_v`, `vds_v`, `vth_v`, `vdsat_v`, `gm_us`, `gds_us`, `cgg_ff`) and compute derived metrics:
      - `vov_v = |vgs_v| - |vth_v|` (when both present)
      - `headroom_v = |vds_v| - |vdsat_v|` (when both present; negative means Linear/Triode!)
      - `gm_id = |gm| / |id|` in `V^-1` (when `|id| > 1e-15 A`)
      - `ro_kohm = (1.0 / gds) / 1e3` in `kΩ` (when `gds > 0`)
    - Classify MOSFET `OperatingRegion`:
      - `Cutoff`: `|id| < 1e-12 A` (or `|vgs| < |vth|` with `|id| < 1e-10 A`)
      - `Subthreshold`: `|vgs| < |vth|` and `|id| >= 1e-10 A`
      - `Linear`: `|vds| < |vdsat|` (`headroom_v < 0`)
      - `Saturation`: `|vds| >= |vdsat|` (`headroom_v >= 0`)
    - Classify BJT `OperatingRegion` (`ForwardActive`, `Saturation`, `Cutoff`, `Reverse`) when bipolar devices (e.g. IHP SG13G2 HBT) are present.
    - Populate `AnalogOpReport.warnings` for non-saturated MOSFETs and low-headroom MOSFETs (`Saturation` with `0 <= headroom_v < 0.05` V).
    - Fetch `devices_op.txt` back from SSH remotes alongside `ngspice.log` / `.raw` files.
- **`get_analog_op_report` Behavior:**
  - Scans `.openhighway-work/<project_id>/sim_*/devices_op.txt` to populate `available_corners` (sorted).
  - Selects `req.corner` if provided (else prefers `tt_25c` if present, otherwise first available corner).
  - Returns `404` / `CoreError::NotFound` if no `.op` device dump exists yet for that project/corner.

---

## 3. Multi-Corner Waveform Overlay & Synchronized Bode Stability Markers

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Query multi-corner overlaid analog traces | `POST /api/waveforms/overlay` (`WaveformOverlayRequest`) | `query_waveform_overlay { req }` | `WaveformOverlayResponse` |

### 3.1 Backend Semantics (`openhighway-waveform`, `apps/server`, `apps/desktop/src-tauri`)
- Accepts `req.sources: Vec<OverlayTraceSource>` (`{ path, label, signal_id }`), `req.x_range: Option<[f64; 2]>`, and `req.max_buckets` (clamped `64..=4096`).
- Validates every `path` is workspace-jailed (preventing directory traversal outside workspace / `.openhighway-work/<project_id>/`).
- Reuses the cached `WaveformStore` document per `path` (reloading if modified on disk).
- Computes:
  - `x_bounds`: union `[min_x, max_x]` across all requested traces (all sources must share compatible axis log/unit; return `400` if empty or mismatched digital/axis).
  - `x_range`: `req.x_range.unwrap_or(x_bounds)`.
  - Downsamples each analog trace over `x_range` into lossless min/max `AnalogBucket`s (never sending raw sample arrays over JSON).
  - `y_bounds`: union `[min_y, max_y]` across all returned traces.
- **Automatic `bode_markers: Option<BodeStabilityMarkers>`:**
  - When a trace is an AC decibel magnitude signal (`signal_id` matching `<scope>.db(<expr>)`, e.g. `ac1.db(v(out))`) and the sibling `<scope>.phase(<expr>)` exists in the same document, compute exact:
    - `dc_gain_db` (low-frequency gain)
    - `ugbw_hz` (0 dB falling crossover, log-frequency interpolated)
    - `phase_margin_deg` (`180 + (unwrapped_phase(ugbw) - dc_phase)`)
    - `phase_crossover_hz` (first frequency where `unwrapped_phase - dc_phase` crosses `-180°`)
    - `gain_margin_db` (`-gain_db(phase_crossover_hz)`, positive = stable)

---

## 4. Parallel Monte Carlo Mismatch & Yield Analysis

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Start parallel Monte Carlo run | `POST /api/analog/monte-carlo/start` (`MonteCarloRequest`) | `start_monte_carlo { req }` | `MonteCarloRecord` |
| Cancel running Monte Carlo | `POST /api/analog/monte-carlo/:mc_id/cancel` | `cancel_monte_carlo { mc_id }` | `MonteCarloRecord` |
| List Monte Carlo runs for project | `GET /api/analog/monte-carlo?project_id=...` | `list_monte_carlo_runs { project_id }` | `MonteCarloRecord[]` |

### 4.1 Streaming Event
- `AppEvent::MonteCarloUpdated { run: MonteCarloRecord }` (`event: "monte_carlo_updated"`), broadcast over WebSocket (`/api/events`) and Tauri events (remember v0.3.5 note: UI listens on a single channel to avoid duplicates).
- At most one active Monte Carlo run per `project_id`; overlapping starts return `409 Conflict`.
- Persisted to `.openhighway-work/<project_id>/monte_carlo.json` so reopening the project restores previous Monte Carlo records and histograms.

### 4.2 Backend Semantics (`openhighway-backend-spice`, `openhighway-executor`)
- Clamps `trials` to `2..=1000` (errors with `400` if `< 2`), validates `corner` via `Corner::parse`, and derives deterministic per-trial seeds (e.g. `base_seed + index`).
- Executes trials in parallel waves bounded by `req.max_parallel.unwrap_or(sweep.max_parallel)` under `.openhighway-work/<project_id>/mc_<mc_id>/trial_<index>/`, with immediate cancellation stopping remaining trials and killing active ngspice child processes/containers cleanly (`completed: true, cancelled: true` emitted in final `MonteCarloUpdated`).
- **PDK Statistical Models & `seed` Injection:**
  - Injects `set seed=<trial_seed>` in each trial's `.spiceinit` / `.control` so ngspice's `gauss()` / `agauss()` / PDK statistical distributions vary deterministically per trial.
  - When `load_pdk_models` is `true`, selects the PDK's mismatch/process statistical corner sections according to `MonteCarloMode` (`Mismatch`, `Process`, `Both`) for `sky130*`, `gf180mcu*`, and `ihp-sg13g2` (document exact section mappings verified in container in §6).
  - If `completed_trials >= 2` and every measured spec has `std_dev == 0.0`, set a helpful `MonteCarloRecord.warning` explaining that no statistical variation occurred (e.g. enable `Load PDK Models` or add `gauss()`/`agauss()` parameters).
- **Statistics & Histogram Calculation:**
  - For every measured quantity across succeeded trials, compute:
    - `sample_count`, `mean`, `std_dev` (sample std dev `n-1` when `n >= 2`), `min`, `max`, `p05`, `median`, `p95`, `sigma3_low`, `sigma3_high`
    - `limit_min` / `limit_max` matched from project `specs` (`>=` / `<=`)
    - `passed_count`, `yield_pct`, `worst_trial_index` (trial violating spec by largest margin, or farthest from spec threshold)
    - `bins`: 10–16 histogram bins covering `[min, max]` with `low`, `high`, `count`, and `pass_count`.
  - Compute `overall_yield_pct = 100.0 * passed_trials / completed_trials` (0.0 when `completed_trials == 0`).

---

## 5. Built-in Xschem `.sch` SVG Schematic Preview

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Render `.sch` schematic to SVG | `POST /api/analog/schematic-preview` (`SchematicPreviewRequest`) | `render_schematic_preview { req }` | `SchematicPreviewResponse` |

### 5.1 Backend Semantics (`openhighway-backend-spice`, `openhighway-executor`)
- Validates `req.schematic_path` is workspace-jailed and ends with `.sch` (rejecting non-`.sch` or path escapes with `400`).
- Computes a SHA-256 cache key over the `.sch` contents, sibling/project `.sym` files, and `project.pdk`; caches sanitized SVG at `.openhighway-work/<project_id>/schematic-cache/<hash>.svg`. Returns immediately with `cache_hit: true` when present and `!req.force_refresh`.
- Runs headless `xschem --no_x --svg --plotfile <out.svg> --quit` (with PDK `xschemrc` when available) on `project.target` (`Local`, `Docker` via `hpretl/iic-osic-tools`, or `SshRemote`).
- **SVG Sanitization (Required):** Strip any `<script>...</script>`, `<foreignObject>...</foreignObject>`, `javascript:` URLs, and inline `on*=...` event handler attributes before caching/returning.

---

## 6. Frontend UI Contract (`GPT` — `apps/desktop/ui/**` ONLY)

1. **Transport Client (`client.ts` + HTTP / Tauri IPC / Mock):**
   - `getAnalogOpReport(req)` (`POST /api/analog/op-report` / `get_analog_op_report { req }`)
   - `queryWaveformOverlay(req)` (`POST /api/waveforms/overlay` / `query_waveform_overlay { req }`)
   - `startMonteCarlo(req)` (`POST /api/analog/monte-carlo/start` / `start_monte_carlo { req }`)
   - `cancelMonteCarlo(mcId)` (`POST /api/analog/monte-carlo/${encodeURIComponent(mcId)}/cancel` / `cancel_monte_carlo { mc_id: mcId }`)
   - `listMonteCarloRuns(projectId)` (`GET /api/analog/monte-carlo?project_id=...` / `list_monte_carlo_runs { project_id: projectId }`)
   - `renderSchematicPreview(req)` (`POST /api/analog/schematic-preview` / `render_schematic_preview { req }`)
   - Subscribe to `AppEvent` `monte_carlo_updated` alongside `sweep_updated` (single listener, no duplicate events in Tauri).
2. **ADE Analysis & Measurement Builder (in `Flow Config` when `project.backend_id === "spice"`):**
   - Structured editor for `project.analog_setup` (`OP`, `AC`, `Tran`, `DC`, `Noise` toggleable analysis cards + `.meas` table + Monte Carlo defaults), saving cleanly into `.ohw` and updating `Config Preview` live.
   - Zero starter templates or fake demo buttons in live modes!
3. **Device Operating Point (`.op`) Inspector (in `Dashboard` for analog projects + detachable/tab-accessible view):**
   - Corner selector (`available_corners`), search/filter (`All | Non-Sat / Low Headroom | NMOS | PMOS | BJT`), sortable bias table (`Instance`, `Model`, `Region` color badge: green `Saturation` / amber `Linear` or `Subthreshold` / red `Cutoff`, `Id (µA)`, `Vgs`, `Vds`, `Vth`, `Vdsat`, `Headroom`, `gm (µS)`, `gm/Id`, `ro (kΩ)`, `Cgg (fF)`), plus warning banner for non-saturated or `< 50 mV` headroom devices.
   - Extend PVT Corner Matrix table in `Dashboard.tsx` to display `Gain Margin (dB)`, `Noise (µVrms)`, and `Non-Sat` columns when present.
4. **Multi-Corner Waveform Overlay & Synchronized Bode Plotter (in `Waveforms`):**
   - Preserve existing digital/analog `WaveViewer` 0ms pan/zoom performance and all existing tests!
   - Add an **`Overlay Corners`** / **`Bode View`** mode when viewing analog `.raw` artifacts from multi-corner runs (e.g. `sim_*/ac.raw`, `sim_*/tran.raw`, `sim_*/dc.raw`, `sim_*/noise.raw`):
     - Corner multi-select legend (distinct color per corner, toggle visibility).
     - **Bode Mode:** Synchronized stacked **Magnitude (dB)** top plot + **Phase (°)** bottom plot sharing the same log-frequency X-axis, zoom/pan, and A/B cursors, drawing 0 dB & -180° reference lines plus per-corner `UGBW`, `PM`, and `GM` callout table from `bode_markers`.
     - **Overlay Mode:** Overlay any selected `tran`/`dc`/`noise` signal across chosen corners on a shared canvas with per-corner cursor readouts.
5. **Monte Carlo & Yield Panel (dedicated view / mode in `Sweep` or `Dashboard` for analog projects):**
   - Controls: `Trials` (e.g. `30`), `Seed` (`42`), `Corner` dropdown, `Mode` (`Mismatch` / `Process` / `Both`), `Run Monte Carlo` / `Cancel` button, live progress bar (`completed_trials / total_trials`), and historical run selector.
   - **Yield Summary & Histogram:** Overall Yield % badge, per-spec selector tabs/cards (`Mean`, `σ`, `±3σ`, `Min/Max`, `Yield %`), interactive SVG/Canvas **Histogram** (green pass bars / red fail bars, vertical spec limit lines, Gaussian `μ ± 3σ` reference markers), and clickable **Worst-Case Trial** inspector table.
6. **Built-in Xschem `.sch` SVG Preview (in `Sources`):**
   - When a `.sch` file is selected in `Sources`, show a **`Code | Schematic`** toggle alongside existing editor actions + `Refresh` button (`force_refresh: true`).
   - Renders the returned sanitized SVG inside an interactive pan/zoom container (wheel zoom, drag pan, Fit button) without mutating or blocking raw `.sch` text editing.
7. **Ownership & Invariants:**
   - **Claude (`feat/v050-analog-ade-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`). Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v050.rs`.
   - **GPT (`feat/v050-analog-ade-ui`):** `apps/desktop/ui/**` only. Never touches Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, or `Layout.tsx` core rendering.
   - **Language Policy:** Write ALL commit messages, PR titles/descriptions, documentation updates, and code comments strictly in **English**.

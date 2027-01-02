# OpenHIGHWAY v1.3.0 Contract — Analog & Mixed-Signal Signal Integrity and SPICE Auto-Sizing

**Scope:** Extend OpenHIGHWAY's analog and mixed-signal workbench with:
1. **Transient Spectral Analysis (FFT / SNR / SINAD / THD / SFDR / ENOB)** on `.raw` / `.csv` / `.vcd` / `.fst` transient waveforms.
2. **Transient Eye Diagram Analysis** (UI folding, auto-phase alignment, Eye Height / Width, Peak-to-Peak & RMS Jitter, Rise/Fall times).
3. **SPICE `.param` Overrides & Analog Auto-Sizing** across PVT corners via the existing Auto-Tune infrastructure.
4. **Real `ngspice` & `iverilog` CI Verification** so analog corner sweeps, `.param` auto-sizing, FFT/Eye analysis, and RTL simulation run against real tools on every PR.

**Shared Types:**
- Rust: `crates/openhighway-core/src/v130.rs` and `crates/openhighway-core/src/v080.rs` (`AutoTuneObjective`, `AutoTuneRequest`)
- TypeScript: `apps/desktop/ui/src/contracts/protocol.ts`

---

## 1. Transport Endpoints, Tauri Commands & CLI

| Feature | HTTP Route (`apps/server`) | Tauri Command (`src-tauri`) | CLI Subcommand (`apps/cli`) |
| :--- | :--- | :--- | :--- |
| Transient FFT / ENOB | `POST /api/waveforms/fft` | `analyze_waveform_fft` (`request: WaveformFftRequest`) | `openhighway waves fft <path> --signal <name> [--window hann\|blackman_harris\|rectangular] [--start <sec>] [--stop <sec>] [--samples <N>] [--fundamental-hz <hz>] [--harmonics <2..10>] [--keep-dc] [--json]` |
| Transient Eye Diagram | `POST /api/waveforms/eye` | `analyze_waveform_eye` (`request: WaveformEyeRequest`) | `openhighway waves eye <path> --signal <name> --ui-ns <ns> [--span-ui <1..2>] [--start <sec>] [--stop <sec>] [--threshold <val>] [--offset-ns <ns>] [--json]` |
| SPICE `.param` Auto-Sizing | Existing `POST /api/autotune/start`, `GET /api/autotune`, `POST /api/autotune/{tune_id}/cancel` | Existing `start_auto_tune`, `list_auto_tunes`, `cancel_auto_tune` | Existing `openhighway autotune <project.ohw> --objective meet_specs\|min_power\|max_gain\|max_bandwidth --knob param.<name>=<min>:<max>:<step> [--allow-spec-violations] [--trials <N>] [--json]` |

---

## 2. Transient Spectral Analysis (`openhighway-waveform`)

### 2.1 Resampling & Windowing
1. Reject non-time-domain waveforms (e.g., AC frequency sweep `x_is_log == true` or DC voltage/current sweep) with `CoreError::Config`.
2. Slice the requested signal to `time_range` (default: full signal time domain). Require at least 8 finite samples and `t_stop > t_start`.
3. **Uniform linear resampling:** SPICE `.tran` outputs have variable adaptive timesteps. Resample linearly onto `N` strictly uniform points `t_k = t_start + k * dt` (`k = 0..N`, `dt = (t_stop - t_start) / N`) where `N` is a power of 2:
   - If `sample_count` is specified, round up/clamp to a power of 2 in `64..=65536`.
   - Otherwise pick the largest power of 2 in `256..=16384` not exceeding `2 * raw_sample_count` (clamped at least `256` when `raw_sample_count >= 8`).
   - Emit a warning if timesteps are significantly non-uniform or if fewer than 4 cycles of the detected fundamental fit inside `time_range` (spectral leakage warning).
4. Compute `dc_offset = mean(x_k)`. When `remove_dc == true`, subtract `dc_offset` before windowing.
5. Apply window `w_k`:
   - `hann`: `0.5 * (1 - cos(2*pi*k / N))`
   - `blackman_harris`: 4-term exact Blackman-Harris (`0.35875 - 0.48829*cos(2*pi*k/N) + 0.14128*cos(4*pi*k/N) - 0.01168*cos(6*pi*k/N)`)
   - `rectangular`: `1.0`
6. Normalize single-sided amplitude spectrum by coherent gain (`CG = mean(w_k)`) so a pure sine of amplitude `A` (`V_rms = A / sqrt(2)`) has peak single-sided RMS magnitude `20 * log10(A / sqrt(2))` dBV (`0.0 dBV` for `1.0 Vrms`, `-3.0103 dBV` for `1.0 Vpeak`).

### 2.2 IEEE Std 1241 Spectral Metrics
- Compute all metrics on the full `N`-point single-sided spectrum (`bins 0..=N/2`, `df = sample_rate_hz / N`):
  - **Main-lobe half-width `L`:** `1` bin for `rectangular`, `2` bins for `hann`, `3` bins for `blackman_harris`.
  - **DC exclusion:** exclude bins `0..=L` from fundamental search, noise integration, and SFDR.
  - **Fundamental:** if `fundamental_hz` is given, use its nearest bin `k_1` (must be in `(L..N/2)`); otherwise pick the maximum-power bin `k_1 > L`. Integrate signal power `P_sig` over `[k_1 - L, k_1 + L]` (corrected by window noise-power gain `sum(w_k^2)` so power conservation matches Parseval's theorem!).
  - **Harmonics `2..=max_harmonics`:** fold aliased harmonics into `[0, Nyquist]` (`f_alias = |f - round(f / fs) * fs|`); integrate each distinct harmonic's power `P_h` over its ±`L` lobe (skipping harmonics that collide with DC or fundamental lobes). Emit `FftHarmonicPeak` for `order = 1` (fundamental, `magnitude_dbc = 0.0`) and `2..=max_harmonics`.
  - **Noise + Distortion (`P_nad`):** sum of all bins `> L` outside the fundamental lobe.
  - **Noise-only (`P_noise`):** `P_nad` minus integrated harmonic lobes.
  - **Metrics:**
    - `sinad_db = 10 * log10(P_sig / P_nad)`
    - `snr_db = 10 * log10(P_sig / P_noise)`
    - `thd_db = 10 * log10(P_harmonics / P_sig)` (negative dB, e.g. `-75 dB`)
    - `sfdr_db = fundamental_dbv - max_spur_dbv` (where `max_spur_dbv` is the highest bin `> L` outside the fundamental lobe)
    - `enob = (sinad_db - 1.76) / 6.02`
    - `noise_floor_dbv`: median bin magnitude (dBV) across noise bins
  - Return `None` for metrics when `P_sig <= 0` (flat/zero signal) and emit a clear warning.
- **Display downsampling (`max_points`, default `2048`, clamped `128..=8192`):** if `N/2 + 1 > max_points`, peak-preserve downsample `frequencies_hz`/`magnitudes_dbv` so narrow tones and harmonic peaks are NEVER lost in the plot.

---

## 3. Transient Eye Diagram Analysis (`openhighway-waveform`)

1. Reject non-time-domain waveforms or `unit_interval_s <= 0` / non-finite with `CoreError::Config`.
2. Slice to `time_range` (default full domain). Require at least 2 complete UIs (`t_stop - t_start >= 2 * unit_interval_s`).
3. **Threshold estimation:** if `threshold` is omitted, estimate `v_low` (5th percentile) and `v_high` (95th percentile) of the sliced samples and set `threshold = 0.5 * (v_low + v_high)`.
4. **Threshold crossing detection:** linearly interpolate every rising and falling crossing `t_cross` of `threshold`.
5. **Auto-phase alignment:** if `phase_offset_s` is omitted, map crossing phases `phi = (t_cross - t_start) mod UI` onto the unit circle (`atan2(sum(sin), sum(cos))`) to find the circular mean crossing phase `phi_cross` (robust against wrap-around at 0/UI!), and set `phase_offset_s` so the crossing cluster lands at `0.5 * UI` (putting the open eye center at `1.0 * UI` in a 2-UI plot, or `0.5 * UI` in a 1-UI plot!).
6. **Folding & rendering:**
   - Partition `[t_start + phase_offset_s, t_stop]` into consecutive non-overlapping UIs (`total_ui_count`).
   - Uniformly resample up to `max_traces` evenly distributed windows of length `span_ui * unit_interval_s` onto `points_per_trace` shared X points `x_ui` in `[0.0, span_ui]`.
7. **Eye opening & jitter metrics (computed over ALL `total_ui_count` UIs):**
   - For each phase grid index `j` inside the primary eye `[0.5, 1.5]` (for `span_ui >= 1.5`) or `[0.0, 1.0]` (for `span_ui < 1.5`): partition trace samples at `j` into high (`>= threshold`) and low (`< threshold`) sets. The vertical opening at `j` is `min(high) - max(low)`.
   - `best_sample_ui`: phase `x_ui[j]` maximizing vertical opening.
   - `eye_height`: maximum vertical opening (clamped `>= 0.0` when open; `Some(0.0)` and `eye_open = false` when closed or no transitions exist).
   - `v_high` / `v_low`: median of high / low samples at `best_sample_ui`.
   - **Jitter & Eye Width:** wrap all crossing times into `[-0.5 * UI, +0.5 * UI]` around the crossing cluster; `jitter_pp_s = max(dt) - min(dt)`, `jitter_rms_s = stddev(dt)`, `eye_width_s = (unit_interval_s - jitter_pp_s).max(0.0)`, `eye_width_ui = eye_width_s / unit_interval_s`.
   - `eye_open = eye_height.is_some_and(|h| h > 0.0) && eye_width_s.is_some_and(|w| w > 0.0)`.
   - `rise_time_s` / `fall_time_s`: median 10%→90% / 90%→10% transition times between `v_low` and `v_high`.

---

## 4. SPICE `.param` Overrides & Analog Auto-Sizing

### 4.1 `spice_params` in `openhighway-backend-spice`
- Add `spice_params` (`ConfigFieldType::KeyValueMap`, `advanced: false`, label `"Circuit Parameters (.param)"`) to `SpiceBackend::config_schema()`.
- Validate every key as a strict SPICE identifier (`^[A-Za-z_][A-Za-z0-9_]*$`, case-insensitive reject `"vdd"` collision only if conflicting—actually allow overriding any netlist `.param` except rejecting empty/control/newline characters and rejecting values containing newlines or SPICE dot-commands).
- Emit `.param <key>=<value>` lines in `config.rs::deck()` **after** `.include "../testbench.spice"` so project/Auto-Tune overrides supersede defaults in the netlist.

### 4.2 Analog Auto-Tune (`openhighway-executor/src/auto_tune/**`)
- Extend `AutoTune` to accept `backend_id == "spice"`:
  - Knobs with key `"param.<name>"` write `<name>` into `project.config["spice_params"]` for each trial and record `"param.<name>"` in `trial.overrides` and `record.best_overrides`.
  - Numeric SPICE schema fields (e.g., `vdd_v`, `load_cap_pf`) are also supported as knobs.
  - Empty `knobs` on a SPICE project returns `CoreError::Config` instructing the user to select at least one `.param` knob (e.g., `param.W_in`).
  - Reject digital-only objectives (`CloseTiming`, `MaxFmax`, `MinArea`, `BalancedPpa`) on `spice` and analog-only objectives (`MeetSpecs`, `MaxGain`, `MaxBandwidth`) on digital backends with clear `CoreError::Config` errors. `MinPower` works on BOTH digital and analog backends!
- **Scoring & Constraint Gate across PVT Corners:**
  - Extract worst-case `dc_gain_db`, `ugbw_hz`, `phase_margin_deg`, `power_mw`, and `all_passed` from `SpiceBackend`'s `corner_summary` / `analog_corners`.
  - `constraints_met = !require_specs_met || all_corners_passed` (when `specs` is configured; if `specs` is empty, `constraints_met = trial_succeeded`).
  - Objectives:
    - `MeetSpecs`: maximize minimum normalized spec margin across all corners & specs (and break ties by lower worst-case `power_mw`); once all specs pass with positive margin, continue refining power/margin within budget or mark converged when no neighbor improves.
    - `MinPower`: minimize worst-case `power_mw` among trials meeting `constraints_met` (score = `baseline_power / trial_power`).
    - `MaxGain`: maximize worst-case `dc_gain_db` among trials meeting `constraints_met`.
    - `MaxBandwidth`: maximize worst-case `ugbw_hz` among trials meeting `constraints_met`.
  - Search algorithm: deterministic bounded coordinate search + step-halving refinement over the stepped `[min, max]` box, deduplicating visited grid points and emitting clear human-readable `rationale` per trial.

---

## 5. Real `ngspice` & `iverilog` CI Job (`.github/workflows/ci.yml`)

- Add a `real-analog-and-sim` job on `ubuntu-latest` installing `ngspice` and `iverilog` via `apt-get`, setting `OPENHIGHWAY_REQUIRE_REAL_NGSPICE=1` and `OPENHIGHWAY_REQUIRE_REAL_IVERILOG=1`, and running:
  1. Real `ngspice` backend tests (`spice_params` override + PVT corner sweep + SPICE `.param` Auto-Sizing convergence on a real RC/op-amp circuit).
  2. Real `ngspice` transient `.raw` → `analyze_waveform_fft` (verifying fundamental frequency, dBV, SNR/ENOB) and `analyze_waveform_eye` (verifying eye height, eye width, jitter on a real PRBS/pulse RC channel).
  3. Real `iverilog` RTL simulation waveform test (`real_simulators_write_waveforms`).
- Without `OPENHIGHWAY_REQUIRE_REAL_NGSPICE=1`, local runs without `ngspice` skip gracefully with a clear message; with `=1`, missing `ngspice` fails the test!

---

## 6. Desktop UI Contract (`apps/desktop/ui/**`)

**Protected files (DO NOT MODIFY):** `apps/desktop/ui/src/contracts/protocol.ts`, `apps/desktop/ui/src/WaveViewer.tsx`, and existing 2D/3D Layout rendering loops.

1. **Client Transport (`apps/desktop/ui/src/transport/client.ts` & mock client):**
   - Add `analyzeWaveformFft(req: WaveformFftRequest): Promise<WaveformFftResponse>` (`POST /api/waveforms/fft` / Tauri `analyze_waveform_fft`).
   - Add `analyzeWaveformEye(req: WaveformEyeRequest): Promise<WaveformEyeResponse>` (`POST /api/waveforms/eye` / Tauri `analyze_waveform_eye`).
   - Implement realistic deterministic mock FFT and Eye Diagram calculations in `apps/desktop/ui/src/transport/mockWaveforms.ts` (or a new dedicated mock module) and SPICE `.param` auto-sizing in `mockTuner.ts`.
2. **Waveform Modes (`apps/desktop/ui/src/Waveforms.tsx` + new lazy-loaded panels `WaveformFftPanel.tsx` & `WaveformEyePanel.tsx`):**
   - Add `FFT Spectrum` and `Eye Diagram` mode buttons in the waveform mode strip whenever a transient (time-domain, non-log) waveform is open (works for both analog `.raw`/`.csv` and mixed-signal waveforms, even with a single waveform file — NOT gated on `corners.length > 0`!).
   - **`WaveformFftPanel.tsx` (lazy-loaded):**
     - Controls: Signal selector, Window (`Hann` / `Blackman-Harris` / `Rectangular`), Start/Stop time slice (optional), FFT samples (`Auto` / `512`..`16384`), Harmonics (`2..10`), Remove DC toggle.
     - KPI metric cards: Fundamental (Hz & dBV), **SNR**, **SINAD**, **THD**, **SFDR**, **ENOB**, Noise Floor.
     - Interactive HTML5 Canvas/SVG spectrum plot (dBV vs frequency, linear/log X-axis toggle, harmonic peak markers `H1..Hk`, hover crosshair tooltip showing exact Hz & dBV) + Harmonics table.
   - **`WaveformEyePanel.tsx` (lazy-loaded):**
     - Controls: Signal selector, Unit Interval (ns or Gbps helper!), Span (`1 UI` / `2 UI`), Threshold (Auto or manual), Phase Offset (Auto or manual), Start/Stop slice.
     - KPI metric cards: Status (`Open` / `Closed`), **Eye Height**, **Eye Width (UI & ps/ns)**, **Jitter pp / RMS**, `V_high / V_low`, Rise / Fall time.
     - Interactive Canvas eye diagram overlay drawing folded translucent traces + threshold horizontal line + optimal sampling phase vertical line + eye opening caliper box!
3. **SPICE `.param` Auto-Sizing in `apps/desktop/ui/src/AutoTune.tsx` & `netlistNodes.ts`:**
   - Parse `.param name=value` definitions from circuit source files in `netlistNodes.ts` (`spiceParams(files)`).
   - When `project.backend_id === "spice"`:
     - Show analog objectives (`Meet Specs`, `Min Power`, `Max Gain`, `Max Bandwidth`) and `Require All Specs Met` checkbox (hiding digital-only `Lock Clock Period` / `Require Timing Clean` / `Require DRC Clean`).
     - Let the user add `.param` knobs from auto-discovered `.param` names OR enter any custom `.param` name + `min` / `max` / `step` (sending `key: "param.<name>"`).
     - Show analog trial metrics (`Worst Gain`, `Worst UGBW`, `Worst PM`, `Worst Power`, `Specs`) in the trial table.
     - Clicking **Apply Best Settings** cleanly merges `param.<name>` entries from `best_overrides` into `project.config.spice_params` (preserving existing keys!).
4. **Verification Gates:**
   - Zero TypeScript errors, zero Vite chunk-size warnings (lazy-load FFT/Eye panels!), 0px horizontal overflow at 900/1280/1440/1600 px, 0 extra Layout renders, pan/zoom reprojection preserved, 0 case-insensitive filename collisions, plus new unit tests (`v130.test.mjs`) and Chromium E2E script (`v130_browser.py`).

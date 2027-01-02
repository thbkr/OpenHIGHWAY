# OpenHIGHWAY v0.9.7 Stabilization Contract (Final Pre-v1.0.0)

Status: **LOCKED** by Architect (Antigravity) on `main`.
Scope: Additive shared wire contracts and Tauri desktop bridge conventions for `v0.9.7` (addressing real-hardware Windows 11 & macOS Apple Silicon `v0.9.6` QA findings before the symbolic `v1.0.0` GA release).

All additions in `crates/openhighway-core/**` and `apps/desktop/ui/src/contracts/protocol.ts` are strictly backward-compatible (`#[serde(default, skip_serializing_if = "...")]` / optional TypeScript properties). Neither backend nor frontend workers may modify `crates/openhighway-core/**` or `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Shared Wire Contract Additions

### 1.1 Exact Overlay Waveform Cursors (`#W-new-2`)
- **Rust (`crates/openhighway-core/src/v050.rs`) & TS (`apps/desktop/ui/src/contracts/protocol.ts`):**
  - `WaveformOverlayRequest.cursor_x?: number[]` (`Vec<f64>`): up to 16 cursor X positions in linear X-axis units (e.g. seconds, Hz, volts). Excess entries beyond 16 are ignored/clamped by the backend.
  - `OverlayTraceSeries.cursor_values?: (number | null)[]` (`Vec<Option<f64>>`): parallel array matching `cursor_x`, computed by exact linear interpolation over the underlying full-resolution raw samples (independent of viewport zoom / downsampling bucket width). Returns `null` (`None`) when `cursor_x[i]` lies outside the trace's raw X domain or is non-finite.
- **UI Rule:** When `trace.cursor_values` is populated for the active cursor(s), `CornerOverlay` / `overlayModel.ts` MUST display those exact values instead of approximating from downsampled `buckets[i].first`, falling back to bucket interpolation only when `cursor_values` is absent (e.g. older mocks).

### 1.2 CDC & SDC Audit Staleness (`#W-new-10`)
- **Rust (`crates/openhighway-core/src/v070.rs`) & TS (`apps/desktop/ui/src/contracts/protocol.ts`):**
  - `CdcAuditResponse.sources_fingerprint?: string | null`
  - `SdcAuditResponse.sources_fingerprint?: string | null`
- **Backend Rule:** Stamp `sources_fingerprint` using the project's digital input fingerprint (`fingerprint_for` / `sources_fingerprint`) whenever CDC or SDC audit runs (and preserve it in any cached/persisted audit artifact if stored).
- **UI Rule:** Compare `cdc.sources_fingerprint` and `sdc.sources_fingerprint` against the active `FingerprintResponse.sources_fingerprint` and render an `Outdated` badge whenever they differ (matching LVS / LEC / Dynamic Power). Preserve CDC and SDC audit results across Design Report open/close and temporary Backend switches (`#M13`, `#W-small`).

### 1.3 Schematic OP Report Circuit Identity (`#W-new-12`)
- **Rust (`crates/openhighway-core/src/v050.rs`) & TS (`apps/desktop/ui/src/contracts/protocol.ts`):**
  - `AnalogOpReport.source_path?: string | null` — workspace-relative path of the primary circuit/schematic/netlist simulated to produce `devices_op.txt`.
  - `AnalogOpReport.top_cell?: string | null` — simulated top cell / subcircuit name (or schematic basename) associated with the OP report.
- **Backend Rule:** Record the simulated `source_path` and `top_cell` alongside corner OP metadata during SPICE runs (and clear stale corner directories from previous runs so `AnalogOpReport` never displays corners from an older run, `#W-small`).
- **UI Rule:** When probing a device in a schematic preview (`schematic_path`), if `report.source_path` or `report.top_cell` is present and clearly belongs to a different unlinked circuit (neither matching the previewed schematic path/stem nor referencing it), do NOT show another circuit's same-named device (`M1`) as a valid match; show a clear mismatch notice instead.

### 1.4 Monte Carlo Errored-Trial Semantics (`#W-new-5`)
- Uses existing `MonteCarloRecord` and `MonteCarloTrial { succeeded, passed, error }` fields (no schema change).
- **Backend Rule:** When ngspice fails due to missing PDK model binning (`could not find a valid modelname`) or other simulation failure, extract the concrete cause from `ngspice.log` into `trial.error` and `record.warning` instead of generic `"incomplete or empty netlist"`.
- **UI Rule:** Compute `succeededCount = record.trials.filter(t => t.succeeded).length`. When `record.completed_trials > 0 && succeededCount === 0`, do NOT present `0.0%` as a valid parametric yield — display a clear simulation-error state (`Failed to run (0/N simulated)`) together with the root error message.

---

## 2. Tauri Desktop App Quit Bridge (`#M2`, `#M31`)

To prevent silent data loss when quitting via `OpenHIGHWAY > Quit OpenHIGHWAY` (`Cmd+Q` on macOS) or application-level exit while preserving clean shutdown of running Docker containers / processes:

- **Tauri Event (Rust → UI):** `"openhighway://quit-requested"` (empty payload `()`).
  - In `apps/desktop/src-tauri/src/main.rs`, intercept `RunEvent::ExitRequested { api, .. }`.
  - Maintain an `AtomicBool` (`allow_exit`, initially `false`) in managed desktop state.
  - When `allow_exit` is `false` AND a main webview window exists: call `api.prevent_exit()`, focus/unminimize the main window if needed, and emit `"openhighway://quit-requested"` to the main webview.
  - When `allow_exit` is `true` (or no main window exists): allow exit normally so `RunEvent::Exit` runs `runs.shutdown()`.
- **Tauri Command (UI → Rust):** `confirm_app_quit` (no arguments, registered in `generate_handler!`).
  - Sets `allow_exit` to `true` and calls `app.exit(0)`.
- **UI Rule (`windowSafety.ts` / `App.tsx`):**
  - Listen for `"openhighway://quit-requested"` in Tauri desktop mode (using the same single-flight guard as `onCloseRequested` so duplicate `Cmd+Q` presses do not stack dialogs).
  - Run the same unsaved-changes / active-jobs confirmation check. If no guard triggers or the user confirms, invoke `confirm_app_quit`.
  - **Honest Wording (`#M31`):** Distinguish **window close / app quit** from **project switch**:
    - On **window close / app quit** while jobs are running, explicitly warn that closing/quitting **cancels** the running jobs (e.g. `"Closing OpenHIGHWAY will cancel running jobs: <list>. Close anyway?"`), never `"stop monitoring"`.
    - Keep `"stop monitoring"` only if a project switch truly leaves background jobs running.

---

## 3. Ownership & Verification Boundaries

- **Backend / Tauri (`feat/v097-polish-backend`):** `crates/**` (excluding `crates/openhighway-core/**`), `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`. Must pass `RUSTFLAGS="-D warnings" cargo test --workspace` and `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`.
- **Frontend UI (`feat/v097-polish-ui`):** `apps/desktop/ui/**` ONLY (excluding `apps/desktop/ui/src/contracts/protocol.ts`, `apps/desktop/ui/src/WaveViewer.tsx`, and core canvas/camera/reprojection/Ruler rendering in `apps/desktop/ui/src/Layout.tsx`). Must pass `npm run typecheck`, `npm run build` (0 chunk warnings), all Node unit tests, full Chromium regression suite, 0px horizontal overflow at 900/1280/1600px, 0 extra Layout renders, and 0 case-insensitive filename collisions.

# OpenHIGHWAY v0.8.8 Final Pre-v0.9 Polish Contract (8 Live-Verification Items)

This contract locks the shared schema extension, ownership boundaries, and verification gates for **v0.8.8**, addressing all **8 remaining items** identified in the v0.8.7 real-EDA-tool verification pass (2 partial remainders `#117, #125` + 6 findings `#127–132`).

---

## 0. Shared Contract Extension (Locked on `origin/main` in `openhighway-core` & `protocol.ts`)

One additive, 100% backwards-compatible field has been added to `ProjectManifest` (`crates/openhighway-core/src/project.rs` & `protocol.ts`):
- `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")] pub backend_configs: BTreeMap<String, ConfigValues>` (`backend_configs?: Record<string, Record<string, unknown>>` in TypeScript).
- Stores each inactive (or active) backend's saved `ConfigValues` persistently inside `.ohw` so switching backends in Mixed-Signal projects (e.g. `orfs` ↔ `spice` ↔ `librelane`) and saving/reopening NEVER loses digital or analog settings (`#127`).
- No new HTTP routes or Tauri commands are required.

---

## 1. Backend Hardening (`feat/v088-polish-backend` — Claude, Rust Backend ONLY)

Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §4 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 Per-Backend Config Fingerprint Isolation (`#127`)
- Ensure `crates/openhighway-workspace/src/fingerprint.rs` hashes ONLY the active backend's `project.config` (and ignores inactive entries stored in `project.backend_configs`), so switching ORFS ↔ SPICE and saving `backend_configs` never spuriously marks Digital or Analog results `Outdated`.
- Ensure `.ohw` save/open/template roundtrips preserve `project.backend_configs` cleanly.

### 1.2 Macro-Aware Die Size Quick Fix (`#128`)
- When hard macros (`project.macros`) are attached and either ORFS/LibreLane Preflight OR a Floorplan/PDN failure (`PDN-0185`, macro does not fit, core area too small) triggers:
  - Read the attached macro LEF dimensions (`SIZE W BY H`, e.g. `40×40 µm`).
  - Compute a clean, macro-safe minimum `die_area` (and matching inset `core_area`) with generous routing/PDN halo around all macros (e.g. for a `40×40 µm` macro, suggesting `0 0 150 150` / `150×150 µm` instead of dropping `core_utilization` five times in a row!).
  - Emit a 1-click Quick Fix setting `die_area` (and `core_area` / clearing conflicting utilization floorplan issues) so a single click succeeds on the very next run.

### 1.3 Mixed-Signal Tapeout Analog DRC/LVS Gate (`#129`)
- In `crates/openhighway-executor/src/tapeout/mixed_signal.rs` & `checklist.rs`:
  - When a `DesignDomain::MixedSignal` project has an integrated analog macro in the GDS, if **Analog DRC or Analog LVS has not been run cleanly** (or is outdated), do NOT report `ready_for_tapeout = true` silently!
  - Mark the analog signoff verification check so it blocks `ready_for_tapeout` (or explicitly fails with `"Analog DRC/LVS has not been verified for integrated macro '<name>'"`), and ensure the top-level Tapeout summary/caveats clearly state the exact missing analog signoff item.

### 1.4 Hard Macro Packager Power Pin Selection (`#130`)
- In `crates/openhighway-executor/src/analog/package.rs` (and LEF pin inspection):
  - Never pick unroutable substrate/well bias pins (`VPB`, `VNB`, `VSUB`, `VWELL`, `BODY`, `BULK`) when primary power/ground supply pins exist!
  - Strictly prioritize primary supply rails (`VPWR`, `VDD`, `AVDD`, `DVDD`, `VDD18`, `VCC` for power; `VGND`, `VSS`, `AVSS`, `DVSS`, `GND` for ground) AND verify the chosen pin has routable metal shapes (`met1`–`met5` / `Metal*`) in the LEF before selecting it.

### 1.5 Project-Scoped Hard Macro Default Output Directory (`#131`)
- In `crates/openhighway-executor/src/analog/package.rs`:
  - When `output_dir` is omitted/defaulted, place packaged macros inside the active project's own directory (`<project_dir>/macros/<cell_name>`) whenever the project lives in a subdirectory, rather than workspace-root `macros/<cell_name>` (preventing cross-project collisions and keeping packaged macros portable with the project folder!).

### 1.6 Small-Design Estimator Calibration for 8-Bit Counter (`#125`)
- Re-calibrate `crates/openhighway-rtl/src/small_design.rs` / `structure/size.rs` against the exact 8-bit counter (`counter.v`) that failed at 40% utilization on `sky130hd` vs `sar` (~2× larger, succeeds at 40%): ensure the 8-bit counter triggers the small-design utilization warning at 40% while `sar` continues to pass without a false warning.

---

## 2. Frontend Hardening (`feat/v088-polish-ui` — Codex or Claude, UI ONLY)

Strict ownership: `apps/desktop/ui/**` ONLY. Never modify Rust files, `protocol.ts`, `WaveViewer.tsx`, or core canvas/pan-zoom/offscreen-reprojection/LOD/Ruler rendering in `Layout.tsx`. Zero case-insensitive filename collisions under `apps/desktop/ui/src/**`.

1. **`#127` — Persist Per-Backend Configs in `.ohw` (`backendSwitch.ts`, `App.tsx`, `Config.tsx`):**
   - When switching `backend_id` (e.g. `orfs` ↔ `spice` ↔ `librelane`), store the outgoing backend's `project.config` into `project.backend_configs[oldBackendId]` on `ProjectManifest` (so it persists in `.ohw` across save, refresh, and reopen!), and restore from `project.backend_configs[newBackendId]` (still translating shared equivalent keys between digital backends `orfs` ↔ `librelane` per `#35`).
   - Remove the obsolete `"kept only until reload"` notice — settings are now genuinely preserved in `.ohw`!
2. **`#117` — DC Sweep `Overlay Corners` Output Trace Priority (`CornerOverlay.tsx`, `overlayModel.ts`):**
   - In `Overlay Corners` for DC sweeps, apply the same output-node priority used in Single View (`analog_setup.output_node` → `v(out)` / `v(vout)` / `v(tb_out)` → non-swept output voltage) instead of defaulting to the swept input `v(in)`.
3. **`#129` — Surface Mixed-Signal Tapeout Warnings & Analog DRC/LVS Status in Top Summary (`DigitalSignoff.tsx`, `TapeoutModal`):**
   - Display a clear summary of any failing or warning Tapeout items (especially unverified Analog DRC/LVS on integrated macros) directly in the top status banner above the checklist so caveats are never hidden at the bottom.
4. **`#131` — Project-Scoped Default Output Directory in Hard Macro Packager (`PackageMacro` / `AnalogSignoff.tsx`):**
   - Default the Hard Macro Packager output directory input to `<project_dir>/macros/<cell_name>` when the active project lives in a subdirectory (falling back to `macros/<cell_name>` only for root-level projects).
5. **`#132` — Restore Failed Run Banner & Quick Fix Button After Refresh (`App.tsx`, `useFlow.ts`, `FlowPanels.tsx`):**
   - When opening or refreshing a project whose latest matching run has `succeeded === false`, automatically fetch its archived run logs and run `analyzeDiagnostics` so the `"Run failed · <headline>"` banner and its primary 1-click Quick Fix button reappear immediately without requiring the user to open the Diagnostics tab manually.
6. **`#128` — Clean UI Handling of Macro-Aware Die Size Quick Fix (`Diagnostics.tsx`, `Preflight.tsx`, `App.tsx`):**
   - Ensure Quick Fixes that set `die_area` / `core_area` (from `#128`) apply cleanly to both `project.config` and synced `Floorplan` bounds, re-run immediately when triggered via `"Apply & run"`, and display clear confirmation.

---

## 3. Verification Gates
- **Backend (`Claude`):** `RUSTFLAGS="-D warnings" cargo test --workspace` + `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` + live/unit verification of `#125` (8-bit counter warned, `sar` clean), `#127` (`backend_configs` roundtrip + fingerprint isolation), `#128` (40×40 µm macro die-size Quick Fix succeeds in 1 run), `#129` (unverified analog DRC/LVS blocks/surfaces in Mixed-Signal Tapeout), `#130` (`VPWR`/`VGND` chosen over `VPB`/`VNB`), and `#131` (`<project_dir>/macros/<name>`).
- **Frontend (`UI`):** `npm run typecheck`, `npm run build` (ZERO Vite chunk-size warnings!), all existing + new Node tests (`197+`), all existing + new Chromium regression suites (`26/26+`, 0px overflow, 0 extra Layout renders, pan/zoom preserved, 0 filename collisions).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be strictly in **English**.
